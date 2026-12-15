//! Multi-tab syntax-highlighted code editor built on `gpui-component`'s
//! `Editor` and `EditorState`, styled to match Zed One Dark.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    highlighter::{Diagnostic, DiagnosticSeverity},
    input::{
        Editor, EditorState, GutterDecoration, GutterDecorationCollection, GutterStyle, InputEvent,
        Position, RopeExt as _, Textarea, TextareaState,
    },
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::diff_view::{GitHunk, HunkKind};

use crate::languages::{self, LanguageSpec, ALL_LANGUAGES};
use crate::lsp::{self, LspEditorProvider, LspManager};
use crate::palette as c;
use crate::ui::UiStyled as _;
use crate::MONO;

/// Guardrail against opening multi-megabyte generated dumps or binary blobs.
const MAX_EDITOR_BYTES: u64 = 5 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }

    fn detect(raw: &str) -> Self {
        if raw.contains("\r\n") {
            Self::Crlf
        } else {
            Self::Lf
        }
    }

    fn apply(self, lf_text: &str) -> String {
        match self {
            Self::Lf => lf_text.to_owned(),
            Self::Crlf => lf_text.replace('\n', "\r\n"),
        }
    }
}

/// One live LSP diagnostic item for the Problems drawer.
#[derive(Clone)]
pub struct ProblemItem {
    pub path: PathBuf,
    pub rel: String,
    pub line: u32,
    pub column: u32,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

/// Target file and optional highlighted selection captured when opening the
/// `Ctrl+K` Inline AI Edit floating prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineEditTarget {
    pub path: PathBuf,
    pub display_ref: String,
    pub language_id: &'static str,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub selected_code: Option<String>,
}

/// Formats a focused, scoped inline-edit prompt for the Velum Agent.
pub fn build_inline_edit_prompt(target: &InlineEditTarget, instruction: &str) -> String {
    let instruction = instruction.trim();
    let ref_path = match (target.start_line, target.end_line) {
        (Some(start), Some(end)) => format_selection_ref(&target.path, start, end),
        _ => target.path.display().to_string(),
    };
    let mut out = format!(
        "@{ref_path}\n\nInline AI Edit request for `{}`",
        target.display_ref
    );
    if let (Some(start), Some(end)) = (target.start_line, target.end_line) {
        if start == end {
            out.push_str(&format!(" (line {start})"));
        } else {
            out.push_str(&format!(" (lines {start}-{end})"));
        }
    }
    out.push_str(":\n");
    out.push_str(instruction);
    if let Some(code) = &target.selected_code {
        if !code.trim().is_empty() {
            out.push_str(&format!(
                "\n\nSelected code:\n```{}\n{}\n```",
                target.language_id, code
            ));
        }
    }
    out.push_str("\n\nApply the edit directly to the file and keep unrelated lines untouched.");
    out
}

/// Computes exact zero-context `GitHunk`s between `before` and `after` in pure Rust
/// (works even outside Git repositories for `Ctrl+K` inline hunk Accept/Reject).
pub fn compute_inline_hunks(before: &str, after: &str) -> Vec<GitHunk> {
    let a: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let b: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };
    if a == b {
        return Vec::new();
    }
    // Trim common prefix and suffix to keep DP compact on large files.
    let mut prefix = 0usize;
    let min_len = a.len().min(b.len());
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix) && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let n = a_mid.len();
    let m = b_mid.len();

    // Fall back to a single changed hunk for very large middle regions to stay fast.
    if n.saturating_mul(m) > 250_000 {
        let kind = match (n, m) {
            (0, x) if x > 0 => HunkKind::Added,
            (x, 0) if x > 0 => HunkKind::Deleted,
            _ => HunkKind::Modified,
        };
        return vec![GitHunk {
            old_start: if n == 0 { prefix } else { prefix + 1 },
            old_count: n,
            new_start: if m == 0 { prefix } else { prefix + 1 },
            new_count: m,
            kind,
            removed_lines: a_mid.iter().map(|s| (*s).to_owned()).collect(),
            added_lines: b_mid.iter().map(|s| (*s).to_owned()).collect(),
        }];
    }

    // Standard LCS table on the trimmed middle slice.
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a_mid[i] == b_mid[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut hunks = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n || j < m {
        if i < n && j < m && a_mid[i] == b_mid[j] {
            i += 1;
            j += 1;
            continue;
        }
        let start_i = i;
        let start_j = j;
        let mut removed = Vec::new();
        let mut added = Vec::new();
        while (i < n || j < m) && !(i < n && j < m && a_mid[i] == b_mid[j]) {
            if i < n && (j == m || dp[i + 1][j] >= dp[i][j + 1]) {
                removed.push(a_mid[i].to_owned());
                i += 1;
            } else if j < m {
                added.push(b_mid[j].to_owned());
                j += 1;
            }
        }
        let old_count = removed.len();
        let new_count = added.len();
        let old_start = if old_count == 0 {
            prefix + start_i
        } else {
            prefix + start_i + 1
        };
        let new_start = if new_count == 0 {
            prefix + start_j
        } else {
            prefix + start_j + 1
        };
        let kind = match (old_count, new_count) {
            (0, x) if x > 0 => HunkKind::Added,
            (x, 0) if x > 0 => HunkKind::Deleted,
            _ => HunkKind::Modified,
        };
        hunks.push(GitHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            kind,
            removed_lines: removed,
            added_lines: added,
        });
    }
    hunks
}

/// Parses a Go-to-Line input (`"42"`, `":42"`, `"42:15"`, `"42,15"`) into
/// 1-based `(line, Option<column>)`.
pub fn parse_goto_line(raw: &str) -> Option<(u32, Option<u32>)> {
    let trimmed = raw.trim().trim_start_matches(':');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split([':', ',']);
    let line = parts.next()?.trim().parse::<u32>().ok()?.max(1);
    let col = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u32>().ok())
        .map(|c| c.max(1));
    Some((line, col))
}

/// Snapshot of the active buffer for the workspace status bar.
#[derive(Clone)]
pub struct EditorStatus {
    pub path: PathBuf,
    pub language: LanguageSpec,
    pub line: u32,
    pub column: u32,
    pub line_ending: &'static str,
    pub dirty: bool,
}

/// Events emitted from the editor pane up to the workspace shell.
pub enum EditorEvent {
    Focused,
    ActiveFileChanged(Option<PathBuf>),
    AttachToAgent(String),
    OpenToSide(PathBuf),
    SavedFile(PathBuf),
    OpenPreview { path: PathBuf, content: String },
    TextChanged { path: PathBuf, content: String },
    DiagnosticsChanged { errors: usize, warnings: usize },
    OpenQuickFile,
    OpenFilePicker,
    OpenDiff,
    RequestCodeActions,
    FocusAgent,
    Notice { text: String, error: bool },
}

impl EventEmitter<EditorEvent> for EditorPane {}

struct EditorTab {
    id: u64,
    path: PathBuf,
    title: SharedString,
    language: LanguageSpec,
    line_ending: LineEnding,
    state: Entity<EditorState>,
    gutter_decorations: GutterDecorationCollection,
    saved_text: String,
    dirty: bool,
    pinned: bool,
    banner: Option<(String, bool)>,
    _sub: Subscription,
}

struct LoadedFile {
    path: PathBuf,
    text: String,
    line_ending: LineEnding,
    language: LanguageSpec,
}

pub struct EditorPane {
    workspace: String,
    is_secondary: bool,
    is_focused_group: bool,
    font_size: f32,
    soft_wrap: bool,
    tab_size: u32,
    auto_save: bool,
    tabs: Vec<EditorTab>,
    active: Option<usize>,
    next_id: u64,
    language_picker_open: bool,
    global_banner: Option<(String, bool)>,
    lsp: Arc<LspManager>,
    diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    rename_open: bool,
    rename_input: Entity<TextareaState>,
    rename_origin: Option<(u64, PathBuf, String, Position)>,
    _rename_sub: Subscription,
    /// Tab ID awaiting Save / Discard / Cancel confirmation before closing.
    pending_close_tab: Option<u64>,
    /// Per-file live git diff `(+add, -del)` stat for the breadcrumb pill.
    active_git_stat: Option<(PathBuf, usize, usize)>,
    /// Parsed `git diff -U0` hunks for the active file (powers gutter bars & inline revert).
    active_hunks: Vec<GitHunk>,
    active_hunk_index: usize,
    /// Open right-click context menu for a tab index.
    tab_context_menu: Option<usize>,
    /// On-demand git blame summary for the active cursor line.
    active_blame: Option<(PathBuf, u32, String)>,
    blame_loading: bool,
    blame_generation: u64,
    git_stat_generation: u64,
    /// Active LSP call signature help tooltip (`Ctrl+Shift+Space`).
    signature_help: Option<lsp::SignatureHelpInfo>,
    signature_help_generation: u64,
    /// Tracks the most recently added `Ctrl+D` multi-cursor range so 3+ cursors advance cleanly.
    last_occurrence: Option<(u64, std::ops::Range<usize>)>,
    /// Recently closed tab paths for `Ctrl+Shift+T` (Reopen Closed Tab).
    closed_tabs: Vec<PathBuf>,
}

impl EditorPane {
    pub fn new(
        workspace: String,
        lsp: Arc<LspManager>,
        is_secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rename_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("New symbol name — Enter to rename")
        });
        let rename_sub = cx.subscribe_in(
            &rename_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.commit_rename(window, cx);
                }
            },
        );
        Self {
            workspace,
            is_secondary,
            is_focused_group: !is_secondary,
            font_size: 13.,
            soft_wrap: false,
            tab_size: 4,
            auto_save: false,
            tabs: Vec::new(),
            active: None,
            next_id: 1,
            language_picker_open: false,
            global_banner: None,
            lsp,
            diagnostics: HashMap::new(),
            rename_open: false,
            rename_input,
            rename_origin: None,
            _rename_sub: rename_sub,
            pending_close_tab: None,
            active_git_stat: None,
            active_hunks: Vec::new(),
            active_hunk_index: 0,
            tab_context_menu: None,
            active_blame: None,
            blame_loading: false,
            blame_generation: 0,
            git_stat_generation: 0,
            signature_help: None,
            signature_help_generation: 0,
            last_occurrence: None,
            closed_tabs: Vec::new(),
        }
    }

    pub fn set_focused_group(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.is_focused_group != focused {
            self.is_focused_group = focused;
            cx.notify();
        }
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = size.clamp(9., 28.);
        if (self.font_size - clamped).abs() > 0.01 {
            self.font_size = clamped;
            cx.notify();
        }
    }

    pub fn set_initial_soft_wrap(&mut self, wrap: bool) {
        self.soft_wrap = wrap;
    }

    pub fn set_soft_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.soft_wrap == wrap {
            return;
        }
        self.soft_wrap = wrap;
        for tab in &self.tabs {
            tab.state
                .update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        }
        cx.notify();
    }

    pub fn set_tab_size(&mut self, tab_size: u32) {
        self.tab_size = tab_size.clamp(2, 8);
    }

    pub fn set_auto_save(&mut self, auto_save: bool) {
        self.auto_save = auto_save;
    }

    pub fn set_workspace(&mut self, workspace: String, cx: &mut Context<Self>) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.diagnostics.clear();
        cx.notify();
    }

    /// Re-announces all open tabs to the LSP manager (called right after a
    /// language server finishes installing so diagnostics & completions start
    /// immediately without reopening files).
    pub fn reannounce_open_tabs(&self, cx: &App) {
        for tab in &self.tabs {
            let text = tab.state.read(cx).value().to_string();
            self.lsp
                .did_open(tab.path.clone(), tab.language.id.to_owned(), text);
        }
    }

    /// Returns the paths of currently open tabs in display order (for session restore).
    pub fn open_tab_paths(&self) -> Vec<PathBuf> {
        self.tabs.iter().map(|t| t.path.clone()).collect()
    }

    /// Checks every open tab against disk off the UI thread: unmodified tabs
    /// reload silently when external tools or the AI agent edit them; dirty
    /// tabs receive a non-destructive reload banner instead of losing edits.
    pub fn reload_changed_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets: Vec<(u64, PathBuf, String, bool)> = self
            .tabs
            .iter()
            .map(|t| (t.id, t.path.clone(), t.saved_text.clone(), t.dirty))
            .collect();
        if targets.is_empty() {
            return;
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let mut updates = Vec::new();
            for (id, path, saved_text, dirty) in targets {
                if let Ok(loaded) = read_text_file(path) {
                    if loaded.text != saved_text {
                        updates.push((id, loaded, dirty));
                    }
                }
            }
            let _ = tx.send(updates);
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(updates) = rx.await else {
                return;
            };
            if updates.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let mut changed = false;
                for (tab_id, loaded, _) in updates {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if !tab.dirty {
                            tab.line_ending = loaded.line_ending;
                            tab.saved_text = loaded.text.clone();
                            tab.state
                                .update(cx, |s, cx| s.set_value(loaded.text.clone(), window, cx));
                            this.lsp.did_change(
                                tab.path.clone(),
                                tab.language.id.to_owned(),
                                loaded.text,
                            );
                            changed = true;
                        } else {
                            tab.banner = Some((
                                "File changed on disk — click Reload to pull external edits."
                                    .into(),
                                false,
                            ));
                            changed = true;
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn apply_diagnostics(
        &mut self,
        path: PathBuf,
        diagnostics: Vec<Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_path(&path);
        if diagnostics.is_empty() {
            self.diagnostics.remove(&key);
        } else {
            self.diagnostics.insert(key.clone(), diagnostics.clone());
        }
        if let Some(tab) = self.tabs.iter().find(|t| normalize_path(&t.path) == key) {
            tab.state.update(cx, |state, cx| {
                let rope = state.text().clone();
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&rope);
                    set.extend(diagnostics);
                }
                cx.notify();
            });
        }
        if !self.is_secondary {
            let mut errors = 0usize;
            let mut warnings = 0usize;
            for list in self.diagnostics.values() {
                for diag in list {
                    match diag.severity {
                        DiagnosticSeverity::Error => errors += 1,
                        DiagnosticSeverity::Warning => warnings += 1,
                        _ => {}
                    }
                }
            }
            cx.emit(EditorEvent::DiagnosticsChanged { errors, warnings });
        }
        cx.notify();
    }

    /// Syncs an open tab when the same file was saved in the sibling split pane.
    /// Live-mirrors unsaved edits made in the sibling split pane for the same file,
    /// avoiding echo loops by only updating when the buffer text actually differs.
    pub fn sync_external_edit(
        &mut self,
        edited_path: &Path,
        content: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_path(edited_path);
        let Some(ix) = self
            .tabs
            .iter()
            .position(|t| normalize_path(&t.path) == key)
        else {
            return;
        };
        let current = self.tabs[ix].state.read(cx).value().to_string();
        if current == content {
            return;
        }
        let state = self.tabs[ix].state.clone();
        state.update(cx, |s, cx| {
            let pos = s.cursor_position();
            s.set_value(content.to_owned(), window, cx);
            s.set_cursor_position(pos, window, cx);
        });
        let tab = &mut self.tabs[ix];
        tab.dirty = content != tab.saved_text;
        cx.notify();
    }

    pub fn dirty_tab_paths(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .filter(|t| t.dirty)
            .map(|t| t.path.clone())
            .collect()
    }

    pub fn sync_external_save(
        &mut self,
        saved_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_path(saved_path);
        let Some(ix) = self
            .tabs
            .iter()
            .position(|t| normalize_path(&t.path) == key)
        else {
            return;
        };
        if self.tabs[ix].dirty {
            self.tabs[ix].banner = Some((
                "File changed on disk — click Reload to pull disk changes.".into(),
                false,
            ));
            cx.notify();
        } else {
            let tab_id = self.tabs[ix].id;
            let path = self.tabs[ix].path.clone();
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(read_text_file(path));
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(loaded)) = rx.await else {
                    return;
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if !tab.dirty {
                            tab.line_ending = loaded.line_ending;
                            tab.saved_text = loaded.text.clone();
                            tab.state
                                .update(cx, |s, cx| s.set_value(loaded.text, window, cx));
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub fn problems(&self) -> Vec<ProblemItem> {
        let base = Path::new(&self.workspace);
        let mut out = Vec::new();
        for (path, list) in &self.diagnostics {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            for diag in list {
                out.push(ProblemItem {
                    path: path.clone(),
                    rel: rel.clone(),
                    line: diag.range.start.line.saturating_add(1),
                    column: diag.range.start.character.saturating_add(1),
                    severity: diag.severity,
                    message: diag.message.to_string(),
                });
            }
        }
        out.sort_by_key(|p| {
            let rank = match p.severity {
                DiagnosticSeverity::Error => 0u8,
                DiagnosticSeverity::Warning => 1,
                DiagnosticSeverity::Info => 2,
                DiagnosticSeverity::Hint => 3,
            };
            (rank, p.rel.clone(), p.line, p.column)
        });
        out
    }

    pub fn active_file_snapshot(&self, cx: &App) -> Option<(PathBuf, String)> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        Some((tab.path.clone(), tab.state.read(cx).value().to_string()))
    }

    pub fn active_status(&self, cx: &App) -> Option<EditorStatus> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        let pos = tab.state.read(cx).cursor_position();
        Some(EditorStatus {
            path: tab.path.clone(),
            language: tab.language,
            line: pos.line.saturating_add(1),
            column: pos.character.saturating_add(1),
            line_ending: tab.line_ending.label(),
            dirty: tab.dirty,
        })
    }

    pub fn toggle_language_picker(&mut self, cx: &mut Context<Self>) {
        if self.active.is_some() {
            self.language_picker_open = !self.language_picker_open;
            cx.notify();
        }
    }

    pub fn close_language_picker(&mut self, cx: &mut Context<Self>) {
        if self.language_picker_open {
            self.language_picker_open = false;
            cx.notify();
        }
    }

    pub fn set_active_language(&mut self, spec: LanguageSpec, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(ix) {
            tab.language = spec;
            tab.state.update(cx, |state, cx| {
                state.set_highlighter(spec.id, cx);
            });
        }
        self.language_picker_open = false;
        cx.notify();
    }

    /// Opens `path` in a tab (or focuses the existing tab) and optionally
    /// jumps the cursor to 1-based `(row, col)`.
    pub fn open_file(
        &mut self,
        path: PathBuf,
        row: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_path(&path);
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| normalize_path(&tab.path) == normalized)
        {
            self.select_tab(ix, window, cx);
            if let Some(row) = row {
                self.jump_active(row, col, window, cx);
            }
            return;
        }

        let (tx, rx) = futures::channel::oneshot::channel();
        let target = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_text_file(target));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(loaded) => {
                    this.install_loaded_tab(loaded, row, col, window, cx);
                }
                Err(error) => {
                    this.global_banner = Some((error.clone(), true));
                    cx.emit(EditorEvent::Notice {
                        text: error,
                        error: true,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn install_loaded_tab(
        &mut self,
        loaded: LoadedFile,
        row: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_path(&loaded.path);
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| normalize_path(&tab.path) == normalized)
        {
            self.select_tab(ix, window, cx);
            if let Some(row) = row {
                self.jump_active(row, col, window, cx);
            }
            return;
        }

        let tab_id = self.next_id;
        self.next_id += 1;
        let title: SharedString = loaded
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned()
            .into();
        let lang = loaded.language;
        let saved_text = loaded.text.clone();
        let lsp_manager = self.lsp.clone();
        let tab_path = loaded.path.clone();
        let pane_weak = cx.entity().downgrade();
        let existing_diags = self
            .diagnostics
            .get(&normalized)
            .cloned()
            .unwrap_or_default();
        let soft_wrap = self.soft_wrap;
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(lang.id)
                .default_value(loaded.text)
                .line_number(true)
                .searchable(true)
                .folding(true)
                .auto_close(true)
                .smart_indent(true)
                .indent_guides(true)
                .soft_wrap(soft_wrap);
            let provider = Rc::new(LspEditorProvider::new(
                lsp_manager.clone(),
                tab_path.clone(),
                lang.id.to_owned(),
            ));
            let lsp = state.lsp_mut();
            lsp.hover_provider = Some(provider.clone());
            lsp.completion_provider = Some(provider.clone());
            lsp.definition_provider = Some(provider.clone());
            lsp.code_action_providers.push(provider);
            lsp.show_document = Some(Rc::new(move |params, window, cx| {
                let Some(target) = lsp::uri_to_path(&params.uri) else {
                    return false;
                };
                let (row, col) = params
                    .selection
                    .map(|r| (Some(r.start.line + 1), Some(r.start.character + 1)))
                    .unwrap_or((None, None));
                if let Some(pane) = pane_weak.upgrade() {
                    pane.update(cx, |pane, cx| {
                        pane.open_file(target, row, col, window, cx);
                    });
                    return true;
                }
                false
            }));
            if !existing_diags.is_empty() {
                let rope = state.text().clone();
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&rope);
                    set.extend(existing_diags);
                }
            }
            state
        });
        let gutter_decorations = state.update(cx, |s, cx| {
            s.set_gutter_decorations_width(px(3.), cx);
            s.create_gutter_decorations_collection(Vec::new(), cx)
        });
        self.lsp
            .did_open(loaded.path.clone(), lang.id.to_owned(), saved_text.clone());
        let sub = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let current = state.read(cx).value();
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    let dirty = current.as_ref() != tab.saved_text.as_str();
                    if tab.dirty != dirty {
                        tab.dirty = dirty;
                    }
                    tab.banner = None;
                    let path = tab.path.clone();
                    let lang_id = tab.language.id.to_owned();
                    let text = current.to_string();
                    this.lsp.did_change(path.clone(), lang_id, text.clone());
                    cx.emit(EditorEvent::TextChanged {
                        path,
                        content: text,
                    });
                    cx.notify();
                }
            }
        });

        self.tabs.push(EditorTab {
            id: tab_id,
            path: loaded.path.clone(),
            title,
            language: lang,
            line_ending: loaded.line_ending,
            state,
            gutter_decorations,
            saved_text,
            dirty: false,
            pinned: false,
            banner: None,
            _sub: sub,
        });
        self.global_banner = None;
        let ix = self.tabs.len() - 1;
        self.select_tab(ix, window, cx);
        if let Some(row) = row {
            self.jump_active(row, col, window, cx);
        }
    }

    pub fn jump_active(
        &mut self,
        row_1based: u32,
        col_1based: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let pos = Position::new(
            row_1based.saturating_sub(1),
            col_1based.unwrap_or(1).saturating_sub(1),
        );
        tab.state.update(cx, |state, cx| {
            state.set_cursor_position(pos, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) {
            tab.state.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    pub fn active_line_count(&self, cx: &App) -> Option<usize> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        Some(tab.state.read(cx).value().lines().count().max(1))
    }

    pub fn select_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if self.auto_save {
            if let Some(prev) = self.active {
                if prev != ix && self.tabs.get(prev).is_some_and(|t| t.dirty) {
                    self.save_tab(prev, cx);
                }
            }
        }
        self.active = Some(ix);
        self.language_picker_open = false;
        self.tab_context_menu = None;
        self.last_occurrence = None;
        let path = self.tabs[ix].path.clone();
        self.tabs[ix]
            .state
            .update(cx, |state, cx| state.focus(window, cx));
        cx.emit(EditorEvent::Focused);
        cx.emit(EditorEvent::ActiveFileChanged(Some(path.clone())));
        self.active_blame = None;
        self.signature_help = None;
        self.refresh_active_git_stat(path, cx);
        cx.notify();
    }

    pub fn refresh_active_git_stat(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.git_stat_generation = self.git_stat_generation.wrapping_add(1);
        let gen = self.git_stat_generation;
        let workspace = self.workspace.clone();
        let target = path.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let stat = crate::diff_view::file_diff_numstat(&workspace, &target);
            let hunks = crate::diff_view::file_git_hunks(&workspace, &target);
            let _ = tx.send((stat, hunks));
        });
        cx.spawn(async move |this, cx| {
            let Ok((stat, hunks)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.git_stat_generation != gen {
                    return;
                }
                this.active_git_stat = stat.map(|(a, d)| (path.clone(), a, d));
                if let Some(tab) = this
                    .active
                    .and_then(|ix| this.tabs.get(ix))
                    .filter(|t| t.path == path)
                {
                    let text = tab.state.read(cx).value().to_string();
                    let decos = build_gutter_decorations(&text, &hunks);
                    tab.gutter_decorations.set(decos, cx);
                    this.active_hunks = hunks;
                    if this.active_hunk_index >= this.active_hunks.len() {
                        this.active_hunk_index = 0;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_tab_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.tab_context_menu.is_some() {
            self.tab_context_menu = None;
            cx.notify();
        }
    }

    pub fn move_tab(&mut self, ix: usize, delta: isize, cx: &mut Context<Self>) {
        let len = self.tabs.len();
        if ix >= len {
            return;
        }
        let target = ix as isize + delta;
        if target < 0 || target >= len as isize {
            return;
        }
        let target = target as usize;
        self.tabs.swap(ix, target);
        if let Some(active) = self.active {
            if active == ix {
                self.active = Some(target);
            } else if active == target {
                self.active = Some(ix);
            }
        }
        self.tab_context_menu = None;
        cx.notify();
    }

    /// Returns `(path, language_id, start, end)` for LSP `textDocument/codeAction`.
    pub fn active_cursor_lsp_context(
        &self,
        cx: &App,
    ) -> Option<(PathBuf, String, lsp_types::Position, lsp_types::Position)> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        let state = tab.state.read(cx);
        let range = state.selected_range();
        let rope = state.text();
        let start = rope.offset_to_position(range.start);
        let end = rope.offset_to_position(range.end);
        Some((
            tab.path.clone(),
            tab.language.id.to_owned(),
            lsp_types::Position::new(start.line, start.character),
            lsp_types::Position::new(end.line, end.character),
        ))
    }

    /// Replaces the text of an open tab matching `path` (preserving cursor position)
    /// and writes the updated content to disk if `save_to_disk` is true.
    pub fn replace_file_text(
        &mut self,
        path: &Path,
        new_text: String,
        save_to_disk: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let norm = normalize_path(path);
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| normalize_path(&t.path) == norm)
        else {
            if save_to_disk {
                return std::fs::write(path, &new_text).is_ok();
            }
            return false;
        };
        let pos = tab.state.read(cx).cursor_position();
        let disk_text = tab.line_ending.apply(&new_text);
        tab.state.update(cx, |s, cx| {
            s.set_value(new_text.clone(), window, cx);
            s.set_cursor_position(pos, window, cx);
        });
        if save_to_disk && std::fs::write(&tab.path, disk_text).is_ok() {
            tab.saved_text = new_text.clone();
            tab.dirty = false;
            self.lsp
                .did_save(tab.path.clone(), tab.language.id.to_owned(), new_text);
        }
        cx.notify();
        true
    }

    /// Applies LSP `WorkspaceEdit` file edits to open tabs and disk files.
    pub fn apply_workspace_edits(
        &mut self,
        file_edits: Vec<(PathBuf, Vec<lsp_types::TextEdit>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let mut touched = 0usize;
        for (path, edits) in file_edits {
            if edits.is_empty() {
                continue;
            }
            let norm = normalize_path(&path);
            if let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|t| normalize_path(&t.path) == norm)
            {
                let cur = tab.state.read(cx).value().to_string();
                let updated = lsp::apply_text_edits(&cur, &edits);
                if updated != cur {
                    let pos = tab.state.read(cx).cursor_position();
                    tab.state.update(cx, |s, cx| {
                        s.set_value(updated, window, cx);
                        s.set_cursor_position(pos, window, cx);
                    });
                    touched += 1;
                }
            } else if let Ok(raw) = std::fs::read_to_string(&path) {
                let le = LineEnding::detect(&raw);
                let lf = if le == LineEnding::Crlf {
                    raw.replace("\r\n", "\n")
                } else {
                    raw
                };
                let updated = lsp::apply_text_edits(&lf, &edits);
                if updated != lf && std::fs::write(&path, le.apply(&updated)).is_ok() {
                    touched += 1;
                }
            }
        }
        cx.notify();
        touched
    }

    fn active_selected_line_bounds(&self, cx: &App) -> Option<(usize, usize, usize)> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        let state = tab.state.read(cx);
        let range = state.selected_range();
        let rope = state.text();
        let start_pos = rope.offset_to_position(range.start);
        let end_pos = if range.end > range.start {
            let adjusted = range.end.saturating_sub(1);
            let p = rope.offset_to_position(adjusted);
            if rope.offset_to_position(range.end).character == 0 && p.line >= start_pos.line {
                p
            } else {
                rope.offset_to_position(range.end)
            }
        } else {
            start_pos
        };
        Some((
            start_pos.line as usize,
            end_pos.line as usize,
            start_pos.character as usize,
        ))
    }

    /// Toggles language-aware line comments on the current line or selection (`Ctrl+/`).
    pub fn toggle_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start_line, end_line, col)) = self.active_selected_line_bounds(cx) else {
            return;
        };
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let text = tab.state.read(cx).value().to_string();
        let updated = toggle_line_comments(&text, start_line, end_line, tab.language.id);
        if updated == text {
            return;
        }
        let multi = start_line != end_line;
        let sel_range = line_range_byte_offsets(&updated, start_line, end_line);
        tab.state.update(cx, |s, cx| {
            s.set_value(updated, window, cx);
            if multi {
                s.set_selected_range(sel_range, cx);
            } else {
                s.set_cursor_position(Position::new(start_line as u32, col as u32), window, cx);
            }
        });
        cx.notify();
    }

    /// Moves the current line or selected block up or down (`Alt+Up` / `Alt+Down`).
    pub fn move_lines_active(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start_line, end_line, col)) = self.active_selected_line_bounds(cx) else {
            return;
        };
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let text = tab.state.read(cx).value().to_string();
        let Some((updated, new_start, new_end)) = move_lines(&text, start_line, end_line, up)
        else {
            return;
        };
        let multi = start_line != end_line;
        let sel_range = line_range_byte_offsets(&updated, new_start, new_end);
        tab.state.update(cx, |s, cx| {
            s.set_value(updated, window, cx);
            if multi {
                s.set_selected_range(sel_range, cx);
            } else {
                s.set_cursor_position(Position::new(new_start as u32, col as u32), window, cx);
            }
        });
        cx.notify();
    }

    /// Deletes the current line or selected lines (`Ctrl+Shift+K`).
    pub fn delete_lines_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start_line, end_line, _)) = self.active_selected_line_bounds(cx) else {
            return;
        };
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let text = tab.state.read(cx).value().to_string();
        let (updated, new_line) = delete_lines(&text, start_line, end_line);
        tab.state.update(cx, |s, cx| {
            s.set_value(updated, window, cx);
            s.set_cursor_position(Position::new(new_line as u32, 0), window, cx);
        });
        cx.notify();
    }

    /// Duplicates the current line or selected block directly below (`Shift+Alt+Down`).
    pub fn duplicate_lines_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start_line, end_line, col)) = self.active_selected_line_bounds(cx) else {
            return;
        };
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let text = tab.state.read(cx).value().to_string();
        let (updated, new_start) = duplicate_lines(&text, start_line, end_line);
        let multi = start_line != end_line;
        let new_end = new_start + (end_line - start_line);
        let sel_range = line_range_byte_offsets(&updated, new_start, new_end);
        tab.state.update(cx, |s, cx| {
            s.set_value(updated, window, cx);
            if multi {
                s.set_selected_range(sel_range, cx);
            } else {
                s.set_cursor_position(Position::new(new_start as u32, col as u32), window, cx);
            }
        });
        cx.notify();
    }

    /// Selects the word under the cursor or adds the next occurrence as a multi-cursor (`Ctrl+D`).
    pub fn select_next_occurrence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let tab_id = tab.id;
        let (text, range) = {
            let state = tab.state.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        let search_range = match &self.last_occurrence {
            Some((id, prev))
                if *id == tab_id
                    && range.start < range.end
                    && text.get(range.clone()) == text.get(prev.clone()) =>
            {
                prev.clone()
            }
            _ => range.clone(),
        };
        let Some((next_start, next_end, is_initial)) =
            find_next_occurrence(&text, search_range.start, search_range.end)
        else {
            return;
        };
        self.last_occurrence = Some((tab_id, next_start..next_end));
        tab.state.update(cx, |s, cx| {
            if is_initial {
                s.set_selected_range(next_start..next_end, cx);
            } else {
                s.add_selection(next_start..next_end, cx);
            }
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// Jumps to the next (`Alt+F5`) or previous (`Shift+Alt+F5`) Git hunk in the active file.
    pub fn jump_hunk(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_hunks.is_empty() {
            return;
        }
        let len = self.active_hunks.len();
        let cur_line = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.state.read(cx).cursor_position().line + 1)
            .unwrap_or(1);
        let next_ix = if forward {
            self.active_hunks
                .iter()
                .position(|h| h.focus_line_1based() > cur_line)
                .unwrap_or(0)
        } else {
            self.active_hunks
                .iter()
                .rposition(|h| h.focus_line_1based() < cur_line)
                .unwrap_or(len - 1)
        };
        self.active_hunk_index = next_ix;
        let target_line = self.active_hunks[next_ix].focus_line_1based();
        self.jump_active(target_line, Some(1), window, cx);
    }

    /// Reverts ONLY the Git hunk at/nearest to the active cursor and saves cleanly.
    pub fn revert_active_hunk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_hunks.is_empty() {
            return;
        }
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        if tab.dirty {
            cx.emit(EditorEvent::Notice {
                text: "Save the file before reverting a Git hunk so line numbers stay in sync."
                    .into(),
                error: false,
            });
            return;
        }
        let cur_line = tab.state.read(cx).cursor_position().line as usize + 1;
        let hunk_ix = self
            .active_hunks
            .iter()
            .enumerate()
            .min_by_key(|(_, h)| {
                let start = h.new_start.max(1);
                let end = start + h.new_count.saturating_sub(1);
                if cur_line >= start && cur_line <= end {
                    0
                } else if cur_line < start {
                    start - cur_line
                } else {
                    cur_line - end
                }
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        let hunk = self.active_hunks[hunk_ix].clone();
        let cur_text = tab.state.read(cx).value().to_string();
        let reverted = crate::diff_view::revert_hunk_in_text(&cur_text, &hunk);
        if reverted == cur_text {
            return;
        }
        let target_line = hunk.focus_line_1based();
        tab.state.update(cx, |s, cx| {
            s.set_value(reverted, window, cx);
            s.set_cursor_position(Position::new(target_line.saturating_sub(1), 0), window, cx);
        });
        self.save_active(cx);
        cx.emit(EditorEvent::Notice {
            text: format!("Reverted hunk at line {target_line}."),
            error: false,
        });
    }

    /// Runs `git blame` for the active cursor line off the UI thread.
    pub fn blame_active_line(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let line = tab.state.read(cx).cursor_position().line + 1;
        let path = tab.path.clone();
        let expected_path = path.clone();
        let workspace = self.workspace.clone();
        self.blame_generation = self.blame_generation.wrapping_add(1);
        let gen = self.blame_generation;
        self.blame_loading = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::diff_view::line_blame_summary(
                &workspace, &path, line,
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.blame_generation != gen {
                    return;
                }
                this.blame_loading = false;
                if let Some(active_path) = this
                    .active
                    .and_then(|ix| this.tabs.get(ix))
                    .map(|t| t.path.clone())
                    .filter(|p| *p == expected_path)
                {
                    match result {
                        Ok(summary) => {
                            this.active_blame = Some((active_path, line, summary));
                        }
                        Err(err) => {
                            this.active_blame = Some((active_path, line, err));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return;
        }
        let next = self
            .active
            .map(|ix| (ix + 1) % self.tabs.len())
            .unwrap_or(0);
        self.select_tab(next, window, cx);
    }

    pub fn prev_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return;
        }
        let prev = self
            .active
            .map(|ix| (ix + self.tabs.len() - 1) % self.tabs.len())
            .unwrap_or(0);
        self.select_tab(prev, window, cx);
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.request_close_tab(ix, window, cx);
        }
    }

    /// Closes a tab immediately when clean, or surfaces a Save / Discard / Cancel
    /// guard bar when the buffer has unsaved edits.
    pub fn request_close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        if tab.dirty {
            let id = tab.id;
            self.select_tab(ix, window, cx);
            self.pending_close_tab = Some(id);
            cx.notify();
        } else {
            self.close_tab(ix, window, cx);
        }
    }

    /// Closes all non-dirty, non-pinned tabs other than the active tab.
    pub fn close_other_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_id) = self.active.and_then(|ix| self.tabs.get(ix)).map(|t| t.id) else {
            return;
        };
        let mut skipped_dirty = 0usize;
        let mut ix = 0;
        while ix < self.tabs.len() {
            if self.tabs[ix].id == active_id || self.tabs[ix].pinned {
                ix += 1;
            } else if self.tabs[ix].dirty {
                skipped_dirty += 1;
                ix += 1;
            } else {
                self.close_tab(ix, window, cx);
            }
        }
        if skipped_dirty > 0 {
            self.global_banner =
                Some((format!("Kept {skipped_dirty} unsaved tab(s) open."), false));
            cx.notify();
        }
    }

    /// Closes all saved (non-dirty, non-pinned) tabs in this editor pane.
    pub fn close_saved_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut ix = 0;
        while ix < self.tabs.len() {
            if self.tabs[ix].dirty || self.tabs[ix].pinned {
                ix += 1;
            } else {
                self.close_tab(ix, window, cx);
            }
        }
    }

    /// Pins or unpins a tab, grouping pinned tabs at the left edge of the strip.
    pub fn toggle_pin_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let active_id = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.id);
        let new_pinned = !self.tabs[ix].pinned;
        let mut tab = self.tabs.remove(ix);
        tab.pinned = new_pinned;
        let pinned_count = self.tabs.iter().take_while(|t| t.pinned).count();
        self.tabs.insert(pinned_count, tab);
        if let Some(aid) = active_id {
            self.active = self.tabs.iter().position(|t| t.id == aid);
        }
        self.tab_context_menu = None;
        cx.notify();
    }

    /// Reopens the most recently closed tab that still exists on disk (`Ctrl+Shift+T`).
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        while let Some(path) = self.closed_tabs.pop() {
            let key = normalize_path(&path);
            let already_open = self.tabs.iter().any(|t| normalize_path(&t.path) == key);
            if !already_open && path.is_file() {
                self.open_file(path, None, None, window, cx);
                return true;
            }
        }
        false
    }

    /// Copies the active tab's workspace-relative path to the system clipboard.
    pub fn copy_active_relative_path(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let rel = tab
            .path
            .strip_prefix(Path::new(&self.workspace))
            .unwrap_or(&tab.path)
            .to_string_lossy()
            .replace('\\', "/");
        cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
        cx.emit(EditorEvent::Notice {
            text: format!("Copied path: {rel}"),
            error: false,
        });
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let removed = self.tabs.remove(ix);
        if self.pending_close_tab == Some(removed.id) {
            self.pending_close_tab = None;
        }
        push_closed_tab(&mut self.closed_tabs, removed.path.clone());
        self.lsp
            .did_close(removed.path.clone(), removed.language.id.to_owned());
        let removed_norm = normalize_path(&removed.path);
        if !self
            .tabs
            .iter()
            .any(|t| normalize_path(&t.path) == removed_norm)
        {
            self.diagnostics
                .retain(|p, _| normalize_path(p) != removed_norm);
            let mut errors = 0usize;
            let mut warnings = 0usize;
            for list in self.diagnostics.values() {
                for d in list {
                    match d.severity {
                        DiagnosticSeverity::Error => errors += 1,
                        DiagnosticSeverity::Warning => warnings += 1,
                        _ => {}
                    }
                }
            }
            cx.emit(EditorEvent::DiagnosticsChanged { errors, warnings });
        }
        self.language_picker_open = false;
        if self.tabs.is_empty() {
            self.active = None;
            self.active_git_stat = None;
            self.active_blame = None;
            cx.emit(EditorEvent::ActiveFileChanged(None));
        } else {
            let next = match self.active {
                Some(active) if active == ix => ix.min(self.tabs.len() - 1),
                Some(active) if active > ix => active - 1,
                Some(active) => active.min(self.tabs.len() - 1),
                None => 0,
            };
            self.active = Some(next);
            let path = self.tabs[next].path.clone();
            self.tabs[next]
                .state
                .update(cx, |state, cx| state.focus(window, cx));
            cx.emit(EditorEvent::ActiveFileChanged(Some(path.clone())));
            self.refresh_active_git_stat(path, cx);
        }
        cx.notify();
    }

    /// Writes the active tab back to disk, optionally running LSP formatting first.
    pub fn save_active_with_format(
        &mut self,
        format_on_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.active else {
            return;
        };
        if !format_on_save {
            self.save_tab(ix, cx);
            return;
        }
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let tab_id = tab.id;
        let path = tab.path.clone();
        let lang_id = tab.language.id.to_owned();
        let Some(rx) = self
            .lsp
            .request_formatting(&path, &lang_id, self.tab_size, true)
        else {
            self.save_tab(ix, cx);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let edits = rx.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(ix) = this.tabs.iter().position(|t| t.id == tab_id) {
                    if !edits.is_empty() {
                        let tab = &this.tabs[ix];
                        tab.state.update(cx, |s, cx| {
                            let cur = s.value().to_string();
                            let updated = lsp::apply_text_edits(&cur, &edits);
                            if updated != cur {
                                let pos = s.cursor_position();
                                s.set_value(updated, window, cx);
                                s.set_cursor_position(pos, window, cx);
                            }
                        });
                    }
                    this.save_tab(ix, cx);
                }
            });
        })
        .detach();
    }

    /// Requests LSP `textDocument/signatureHelp` at the active cursor (`Ctrl+Shift+Space`).
    pub fn trigger_signature_help(&mut self, cx: &mut Context<Self>) {
        let Some((path, lang_id, pos, _)) = self.active_cursor_lsp_context(cx) else {
            return;
        };
        self.signature_help_generation = self.signature_help_generation.wrapping_add(1);
        let gen = self.signature_help_generation;
        let Some(rx) = self.lsp.request_signature_help(&path, &lang_id, pos) else {
            self.signature_help = None;
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.signature_help_generation != gen {
                    return;
                }
                this.signature_help = result.ok().flatten();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn dismiss_signature_help(&mut self, cx: &mut Context<Self>) {
        self.signature_help_generation = self.signature_help_generation.wrapping_add(1);
        if self.signature_help.is_some() {
            self.signature_help = None;
            cx.notify();
        }
    }

    /// Formats the active tab via LSP `textDocument/formatting` (`Shift+Alt+F`).
    pub fn format_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let tab_id = tab.id;
        let path = tab.path.clone();
        let lang_id = tab.language.id.to_owned();
        let Some(rx) = self
            .lsp
            .request_formatting(&path, &lang_id, self.tab_size, true)
        else {
            self.global_banner = Some((
                format!(
                    "No active language server available to format {}.",
                    tab.language.label
                ),
                false,
            ));
            cx.notify();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                match result {
                    Ok(edits) if !edits.is_empty() => {
                        tab.state.update(cx, |s, cx| {
                            let cur = s.value().to_string();
                            let updated = lsp::apply_text_edits(&cur, &edits);
                            if updated != cur {
                                let pos = s.cursor_position();
                                s.set_value(updated, window, cx);
                                s.set_cursor_position(pos, window, cx);
                            }
                        });
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tab.banner = Some((format!("Format failed: {err}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the inline Rename Symbol bar (`F2`) pre-filled with the word at cursor.
    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let state = tab.state.read(cx);
        let pos = state.cursor_position();
        let text = state.value().to_string();
        let current_word = word_at_position(&text, pos);
        self.rename_origin = Some((tab.id, tab.path.clone(), tab.language.id.to_owned(), pos));
        self.rename_open = true;
        self.rename_input.update(cx, |s, cx| {
            s.set_value(current_word, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rename_open = false;
        self.rename_origin = None;
        self.rename_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) {
            tab.state.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_name = self.rename_input.read(cx).value().trim().to_owned();
        let origin = self.rename_origin.take();
        self.rename_open = false;
        self.rename_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if new_name.is_empty() {
            cx.notify();
            return;
        }
        let Some((_tab_id, path, lang_id, pos)) = origin else {
            cx.notify();
            return;
        };
        let Some(rx) = self.lsp.request_rename(&path, &lang_id, pos, new_name) else {
            self.global_banner = Some((
                "No running language server available for Rename Symbol (F2).".into(),
                false,
            ));
            cx.notify();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(ws_edit) => {
                    let file_edits = lsp::extract_workspace_edits(&ws_edit);
                    let mut touched = 0usize;
                    for (edit_path, edits) in file_edits {
                        if edits.is_empty() {
                            continue;
                        }
                        let norm = normalize_path(&edit_path);
                        if let Some(tab) =
                            this.tabs.iter().find(|t| normalize_path(&t.path) == norm)
                        {
                            tab.state.update(cx, |s, cx| {
                                let cur = s.value().to_string();
                                let updated = lsp::apply_text_edits(&cur, &edits);
                                if updated != cur {
                                    let pos = s.cursor_position();
                                    s.set_value(updated, window, cx);
                                    s.set_cursor_position(pos, window, cx);
                                }
                            });
                            touched += 1;
                        } else if let Ok(raw) = std::fs::read_to_string(&edit_path) {
                            let has_crlf = raw.contains("\r\n");
                            let lf = if has_crlf {
                                raw.replace("\r\n", "\n")
                            } else {
                                raw
                            };
                            let updated = lsp::apply_text_edits(&lf, &edits);
                            if updated != lf {
                                let disk = if has_crlf {
                                    updated.replace('\n', "\r\n")
                                } else {
                                    updated
                                };
                                if std::fs::write(&edit_path, disk).is_ok() {
                                    touched += 1;
                                    cx.emit(EditorEvent::SavedFile(edit_path));
                                }
                            }
                        }
                    }
                    this.global_banner = Some((
                        format!(
                            "Renamed symbol across {touched} file{}.",
                            if touched == 1 { "" } else { "s" }
                        ),
                        false,
                    ));
                    cx.notify();
                }
                Err(err) => {
                    this.global_banner = Some((format!("Rename failed: {err}"), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        self.save_tab(ix, cx);
    }

    pub fn save_all(&mut self, cx: &mut Context<Self>) {
        let dirty_indices: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, t)| t.dirty.then_some(ix))
            .collect();
        for ix in dirty_indices {
            self.save_tab(ix, cx);
        }
    }

    fn save_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let tab_id = tab.id;
        let path = tab.path.clone();
        let lang_id = tab.language.id.to_owned();
        let line_ending = tab.line_ending;
        let lf_text = tab.state.read(cx).value().to_string();
        let disk_text = line_ending.apply(&lf_text);

        let (tx, rx) = futures::channel::oneshot::channel();
        let save_path = path.clone();
        std::thread::spawn(move || {
            let res = std::fs::write(&save_path, disk_text.as_bytes())
                .map_err(|e| format!("Couldn't save {}: {e}", save_path.display()));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                match result {
                    Ok(()) => {
                        tab.saved_text = lf_text.clone();
                        let current = tab.state.read(cx).value();
                        tab.dirty = current.as_ref() != tab.saved_text.as_str();
                        tab.banner = None;
                        this.lsp.did_save(path.clone(), lang_id, lf_text);
                        cx.emit(EditorEvent::SavedFile(path.clone()));
                        if this
                            .active
                            .and_then(|active_ix| this.tabs.get(active_ix))
                            .is_some_and(|t| t.id == tab_id)
                        {
                            this.refresh_active_git_stat(path, cx);
                        }
                    }
                    Err(error) => {
                        tab.banner = Some((error.clone(), true));
                        cx.emit(EditorEvent::Notice {
                            text: error,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_and_close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let tab_id = tab.id;
        let path = tab.path.clone();
        let lang_id = tab.language.id.to_owned();
        let line_ending = tab.line_ending;
        let lf_text = tab.state.read(cx).value().to_string();
        let disk_text = line_ending.apply(&lf_text);

        let (tx, rx) = futures::channel::oneshot::channel();
        let save_path = path.clone();
        std::thread::spawn(move || {
            let res = std::fs::write(&save_path, disk_text.as_bytes())
                .map_err(|e| format!("Couldn't save {}: {e}", save_path.display()));
            let _ = tx.send(res);
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(cur_ix) = this.tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                match result {
                    Ok(()) => {
                        let tab = &mut this.tabs[cur_ix];
                        tab.saved_text = lf_text.clone();
                        tab.dirty = false;
                        tab.banner = None;
                        this.lsp.did_save(path.clone(), lang_id, lf_text);
                        cx.emit(EditorEvent::SavedFile(path));
                        this.close_tab(cur_ix, window, cx);
                    }
                    Err(error) => {
                        this.pending_close_tab = None;
                        this.tabs[cur_ix].banner = Some((error.clone(), true));
                        cx.emit(EditorEvent::Notice {
                            text: error,
                            error: true,
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn reload_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let tab_id = tab.id;
        let path = tab.path.clone();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_text_file(path));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                match result {
                    Ok(loaded) => {
                        tab.line_ending = loaded.line_ending;
                        tab.saved_text = loaded.text.clone();
                        tab.dirty = false;
                        tab.banner = None;
                        tab.state.update(cx, |state, cx| {
                            state.set_value(loaded.text, window, cx);
                        });
                    }
                    Err(error) => {
                        tab.banner = Some((error.clone(), true));
                        cx.emit(EditorEvent::Notice {
                            text: error,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Attaches either the highlighted selection (`path:L10-L24`) or the active
    /// file path to the Velum Agent composer (`Ctrl+L`).
    pub fn attach_active_to_agent(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let state = tab.state.read(cx);
        let range = state.selected_range();
        let reference = if range.start < range.end {
            let rope = state.text();
            let start_line = rope.offset_to_position(range.start).line + 1;
            let end_line = rope.offset_to_position(range.end).line + 1;
            format_selection_ref(&tab.path, start_line, end_line)
        } else {
            tab.path.display().to_string()
        };
        cx.emit(EditorEvent::AttachToAgent(reference));
    }

    /// Captures the active file and optional highlighted code snippet for `Ctrl+K`.
    pub fn active_edit_target(&self, cx: &App) -> Option<InlineEditTarget> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        let state = tab.state.read(cx);
        let range = state.selected_range();
        let rel = tab
            .path
            .strip_prefix(Path::new(&self.workspace))
            .unwrap_or(&tab.path)
            .to_string_lossy()
            .replace('\\', "/");
        if range.start < range.end {
            let rope = state.text();
            let start_line = rope.offset_to_position(range.start).line + 1;
            let end_line = rope.offset_to_position(range.end).line + 1;
            let full = state.value();
            let snippet = full
                .get(range.start..range.end)
                .map(|s| {
                    if s.len() > 6000 {
                        let cut = s
                            .char_indices()
                            .take_while(|(i, _)| *i <= 6000)
                            .last()
                            .map(|(i, _)| i)
                            .unwrap_or(0);
                        format!("{}…", &s[..cut])
                    } else {
                        s.to_owned()
                    }
                })
                .filter(|s| !s.is_empty());
            Some(InlineEditTarget {
                path: tab.path.clone(),
                display_ref: format_selection_ref(Path::new(&rel), start_line, end_line),
                language_id: tab.language.id,
                start_line: Some(start_line),
                end_line: Some(end_line),
                selected_code: snippet,
            })
        } else {
            Some(InlineEditTarget {
                path: tab.path.clone(),
                display_ref: rel,
                language_id: tab.language.id,
                start_line: None,
                end_line: None,
                selected_code: None,
            })
        }
    }

    fn preview_active(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        cx.emit(EditorEvent::OpenPreview {
            path: tab.path.clone(),
            content: tab.state.read(cx).value().to_string(),
        });
    }

    fn relative_segments(&self, path: &Path) -> Vec<String> {
        let base = Path::new(&self.workspace);
        let rel = path.strip_prefix(base).unwrap_or(path);
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    }

    fn open_active_to_side(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        cx.emit(EditorEvent::OpenToSide(tab.path.clone()));
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_dirty = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .is_some_and(|t| t.dirty);
        let mut title_counts: HashMap<&str, usize> = HashMap::new();
        for tab in &self.tabs {
            *title_counts.entry(tab.title.as_ref()).or_insert(0) += 1;
        }
        h_flex()
            .row_tall()
            .flex_none()
            .bg(c::tab_bar())
            .border_b_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .id("editor-tab-strip")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                        let is_active = self.active == Some(ix);
                        let lang_color = tab.language.hsla();
                        let dirty = tab.dirty;
                        let pinned = tab.pinned;
                        let duplicate_title =
                            title_counts.get(tab.title.as_ref()).copied().unwrap_or(0) > 1;
                        let disambig_parent = duplicate_title.then(|| {
                            tab.path
                                .parent()
                                .and_then(|p| p.file_name())
                                .and_then(|n| n.to_str())
                                .unwrap_or_default()
                                .to_owned()
                        });
                        h_flex()
                            .id(("editor-tab", tab.id))
                            .relative()
                            .h_full()
                            .px_2p5()
                            .gap_1p5()
                            .flex_none()
                            .border_r_1()
                            .border_color(c::border())
                            .cursor_pointer()
                            .text_label()
                            .when(is_active, |d| {
                                d.bg(c::tab_active()).text_color(c::tab_active_fg()).child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(2.))
                                        .bg(c::tab_indicator()),
                                )
                            })
                            .when(!is_active, |d| {
                                d.bg(c::tab_inactive())
                                    .text_color(c::tab_inactive_fg())
                                    .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_tab(ix, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, _, window, cx| {
                                    this.request_close_tab(ix, window, cx);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, _, _, cx| {
                                    this.tab_context_menu = Some(ix);
                                    this.language_picker_open = false;
                                    cx.notify();
                                }),
                            )
                            .child(
                                if let Some(icon_path) =
                                    crate::extensions::resolve_file_icon(&tab.path)
                                {
                                    img(icon_path)
                                        .size(px(14.))
                                        .object_fit(ObjectFit::Contain)
                                        .flex_none()
                                        .into_any_element()
                                } else {
                                    div()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(lang_color)
                                        .flex_none()
                                        .into_any_element()
                                },
                            )
                            .child(tab.title.clone())
                            .when_some(disambig_parent.filter(|s| !s.is_empty()), |d, parent| {
                                d.child(div().text_color(c::text_subtle()).child(parent))
                            })
                            .when(dirty, |d| {
                                d.child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(c::yellow())
                                        .flex_none(),
                                )
                            })
                            .when(pinned, |d| {
                                d.child(
                                    div()
                                        .id(("editor-tab-unpin", tab.id))
                                        .ml_1()
                                        .px_1()
                                        .radius_control()
                                        .text_meta()
                                        .text_color(c::accent())
                                        .hover(|s| s.bg(c::element()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_pin_tab(ix, cx);
                                        }))
                                        .child("●"),
                                )
                            })
                            .when(!pinned, |d| {
                                d.child(
                                    div()
                                        .id(("editor-tab-close", tab.id))
                                        .ml_1()
                                        .p_0p5()
                                        .radius_control()
                                        .text_color(c::text_subtle())
                                        .hover(|s| s.bg(c::element()).text_color(c::text()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.request_close_tab(ix, window, cx);
                                        }))
                                        .child(Icon::new(IconName::Close).xsmall()),
                                )
                            })
                    })),
            )
            .when(self.active.is_some(), |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .px_1p5()
                        .gap_1()
                        .border_l_1()
                        .border_color(c::border())
                        .child(
                            Button::new("editor-split-side")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Frame)
                                .tooltip("Open to the Side / Toggle Split Editor (Ctrl+\\)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_active_to_side(cx);
                                })),
                        )
                        .child(
                            Button::new("editor-format")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ALargeSmall)
                                .tooltip("Format Document via LSP (Shift+Alt+F)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.format_active(window, cx);
                                })),
                        )
                        .child(
                            Button::new("editor-preview")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Eye)
                                .tooltip("Open Split Preview (Ctrl+Shift+V)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preview_active(cx);
                                })),
                        )
                        .child(
                            Button::new("editor-attach")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Bot)
                                .tooltip("Attach active file to Agent (@file)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.attach_active_to_agent(cx);
                                })),
                        )
                        .child(
                            Button::new("editor-copy-path")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip("Copy relative path")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_active_relative_path(cx);
                                })),
                        )
                        .when(self.tabs.len() > 1, |row| {
                            row.child(
                                Button::new("editor-close-others")
                                    .ghost()
                                    .xsmall()
                                    .label("Close Others")
                                    .tooltip("Close other saved tabs")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_other_tabs(window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("editor-reload")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .tooltip("Reload from disk")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reload_active(window, cx);
                                })),
                        )
                        .child(
                            Button::new("editor-save")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Check)
                                .tooltip(if active_dirty {
                                    "Save file (Ctrl+S) — unsaved changes"
                                } else {
                                    "Save file (Ctrl+S)"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_active(cx);
                                })),
                        ),
                )
            })
    }

    fn breadcrumb_bar(&self, tab: &EditorTab, cx: &mut Context<Self>) -> impl IntoElement {
        let segments = self.relative_segments(&tab.path);
        let seg_len = segments.len();
        let diff_stat = self
            .active_git_stat
            .as_ref()
            .filter(|(p, a, d)| p == &tab.path && (*a > 0 || *d > 0))
            .map(|(_, a, d)| (*a, *d));
        let hunk_count = self.active_hunks.len();
        let active_diag_count = self
            .diagnostics
            .get(&normalize_path(&tab.path))
            .map(Vec::len)
            .unwrap_or(0);
        h_flex()
            .row_compact()
            .flex_none()
            .px_3()
            .gap_1()
            .bg(c::editor_dark())
            .border_b_1()
            .border_color(c::border())
            .text_meta()
            .text_color(c::text_subtle())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .overflow_hidden()
                    .children(segments.into_iter().enumerate().flat_map(|(i, seg)| {
                        let is_last = i + 1 == seg_len;
                        let mut out: Vec<AnyElement> = Vec::new();
                        if i > 0 {
                            out.push(
                                Icon::new(IconName::ChevronRight)
                                    .xsmall()
                                    .text_color(c::text_subtle())
                                    .into_any_element(),
                            );
                        }
                        out.push(
                            div()
                                .when(is_last, |d| d.text_color(c::text_muted()).font_medium())
                                .child(seg)
                                .into_any_element(),
                        );
                        out
                    })),
            )
            .when_some(diff_stat, |row, (add, del)| {
                row.child(
                    h_flex()
                        .id("editor-breadcrumb-diff")
                        .gap_1()
                        .px_1p5()
                        .radius_control()
                        .bg(c::element())
                        .cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::OpenDiff)))
                        .when(add > 0, |d| {
                            d.child(div().text_color(c::green()).child(format!("+{add}")))
                        })
                        .when(del > 0, |d| {
                            d.child(div().text_color(c::red()).child(format!("-{del}")))
                        }),
                )
            })
            .when(hunk_count > 0, |row| {
                row.child(
                    h_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .id("editor-hunk-prev")
                                .px_1()
                                .radius_control()
                                .cursor_pointer()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.jump_hunk(false, window, cx);
                                }))
                                .child("↑"),
                        )
                        .child(
                            div()
                                .id("editor-hunk-next")
                                .px_1()
                                .radius_control()
                                .cursor_pointer()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.jump_hunk(true, window, cx);
                                }))
                                .child("↓"),
                        )
                        .child(
                            div()
                                .id("editor-hunk-revert")
                                .px_1p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_color(c::red())
                                .hover(|s| s.bg(c::element_hover()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.revert_active_hunk(window, cx);
                                }))
                                .child("Revert Hunk"),
                        ),
                )
            })
            .when(active_diag_count > 0, |row| {
                row.child(
                    h_flex()
                        .id("editor-breadcrumb-quickfix")
                        .px_1p5()
                        .radius_control()
                        .cursor_pointer()
                        .bg(c::element())
                        .text_color(c::yellow())
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(EditorEvent::RequestCodeActions);
                        }))
                        .child(format!("Fix ({active_diag_count})")),
                )
            })
            .child(
                h_flex()
                    .id("editor-breadcrumb-blame")
                    .px_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .text_color(c::text_subtle())
                    .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.blame_active_line(cx)))
                    .child(if self.blame_loading {
                        "Blame…"
                    } else {
                        "Blame"
                    }),
            )
            .child(
                h_flex()
                    .id("editor-breadcrumb-lang")
                    .gap_1()
                    .px_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_language_picker(cx)))
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(tab.language.hsla())
                            .flex_none(),
                    )
                    .child(tab.language.label),
            )
    }

    fn language_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.language_picker_open {
            return div().into_any_element();
        }
        let current = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.language.id)
            .unwrap_or("text");
        div()
            .absolute()
            .right_3()
            .top(px(62.))
            .w(px(220.))
            .max_h(px(340.))
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::elevated())
            .shadow_lg()
            .occlude()
            .p_1()
            .child(
                v_flex()
                    .id("language-picker-list")
                    .max_h(px(328.))
                    .overflow_y_scroll()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .justify_between()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("Select Language Mode")
                            .child(
                                div()
                                    .id("close-lang-picker")
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(c::text()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_language_picker(cx);
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            ),
                    )
                    .children(ALL_LANGUAGES.iter().copied().enumerate().map(|(ix, spec)| {
                        let selected = spec.id == current;
                        h_flex()
                            .id(("lang-opt", ix))
                            .px_2()
                            .py_1()
                            .gap_2()
                            .radius_control()
                            .text_meta()
                            .cursor_pointer()
                            .when(selected, |d| {
                                d.bg(c::element_selected()).text_color(c::text())
                            })
                            .when(!selected, |d| {
                                d.text_color(c::text_muted())
                                    .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_active_language(spec, cx);
                            }))
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(spec.hsla())
                                    .flex_none(),
                            )
                            .child(div().flex_1().child(spec.label))
                            .child(div().text_color(c::text_subtle()).child(spec.id))
                    })),
            )
            .into_any_element()
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::hud::{hud_badge, HudButton, HudMaterial, HudStage};

        let shortcut_chip = |keys: &'static str, desc: &'static str| {
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .h(px(28.))
                .px_2p5()
                .rounded(px(9.))
                .border_1()
                .border_color(c::border().opacity(0.55))
                .bg(HudMaterial::badge(c::surface(), c::accent(), 0.10))
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .truncate()
                        .child(desc),
                )
                .child(
                    div()
                        .font_family(crate::MONO)
                        .text_caption()
                        .font_medium()
                        .text_color(c::accent())
                        .flex_none()
                        .child(keys),
                )
        };

        let stage = HudStage::new(
            "Workspace",
            "Velum Code 2.0",
            format!(
                "Tree-sitter syntax highlighting across 36 languages · {}",
                c::theme_name()
            ),
        )
        .accent(c::accent())
        .badge(hud_badge("editor-empty-ready", "Ready", c::green(), false))
        .action(
            HudButton::new("empty-quick-open", "Quick Open")
                .icon(IconName::Search)
                .meta("Ctrl+P")
                .accent(c::accent())
                .primary()
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EditorEvent::OpenQuickFile);
                }))
                .build(),
        )
        .action(
            HudButton::new("empty-open-file", "Open File…")
                .icon(IconName::FileText)
                .accent(c::green())
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EditorEvent::OpenFilePicker);
                }))
                .build(),
        )
        .action(
            HudButton::new("empty-focus-agent", "Focus Agent")
                .icon(IconName::Bot)
                .accent(c::purple())
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EditorEvent::FocusAgent);
                }))
                .build(),
        )
        .build();

        v_flex()
            .flex_1()
            .size_full()
            .bg(HudMaterial::stage(
                c::editor_dark(),
                c::accent(),
                0.45,
                0.30,
            ))
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(560.))
                    .gap_3()
                    .child(crate::motion::appear_stagger(
                        "editor-empty-stage",
                        0,
                        40,
                        8.0,
                        div().child(stage),
                    ))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(crate::motion::appear_stagger(
                                "editor-empty-keys-0",
                                1,
                                40,
                                6.0,
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(shortcut_chip("Ctrl+P", "Quick Open"))
                                    .child(shortcut_chip("Ctrl+S", "Save"))
                                    .child(shortcut_chip("Ctrl+F", "Find")),
                            ))
                            .child(crate::motion::appear_stagger(
                                "editor-empty-keys-1",
                                2,
                                40,
                                6.0,
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(shortcut_chip("Ctrl+B", "Explorer"))
                                    .child(shortcut_chip("Ctrl+Shift+A", "Agent"))
                                    .child(shortcut_chip("Ctrl+`", "Terminal")),
                            )),
                    ),
            )
    }
}

impl Render for EditorPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(|t| t.banner.clone())
            .or_else(|| self.global_banner.clone());

        let gutter = GutterStyle::default()
            .with_line_number_color(c::text_placeholder())
            .with_active_line_number_color(c::text());

        let pending_close = self.pending_close_tab.and_then(|id| {
            self.tabs
                .iter()
                .enumerate()
                .find(|(_, t)| t.id == id)
                .map(|(ix, t)| (ix, t.title.clone()))
        });
        let blame_bar = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(|tab| {
                self.active_blame
                    .as_ref()
                    .filter(|(p, _, _)| p == &tab.path)
                    .map(|(_, line, text)| (*line, text.clone()))
            });

        v_flex()
            .relative()
            .size_full()
            .bg(c::editor_dark())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Focused)),
            )
            .when(self.is_focused_group, |d| {
                d.border_t_1().border_color(c::border_focused())
            })
            .when(!self.tabs.is_empty(), |d| d.child(self.tab_bar(cx)))
            .when_some(pending_close, |d, (ix, title)| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::yellow())
                        .text_meta()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(c::yellow()),
                        )
                        .child(
                            div().flex_1().text_color(c::text()).child(format!(
                                "Unsaved changes in {title} — save before closing?"
                            )),
                        )
                        .child(
                            Button::new("close-guard-save")
                                .primary()
                                .xsmall()
                                .label("Save & Close")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.save_and_close_tab(ix, window, cx);
                                })),
                        )
                        .child(
                            Button::new("close-guard-discard")
                                .ghost()
                                .xsmall()
                                .label("Discard")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_tab(ix, window, cx);
                                })),
                        )
                        .child(
                            Button::new("close-guard-cancel")
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_close_tab = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(self.rename_open, |d| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::accent())
                        .text_meta()
                        .child(
                            div()
                                .font_semibold()
                                .text_color(c::accent())
                                .child("Rename Symbol (F2):"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .max_w(px(320.))
                                .px_2()
                                .py_0p5()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::editor_dark())
                                .child(
                                    Textarea::new(&self.rename_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            Button::new("rename-apply")
                                .primary()
                                .xsmall()
                                .label("Rename")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_rename(window, cx);
                                })),
                        )
                        .child(
                            Button::new("rename-cancel")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_rename(window, cx);
                                })),
                        ),
                )
            })
            .when_some(banner, |d, (text, is_error)| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(if is_error { c::red() } else { c::border() })
                        .text_meta()
                        .text_color(if is_error { c::red() } else { c::text_muted() })
                        .child(div().flex_1().child(text))
                        .child(
                            div()
                                .id("dismiss-editor-banner")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.global_banner = None;
                                    if let Some(tab) =
                                        this.active.and_then(|ix| this.tabs.get_mut(ix))
                                    {
                                        tab.banner = None;
                                    }
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
            })
            .child(match self.active.and_then(|ix| self.tabs.get(ix)) {
                Some(tab) => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.breadcrumb_bar(tab, cx))
                    .when_some(self.signature_help.clone(), |d, sig| {
                        let active_param = sig
                            .active_parameter
                            .and_then(|ix| sig.parameters.get(ix))
                            .cloned();
                        d.child(
                            h_flex()
                                .px_3()
                                .py_1()
                                .gap_2()
                                .bg(c::surface())
                                .border_b_1()
                                .border_color(c::accent())
                                .text_meta()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_color(c::text())
                                        .truncate()
                                        .child(sig.label),
                                )
                                .when_some(active_param, |bar, param| {
                                    bar.child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .radius_control()
                                            .bg(c::element_selected())
                                            .font_family(MONO)
                                            .text_color(c::accent())
                                            .child(param),
                                    )
                                })
                                .when_some(sig.documentation, |bar, doc| {
                                    bar.child(
                                        div()
                                            .flex_1()
                                            .truncate()
                                            .text_color(c::text_muted())
                                            .child(doc),
                                    )
                                })
                                .child(
                                    div()
                                        .id("dismiss-sig-help")
                                        .cursor_pointer()
                                        .text_color(c::text_subtle())
                                        .hover(|s| s.text_color(c::text()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dismiss_signature_help(cx);
                                        }))
                                        .child(Icon::new(IconName::Close).xsmall()),
                                ),
                        )
                    })
                    .when_some(blame_bar, |d, (line, text)| {
                        d.child(
                            h_flex()
                                .px_3()
                                .py_0p5()
                                .gap_2()
                                .bg(c::surface())
                                .border_b_1()
                                .border_color(c::border())
                                .text_meta()
                                .child(
                                    div()
                                        .font_semibold()
                                        .text_color(c::accent())
                                        .child(format!("Blame L{line}")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(c::text_muted())
                                        .child(text),
                                )
                                .child(
                                    div()
                                        .id("dismiss-blame-bar")
                                        .cursor_pointer()
                                        .text_color(c::text_subtle())
                                        .hover(|s| s.text_color(c::text()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.active_blame = None;
                                            cx.notify();
                                        }))
                                        .child(Icon::new(IconName::Close).xsmall()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(c::editor_dark())
                            .child(
                                Editor::new(&tab.state)
                                    .bordered(false)
                                    .appearance(true)
                                    .gutter_style(gutter)
                                    .font_family(MONO)
                                    .text_size(px(self.font_size))
                                    .h_full()
                                    .w_full()
                                    .bg(c::editor_dark()),
                            ),
                    )
                    .into_any_element(),
                None => self.empty_state(cx).into_any_element(),
            })
            .child(self.language_picker(cx))
            .child(self.tab_context_menu_popover(cx))
    }
}

impl EditorPane {
    fn tab_context_menu_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(ix) = self.tab_context_menu else {
            return div().into_any_element();
        };
        let Some(tab) = self.tabs.get(ix) else {
            return div().into_any_element();
        };
        let path = tab.path.clone();
        let pinned = tab.pinned;
        let can_left = ix > 0;
        let can_right = ix + 1 < self.tabs.len();
        let rel = path
            .strip_prefix(Path::new(&self.workspace))
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        let row_btn = |id: &'static str, label: &'static str, danger: bool| {
            div()
                .id(id)
                .px_2()
                .py_1()
                .radius_control()
                .text_meta()
                .cursor_pointer()
                .text_color(if danger { c::red() } else { c::text_muted() })
                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                .child(label)
        };

        div()
            .absolute()
            .left_3()
            .top(px(36.))
            .w(px(195.))
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::elevated())
            .shadow_lg()
            .occlude()
            .p_1()
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .justify_between()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text())
                            .child(div().flex_1().truncate().child(tab.title.clone()))
                            .child(
                                div()
                                    .id("tab-ctx-close-menu")
                                    .cursor_pointer()
                                    .text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_tab_context_menu(cx);
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            ),
                    )
                    .child(
                        row_btn(
                            "tab-ctx-pin",
                            if pinned { "Unpin Tab" } else { "Pin Tab" },
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_pin_tab(ix, cx);
                        })),
                    )
                    .when(can_left, |d| {
                        d.child(
                            row_btn("tab-ctx-move-left", "Move Tab Left", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.move_tab(ix, -1, cx);
                                }),
                            ),
                        )
                    })
                    .when(can_right, |d| {
                        d.child(
                            row_btn("tab-ctx-move-right", "Move Tab Right", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.move_tab(ix, 1, cx);
                                }),
                            ),
                        )
                    })
                    .child(row_btn("tab-ctx-side", "Open to the Side", false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.tab_context_menu = None;
                            cx.emit(EditorEvent::OpenToSide(path.clone()));
                            cx.notify();
                        }),
                    ))
                    .child(
                        row_btn("tab-ctx-copy-rel", "Copy Relative Path", false).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.tab_context_menu = None;
                                cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                                cx.emit(EditorEvent::Notice {
                                    text: format!("Copied {rel}"),
                                    error: false,
                                });
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        row_btn("tab-ctx-close-others", "Close Other Tabs", false).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.active = Some(ix);
                                this.tab_context_menu = None;
                                this.close_other_tabs(window, cx);
                            }),
                        ),
                    )
                    .child(
                        row_btn("tab-ctx-close-saved", "Close Saved Tabs", false).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.tab_context_menu = None;
                                this.close_saved_tabs(window, cx);
                            }),
                        ),
                    )
                    .child(
                        row_btn("tab-ctx-close", "Close Tab", true).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.tab_context_menu = None;
                                this.request_close_tab(ix, window, cx);
                            },
                        )),
                    ),
            )
            .into_any_element()
    }
}

fn build_gutter_decorations(text: &str, hunks: &[GitHunk]) -> Vec<GutterDecoration> {
    if hunks.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let mut line_offsets = Vec::new();
    let mut offset = 0usize;
    for line in text.split('\n') {
        line_offsets.push((offset, offset + line.len()));
        offset += line.len() + 1;
    }
    let mut out = Vec::with_capacity(hunks.len());
    for hunk in hunks {
        let color = match hunk.kind {
            HunkKind::Added => c::green(),
            HunkKind::Modified => c::accent(),
            HunkKind::Deleted => c::red(),
        };
        if hunk.new_count == 0 {
            let line_ix = hunk
                .new_start
                .saturating_sub(1)
                .min(line_offsets.len().saturating_sub(1));
            let pos = line_offsets[line_ix].0;
            out.push(GutterDecoration::new(pos..pos).with_color(color));
        } else {
            let start_ix = hunk
                .new_start
                .saturating_sub(1)
                .min(line_offsets.len().saturating_sub(1));
            let end_ix = (start_ix + hunk.new_count.saturating_sub(1))
                .min(line_offsets.len().saturating_sub(1));
            let byte_start = line_offsets[start_ix].0;
            let byte_end = line_offsets[end_ix].1.max(byte_start);
            out.push(GutterDecoration::new(byte_start..byte_end).with_color(color));
        }
    }
    out
}

pub fn comment_delimiters(lang_id: &str) -> (&'static str, &'static str) {
    match lang_id {
        "lua" | "luau" | "sql" => ("-- ", ""),
        "python" | "bash" | "yaml" | "toml" | "ruby" | "elixir" | "cmake" | "make" => ("# ", ""),
        "html" | "xml" | "svg" | "markdown" => ("<!-- ", " -->"),
        "css" | "scss" => ("/* ", " */"),
        _ => ("// ", ""),
    }
}

pub fn toggle_line_comments(
    text: &str,
    start_line: usize,
    end_line: usize,
    lang_id: &str,
) -> String {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if lines.is_empty() {
        return text.to_owned();
    }
    let start = start_line.min(lines.len() - 1);
    let end = end_line.min(lines.len() - 1).max(start);
    let (open, close) = comment_delimiters(lang_id);
    let open_trimmed = open.trim();
    let close_trimmed = close.trim();

    let non_empty: Vec<usize> = (start..=end)
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    if non_empty.is_empty() {
        return text.to_owned();
    }

    let all_commented = non_empty.iter().all(|&i| {
        let t = lines[i].trim();
        t.starts_with(open_trimmed) && (close_trimmed.is_empty() || t.ends_with(close_trimmed))
    });

    if all_commented {
        for i in non_empty {
            let indent_len = lines[i].len() - lines[i].trim_start().len();
            let indent = lines[i][..indent_len].to_owned();
            let rest = &lines[i][indent_len..];
            let without_open = rest
                .strip_prefix(open)
                .or_else(|| rest.strip_prefix(open_trimmed))
                .unwrap_or(rest);
            let without_close = if close.is_empty() {
                without_open
            } else {
                without_open
                    .strip_suffix(close)
                    .or_else(|| without_open.strip_suffix(close_trimmed))
                    .unwrap_or(without_open)
            };
            lines[i] = format!("{indent}{without_close}");
        }
    } else {
        let min_indent_chars = non_empty
            .iter()
            .map(|&i| lines[i].chars().take_while(|c| c.is_whitespace()).count())
            .min()
            .unwrap_or(0);
        for i in non_empty {
            let split_byte = lines[i]
                .char_indices()
                .nth(min_indent_chars)
                .map(|(b, _)| b)
                .unwrap_or(lines[i].len());
            let (indent, rest) = lines[i].split_at(split_byte);
            lines[i] = format!("{indent}{open}{rest}{close}");
        }
    }

    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    out
}

pub fn move_lines(
    text: &str,
    start_line: usize,
    end_line: usize,
    up: bool,
) -> Option<(String, usize, usize)> {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if lines.is_empty() {
        return None;
    }
    let start = start_line.min(lines.len() - 1);
    let end = end_line.min(lines.len() - 1).max(start);

    let (new_start, new_end) = if up {
        if start == 0 {
            return None;
        }
        let above = lines.remove(start - 1);
        lines.insert(end, above);
        (start - 1, end - 1)
    } else {
        if end + 1 >= lines.len() {
            return None;
        }
        let below = lines.remove(end + 1);
        lines.insert(start, below);
        (start + 1, end + 1)
    };

    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    Some((out, new_start, new_end))
}

pub fn delete_lines(text: &str, start_line: usize, end_line: usize) -> (String, usize) {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if lines.is_empty() {
        return (String::new(), 0);
    }
    let start = start_line.min(lines.len() - 1);
    let end = end_line.min(lines.len() - 1).max(start);
    lines.drain(start..=end);
    let new_line = start.min(lines.len().saturating_sub(1));
    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    (out, new_line)
}

pub fn duplicate_lines(text: &str, start_line: usize, end_line: usize) -> (String, usize) {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if lines.is_empty() {
        return (text.to_owned(), 0);
    }
    let start = start_line.min(lines.len() - 1);
    let end = end_line.min(lines.len() - 1).max(start);
    let copy: Vec<String> = lines[start..=end].to_vec();
    let insert_at = end + 1;
    lines.splice(insert_at..insert_at, copy);
    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    (out, insert_at)
}

/// Computes the UTF-8 byte range spanning 0-based `start_line..=end_line` (inclusive).
pub fn line_range_byte_offsets(
    text: &str,
    start_line: usize,
    end_line: usize,
) -> std::ops::Range<usize> {
    let mut start_byte = 0usize;
    let mut end_byte = text.len();
    let mut offset = 0usize;
    for (idx, segment) in text.split_inclusive('\n').enumerate() {
        if idx == start_line {
            start_byte = offset;
        }
        let line_end = offset + segment.trim_end_matches(['\r', '\n']).len();
        if idx == end_line {
            end_byte = line_end;
            break;
        }
        offset += segment.len();
    }
    start_byte..end_byte.max(start_byte)
}

/// Finds the word under cursor (when `sel_start == sel_end`) or the next
/// occurrence of the selected token, returning `(byte_start, byte_end, is_initial_word)`.
pub fn find_next_occurrence(
    text: &str,
    sel_start: usize,
    sel_end: usize,
) -> Option<(usize, usize, bool)> {
    let len = text.len();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = text.as_bytes();
    if sel_start == sel_end {
        let mut idx = sel_start.min(len);
        if idx == len || !is_word(bytes[idx]) {
            if idx > 0 && is_word(bytes[idx - 1]) {
                idx -= 1;
            } else {
                return None;
            }
        }
        let mut start = idx;
        while start > 0 && is_word(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < len && is_word(bytes[end]) {
            end += 1;
        }
        return Some((start, end, true));
    }

    let needle = text.get(sel_start..sel_end)?;
    if needle.is_empty() {
        return None;
    }
    if let Some(rel) = text.get(sel_end..)?.find(needle) {
        let start = sel_end + rel;
        return Some((start, start + needle.len(), false));
    }
    if let Some(start) = text.get(..sel_start)?.find(needle) {
        return Some((start, start + needle.len(), false));
    }
    None
}

fn format_selection_ref(path: &Path, start_line: u32, end_line: u32) -> String {
    if start_line == end_line {
        format!("{}:L{start_line}", path.display())
    } else {
        format!("{}:L{start_line}-L{end_line}", path.display())
    }
}

fn word_at_position(text: &str, pos: Position) -> String {
    let Some(line) = text.lines().nth(pos.line as usize) else {
        return String::new();
    };
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let idx = (pos.character as usize).min(chars.len().saturating_sub(1));
    let is_ident = |ch: char| ch.is_alphanumeric() || ch == '_';
    if !is_ident(chars[idx]) {
        return String::new();
    }
    let mut start = idx;
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    chars[start..end].iter().collect()
}

fn normalize_path(path: &Path) -> PathBuf {
    crate::normalize_path_key(path)
}

fn read_text_file(path: PathBuf) -> Result<LoadedFile, String> {
    let meta =
        std::fs::metadata(&path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file.", path.display()));
    }
    if meta.len() > MAX_EDITOR_BYTES {
        let mb = meta.len() as f64 / (1024. * 1024.);
        return Err(format!(
            "{} is too large to open in the editor ({mb:.1} MB; limit 5 MB).",
            path.display()
        ));
    }
    let bytes =
        std::fs::read(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    let probe = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if probe.contains(&0) {
        return Err(format!(
            "{} appears to be a binary file and cannot be edited as text.",
            path.display()
        ));
    }
    let raw = String::from_utf8(bytes).map_err(|_| {
        format!(
            "{} is not valid UTF-8 and cannot be opened in the text editor.",
            path.display()
        )
    })?;
    let line_ending = LineEnding::detect(&raw);
    let text = if line_ending == LineEnding::Crlf {
        raw.replace("\r\n", "\n")
    } else {
        raw
    };
    let first_line = text.lines().next();
    let language = languages::detect_for_path(&path, first_line);
    Ok(LoadedFile {
        path,
        text,
        line_ending,
        language,
    })
}

/// Records a closed file path in the MRU reopen stack (deduplicated, capped at 32).
fn push_closed_tab(stack: &mut Vec<PathBuf>, path: PathBuf) {
    let key = normalize_path(&path);
    stack.retain(|existing| normalize_path(existing) != key);
    stack.push(path);
    if stack.len() > 32 {
        let excess = stack.len() - 32;
        stack.drain(..excess);
    }
}

#[cfg(test)]
mod tests {
    use super::LineEnding;

    #[test]
    fn line_ending_round_trip() {
        assert_eq!(LineEnding::detect("a\nb\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\r\n"), LineEnding::Crlf);
        assert_eq!(LineEnding::Crlf.apply("a\nb\n"), "a\r\nb\r\n");
        assert_eq!(LineEnding::Lf.apply("a\nb\n"), "a\nb\n");
    }

    #[test]
    fn computes_inline_hunks_and_reverts_cleanly() {
        let before = "line1\nline2\nline3\nline4\n";
        let after = "line1\nline2_mod\nline3\nline4\nline5\n";
        let hunks = super::compute_inline_hunks(before, after);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].removed_lines, vec!["line2"]);
        assert_eq!(hunks[0].added_lines, vec!["line2_mod"]);
        assert_eq!(hunks[1].added_lines, vec!["line5"]);
        let reverted_second = crate::diff_view::revert_hunk_in_text(after, &hunks[1]);
        assert_eq!(reverted_second, "line1\nline2_mod\nline3\nline4\n");
    }
}
