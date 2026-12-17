//! Antigravity-style Split Preview Pane supporting:
//! - Native Image & SVG viewing (`.png`, `.jpg`, `.webp`, `.gif`, `.bmp`, `.ico`, `.svg`)
//!   with zoom and dark/light backdrop toggle
//! - Native Audio playback (`.wav`, `.mp3`, `.flac`, `.ogg`, `.m4a`, `.aac`, `.opus`)
//!   via rodio with play/pause, restart, ±10 s seek and a live progress bar
//! - Live side-by-side Markdown preview (with 36-language Tree-sitter code blocks)
//! - Embedded live Web Page / localhost preview via native child WebView2 (`wry`)
//!   with URL bar, responsive viewport presets (Full / Tablet / Mobile), and DevTools.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use std::time::Duration;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    text::TextView,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use wry::{dpi, Rect as WryRect, WebContext, WebView, WebViewBuilder};

use crate::gpu_viewport::{
    self, CameraPreset, GpuMode, GpuStatus, GpuViewportHost, LightingPreset, LoadedModel,
    LoadedTexture, RefOverlayConfig, ShadingMode, WgslKind, COMPUTE_BUFFER_LEN,
    DEFAULT_COMPUTE_SHADER, DEFAULT_DEMO_SHADER,
};
use crate::lsp;
use crate::markdown_style;
use crate::palette as c;
use crate::ui::UiStyled as _;
use crate::MONO;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "svg"];

/// Returns `true` when `path` is an image or SVG asset that should open in the
/// native image previewer rather than as raw text.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(ext))
        })
}

const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "flac", "ogg", "m4a", "aac", "opus"];

/// Returns `true` when `path` is an audio file that should open in the
/// native audio player rather than as raw text in the editor.
pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(ext))
        })
}

/// Formats a playback position/duration as `m:ss`, or `h:mm:ss` past an hour.
pub fn format_audio_timestamp(d: Duration) -> String {
    let total = d.as_secs();
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
}

pub fn is_html_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml"))
}

/// Normalizes user-entered URLs (`localhost:3000`, `example.com`, `file:///...`).
pub fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "http://localhost:3000".into();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("about:")
    {
        return trimmed.to_owned();
    }
    if lower.starts_with("localhost")
        || lower.starts_with("127.0.0.1")
        || lower.starts_with("[::1]")
        || lower.starts_with("0.0.0.0")
    {
        return format!("http://{trimmed}");
    }
    if Path::new(trimmed).exists() {
        return lsp::path_to_uri_string(Path::new(trimmed));
    }
    format!("https://{trimmed}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewportPreset {
    Full,
    Tablet,
    Mobile,
}

impl ViewportPreset {
    fn label(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Tablet => "Tablet",
            Self::Mobile => "Mobile",
        }
    }

    fn max_width(self) -> Option<f32> {
        match self {
            Self::Full => None,
            Self::Tablet => Some(768.),
            Self::Mobile => Some(390.),
        }
    }
}

pub enum PreviewContent {
    Image {
        path: PathBuf,
        title: SharedString,
        file_size: u64,
        zoom: f32,
        light_bg: bool,
    },
    Markdown {
        path: PathBuf,
        title: SharedString,
        source: SharedString,
    },
    Audio {
        path: PathBuf,
        title: SharedString,
        file_size: u64,
        duration: Option<Duration>,
        position: Duration,
        playing: bool,
        error: Option<String>,
    },
    Web {
        url: String,
        viewport: ViewportPreset,
    },
    Gpu {
        mode: GpuMode,
        title: SharedString,
        path: Option<PathBuf>,
        shader_source: String,
        compute_source: String,
        loaded_model: Option<Box<LoadedModel>>,
        model_error: Option<String>,
        paused: bool,
        auto_orbit: bool,
        show_grid: bool,
        shading: ShadingMode,
        wireframe_overlay: bool,
        lighting: LightingPreset,
        lens_mm: f32,
        ref_overlay: RefOverlayConfig,
        ref_image_path: Option<PathBuf>,
        ref_image: Option<LoadedTexture>,
        workgroups: u32,
    },
}

pub enum PreviewEvent {
    Close,
    OpenExternalUrl(String),
    OpenLocalFile(PathBuf),
    OpenInEditor(PathBuf),
    AttachSnapshotToAgent(PathBuf),
    CriticSnapshotToAgent {
        snapshot_path: PathBuf,
        model_path: Option<PathBuf>,
        model_stats: Option<String>,
    },
}

impl EventEmitter<PreviewEvent> for PreviewPane {}

/// Live rodio playback for the audio preview. The output stream must stay
/// alive for the sink to make sound; both live on the UI thread (`!Send`,
/// same pattern as `WebViewHost`).
struct AudioPlayer {
    _stream: rodio::OutputStream,
    sink: rodio::Sink,
}

impl AudioPlayer {
    fn start(path: &Path) -> Result<Self, String> {
        let _stream = rodio::OutputStreamBuilder::open_default_stream()
            .map_err(|e| format!("No audio output device: {e}"))?;
        let sink = rodio::Sink::connect_new(_stream.mixer());
        let file = std::fs::File::open(path)
            .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        let source = rodio::Decoder::new(std::io::BufReader::new(file))
            .map_err(|e| format!("Could not decode {}: {e}", path.display()))?;
        sink.append(source);
        sink.play();
        Ok(Self { _stream, sink })
    }
}

fn probe_audio_duration(path: &Path) -> Option<Duration> {
    use rodio::Source as _;
    let file = std::fs::File::open(path).ok()?;
    rodio::Decoder::new(std::io::BufReader::new(file))
        .ok()?
        .total_duration()
}

/// Holds the native child WebView2 instance and its last applied logical rect.
struct WebViewHost {
    _context: WebContext,
    webview: WebView,
    last_bounds: Option<(i32, i32, i32, i32)>,
    visible: bool,
}

pub struct PreviewPane {
    content: PreviewContent,
    url_input: Entity<TextareaState>,
    webview: Rc<RefCell<Option<WebViewHost>>>,
    webview_error: Rc<RefCell<Option<String>>>,
    gpu: Rc<RefCell<Option<GpuViewportHost>>>,
    gpu_error: Rc<RefCell<Option<String>>>,
    gpu_poll_task: Option<Task<()>>,
    audio: Rc<RefCell<Option<AudioPlayer>>>,
    audio_poll_task: Option<Task<()>>,
    last_snapshot_seq: u64,
    snapshot_pending: bool,
    snapshot_for_critic: bool,
    /// Set by `Workspace` whenever GPUI overlays or another view covers the preview.
    obscured: bool,
    _sub: Subscription,
}

impl PreviewPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .default_value("http://localhost:3000")
                .placeholder("http://localhost:3000 or https://… — Enter")
        });
        let sub = cx.subscribe_in(
            &url_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    let raw = this.url_input.read(cx).value().to_string();
                    let url = normalize_url(&raw);
                    this.open_web(url, window, cx);
                }
            },
        );
        Self {
            content: PreviewContent::Web {
                url: "http://localhost:3000".into(),
                viewport: ViewportPreset::Full,
            },
            url_input,
            webview: Rc::new(RefCell::new(None)),
            webview_error: Rc::new(RefCell::new(None)),
            gpu: Rc::new(RefCell::new(None)),
            gpu_error: Rc::new(RefCell::new(None)),
            gpu_poll_task: None,
            audio: Rc::new(RefCell::new(None)),
            audio_poll_task: None,
            last_snapshot_seq: 0,
            snapshot_pending: false,
            snapshot_for_critic: false,
            obscured: true,
            _sub: sub,
        }
    }

    pub fn set_obscured(&mut self, obscured: bool, cx: &mut Context<Self>) {
        if self.obscured == obscured {
            return;
        }
        self.obscured = obscured;
        let show_web = !obscured && matches!(self.content, PreviewContent::Web { .. });
        let show_gpu = !obscured && matches!(self.content, PreviewContent::Gpu { .. });
        self.sync_webview_visibility(show_web);
        self.sync_gpu_visibility(show_gpu);
        self.sync_gpu_poll_loop(cx);
        if !obscured && matches!(self.content, PreviewContent::Audio { .. }) {
            self.refresh_audio_position();
            cx.notify();
        }
        self.sync_audio_poll_loop(cx);
    }

    fn sync_webview_visibility(&self, visible: bool) {
        if let Some(host) = self.webview.borrow_mut().as_mut() {
            if host.visible != visible {
                let _ = host.webview.set_visible(visible);
                host.visible = visible;
            }
        }
    }

    fn sync_gpu_visibility(&self, visible: bool) {
        if let Some(host) = self.gpu.borrow_mut().as_mut() {
            host.set_visible(visible);
        }
    }

    fn should_poll_gpu(&self) -> bool {
        if self.obscured {
            return false;
        }
        match &self.content {
            PreviewContent::Gpu {
                mode,
                paused,
                auto_orbit,
                ..
            } => {
                let animating_shader = *mode == GpuMode::Shader && !*paused;
                let orbiting_model = *mode == GpuMode::Model && *auto_orbit;
                animating_shader || orbiting_model || self.snapshot_pending
            }
            _ => false,
        }
    }

    fn sync_gpu_poll_loop(&mut self, cx: &mut Context<Self>) {
        if !self.should_poll_gpu() {
            self.gpu_poll_task = None;
            return;
        }
        if self.gpu_poll_task.is_some() {
            return;
        }
        self.gpu_poll_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let keep = this
                .update(cx, |this, cx| {
                    let is_gpu = matches!(this.content, PreviewContent::Gpu { .. });
                    if !this.obscured && is_gpu {
                        this.check_gpu_snapshot_ready(cx);
                        cx.notify();
                    }
                    let active = this.should_poll_gpu();
                    if !active {
                        this.gpu_poll_task = None;
                    }
                    active
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }));
    }

    fn gpu_status(&self) -> GpuStatus {
        self.gpu
            .borrow()
            .as_ref()
            .map(GpuViewportHost::status)
            .unwrap_or_default()
    }

    fn check_gpu_snapshot_ready(&mut self, cx: &mut Context<Self>) {
        let status = self.gpu_status();
        if status.snapshot_seq > self.last_snapshot_seq {
            self.last_snapshot_seq = status.snapshot_seq;
            self.snapshot_pending = false;
            if let Some(Ok(path)) = status.last_snapshot {
                let for_critic = self.snapshot_for_critic;
                self.snapshot_for_critic = false;
                if for_critic {
                    let model_path = match &self.content {
                        PreviewContent::Gpu { path, .. } => path.clone(),
                        _ => None,
                    };
                    let model_stats = status.model_stats.as_ref().map(|s| s.summary_line());
                    cx.emit(PreviewEvent::CriticSnapshotToAgent {
                        snapshot_path: path,
                        model_path,
                        model_stats,
                    });
                } else {
                    cx.emit(PreviewEvent::AttachSnapshotToAgent(path));
                }
            }
        }
    }

    pub fn open_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.sync_gpu_visibility(false);
        self.gpu_poll_task = None;
        self.snapshot_pending = false;
        self.teardown_audio();
        let title: SharedString = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Image")
            .to_owned()
            .into();
        let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        self.content = PreviewContent::Image {
            path,
            title,
            file_size,
            zoom: 1.0,
            light_bg: false,
        };
        cx.notify();
    }

    /// Opens an audio file in the native player and starts playback.
    pub fn open_audio(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.sync_gpu_visibility(false);
        self.gpu_poll_task = None;
        self.snapshot_pending = false;
        self.teardown_audio();
        let title: SharedString = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Audio")
            .to_owned()
            .into();
        let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let duration = probe_audio_duration(&path);
        let (playing, error) = match AudioPlayer::start(&path) {
            Ok(player) => {
                *self.audio.borrow_mut() = Some(player);
                (true, None)
            }
            Err(err) => (false, Some(err)),
        };
        self.content = PreviewContent::Audio {
            path,
            title,
            file_size,
            duration,
            position: Duration::ZERO,
            playing,
            error,
        };
        self.sync_audio_poll_loop(cx);
        cx.notify();
    }

    /// Drops the live player (stops sound) and its position poll loop.
    fn teardown_audio(&mut self) {
        *self.audio.borrow_mut() = None;
        self.audio_poll_task = None;
    }

    fn should_poll_audio(&self) -> bool {
        if self.obscured {
            return false;
        }
        let playing = matches!(self.content, PreviewContent::Audio { playing: true, .. });
        if !playing {
            return false;
        }
        self.audio
            .borrow()
            .as_ref()
            .is_some_and(|player| !player.sink.empty())
    }

    fn sync_audio_poll_loop(&mut self, cx: &mut Context<Self>) {
        if !self.should_poll_audio() {
            self.audio_poll_task = None;
            return;
        }
        if self.audio_poll_task.is_some() {
            return;
        }
        self.audio_poll_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let keep = this
                .update(cx, |this, cx| {
                    let still_audio = matches!(this.content, PreviewContent::Audio { .. });
                    if still_audio {
                        this.refresh_audio_position();
                        cx.notify();
                    }
                    let active = this.should_poll_audio();
                    if !active {
                        this.audio_poll_task = None;
                    }
                    active
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }));
    }

    fn refresh_audio_position(&mut self) {
        let (pos, finished) = match self.audio.borrow().as_ref() {
            Some(player) => (player.sink.get_pos(), player.sink.empty()),
            None => (Duration::ZERO, true),
        };
        if let PreviewContent::Audio {
            position,
            playing,
            duration,
            ..
        } = &mut self.content
        {
            *position = if finished {
                duration.unwrap_or(pos)
            } else {
                pos
            };
            if finished {
                *playing = false;
            }
        }
    }

    fn toggle_audio(&mut self, cx: &mut Context<Self>) {
        let Some(path) = (match &self.content {
            PreviewContent::Audio { path, .. } => Some(path.clone()),
            _ => None,
        }) else {
            return;
        };
        let needs_restart = self.audio.borrow().as_ref().is_none_or(|p| p.sink.empty());
        if needs_restart {
            // Finished (or never started): replay from the top.
            match AudioPlayer::start(&path) {
                Ok(player) => {
                    *self.audio.borrow_mut() = Some(player);
                    if let PreviewContent::Audio {
                        playing,
                        position,
                        error,
                        ..
                    } = &mut self.content
                    {
                        *playing = true;
                        *position = Duration::ZERO;
                        *error = None;
                    }
                }
                Err(err) => {
                    if let PreviewContent::Audio { error, playing, .. } = &mut self.content {
                        *error = Some(err);
                        *playing = false;
                    }
                }
            }
        } else if let Some(player) = self.audio.borrow().as_ref() {
            if player.sink.is_paused() {
                player.sink.play();
            } else {
                player.sink.pause();
            }
            if let PreviewContent::Audio { playing, .. } = &mut self.content {
                *playing = !player.sink.is_paused();
            }
        }
        self.sync_audio_poll_loop(cx);
        cx.notify();
    }

    pub(crate) fn stop_audio(&mut self, cx: &mut Context<Self>) {
        self.teardown_audio();
        if let PreviewContent::Audio {
            playing, position, ..
        } = &mut self.content
        {
            *playing = false;
            *position = Duration::ZERO;
        }
        cx.notify();
    }

    fn seek_audio(&mut self, delta_secs: i64, cx: &mut Context<Self>) {
        let target = match &self.content {
            PreviewContent::Audio {
                position, duration, ..
            } => {
                let cur = position.as_secs_f64();
                let next = (cur + delta_secs as f64).max(0.);
                let next = match duration {
                    Some(d) => next.min(d.as_secs_f64()),
                    None => next,
                };
                Duration::from_secs_f64(next)
            }
            _ => return,
        };
        let sought = self
            .audio
            .borrow()
            .as_ref()
            .is_some_and(|player| player.sink.try_seek(target).is_ok());
        if sought {
            if let PreviewContent::Audio { position, .. } = &mut self.content {
                *position = target;
            }
            cx.notify();
        }
    }

    fn restart_audio(&mut self, cx: &mut Context<Self>) {
        let Some(path) = (match &self.content {
            PreviewContent::Audio { path, .. } => Some(path.clone()),
            _ => None,
        }) else {
            return;
        };
        let mut needs_recreate = self.audio.borrow().as_ref().is_none_or(|p| p.sink.empty());
        if !needs_recreate {
            if let Some(player) = self.audio.borrow().as_ref() {
                if player.sink.try_seek(Duration::ZERO).is_ok() {
                    player.sink.play();
                    if let PreviewContent::Audio {
                        position, playing, ..
                    } = &mut self.content
                    {
                        *position = Duration::ZERO;
                        *playing = true;
                    }
                } else {
                    needs_recreate = true;
                }
            }
        }
        if needs_recreate {
            match AudioPlayer::start(&path) {
                Ok(player) => {
                    *self.audio.borrow_mut() = Some(player);
                    if let PreviewContent::Audio {
                        position,
                        playing,
                        error,
                        ..
                    } = &mut self.content
                    {
                        *position = Duration::ZERO;
                        *playing = true;
                        *error = None;
                    }
                }
                Err(err) => {
                    if let PreviewContent::Audio {
                        playing, error, ..
                    } = &mut self.content
                    {
                        *playing = false;
                        *error = Some(err);
                    }
                }
            }
        }
        self.sync_audio_poll_loop(cx);
        cx.notify();
    }

    pub fn open_markdown(&mut self, path: PathBuf, source: String, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.sync_gpu_visibility(false);
        self.gpu_poll_task = None;
        self.snapshot_pending = false;
        self.teardown_audio();
        let title: SharedString = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Markdown")
            .to_owned()
            .into();
        self.content = PreviewContent::Markdown {
            path,
            title,
            source: source.into(),
        };
        cx.notify();
    }

    /// Live-updates the Markdown preview if the user is currently editing that file.
    pub fn update_markdown_if_matching(
        &mut self,
        edited_path: &Path,
        source: String,
        cx: &mut Context<Self>,
    ) {
        if let PreviewContent::Markdown {
            path, source: s, ..
        } = &mut self.content
        {
            if paths_match(path, edited_path) {
                *s = source.into();
                cx.notify();
            }
        }
    }

    /// Opens a `.wgsl` file in the native `wgpu` viewport (automatically choosing
    /// Compute mode for `@compute` kernels or live Shader mode for `@fragment`).
    pub fn open_wgsl(&mut self, path: PathBuf, source: String, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.teardown_audio();
        let title: SharedString = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Shader.wgsl")
            .to_owned()
            .into();
        let kind = gpu_viewport::detect_wgsl_kind(&source);
        let mode = match kind {
            WgslKind::Compute => GpuMode::Compute,
            WgslKind::Fragment => GpuMode::Shader,
        };
        let (shader_source, compute_source) = match kind {
            WgslKind::Compute => (DEFAULT_DEMO_SHADER.to_owned(), source.clone()),
            WgslKind::Fragment => (source.clone(), DEFAULT_COMPUTE_SHADER.to_owned()),
        };
        if let Some(host) = self.gpu.borrow_mut().as_mut() {
            host.set_mode(mode);
            match kind {
                WgslKind::Compute => host.set_compute_source(source, true),
                WgslKind::Fragment => host.set_shader_source(source),
            }
            if !self.obscured {
                host.set_visible(true);
            }
        }
        self.content = PreviewContent::Gpu {
            mode,
            title,
            path: Some(path),
            shader_source,
            compute_source,
            loaded_model: None,
            model_error: None,
            paused: false,
            auto_orbit: false,
            show_grid: true,
            shading: ShadingMode::Lit,
            wireframe_overlay: false,
            lighting: LightingPreset::Studio,
            lens_mm: 50.0,
            ref_overlay: RefOverlayConfig::default(),
            ref_image_path: None,
            ref_image: None,
            workgroups: (COMPUTE_BUFFER_LEN as u32).div_ceil(64),
        };
        self.sync_gpu_poll_loop(cx);
        cx.notify();
    }

    /// Hot-reloads the live WGSL shader or compute kernel as the user types.
    pub fn update_wgsl_if_matching(
        &mut self,
        edited_path: &Path,
        source: String,
        cx: &mut Context<Self>,
    ) {
        if let PreviewContent::Gpu {
            mode,
            path: Some(open_path),
            shader_source,
            compute_source,
            ..
        } = &mut self.content
        {
            if paths_match(open_path, edited_path) {
                let kind = gpu_viewport::detect_wgsl_kind(&source);
                match kind {
                    WgslKind::Compute => {
                        *mode = GpuMode::Compute;
                        *compute_source = source.clone();
                        if let Some(host) = self.gpu.borrow().as_ref() {
                            host.set_mode(GpuMode::Compute);
                            host.set_compute_source(source, true);
                        }
                    }
                    WgslKind::Fragment => {
                        *mode = GpuMode::Shader;
                        *shader_source = source.clone();
                        if let Some(host) = self.gpu.borrow().as_ref() {
                            host.set_mode(GpuMode::Shader);
                            host.set_shader_source(source);
                        }
                    }
                }
                self.sync_gpu_poll_loop(cx);
                cx.notify();
            }
        }
    }

    /// Opens a `.glb`, `.gltf`, or `.obj` 3D mesh natively in the `wgpu` viewport.
    pub fn open_model(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.teardown_audio();
        let title: SharedString = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("3D Model")
            .to_owned()
            .into();
        let (loaded_model, model_error) = match gpu_viewport::load_3d_model(&path) {
            Ok(model) => (Some(Box::new(model)), None),
            Err(err) => (None, Some(err)),
        };
        let ref_image_path = gpu_viewport::discover_sibling_reference(&path);
        let ref_image = ref_image_path
            .as_deref()
            .and_then(gpu_viewport::load_reference_image);
        let ref_overlay = RefOverlayConfig::default();
        if let Some(host) = self.gpu.borrow_mut().as_mut() {
            host.set_mode(GpuMode::Model);
            host.set_shading(ShadingMode::Lit);
            host.set_wireframe_overlay(false);
            host.set_lens_mm(50.0);
            host.set_ref_overlay(ref_overlay);
            host.set_ref_image(ref_image.clone());
            if let Some(model) = loaded_model.as_deref().cloned() {
                host.set_model(model);
            }
            if !self.obscured {
                host.set_visible(true);
            }
        }
        self.content = PreviewContent::Gpu {
            mode: GpuMode::Model,
            title,
            path: Some(path),
            shader_source: DEFAULT_DEMO_SHADER.to_owned(),
            compute_source: DEFAULT_COMPUTE_SHADER.to_owned(),
            loaded_model,
            model_error,
            paused: false,
            auto_orbit: false,
            show_grid: true,
            shading: ShadingMode::Lit,
            wireframe_overlay: false,
            lighting: LightingPreset::Studio,
            lens_mm: 50.0,
            ref_overlay,
            ref_image_path,
            ref_image,
            workgroups: (COMPUTE_BUFFER_LEN as u32).div_ceil(64),
        };
        self.sync_gpu_poll_loop(cx);
        cx.notify();
    }

    /// Launches the built-in native WebGPU playground (WGSL Shader / 3D Model / Compute).
    pub fn open_gpu_playground(&mut self, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
        self.teardown_audio();
        if let Some(host) = self.gpu.borrow_mut().as_mut() {
            host.set_mode(GpuMode::Shader);
            host.set_shader_source(DEFAULT_DEMO_SHADER.to_owned());
            if !self.obscured {
                host.set_visible(true);
            }
        }
        self.content = PreviewContent::Gpu {
            mode: GpuMode::Shader,
            title: "WebGPU Playground".into(),
            path: None,
            shader_source: DEFAULT_DEMO_SHADER.to_owned(),
            compute_source: DEFAULT_COMPUTE_SHADER.to_owned(),
            loaded_model: None,
            model_error: None,
            paused: false,
            auto_orbit: false,
            show_grid: true,
            shading: ShadingMode::Lit,
            wireframe_overlay: false,
            lighting: LightingPreset::Studio,
            lens_mm: 50.0,
            ref_overlay: RefOverlayConfig::default(),
            ref_image_path: None,
            ref_image: None,
            workgroups: (COMPUTE_BUFFER_LEN as u32).div_ceil(64),
        };
        self.sync_gpu_poll_loop(cx);
        cx.notify();
    }

    fn set_gpu_mode(&mut self, next_mode: GpuMode, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { mode, .. } = &mut self.content {
            *mode = next_mode;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_mode(next_mode);
            }
            self.sync_gpu_poll_loop(cx);
            cx.notify();
        }
    }

    fn toggle_gpu_paused(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { paused, .. } = &mut self.content {
            *paused = !*paused;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_paused(*paused);
            }
            self.sync_gpu_poll_loop(cx);
            cx.notify();
        }
    }

    fn reset_gpu_time(&mut self, cx: &mut Context<Self>) {
        if let Some(host) = self.gpu.borrow().as_ref() {
            host.reset_time();
        }
        cx.notify();
    }

    fn set_gpu_shading(&mut self, next: ShadingMode, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { shading, .. } = &mut self.content {
            *shading = next;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_shading(next);
            }
            cx.notify();
        }
    }

    fn set_gpu_lighting(&mut self, next: LightingPreset, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { lighting, .. } = &mut self.content {
            *lighting = next;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_lighting(next);
            }
            cx.notify();
        }
    }

    fn set_gpu_camera_preset(&mut self, preset: CameraPreset, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { auto_orbit, .. } = &mut self.content {
            *auto_orbit = false;
        }
        if let Some(host) = self.gpu.borrow().as_ref() {
            host.set_auto_orbit(false);
            host.set_camera_preset(preset);
        }
        self.sync_gpu_poll_loop(cx);
        cx.notify();
    }

    fn toggle_gpu_orbit(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { auto_orbit, .. } = &mut self.content {
            *auto_orbit = !*auto_orbit;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_auto_orbit(*auto_orbit);
            }
            self.sync_gpu_poll_loop(cx);
            cx.notify();
        }
    }

    fn toggle_gpu_grid(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { show_grid, .. } = &mut self.content {
            *show_grid = !*show_grid;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_show_grid(*show_grid);
            }
            cx.notify();
        }
    }

    fn toggle_gpu_wireframe_overlay(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu {
            wireframe_overlay, ..
        } = &mut self.content
        {
            *wireframe_overlay = !*wireframe_overlay;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_wireframe_overlay(*wireframe_overlay);
            }
            cx.notify();
        }
    }

    fn set_gpu_lens_mm(&mut self, next_mm: f32, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { lens_mm, .. } = &mut self.content {
            *lens_mm = next_mm;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_lens_mm(next_mm);
            }
            cx.notify();
        }
    }

    fn toggle_gpu_ref_overlay(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { ref_overlay, .. } = &mut self.content {
            ref_overlay.enabled = !ref_overlay.enabled;
            let cfg = *ref_overlay;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_ref_overlay(cfg);
            }
            cx.notify();
        }
    }

    fn cycle_gpu_ref_blend(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { ref_overlay, .. } = &mut self.content {
            ref_overlay.blend_mode = ref_overlay.blend_mode.next();
            ref_overlay.enabled = true;
            let cfg = *ref_overlay;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_ref_overlay(cfg);
            }
            cx.notify();
        }
    }

    fn cycle_gpu_ref_opacity(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { ref_overlay, .. } = &mut self.content {
            ref_overlay.opacity = if ref_overlay.opacity < 0.35 {
                0.45
            } else if ref_overlay.opacity < 0.60 {
                0.70
            } else {
                0.25
            };
            ref_overlay.enabled = true;
            let cfg = *ref_overlay;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.set_ref_overlay(cfg);
            }
            cx.notify();
        }
    }

    fn pick_gpu_ref_image(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select reference image (PNG / JPG / WebP)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut chosen))) = paths.await else {
                return;
            };
            let Some(chosen_path) = chosen.pop() else {
                return;
            };
            let loaded = gpu_viewport::load_reference_image(&chosen_path);
            let _ = this.update(cx, |this, cx| {
                if let (
                    Some(tex),
                    PreviewContent::Gpu {
                        ref_overlay,
                        ref_image_path,
                        ref_image,
                        ..
                    },
                ) = (loaded, &mut this.content)
                {
                    *ref_image_path = Some(chosen_path);
                    *ref_image = Some(tex.clone());
                    ref_overlay.enabled = true;
                    let cfg = *ref_overlay;
                    if let Some(host) = this.gpu.borrow().as_ref() {
                        host.set_ref_image(Some(tex));
                        host.set_ref_overlay(cfg);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_wgsl_scratchpad(&mut self, compute: bool, cx: &mut Context<Self>) {
        let dir = std::env::temp_dir().join("velum-wgsl-scratch");
        let _ = std::fs::create_dir_all(&dir);
        let (filename, template) = if compute {
            ("velum-compute.wgsl", DEFAULT_COMPUTE_SHADER)
        } else {
            ("velum-shader.wgsl", DEFAULT_DEMO_SHADER)
        };
        let path = dir.join(filename);
        if !path.is_file() {
            let _ = std::fs::write(&path, template);
        }
        let src = std::fs::read_to_string(&path).unwrap_or_else(|_| template.to_owned());
        self.open_wgsl(path.clone(), src, cx);
        cx.emit(PreviewEvent::OpenInEditor(path));
    }

    fn request_gpu_snapshot(&mut self, for_critic: bool, cx: &mut Context<Self>) {
        self.snapshot_for_critic = for_critic;
        let dir = std::env::temp_dir().join("velum-gpu-snapshots");
        let _ = std::fs::create_dir_all(&dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let dest = dir.join(format!("webgpu-snapshot-{ts}.png"));
        if let Some(host) = self.gpu.borrow().as_ref() {
            self.snapshot_pending = true;
            host.request_snapshot(dest);
        }
        self.sync_gpu_poll_loop(cx);
        cx.notify();
    }

    fn reset_gpu_camera(&mut self, cx: &mut Context<Self>) {
        if let Some(host) = self.gpu.borrow().as_ref() {
            host.reset_camera();
        }
        cx.notify();
    }

    fn run_gpu_compute(&mut self, wg: Option<u32>, cx: &mut Context<Self>) {
        if let PreviewContent::Gpu { workgroups, .. } = &mut self.content {
            if let Some(next_wg) = wg {
                *workgroups = next_wg;
            }
            let count = *workgroups;
            if let Some(host) = self.gpu.borrow().as_ref() {
                host.trigger_compute_dispatch(count);
            }
            cx.notify();
        }
    }

    pub fn open_web(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_gpu_visibility(false);
        self.gpu_poll_task = None;
        self.snapshot_pending = false;
        self.teardown_audio();
        let url = normalize_url(&url);
        let viewport = match &self.content {
            PreviewContent::Web { viewport, .. } => *viewport,
            _ => ViewportPreset::Full,
        };
        self.content = PreviewContent::Web {
            url: url.clone(),
            viewport,
        };
        self.url_input
            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        if let Some(host) = self.webview.borrow_mut().as_mut() {
            let _ = host.webview.load_url(&url);
            if !self.obscured && !host.visible {
                let _ = host.webview.set_visible(true);
                host.visible = true;
            }
        }
        cx.notify();
    }

    /// Shows extension-provided HTML (e.g. a `createWebviewPanel` redirect
    /// page) in the native WebView2 preview via a `data:` URL.
    pub fn open_web_html(&mut self, html: String, window: &mut Window, cx: &mut Context<Self>) {
        // Only navigate directly when the document explicitly redirects to a
        // loopback HTTP server (e.g. `<meta http-equiv="refresh" ...>` or
        // `location.replace(...)` / `location.href = ...`). Arbitrary URLs in
        // markup such as SVG `xmlns` or CDN links must never hijack navigation.
        if let Some(target) = extract_loopback_redirect_url(&html) {
            self.open_web(target, window, cx);
            return;
        }
        self.sync_gpu_visibility(false);
        self.gpu_poll_task = None;
        self.snapshot_pending = false;
        self.teardown_audio();
        let mut encoded = String::with_capacity(html.len() * 2);
        for byte in html.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                encoded.push(byte as char);
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        let url = format!("data:text/html;charset=utf-8,{encoded}");
        let viewport = match &self.content {
            PreviewContent::Web { viewport, .. } => *viewport,
            _ => ViewportPreset::Full,
        };
        self.content = PreviewContent::Web {
            url: url.clone(),
            viewport,
        };
        self.url_input
            .update(cx, |s, cx| s.set_value("Extension Webview", window, cx));
        if let Some(host) = self.webview.borrow_mut().as_mut() {
            let _ = host.webview.load_url(&url);
            if !self.obscured && !host.visible {
                let _ = host.webview.set_visible(true);
                host.visible = true;
            }
        }
        cx.notify();
    }

    /// Delivers an extension `webview.postMessage` payload into the page as
    /// a DOM `message` event (best-effort; page->extension is not wired).
    pub fn post_webview_message(&self, message: &serde_json::Value) {
        if let Some(host) = self.webview.borrow().as_ref() {
            let script = format!(
                "window.dispatchEvent(new MessageEvent('message', {{ data: {} }}));",
                message
            );
            let _ = host.webview.evaluate_script(&script);
        }
    }

    pub fn open_html_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let uri = lsp::path_to_uri_string(path);
        self.open_web(uri, window, cx);
    }

    pub fn current_web_url(&self) -> String {
        match &self.content {
            PreviewContent::Web { url, .. } => url.clone(),
            _ => "http://localhost:3000".into(),
        }
    }

    pub fn reload_if_web(&self) {
        if matches!(self.content, PreviewContent::Web { .. }) {
            self.reload_web();
        }
    }

    fn reload_web(&self) {
        if let Some(host) = self.webview.borrow().as_ref() {
            let _ = host.webview.evaluate_script("window.location.reload();");
        }
    }

    fn go_back(&self) {
        if let Some(host) = self.webview.borrow().as_ref() {
            let _ = host.webview.evaluate_script("window.history.back();");
        }
    }

    fn go_forward(&self) {
        if let Some(host) = self.webview.borrow().as_ref() {
            let _ = host.webview.evaluate_script("window.history.forward();");
        }
    }

    #[cfg(any(debug_assertions, feature = "devtools"))]
    fn open_devtools(&self) {
        if let Some(host) = self.webview.borrow().as_ref() {
            host.webview.open_devtools();
        }
    }

    fn set_viewport(&mut self, preset: ViewportPreset, cx: &mut Context<Self>) {
        if let PreviewContent::Web { viewport, .. } = &mut self.content {
            *viewport = preset;
            if let Some(host) = self.webview.borrow_mut().as_mut() {
                host.last_bounds = None;
            }
            cx.notify();
        }
    }

    fn adjust_zoom(&mut self, delta: f32, reset: bool, cx: &mut Context<Self>) {
        if let PreviewContent::Image { zoom, .. } = &mut self.content {
            if reset {
                *zoom = 1.0;
            } else {
                *zoom = (*zoom + delta).clamp(0.25, 4.0);
            }
            cx.notify();
        }
    }

    fn toggle_image_bg(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Image { light_bg, .. } = &mut self.content {
            *light_bg = !*light_bg;
            cx.notify();
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.content {
            PreviewContent::Image {
                path,
                title,
                file_size,
                zoom,
                light_bg,
            } => {
                let open_path = path.clone();
                let pct = format!("{}%", (zoom * 100.).round() as i32);
                let size_label = format_bytes(*file_size);
                h_flex()
                    .row_tall()
                    .flex_none()
                    .px_2p5()
                    .gap_1p5()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_meta()
                    .child(Icon::new(IconName::Eye).xsmall().text_color(c::accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_medium()
                            .text_color(c::text())
                            .child(title.clone()),
                    )
                    .child(div().text_color(c::text_subtle()).child(size_label))
                    .child(
                        Button::new("img-zoom-out")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Zoom out")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_zoom(-0.25, false, cx);
                            })),
                    )
                    .child(
                        Button::new("img-zoom-reset")
                            .ghost()
                            .xsmall()
                            .label(pct)
                            .tooltip("Reset zoom (100%)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_zoom(0., true, cx);
                            })),
                    )
                    .child(
                        Button::new("img-zoom-in")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("Zoom in")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_zoom(0.25, false, cx);
                            })),
                    )
                    .child(
                        Button::new("img-bg-toggle")
                            .ghost()
                            .xsmall()
                            .icon(if *light_bg {
                                IconName::Moon
                            } else {
                                IconName::Sun
                            })
                            .tooltip("Toggle light/dark backdrop")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_image_bg(cx))),
                    )
                    .child(
                        Button::new("img-open-ext")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open in default viewer")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(PreviewEvent::OpenLocalFile(open_path.clone()));
                            })),
                    )
                    .child(
                        Button::new("preview-close-img")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close split preview")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Close))),
                    )
                    .into_any_element()
            }
            PreviewContent::Markdown { title, .. } => h_flex()
                .row_tall()
                .flex_none()
                .px_2p5()
                .gap_2()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::border())
                .text_meta()
                .child(
                    Icon::new(IconName::BookOpen)
                        .xsmall()
                        .text_color(c::accent()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_medium()
                        .text_color(c::text())
                        .child(format!("Preview · {title}")),
                )
                .child(
                    Button::new("md-switch-web")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Globe)
                        .label("Web")
                        .tooltip("Switch to Web Preview")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let url = this.current_web_url();
                            this.open_web(url, window, cx);
                        })),
                )
                .child(
                    Button::new("preview-close-md")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Close split preview")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Close))),
                )
                .into_any_element(),
            PreviewContent::Audio {
                path,
                title,
                file_size,
                playing,
                ..
            } => {
                let open_path = path.clone();
                let is_playing = *playing;
                h_flex()
                    .row_tall()
                    .flex_none()
                    .px_2p5()
                    .gap_1p5()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_meta()
                    .child(
                        Icon::new(if is_playing {
                            IconName::Pause
                        } else {
                            IconName::Play
                        })
                        .xsmall()
                        .text_color(c::accent()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_medium()
                            .text_color(c::text())
                            .child(title.clone()),
                    )
                    .child(
                        div()
                            .text_color(c::text_subtle())
                            .child(format_bytes(*file_size)),
                    )
                    .child(
                        Button::new("audio-open-ext")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open in default player")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(PreviewEvent::OpenLocalFile(open_path.clone()));
                            })),
                    )
                    .child(
                        Button::new("preview-close-audio")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close split preview")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_audio(cx);
                                cx.emit(PreviewEvent::Close);
                            })),
                    )
                    .into_any_element()
            }
            PreviewContent::Web { url, viewport } => {
                let ext_url = url.clone();
                let vp_btn = |id: &'static str, preset: ViewportPreset, active: bool| {
                    h_flex()
                        .id(id)
                        .px_1p5()
                        .row_compact()
                        .radius_control()
                        .text_meta()
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(c::element_selected())
                                .text_color(c::text())
                                .font_medium()
                        })
                        .when(!active, |d| {
                            d.text_color(c::text_muted())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        })
                        .child(preset.label())
                };
                v_flex()
                    .flex_none()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .row_tall()
                            .px_2()
                            .gap_1()
                            .child(
                                Button::new("web-back")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowLeft)
                                    .tooltip("Back")
                                    .on_click(cx.listener(|this, _, _, _| this.go_back())),
                            )
                            .child(
                                Button::new("web-forward")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowRight)
                                    .tooltip("Forward")
                                    .on_click(cx.listener(|this, _, _, _| this.go_forward())),
                            )
                            .child(
                                Button::new("web-reload")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("Reload page")
                                    .on_click(cx.listener(|this, _, _, _| this.reload_web())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_0p5()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::editor_dark())
                                    .child(
                                        Textarea::new(&self.url_input)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                            )
                            .when(cfg!(any(debug_assertions, feature = "devtools")), |bar| {
                                #[cfg(any(debug_assertions, feature = "devtools"))]
                                {
                                    bar.child(
                                        Button::new("web-devtools")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Inspector)
                                            .tooltip("Open WebView DevTools")
                                            .on_click(
                                                cx.listener(|this, _, _, _| this.open_devtools()),
                                            ),
                                    )
                                }
                                #[cfg(not(any(debug_assertions, feature = "devtools")))]
                                {
                                    bar
                                }
                            })
                            .child(
                                Button::new("web-open-ext")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .tooltip("Open in external browser")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(PreviewEvent::OpenExternalUrl(ext_url.clone()));
                                    })),
                            )
                            .child(
                                Button::new("preview-close-web")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip("Close split preview")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sync_webview_visibility(false);
                                        cx.emit(PreviewEvent::Close);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .row()
                            .px_2()
                            .gap_1()
                            .border_t_1()
                            .border_color(c::border())
                            .child(Icon::new(IconName::Globe).xsmall().text_color(c::accent()))
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child("Viewport:"),
                            )
                            .child(
                                vp_btn(
                                    "vp-full",
                                    ViewportPreset::Full,
                                    *viewport == ViewportPreset::Full,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_viewport(ViewportPreset::Full, cx);
                                    },
                                )),
                            )
                            .child(
                                vp_btn(
                                    "vp-tablet",
                                    ViewportPreset::Tablet,
                                    *viewport == ViewportPreset::Tablet,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_viewport(ViewportPreset::Tablet, cx);
                                    },
                                )),
                            )
                            .child(
                                vp_btn(
                                    "vp-mobile",
                                    ViewportPreset::Mobile,
                                    *viewport == ViewportPreset::Mobile,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_viewport(ViewportPreset::Mobile, cx);
                                    },
                                )),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("web-switch-gpu")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Cpu)
                                    .label("WebGPU")
                                    .tooltip("Open Native wgpu Viewport (WGSL / 3D / Compute)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_gpu_playground(cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            PreviewContent::Gpu {
                mode,
                title,
                paused,
                auto_orbit,
                show_grid,
                shading,
                wireframe_overlay,
                lighting,
                lens_mm,
                ref_overlay,
                ref_image_path,
                workgroups,
                ..
            } => {
                let status = self.gpu_status();
                let mode_pill = |id: &'static str, target: GpuMode, active: bool| {
                    h_flex()
                        .id(id)
                        .px_1p5()
                        .row_compact()
                        .radius_control()
                        .text_meta()
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(c::element_selected())
                                .text_color(c::text())
                                .font_medium()
                        })
                        .when(!active, |d| {
                            d.text_color(c::text_muted())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        })
                        .child(target.label())
                };
                let shade_pill = |id: &'static str, target: ShadingMode, active: bool| {
                    h_flex()
                        .id(id)
                        .px_1p5()
                        .row_compact()
                        .radius_control()
                        .text_meta()
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(c::element_selected())
                                .text_color(c::text())
                                .font_medium()
                        })
                        .when(!active, |d| {
                            d.text_color(c::text_muted())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        })
                        .child(target.label())
                };
                let adapter_badge = if !status.backend.is_empty() {
                    let short_gpu: String = status.adapter_name.chars().take(24).collect();
                    format!("{} · {}", status.backend, short_gpu)
                } else {
                    "wgpu".to_owned()
                };
                let perf_label = if status.fps > 1.0 {
                    format!("{:.0} FPS · {:.1} ms", status.fps, status.frame_ms)
                } else if status.frame_ms > 0.0 {
                    format!("{:.1} ms", status.frame_ms)
                } else {
                    "Idle".to_owned()
                };

                v_flex()
                    .flex_none()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .row_tall()
                            .px_2p5()
                            .gap_1p5()
                            .text_meta()
                            .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child(format!("WebGPU · {title}")),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .radius_control()
                                    .bg(c::element())
                                    .text_color(c::accent())
                                    .child(adapter_badge),
                            )
                            .child(
                                div()
                                    .text_color(c::text_subtle())
                                    .font_family(MONO)
                                    .child(perf_label),
                            )
                            .child(
                                Button::new("gpu-snapshot")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Eye)
                                    .label("Snapshot")
                                    .tooltip("Capture PNG snapshot & attach to Velum Agent")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_gpu_snapshot(false, cx);
                                    })),
                            )
                            .when(*mode == GpuMode::Model, |row| {
                                row.child(
                                    Button::new("gpu-critic-review")
                                        .primary()
                                        .xsmall()
                                        .icon(IconName::Bot)
                                        .label("Critic Review")
                                        .tooltip(
                                            "Capture 3D viewport PNG and open Velum Agent / Forge Visual Critic",
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.request_gpu_snapshot(true, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("gpu-switch-web")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Globe)
                                    .label("Web")
                                    .tooltip("Switch to Web Preview")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let url = this.current_web_url();
                                        this.open_web(url, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("preview-close-gpu")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip("Close split preview")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sync_gpu_visibility(false);
                                        this.gpu_poll_task = None;
                                        this.snapshot_pending = false;
                                        cx.emit(PreviewEvent::Close);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .row()
                            .px_2()
                            .gap_1()
                            .border_t_1()
                            .border_color(c::border())
                            .child(
                                mode_pill(
                                    "gpu-mode-shader",
                                    GpuMode::Shader,
                                    *mode == GpuMode::Shader,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_gpu_mode(GpuMode::Shader, cx);
                                    },
                                )),
                            )
                            .child(
                                mode_pill(
                                    "gpu-mode-model",
                                    GpuMode::Model,
                                    *mode == GpuMode::Model,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_gpu_mode(GpuMode::Model, cx);
                                    },
                                )),
                            )
                            .child(
                                mode_pill(
                                    "gpu-mode-compute",
                                    GpuMode::Compute,
                                    *mode == GpuMode::Compute,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_gpu_mode(GpuMode::Compute, cx);
                                    },
                                )),
                            )
                            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(c::border()))
                            .when(*mode == GpuMode::Shader, |row| {
                                row.child(
                                    Button::new("gpu-play-pause")
                                        .ghost()
                                        .xsmall()
                                        .label(if *paused { "Play" } else { "Pause" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_gpu_paused(cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-reset-time")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::RefreshCw)
                                        .label("Reset")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reset_gpu_time(cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-shader-scratch")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FileText)
                                        .label("Scratchpad")
                                        .tooltip(
                                            "Open editable WGSL shader scratchpad side-by-side",
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_wgsl_scratchpad(false, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Live WGSL · drag to feed u.mouse"),
                                )
                            })
                            .when(*mode == GpuMode::Model, |row| {
                                let stats_text = status
                                    .model_stats
                                    .as_ref()
                                    .map(|s| s.summary_line())
                                    .unwrap_or_else(|| {
                                        "Drag orbit · Right-drag pan · Wheel zoom".into()
                                    });
                                let shading_val = *shading;
                                let wire_on = *wireframe_overlay;
                                row.children(ShadingMode::ALL.into_iter().map(|target| {
                                    shade_pill(
                                        match target {
                                            ShadingMode::Lit => "gpu-shade-lit",
                                            ShadingMode::Clay => "gpu-shade-clay",
                                            ShadingMode::Wireframe => "gpu-shade-wire",
                                            ShadingMode::UvChecker => "gpu-shade-uv",
                                            ShadingMode::Normals => "gpu-shade-norm",
                                            ShadingMode::CameraNormals => "gpu-shade-cam-norm",
                                        },
                                        target,
                                        shading_val == target,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_gpu_shading(target, cx);
                                        },
                                    ))
                                }))
                                .child(
                                    Button::new("gpu-wire-overlay-toggle")
                                        .ghost()
                                        .xsmall()
                                        .label(if wire_on { "+Wire: On" } else { "+Wire" })
                                        .tooltip("Overlay topology wireframe on top of shaded mesh")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_gpu_wireframe_overlay(cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-grid-toggle")
                                        .ghost()
                                        .xsmall()
                                        .label(if *show_grid { "Grid: On" } else { "Grid" })
                                        .tooltip("Toggle reference ground grid")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_gpu_grid(cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-orbit-toggle")
                                        .ghost()
                                        .xsmall()
                                        .label(if *auto_orbit { "Spin: On" } else { "Spin" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_gpu_orbit(cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-cam-reset")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::RefreshCw)
                                        .tooltip("Reset camera framing")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reset_gpu_camera(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(stats_text),
                                )
                            })
                            .when(*mode == GpuMode::Compute, |row| {
                                let wg_now = *workgroups;
                                let dispatch_meta = status
                                    .compute_readback
                                    .as_ref()
                                    .map(|rb| {
                                        format!(
                                            "#{} · {} wg · {:.2} ms",
                                            rb.dispatch_count, rb.workgroups, rb.elapsed_ms
                                        )
                                    })
                                    .unwrap_or_else(|| "Ready".into());
                                row.child(
                                    Button::new("gpu-compute-run")
                                        .primary()
                                        .xsmall()
                                        .label("Run Dispatch")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.run_gpu_compute(None, cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-wg-4")
                                        .ghost()
                                        .xsmall()
                                        .label(format!("wg:{wg_now}"))
                                        .tooltip("Cycle workgroups (1 / 4 / 16)")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let next = match wg_now {
                                                1 => 4,
                                                4 => 16,
                                                _ => 1,
                                            };
                                            this.run_gpu_compute(Some(next), cx);
                                        })),
                                )
                                .child(
                                    Button::new("gpu-compute-scratch")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FileText)
                                        .label("Scratchpad")
                                        .tooltip(
                                            "Open editable @compute WGSL scratchpad side-by-side",
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_wgsl_scratchpad(true, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .font_family(MONO)
                                        .child(dispatch_meta),
                                )
                            }),
                    )
                    .when(*mode == GpuMode::Model, |hdr| {
                        let lighting_val = *lighting;
                        let lens_val = *lens_mm;
                        let ref_cfg = *ref_overlay;
                        let has_ref = ref_image_path.is_some();
                        let ref_name = ref_image_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("Reference")
                            .to_owned();
                        hdr.child(
                            h_flex()
                                .row()
                                .px_2()
                                .gap_1()
                                .border_t_1()
                                .border_color(c::border())
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Cam:"),
                                )
                                .children(CameraPreset::ALL.into_iter().map(|preset| {
                                    Button::new(("gpu-cam-preset", preset as usize))
                                        .ghost()
                                        .xsmall()
                                        .label(preset.label())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_gpu_camera_preset(preset, cx);
                                        }))
                                }))
                                .child(div().w(px(1.)).h(px(14.)).mx_1().bg(c::border()))
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Lens:"),
                                )
                                .children([35.0f32, 50.0, 85.0].into_iter().map(|mm| {
                                    let active = (lens_val - mm).abs() < 1.0;
                                    h_flex()
                                        .id(("gpu-lens-mm", mm as usize))
                                        .px_1p5()
                                        .row_compact()
                                        .radius_control()
                                        .text_meta()
                                        .cursor_pointer()
                                        .when(active, |d| {
                                            d.bg(c::element_selected())
                                                .text_color(c::text())
                                                .font_medium()
                                        })
                                        .when(!active, |d| {
                                            d.text_color(c::text_muted()).hover(|s| {
                                                s.bg(c::element_hover()).text_color(c::text())
                                            })
                                        })
                                        .child(format!("{:.0}mm", mm))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_gpu_lens_mm(mm, cx);
                                        }))
                                }))
                                .child(div().w(px(1.)).h(px(14.)).mx_1().bg(c::border()))
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Light:"),
                                )
                                .children(LightingPreset::ALL.into_iter().map(|preset| {
                                    let active = lighting_val == preset;
                                    h_flex()
                                        .id(("gpu-light-preset", preset as usize))
                                        .px_1p5()
                                        .row_compact()
                                        .radius_control()
                                        .text_meta()
                                        .cursor_pointer()
                                        .when(active, |d| {
                                            d.bg(c::element_selected())
                                                .text_color(c::text())
                                                .font_medium()
                                        })
                                        .when(!active, |d| {
                                            d.text_color(c::text_muted()).hover(|s| {
                                                s.bg(c::element_hover()).text_color(c::text())
                                            })
                                        })
                                        .child(preset.label())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_gpu_lighting(preset, cx);
                                        }))
                                }))
                                .child(div().w(px(1.)).h(px(14.)).mx_1().bg(c::border()))
                                .when(has_ref, |row| {
                                    let pct = (ref_cfg.opacity * 100.0).round() as u32;
                                    row.child(
                                        Button::new("gpu-ref-toggle")
                                            .ghost()
                                            .xsmall()
                                            .label(if ref_cfg.enabled {
                                                "Ref: On"
                                            } else {
                                                "Ref: Off"
                                            })
                                            .tooltip(format!(
                                                "Toggle reference overlay ({ref_name})"
                                            ))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_gpu_ref_overlay(cx);
                                            })),
                                    )
                                    .when(ref_cfg.enabled, |r| {
                                        r.child(
                                            Button::new("gpu-ref-blend")
                                                .ghost()
                                                .xsmall()
                                                .label(ref_cfg.blend_mode.label())
                                                .tooltip("Cycle Ghost / Split / Diff reference blend")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cycle_gpu_ref_blend(cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("gpu-ref-opacity")
                                                .ghost()
                                                .xsmall()
                                                .label(format!("{pct}%"))
                                                .tooltip("Cycle reference opacity (25% / 45% / 70%)")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cycle_gpu_ref_opacity(cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("gpu-ref-change")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::FolderOpen)
                                            .tooltip("Choose a different reference image")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pick_gpu_ref_image(cx);
                                            })),
                                    )
                                })
                                .when(!has_ref, |row| {
                                    row.child(
                                        Button::new("gpu-ref-load")
                                            .ghost()
                                            .xsmall()
                                            .label("Ref Overlay…")
                                            .tooltip("Load a reference photo for Ghost / Split / Diff verification")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pick_gpu_ref_image(cx);
                                            })),
                                    )
                                }),
                        )
                    })
                    .into_any_element()
            }
        }
    }
}

impl Render for PreviewPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match &self.content {
            PreviewContent::Image {
                path,
                zoom,
                light_bg,
                ..
            } => {
                let bg = if *light_bg {
                    rgb(0xe8ecf2).into()
                } else {
                    c::editor_dark()
                };
                let max_px = (720. * *zoom).clamp(120., 2400.);
                let zoomed_in = *zoom > 1.05;
                div()
                    .id("preview-image-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_scroll()
                    .bg(bg)
                    .flex()
                    .when(!zoomed_in, |d| d.items_center().justify_center())
                    .p_6()
                    .child(
                        img(path.clone())
                            .max_w(px(max_px))
                            .max_h(px(max_px))
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element()
            }
            PreviewContent::Markdown { source, .. } => {
                let md_style = markdown_style(cx);
                v_flex()
                    .id("preview-markdown-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .bg(c::bg())
                    .p_6()
                    .child(
                        div().w_full().max_w(px(740.)).text_body().child(
                            TextView::markdown("split-md-preview", source.clone())
                                .style(md_style)
                                .selectable(true),
                        ),
                    )
                    .into_any_element()
            }
            PreviewContent::Audio {
                title,
                duration,
                position,
                playing,
                error,
                ..
            } => {
                let is_playing = *playing;
                let pos_label = format_audio_timestamp(*position);
                let dur_label = duration
                    .map(format_audio_timestamp)
                    .unwrap_or_else(|| "--:--".into());
                let frac = match duration {
                    Some(d) if d.as_secs_f64() > 0. => {
                        (position.as_secs_f64() / d.as_secs_f64()).clamp(0., 1.) as f32
                    }
                    _ => 0.,
                };
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .bg(c::bg())
                    .p_6()
                    .gap_4()
                    .child(
                        Icon::new(if is_playing {
                            IconName::Pause
                        } else {
                            IconName::Play
                        })
                        .large()
                        .text_color(c::accent()),
                    )
                    .child(
                        div()
                            .max_w(px(520.))
                            .truncate()
                            .font_medium()
                            .text_color(c::text())
                            .child(title.clone()),
                    )
                    .when_some(error.clone(), |col, msg| {
                        col.child(
                            div()
                                .max_w(px(520.))
                                .text_meta()
                                .text_color(c::red())
                                .child(msg),
                        )
                    })
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(520.))
                            .gap_1p5()
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(c::element())
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .h_full()
                                            .w(relative(frac))
                                            .rounded_full()
                                            .bg(c::accent()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(pos_label)
                                    .child(div().flex_1())
                                    .child(dur_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                Button::new("audio-restart")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RotateCw)
                                    .tooltip("Restart")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restart_audio(cx);
                                    })),
                            )
                            .child(
                                Button::new("audio-back10")
                                    .ghost()
                                    .small()
                                    .label("-10s")
                                    .tooltip("Back 10 seconds")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.seek_audio(-10, cx);
                                    })),
                            )
                            .child(
                                Button::new("audio-play-pause")
                                    .primary()
                                    .small()
                                    .icon(if is_playing {
                                        IconName::Pause
                                    } else {
                                        IconName::Play
                                    })
                                    .label(if is_playing { "Pause" } else { "Play" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_audio(cx);
                                    })),
                            )
                            .child(
                                Button::new("audio-fwd10")
                                    .ghost()
                                    .small()
                                    .label("+10s")
                                    .tooltip("Forward 10 seconds")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.seek_audio(10, cx);
                                    })),
                            )
                            .child(
                                Button::new("audio-stop")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Square)
                                    .tooltip("Stop")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stop_audio(cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            PreviewContent::Web { url, viewport } => {
                let webview_slot = self.webview.clone();
                let error_slot = self.webview_error.clone();
                let url = url.clone();
                let max_width = viewport.max_width();
                let obscured = self.obscured;
                let err_msg = error_slot.borrow().clone();

                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c::editor_dark())
                    .when_some(err_msg, |d, msg| {
                        d.child(
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .p_6()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .large()
                                        .text_color(c::yellow()),
                                )
                                .child(div().text_meta().text_color(c::text_muted()).child(msg)),
                        )
                    })
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                sync_child_webview(
                                    &webview_slot,
                                    &error_slot,
                                    &url,
                                    bounds,
                                    max_width,
                                    obscured,
                                    window,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }
            PreviewContent::Gpu {
                mode,
                shader_source,
                compute_source,
                loaded_model,
                model_error,
                shading,
                wireframe_overlay,
                lighting,
                lens_mm,
                show_grid,
                ref_overlay,
                ref_image,
                ..
            } => {
                let gpu_slot = self.gpu.clone();
                let err_slot = self.gpu_error.clone();
                let mode_val = *mode;
                let init_shader = shader_source.clone();
                let init_compute = compute_source.clone();
                let init_model = loaded_model.as_deref().cloned();
                let init_shading = *shading;
                let init_wire_overlay = *wireframe_overlay;
                let init_lighting = *lighting;
                let init_lens_mm = *lens_mm;
                let init_show_grid = *show_grid;
                let init_ref_overlay = *ref_overlay;
                let init_ref_image = ref_image.clone();
                let obscured = self.obscured;

                let status = self.gpu_status();
                let init_err = err_slot.borrow().clone().or(status.init_error.clone());
                let active_err = model_error.clone().or(status.compile_error.clone());
                let readback_lines = if *mode == GpuMode::Compute {
                    status
                        .compute_readback
                        .as_ref()
                        .map(|rb| rb.preview_lines())
                } else {
                    None
                };

                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c::editor_dark())
                    .when_some(active_err, |col, err| {
                        col.child(
                            div()
                                .id("gpu-compile-error")
                                .flex_none()
                                .max_h(px(120.))
                                .overflow_y_scroll()
                                .px_3()
                                .py_2()
                                .bg(c::surface())
                                .border_b_1()
                                .border_color(c::red())
                                .font_family(MONO)
                                .text_meta()
                                .text_color(c::red())
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(c::editor_dark())
                            .when_some(init_err, |d, msg| {
                                d.child(
                                    v_flex()
                                        .size_full()
                                        .items_center()
                                        .justify_center()
                                        .p_6()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .large()
                                                .text_color(c::yellow()),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(msg),
                                        ),
                                )
                            })
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, _| {
                                        sync_child_gpu_viewport(
                                            &gpu_slot,
                                            &err_slot,
                                            mode_val,
                                            &init_shader,
                                            &init_compute,
                                            &init_model,
                                            init_shading,
                                            init_wire_overlay,
                                            init_lighting,
                                            init_lens_mm,
                                            init_show_grid,
                                            init_ref_overlay,
                                            &init_ref_image,
                                            bounds,
                                            obscured,
                                            window,
                                        );
                                    },
                                )
                                .size_full(),
                            ),
                    )
                    .when_some(readback_lines, |col, lines| {
                        col.child(
                            v_flex()
                                .id("gpu-compute-readback")
                                .flex_none()
                                .h(px(128.))
                                .overflow_y_scroll()
                                .px_3()
                                .py_2()
                                .gap_0p5()
                                .bg(c::surface())
                                .border_t_1()
                                .border_color(c::border())
                                .child(
                                    div()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::accent())
                                        .child("STORAGE BUFFER OUTPUT (first 24 × f32 / hex)"),
                                )
                                .children(lines.into_iter().map(|line| {
                                    div()
                                        .font_family(MONO)
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(line)
                                })),
                        )
                    })
                    .into_any_element()
            }
        };

        let header = self.render_header(cx);
        v_flex()
            .size_full()
            .bg(c::editor_dark())
            .child(header)
            .child(body)
    }
}

fn sync_child_webview(
    slot: &Rc<RefCell<Option<WebViewHost>>>,
    err_slot: &Rc<RefCell<Option<String>>>,
    url: &str,
    bounds: Bounds<Pixels>,
    max_width: Option<f32>,
    obscured: bool,
    window: &mut Window,
) {
    let mut x = f32::from(bounds.origin.x);
    let y = f32::from(bounds.origin.y);
    let mut w = f32::from(bounds.size.width).max(0.);
    let h = f32::from(bounds.size.height).max(0.);

    if let Some(limit) = max_width {
        if w > limit {
            x += (w - limit) * 0.5;
            w = limit;
        }
    }

    let rect_key = (
        x.round() as i32,
        y.round() as i32,
        w.round() as i32,
        h.round() as i32,
    );
    let wry_rect = WryRect {
        position: dpi::LogicalPosition::new(x as f64, y as f64).into(),
        size: dpi::LogicalSize::new(w.max(1.) as f64, h.max(1.) as f64).into(),
    };

    let should_show = !obscured && w >= 16. && h >= 16.;

    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        if !should_show || err_slot.borrow().is_some() {
            return;
        }
        let data_dir = webview_data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut context = WebContext::new(Some(data_dir));
        let built = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url)
            .with_bounds(wry_rect)
            .with_devtools(cfg!(any(debug_assertions, feature = "devtools")))
            .with_visible(true)
            .build_as_child(window);
        match built {
            Ok(webview) => {
                *guard = Some(WebViewHost {
                    _context: context,
                    webview,
                    last_bounds: Some(rect_key),
                    visible: true,
                });
            }
            Err(err) => {
                *err_slot.borrow_mut() = Some(format!(
                    "Embedded WebView2 preview could not start ({err}). You can still open the URL externally."
                ));
            }
        }
        return;
    }

    if let Some(host) = guard.as_mut() {
        if host.last_bounds != Some(rect_key) && w >= 16. && h >= 16. {
            let _ = host.webview.set_bounds(wry_rect);
            host.last_bounds = Some(rect_key);
        }
        if host.visible != should_show {
            let _ = host.webview.set_visible(should_show);
            host.visible = should_show;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_child_gpu_viewport(
    slot: &Rc<RefCell<Option<GpuViewportHost>>>,
    err_slot: &Rc<RefCell<Option<String>>>,
    mode: GpuMode,
    shader_source: &str,
    compute_source: &str,
    model: &Option<LoadedModel>,
    shading: ShadingMode,
    wireframe_overlay: bool,
    lighting: LightingPreset,
    lens_mm: f32,
    show_grid: bool,
    ref_overlay: RefOverlayConfig,
    ref_image: &Option<LoadedTexture>,
    bounds: Bounds<Pixels>,
    obscured: bool,
    window: &Window,
) {
    let w = f32::from(bounds.size.width).max(0.);
    let h = f32::from(bounds.size.height).max(0.);
    let should_show = !obscured && w >= 16. && h >= 16.;

    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        if !should_show || err_slot.borrow().is_some() {
            return;
        }
        match GpuViewportHost::spawn(
            window,
            bounds,
            mode,
            Some(shader_source.to_owned()),
            Some(compute_source.to_owned()),
            model.clone(),
        ) {
            Ok(host) => {
                host.set_shading(shading);
                host.set_wireframe_overlay(wireframe_overlay);
                host.set_lighting(lighting);
                host.set_lens_mm(lens_mm);
                host.set_show_grid(show_grid);
                host.set_ref_overlay(ref_overlay);
                if let Some(tex) = ref_image.clone() {
                    host.set_ref_image(Some(tex));
                }
                *guard = Some(host);
            }
            Err(err) => {
                *err_slot.borrow_mut() = Some(format!(
                    "Native WebGPU (wgpu) viewport could not start: {err}"
                ));
            }
        }
        return;
    }

    if let Some(host) = guard.as_mut() {
        host.sync_bounds(bounds, should_show, window);
    }
}

fn is_loopback_http_url(candidate: &str) -> bool {
    if !candidate
        .as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"http://"))
    {
        return false;
    }
    let rest = &candidate[7..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port_opt) = if let Some(after_bracket) = authority.strip_prefix("[::1]") {
        if after_bracket.is_empty() {
            ("[::1]", None)
        } else if let Some(port) = after_bracket.strip_prefix(':') {
            ("[::1]", Some(port))
        } else {
            return false;
        }
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    let host_ok = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]";
    if !host_ok {
        return false;
    }
    if let Some(port) = port_opt {
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().is_err()
        {
            return false;
        }
    }
    true
}

/// Extracts an explicit loopback redirect target from extension HTML, matching
/// `<meta http-equiv="refresh" content="...; url=http://127.0.0.1:...">` or
/// JavaScript `location.replace(...)` / `location.assign(...)` / `location.href = ...`.
/// Arbitrary URLs inside markup (such as SVG `xmlns` or CDN links) return `None`.
fn extract_loopback_redirect_url(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();

    // 1. `<meta http-equiv="refresh" content="0; url=http://127.0.0.1:...">`
    let mut scan = 0usize;
    while let Some(rel) = lower[scan..].find("<meta") {
        let tag_start = scan + rel;
        let after_meta = tag_start + 5;
        let next_ch = lower.as_bytes().get(after_meta).copied();
        if !matches!(next_ch, Some(b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            scan = after_meta;
            continue;
        }
        let Some(rel_end) = lower[after_meta..].find('>') else {
            break;
        };
        let tag_end = after_meta + rel_end;
        let tag_lower = &lower[tag_start..tag_end];
        let tag_orig = &html[tag_start..tag_end];

        let is_refresh = tag_lower.find("http-equiv").is_some_and(|eq_pos| {
            let after_key = tag_lower[eq_pos + "http-equiv".len()..].trim_start();
            let Some(after_eq) = after_key.strip_prefix('=') else {
                return false;
            };
            let val = after_eq
                .trim_start()
                .trim_start_matches(['"', '\''])
                .trim_start();
            val.starts_with("refresh")
                && !val
                    .as_bytes()
                    .get("refresh".len())
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        });

        if is_refresh {
            if let Some(url_pos) = tag_lower.find("url=") {
                let raw_val = tag_orig[url_pos + 4..].trim_start();
                let (quote, inner) = if let Some(rest) = raw_val.strip_prefix('\'') {
                    (Some('\''), rest)
                } else if let Some(rest) = raw_val.strip_prefix('"') {
                    (Some('"'), rest)
                } else {
                    (None, raw_val)
                };
                let end = inner
                    .find(|c: char| match quote {
                        Some(q) => c == q || c.is_whitespace(),
                        None => c == '"' || c == '\'' || c.is_whitespace(),
                    })
                    .unwrap_or(inner.len());
                let candidate = inner[..end].trim();
                if is_loopback_http_url(candidate) {
                    return Some(candidate.to_owned());
                }
            }
        }
        scan = tag_end + 1;
    }

    // 2. JavaScript `location.replace(...)`, `location.assign(...)`, `location.href = ...`
    let mut js_scan = 0usize;
    while let Some(rel) = lower[js_scan..].find("location.") {
        let loc_pos = js_scan + rel;
        js_scan = loc_pos + "location.".len();
        if loc_pos > 0 {
            let prev = lower.as_bytes()[loc_pos - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                continue;
            }
        }
        let after_lower = &lower[js_scan..];
        let after_orig = &html[js_scan..];
        let quoted = if let Some(rest) = after_lower
            .strip_prefix("replace")
            .or_else(|| after_lower.strip_prefix("assign"))
        {
            let consumed = after_lower.len() - rest.len();
            let orig_rest = after_orig[consumed..].trim_start();
            orig_rest.strip_prefix('(').map(str::trim_start)
        } else if let Some(rest) = after_lower.strip_prefix("href") {
            let consumed = after_lower.len() - rest.len();
            let orig_rest = after_orig[consumed..].trim_start();
            orig_rest.strip_prefix('=').map(str::trim_start)
        } else {
            None
        };
        if let Some(arg) = quoted {
            let (quote, inner) = if let Some(rest) = arg.strip_prefix('"') {
                ('"', rest)
            } else if let Some(rest) = arg.strip_prefix('\'') {
                ('\'', rest)
            } else {
                continue;
            };
            if let Some(end) = inner.find(quote) {
                let candidate = inner[..end].trim();
                if is_loopback_http_url(candidate) {
                    return Some(candidate.to_owned());
                }
            }
        }
    }

    None
}

fn webview_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Velum Code GPUI")
        .join("webview2-preview")
}

fn paths_match(a: &Path, b: &Path) -> bool {
    crate::normalize_path_key(a) == crate::normalize_path_key(b)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024. * 1024.))
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports: `use super::*` would pull in the `gpui::*` glob and
    // let `gpui::test` shadow the built-in `#[test]` attribute.
    use std::path::Path;
    use std::time::Duration;

    use super::{
        extract_loopback_redirect_url, format_audio_timestamp, is_audio_path, probe_audio_duration,
    };

    #[test]
    fn audio_paths_are_previewable_audio() {
        for name in [
            "clip.wav",
            "CLIP.WAV",
            "song.mp3",
            "take.flac",
            "note.ogg",
            "voice.m4a",
            "memo.aac",
            "call.opus",
        ] {
            assert!(is_audio_path(Path::new(name)), "{name} should be audio");
        }
        for name in ["img.png", "doc.md", "main.rs", "archive.zip", "noext"] {
            assert!(
                !is_audio_path(Path::new(name)),
                "{name} should not be audio"
            );
        }
    }

    #[test]
    fn probe_reads_wav_duration() {
        // Minimal 16-bit mono WAV: 1 second of silence at 8 kHz.
        let sr: u32 = 8000;
        let samples = sr as usize;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + samples as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sr.to_le_bytes());
        bytes.extend_from_slice(&(sr * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples as u32 * 2).to_le_bytes());
        bytes.resize(bytes.len() + samples * 2, 0);
        let path = std::env::temp_dir().join("velum-preview-probe-test.wav");
        std::fs::write(&path, bytes).expect("write probe wav");
        let dur = probe_audio_duration(&path);
        let _ = std::fs::remove_file(&path);
        let dur = dur.expect("wav duration should probe");
        assert!(
            (dur.as_secs_f64() - 1.0).abs() < 0.05,
            "expected ~1.0s, got {dur:?}"
        );
    }

    #[test]
    fn audio_timestamps_format_as_clock() {
        assert_eq!(format_audio_timestamp(Duration::from_secs(0)), "0:00");
        assert_eq!(format_audio_timestamp(Duration::from_secs(9)), "0:09");
        assert_eq!(format_audio_timestamp(Duration::from_secs(65)), "1:05");
        assert_eq!(format_audio_timestamp(Duration::from_secs(600)), "10:00");
        assert_eq!(format_audio_timestamp(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn web_html_does_not_redirect_on_svg_xmlns_or_external_links() {
        let svg_doc =
            r#"<!doctype html><html><body><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg></body></html>"#;
        assert_eq!(extract_loopback_redirect_url(svg_doc), None);

        let cdn_doc =
            r#"<html><head><link rel="stylesheet" href="https://cdn.example.com/app.css"></head><body><a href="http://127.0.0.1:8080/docs">Local</a></body></html>"#;
        assert_eq!(extract_loopback_redirect_url(cdn_doc), None);

        let external_meta =
            r#"<meta http-equiv="refresh" content="0; url=https://evil.example.com/phish">"#;
        assert_eq!(extract_loopback_redirect_url(external_meta), None);

        let spoofed_loopback =
            r#"<script>window.location.replace("http://localhost.evil.com:3000/");</script>"#;
        assert_eq!(extract_loopback_redirect_url(spoofed_loopback), None);

        let userinfo_loopback =
            r#"<script>location.href = "http://127.0.0.1@evil.com/x";</script>"#;
        assert_eq!(extract_loopback_redirect_url(userinfo_loopback), None);
    }

    #[test]
    fn web_html_extracts_explicit_loopback_redirects() {
        let meta_refresh =
            r#"<!doctype html><html><head><meta http-equiv="refresh" content="0; url=http://127.0.0.1:4173/dashboard"></head></html>"#;
        assert_eq!(
            extract_loopback_redirect_url(meta_refresh).as_deref(),
            Some("http://127.0.0.1:4173/dashboard")
        );

        let js_replace =
            r#"<script>window.location.replace("http://localhost:3000/app?tab=1");</script>"#;
        assert_eq!(
            extract_loopback_redirect_url(js_replace).as_deref(),
            Some("http://localhost:3000/app?tab=1")
        );

        let js_href = r#"<script>location.href = 'http://127.0.0.1:5173/';</script>"#;
        assert_eq!(
            extract_loopback_redirect_url(js_href).as_deref(),
            Some("http://127.0.0.1:5173/")
        );
    }
}
