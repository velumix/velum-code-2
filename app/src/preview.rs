//! Antigravity-style Split Preview Pane supporting:
//! - Native Image & SVG viewing (`.png`, `.jpg`, `.webp`, `.gif`, `.bmp`, `.ico`, `.svg`)
//!   with zoom and dark/light backdrop toggle
//! - Live side-by-side Markdown preview (with 36-language Tree-sitter code blocks)
//! - Embedded live Web Page / localhost preview via native child WebView2 (`wry`)
//!   with URL bar, responsive viewport presets (Full / Tablet / Mobile), and DevTools.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    text::TextView,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use wry::{dpi, Rect as WryRect, WebContext, WebView, WebViewBuilder};

use crate::lsp;
use crate::markdown_style;
use crate::palette as c;
use crate::ui::UiStyled as _;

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
    Web {
        url: String,
        viewport: ViewportPreset,
    },
}

pub enum PreviewEvent {
    Close,
    OpenExternal(String),
}

impl EventEmitter<PreviewEvent> for PreviewPane {}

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
            obscured: true,
            _sub: sub,
        }
    }

    pub fn set_obscured(&mut self, obscured: bool, _cx: &mut Context<Self>) {
        if self.obscured == obscured {
            return;
        }
        self.obscured = obscured;
        let show_web = !obscured && matches!(self.content, PreviewContent::Web { .. });
        self.sync_webview_visibility(show_web);
    }

    fn sync_webview_visibility(&self, visible: bool) {
        if let Some(host) = self.webview.borrow_mut().as_mut() {
            if host.visible != visible {
                let _ = host.webview.set_visible(visible);
                host.visible = visible;
            }
        }
    }

    pub fn open_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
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

    pub fn open_markdown(&mut self, path: PathBuf, source: String, cx: &mut Context<Self>) {
        self.sync_webview_visibility(false);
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

    pub fn open_web(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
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
                let open_path = path.display().to_string();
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
                                cx.emit(PreviewEvent::OpenExternal(open_path.clone()));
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
                            .child(
                                Button::new("web-devtools")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Inspector)
                                    .tooltip("Open WebView DevTools")
                                    .on_click(cx.listener(|this, _, _, _| this.open_devtools())),
                            )
                            .child(
                                Button::new("web-open-ext")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .tooltip("Open in external browser")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(PreviewEvent::OpenExternal(ext_url.clone()));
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
                            ),
                    )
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
        };

        v_flex()
            .size_full()
            .bg(c::editor_dark())
            .child(self.render_header(cx))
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
            .with_devtools(true)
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

fn webview_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Velum Code GPUI")
        .join("webview2-preview")
}

fn paths_match(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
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
    use std::path::Path;

    use super::{is_html_path, is_image_path, is_markdown_path, normalize_url};

    #[test]
    fn classifies_previewable_assets() {
        assert!(is_image_path(Path::new("assets/velum.png")));
        assert!(is_image_path(Path::new("logo.SVG")));
        assert!(is_image_path(Path::new("photo.webp")));
        assert!(!is_image_path(Path::new("main.rs")));

        assert!(is_markdown_path(Path::new("README.md")));
        assert!(is_markdown_path(Path::new("docs/guide.mdx")));
        assert!(is_html_path(Path::new("index.html")));
    }

    #[test]
    fn normalizes_localhost_and_web_urls() {
        assert_eq!(normalize_url("localhost:5173"), "http://localhost:5173");
        assert_eq!(
            normalize_url("127.0.0.1:8080/api"),
            "http://127.0.0.1:8080/api"
        );
        assert_eq!(normalize_url("https://zed.dev"), "https://zed.dev");
        assert_eq!(normalize_url("zed.dev"), "https://zed.dev");
        assert_eq!(normalize_url(""), "http://localhost:3000");
    }
}
