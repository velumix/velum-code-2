//! Zed-style workspace Project Explorer tree and fuzzy file index for Quick Open (Ctrl+P).
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::languages;
use crate::palette as c;

/// Cap for Quick Open indexing so massive monorepos stay instant.
const MAX_INDEXED_FILES: usize = 25_000;

/// Directories skipped by default in the explorer (unless "Show hidden" is toggled)
/// and skipped during Ctrl+P indexing.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".nuxt",
    ".turbo",
    ".cache",
    "obj",
];

#[derive(Clone, Debug)]
struct DirEntry {
    name: SharedString,
    path: PathBuf,
    is_dir: bool,
    ignored: bool,
}

#[derive(Clone)]
struct FlatRow {
    entry: DirEntry,
    depth: usize,
    expanded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CreateKind {
    File,
    Folder,
}

pub enum ExplorerEvent {
    OpenFile(PathBuf),
    OpenToSide(PathBuf),
    AttachToAgent(PathBuf),
    OpenQuickFile,
    FilesChanged,
    /// An outline symbol was clicked: open `path` at 1-based `(line, column)`.
    JumpTo {
        path: PathBuf,
        line: u32,
        column: u32,
    },
    /// A file or directory was renamed on disk.
    PathRenamed {
        from: PathBuf,
        to: PathBuf,
    },
    /// A file or directory was moved to the Recycle Bin.
    PathDeleted(PathBuf),
}

impl EventEmitter<ExplorerEvent> for FileExplorer {}

/// One live LSP symbol shown in the docked Outline panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineSymbol {
    pub name: SharedString,
    pub kind: SharedString,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
}

pub struct FileExplorer {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    cache: HashMap<PathBuf, Vec<DirEntry>>,
    loading: HashSet<PathBuf>,
    active_file: Option<PathBuf>,
    selected: Option<PathBuf>,
    focus_handle: FocusHandle,
    show_hidden: bool,
    creating: Option<CreateKind>,
    create_input: Entity<TextareaState>,
    renaming: Option<PathBuf>,
    rename_input: Entity<TextareaState>,
    deleting: Option<PathBuf>,
    outline_path: Option<PathBuf>,
    outline: Vec<OutlineSymbol>,
    outline_open: bool,
    /// Open right-click context menu `(path, is_dir)`.
    context_menu: Option<(PathBuf, bool)>,
    /// Live workspace git status badges keyed by forward-slash relative path.
    git_status: HashMap<String, char>,
    root_generation: u64,
    error: Option<String>,
    _sub: Subscription,
    _rename_sub: Subscription,
}

impl FileExplorer {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let create_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Relative path (e.g. src/foo.rs) — Enter")
        });
        let sub = cx.subscribe_in(
            &create_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.commit_create(window, cx);
                }
            },
        );
        let rename_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("New name — Enter to rename")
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
        let mut this = Self {
            root: root.clone(),
            expanded: HashSet::new(),
            cache: HashMap::new(),
            loading: HashSet::new(),
            active_file: None,
            selected: None,
            focus_handle: cx.focus_handle(),
            show_hidden: false,
            creating: None,
            create_input,
            renaming: None,
            rename_input,
            deleting: None,
            outline_path: None,
            outline: Vec::new(),
            outline_open: true,
            context_menu: None,
            git_status: HashMap::new(),
            root_generation: 0,
            error: None,
            _sub: sub,
            _rename_sub: rename_sub,
        };
        this.load_dir(root, cx);
        this.refresh_git_status(cx);
        this
    }

    fn begin_create(&mut self, kind: CreateKind, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_create_with_prefix(kind, "", window, cx);
    }

    fn begin_create_with_prefix(
        &mut self,
        kind: CreateKind,
        prefix: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.creating = Some(kind);
        self.context_menu = None;
        self.error = None;
        let initial = prefix.to_owned();
        self.create_input.update(cx, |s, cx| {
            s.set_value(initial, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.context_menu = None;
            cx.notify();
        }
    }

    fn cancel_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.creating = None;
        self.create_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn commit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.creating else {
            return;
        };
        let raw = self.create_input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            self.cancel_create(window, cx);
            return;
        }
        let rel = match validate_create_relative_path(&raw) {
            Ok(p) => p,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let target = self.root.join(&rel);
        let res = match kind {
            CreateKind::Folder => std::fs::create_dir_all(&target),
            CreateKind::File => {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if target.exists() {
                    Ok(())
                } else {
                    std::fs::write(&target, b"")
                }
            }
        };
        match res {
            Ok(()) => {
                self.creating = None;
                self.create_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.error = None;
                // Expand ancestors of the newly created item so it appears in the tree.
                let mut ancestor = target.parent();
                while let Some(dir) = ancestor {
                    if dir == self.root {
                        break;
                    }
                    self.expanded.insert(dir.to_path_buf());
                    ancestor = dir.parent();
                }
                self.refresh(cx);
                cx.emit(ExplorerEvent::FilesChanged);
                if kind == CreateKind::File {
                    cx.emit(ExplorerEvent::OpenFile(target));
                }
            }
            Err(err) => {
                self.error = Some(format!("Couldn't create {raw}: {err}"));
                cx.notify();
            }
        }
    }

    fn begin_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        if !path.exists() {
            return;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        self.renaming = Some(path);
        self.deleting = None;
        self.error = None;
        self.rename_input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.rename_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.renaming.clone() else {
            return;
        };
        let current = from
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let raw = self.rename_input.read(cx).value().to_owned();
        let new_name = match validate_rename_name(&raw, &current) {
            Ok(Some(name)) => name,
            Ok(None) => {
                self.cancel_rename(window, cx);
                return;
            }
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let Some(parent) = from.parent() else {
            return;
        };
        let to = parent.join(&new_name);
        let case_only = cfg!(windows)
            && from
                .to_string_lossy()
                .eq_ignore_ascii_case(&to.to_string_lossy());
        if !case_only && to.exists() {
            self.error = Some(format!("{new_name} already exists."));
            cx.notify();
            return;
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => {
                self.renaming = None;
                self.rename_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.error = None;
                self.selected = Some(to.clone());
                if self
                    .active_file
                    .as_ref()
                    .is_some_and(|active| normalize_path(active) == normalize_path(&from))
                {
                    self.active_file = Some(crate::strip_verbatim_prefix(&to));
                }
                // Drop cached state under the old path; refresh reloads it.
                self.expanded.retain(|p| !p.starts_with(&from));
                self.cache.retain(|p, _| !p.starts_with(&from));
                self.refresh(cx);
                cx.emit(ExplorerEvent::FilesChanged);
                cx.emit(ExplorerEvent::PathRenamed { from, to });
            }
            Err(err) => {
                self.error = Some(format!("Couldn't rename: {err}"));
                cx.notify();
            }
        }
    }

    fn begin_delete(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        if !path.exists() {
            return;
        }
        self.deleting = Some(path);
        self.renaming = None;
        self.error = None;
        cx.notify();
    }

    fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.deleting = None;
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.deleting.clone() else {
            return;
        };
        match move_to_recycle_bin(&path) {
            Ok(()) => {
                self.deleting = None;
                if self.selected.as_ref() == Some(&path) {
                    self.selected = None;
                }
                if self
                    .active_file
                    .as_ref()
                    .is_some_and(|active| *active == normalize_path(&path))
                {
                    self.active_file = None;
                }
                self.expanded.retain(|p| !p.starts_with(&path));
                self.cache.retain(|p, _| !p.starts_with(&path));
                self.refresh(cx);
                cx.emit(ExplorerEvent::FilesChanged);
                cx.emit(ExplorerEvent::PathDeleted(path));
            }
            Err(err) => {
                self.deleting = None;
                self.error = Some(err);
                cx.notify();
            }
        }
    }

    /// Replaces the docked Outline with live LSP symbols for `path`.
    pub fn set_outline(
        &mut self,
        path: Option<PathBuf>,
        symbols: Vec<OutlineSymbol>,
        cx: &mut Context<Self>,
    ) {
        self.outline_path = path.map(|p| normalize_path(&p));
        self.outline = symbols;
        cx.notify();
    }

    fn jump_to_symbol(&self, sym: &OutlineSymbol, cx: &mut Context<Self>) {
        let Some(path) = self.outline_path.clone() else {
            return;
        };
        cx.emit(ExplorerEvent::JumpTo {
            path,
            line: sym.line,
            column: sym.column,
        });
    }

    /// Keyboard tree navigation (`Up`/`Down`/`Left`/`Right`/`Enter`/`F2`/`Delete`/`Esc`).
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.creating.is_some() {
                self.cancel_create(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.renaming.is_some() {
                self.cancel_rename(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.deleting.is_some() {
                self.cancel_delete(cx);
                cx.stop_propagation();
                return;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if self.creating.is_some() || self.renaming.is_some() {
            return;
        }
        match key {
            "up" | "down" => {
                let rows = self.flatten_rows();
                if rows.is_empty() {
                    return;
                }
                let cur = self
                    .selected
                    .as_ref()
                    .and_then(|sel| rows.iter().position(|r| r.entry.path == *sel));
                let next = match (cur, key == "down") {
                    (Some(i), true) => (i + 1).min(rows.len() - 1),
                    (Some(i), false) => i.saturating_sub(1),
                    (None, _) => 0,
                };
                self.selected = Some(rows[next].entry.path.clone());
                cx.stop_propagation();
                cx.notify();
            }
            "right" => {
                if let Some(sel) = self.selected.clone() {
                    if sel.is_dir() && !self.expanded.contains(&sel) {
                        self.toggle_dir(sel, cx);
                        cx.stop_propagation();
                    }
                }
            }
            "left" => {
                if let Some(sel) = self.selected.clone() {
                    if sel.is_dir() && self.expanded.contains(&sel) {
                        self.toggle_dir(sel, cx);
                    } else if let Some(parent) = sel.parent() {
                        if parent.starts_with(&self.root) && parent != self.root {
                            self.selected = Some(parent.to_path_buf());
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                }
            }
            "enter" => {
                if let Some(sel) = self.selected.clone() {
                    if sel.is_dir() {
                        self.toggle_dir(sel, cx);
                    } else {
                        cx.emit(ExplorerEvent::OpenFile(sel));
                    }
                    cx.stop_propagation();
                }
            }
            "f2" => {
                self.begin_rename(window, cx);
                cx.stop_propagation();
            }
            "delete" => {
                self.begin_delete(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        cx.notify();
    }

    fn reveal_active_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_file.clone() else {
            return;
        };
        let Some((resolved_target, ancestors)) = resolve_reveal_ancestors(&self.root, &target)
        else {
            return;
        };
        for dir in ancestors {
            self.expanded.insert(dir.clone());
            if !self.cache.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        self.selected = Some(resolved_target);
        cx.notify();
    }

    fn duplicate_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !path.is_file() {
            return;
        }
        let dest = next_duplicate_path(&path);
        match std::fs::copy(&path, &dest) {
            Ok(_) => {
                self.selected = Some(dest.clone());
                self.refresh(cx);
                cx.emit(ExplorerEvent::FilesChanged);
                cx.emit(ExplorerEvent::OpenFile(dest));
            }
            Err(err) => {
                self.error = Some(format!("Duplicate failed: {err}"));
                cx.notify();
            }
        }
    }

    fn refresh_git_status(&mut self, cx: &mut Context<Self>) {
        let root = self.root.display().to_string();
        let gen = self.root_generation;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::diff_view::workspace_git_status_map(&root));
        });
        cx.spawn(async move |this, cx| {
            let Ok(map) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.root_generation != gen {
                    return;
                }
                this.git_status = map;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.root == root && self.cache.contains_key(&root) {
            return;
        }
        self.root_generation = self.root_generation.wrapping_add(1);
        self.root = root.clone();
        self.expanded.clear();
        self.cache.clear();
        self.loading.clear();
        self.git_status.clear();
        self.error = None;
        self.load_dir(root, cx);
        self.refresh_git_status(cx);
        cx.notify();
    }

    pub fn set_active_file(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.active_file = path.map(|p| crate::strip_verbatim_prefix(&p));
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut dirs: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        dirs.push(self.root.clone());
        self.cache.clear();
        self.loading.clear();
        for dir in dirs {
            self.load_dir(dir, cx);
        }
        self.refresh_git_status(cx);
        cx.notify();
    }

    fn toggle_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path.clone());
            if !self.cache.contains_key(&path) {
                self.load_dir(path, cx);
            }
        }
        cx.notify();
    }

    fn load_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.loading.insert(dir.clone()) {
            return;
        }
        let gen = self.root_generation;
        let root = self.root.clone();
        let target = dir.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_dir_sorted(&root, &target));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.root_generation != gen {
                    return;
                }
                this.loading.remove(&dir);
                match result {
                    Ok(entries) => {
                        this.cache.insert(dir, entries);
                        this.error = None;
                    }
                    Err(err) => {
                        if dir == this.root {
                            this.error = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn flatten_rows(&self) -> Vec<FlatRow> {
        let mut out = Vec::new();
        self.collect_rows(&self.root, 0, &mut out);
        out
    }

    fn collect_rows(&self, dir: &Path, depth: usize, out: &mut Vec<FlatRow>) {
        let Some(entries) = self.cache.get(dir) else {
            return;
        };
        for entry in entries {
            if !self.show_hidden && entry.ignored {
                continue;
            }
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            out.push(FlatRow {
                entry: entry.clone(),
                depth,
                expanded,
            });
            if expanded {
                self.collect_rows(&entry.path, depth + 1, out);
            }
        }
    }
}

impl Render for FileExplorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.flatten_rows();
        let root_name = self
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("WORKSPACE")
            .to_ascii_uppercase();

        v_flex()
            .relative()
            .size_full()
            .bg(c::surface())
            .child(
                h_flex()
                    .h(px(30.))
                    .flex_none()
                    .px_2p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(root_name),
                    )
                    .child(
                        Button::new("explorer-new-file")
                            .ghost()
                            .xsmall()
                            .icon(IconName::File)
                            .tooltip("New file")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_create(CreateKind::File, window, cx);
                            })),
                    )
                    .child(
                        Button::new("explorer-new-folder")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Folder)
                            .tooltip("New folder")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_create(CreateKind::Folder, window, cx);
                            })),
                    )
                    .child(
                        Button::new("explorer-quick-open")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Search)
                            .tooltip("Quick Open File (Ctrl+P)")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ExplorerEvent::OpenQuickFile);
                            })),
                    )
                    .child(
                        Button::new("explorer-toggle-hidden")
                            .ghost()
                            .xsmall()
                            .icon(if self.show_hidden {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            })
                            .tooltip(if self.show_hidden {
                                "Hide ignored & build directories"
                            } else {
                                "Show ignored & build directories"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_hidden = !this.show_hidden;
                                cx.notify();
                            })),
                    )
                    .when(self.active_file.is_some(), |bar| {
                        bar.child(
                            Button::new("explorer-reveal-active")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .tooltip("Reveal active file in explorer")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reveal_active_file(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("explorer-collapse-all")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minimize)
                            .tooltip("Collapse all folders")
                            .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
                    )
                    .child(
                        Button::new("explorer-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh files")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .when_some(self.creating, |d, kind| {
                d.child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .bg(c::editor_dark())
                        .border_b_1()
                        .border_color(c::accent())
                        .child(
                            Icon::new(match kind {
                                CreateKind::File => IconName::File,
                                CreateKind::Folder => IconName::Folder,
                            })
                            .xsmall()
                            .text_color(c::accent()),
                        )
                        .child(
                            div().flex_1().child(
                                Textarea::new(&self.create_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                        )
                        .child(
                            Button::new("explorer-create-cancel")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_create(window, cx);
                                })),
                        ),
                )
            })
            .when_some(self.renaming.clone(), |d, _| {
                d.child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .bg(c::editor_dark())
                        .border_b_1()
                        .border_color(c::accent())
                        .child(
                            Icon::new(IconName::Replace)
                                .xsmall()
                                .text_color(c::accent()),
                        )
                        .child(
                            div().flex_1().child(
                                Textarea::new(&self.rename_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                        )
                        .child(
                            Button::new("explorer-rename-cancel")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Cancel rename")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_rename(window, cx);
                                })),
                        ),
                )
            })
            .when_some(self.deleting.clone(), |d, path| {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("item")
                    .to_owned();
                d.child(
                    v_flex()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .bg(c::editor_dark())
                        .border_b_1()
                        .border_color(c::red())
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text())
                                .child(format!("Delete \"{name}\"?")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("It will be moved to the Recycle Bin."),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("explorer-delete-confirm")
                                        .danger()
                                        .xsmall()
                                        .icon(IconName::Delete)
                                        .label("Delete")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_delete(cx);
                                        })),
                                )
                                .child(
                                    Button::new("explorer-delete-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_delete(cx);
                                        })),
                                ),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(c::red())
                        .child(err),
                )
            })
            .child(
                v_flex()
                    .id("explorer-tree")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .gap_0p5()
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(Self::key_down))
                    .children(rows.into_iter().enumerate().map(|(ix, row)| {
                        let path = row.entry.path.clone();
                        let ctx_path = path.clone();
                        let attach_path = path.clone();
                        let rename_path = path.clone();
                        let delete_path = path.clone();
                        let rel_copy = path
                            .strip_prefix(&self.root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        let is_dir = row.entry.is_dir;
                        let is_active = !is_dir
                            && self.active_file.as_ref().is_some_and(|active| {
                                normalize_path(active) == normalize_path(&path)
                            });
                        let is_selected = self
                            .selected
                            .as_ref()
                            .is_some_and(|selected| *selected == path);
                        let indent = px(6. + (row.depth as f32) * 14.);
                        let lang_color = if is_dir {
                            c::accent()
                        } else {
                            languages::detect_for_path(&path, None).hsla()
                        };
                        let git_code = self.git_status.get(&rel_copy).copied();
                        let git_badge = git_code.map(|code| {
                            let color = match code {
                                'A' | 'U' => c::green(),
                                'D' => c::red(),
                                _ => c::yellow(),
                            };
                            (code.to_string(), color)
                        });
                        let name_color = if let Some((_, badge_color)) = &git_badge {
                            *badge_color
                        } else if is_active {
                            c::text()
                        } else if row.entry.ignored {
                            c::text_placeholder()
                        } else {
                            c::text_muted()
                        };

                        h_flex()
                            .id(("tree-row", ix))
                            .h(px(24.))
                            .pl(indent)
                            .pr_1()
                            .gap_1p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .when(is_active || is_selected, |d| d.bg(c::element_selected()))
                            .when(!is_active && !is_selected, |d| {
                                d.hover(|s| s.bg(c::element_hover()))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.context_menu = None;
                                this.selected = Some(path.clone());
                                this.focus_handle.focus(window, cx);
                                if is_dir {
                                    this.toggle_dir(path.clone(), cx);
                                } else {
                                    cx.emit(ExplorerEvent::OpenFile(path.clone()));
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, _, _, cx| {
                                    this.selected = Some(ctx_path.clone());
                                    this.context_menu = Some((ctx_path.clone(), is_dir));
                                    cx.notify();
                                }),
                            )
                            .child(if is_dir {
                                Icon::new(if row.expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .text_color(c::text_placeholder())
                                .into_any_element()
                            } else {
                                div().w(px(12.)).flex_none().into_any_element()
                            })
                            .child(if is_dir {
                                if let Some(icon_path) = crate::extensions::resolve_folder_icon(
                                    &row.entry.name,
                                    row.expanded,
                                ) {
                                    img(icon_path)
                                        .size(px(15.))
                                        .object_fit(ObjectFit::Contain)
                                        .flex_none()
                                        .into_any_element()
                                } else {
                                    Icon::new(if row.expanded {
                                        IconName::FolderOpen
                                    } else {
                                        IconName::Folder
                                    })
                                    .xsmall()
                                    .text_color(c::accent())
                                    .into_any_element()
                                }
                            } else if let Some(icon_path) =
                                crate::extensions::resolve_file_icon(&row.entry.path)
                            {
                                img(icon_path)
                                    .size(px(15.))
                                    .object_fit(ObjectFit::Contain)
                                    .flex_none()
                                    .into_any_element()
                            } else {
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(lang_color)
                                    .flex_none()
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(name_color)
                                    .child(row.entry.name),
                            )
                            .when_some(git_badge, |d, (code, color)| {
                                d.child(
                                    div().px_0p5().font_semibold().text_color(color).child(code),
                                )
                            })
                            .when(is_selected, |d| {
                                d.child(
                                    div()
                                        .id(("tree-copy", ix))
                                        .p_0p5()
                                        .rounded_sm()
                                        .text_color(c::text_placeholder())
                                        .hover(|s| s.bg(c::element()).text_color(c::text()))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                rel_copy.clone(),
                                            ));
                                        }))
                                        .child(Icon::new(IconName::Copy).xsmall()),
                                )
                                .child(
                                    div()
                                        .id(("tree-rename", ix))
                                        .p_0p5()
                                        .rounded_sm()
                                        .text_color(c::text_placeholder())
                                        .hover(|s| s.bg(c::element()).text_color(c::text()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.selected = Some(rename_path.clone());
                                            this.begin_rename(window, cx);
                                        }))
                                        .child(Icon::new(IconName::Replace).xsmall()),
                                )
                                .child(
                                    div()
                                        .id(("tree-delete", ix))
                                        .p_0p5()
                                        .rounded_sm()
                                        .text_color(c::text_placeholder())
                                        .hover(|s| s.bg(c::element()).text_color(c::red()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.selected = Some(delete_path.clone());
                                            this.begin_delete(cx);
                                        }))
                                        .child(Icon::new(IconName::Delete).xsmall()),
                                )
                                .child(
                                    div()
                                        .id(("tree-attach", ix))
                                        .px_1()
                                        .rounded_sm()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .hover(|s| s.bg(c::element()).text_color(c::accent()))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.emit(ExplorerEvent::AttachToAgent(
                                                attach_path.clone(),
                                            ));
                                        }))
                                        .child("@"),
                                )
                            })
                    })),
            )
            .child(
                v_flex()
                    .flex_none()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .id("outline-header")
                            .h(px(26.))
                            .px_2()
                            .gap_1()
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.outline_open = !this.outline_open;
                                cx.notify();
                            }))
                            .child(
                                Icon::new(if self.outline_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .text_color(c::text_placeholder()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("OUTLINE"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(self.outline.len().to_string()),
                            ),
                    )
                    .when(self.outline_open, |d| {
                        d.child(
                            v_flex()
                                .id("outline-list")
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .p_1()
                                .gap_0p5()
                                .when(self.outline.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .text_xs()
                                            .text_color(c::text_placeholder())
                                            .child(if self.outline_path.is_some() {
                                                "No symbols in this file"
                                            } else {
                                                "Open a file to see its symbols"
                                            }),
                                    )
                                })
                                .children(self.outline.iter().enumerate().map(|(ix, sym)| {
                                    let name = sym.name.clone();
                                    let kind = sym.kind.clone();
                                    let click_name = name.clone();
                                    let click_kind = kind.clone();
                                    let line = sym.line;
                                    let column = sym.column;
                                    h_flex()
                                        .id(("outline-row", ix))
                                        .h(px(22.))
                                        .px_2()
                                        .gap_1p5()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_xs()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let sym = OutlineSymbol {
                                                name: click_name.clone(),
                                                kind: click_kind.clone(),
                                                line,
                                                column,
                                            };
                                            this.jump_to_symbol(&sym, cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(32.))
                                                .flex_none()
                                                .text_color(c::accent())
                                                .child(kind),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c::text_muted())
                                                .child(name),
                                        )
                                })),
                        )
                    }),
            )
            .when_some(self.context_menu.clone(), |d, (path, is_dir)| {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("item")
                    .to_owned();
                let rel = path
                    .strip_prefix(&self.root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let dir_prefix = if is_dir {
                    format!("{rel}/")
                } else {
                    path.parent()
                        .and_then(|p| p.strip_prefix(&self.root).ok())
                        .map(|p| {
                            let s = p.to_string_lossy().replace('\\', "/");
                            if s.is_empty() {
                                String::new()
                            } else {
                                format!("{s}/")
                            }
                        })
                        .unwrap_or_default()
                };
                let open_path = path.clone();
                let side_path = path.clone();
                let attach_path = path.clone();
                let rename_path = path.clone();
                let reveal_path = path.clone();
                let delete_path = path.clone();
                let file_prefix = dir_prefix.clone();
                let folder_prefix = dir_prefix;

                let menu_row = |id: &'static str, label: &'static str, danger: bool| {
                    div()
                        .id(id)
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(if danger { c::red() } else { c::text_muted() })
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .child(label)
                };

                d.child(
                    div()
                        .absolute()
                        .left_2()
                        .right_2()
                        .top(px(34.))
                        .rounded_md()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::surface())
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
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(div().flex_1().truncate().child(name))
                                        .child(
                                            div()
                                                .id("exp-ctx-close")
                                                .cursor_pointer()
                                                .text_color(c::text_placeholder())
                                                .hover(|s| s.text_color(c::text()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.close_context_menu(cx);
                                                }))
                                                .child(Icon::new(IconName::Close).xsmall()),
                                        ),
                                )
                                .when(!is_dir, |m| {
                                    m.child(menu_row("exp-ctx-open", "Open", false).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.context_menu = None;
                                            cx.emit(ExplorerEvent::OpenFile(open_path.clone()));
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        menu_row("exp-ctx-side", "Open to the Side", false)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.context_menu = None;
                                                cx.emit(ExplorerEvent::OpenToSide(
                                                    side_path.clone(),
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        menu_row("exp-ctx-attach", "Attach @file to Agent", false)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.context_menu = None;
                                                cx.emit(ExplorerEvent::AttachToAgent(
                                                    attach_path.clone(),
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(menu_row("exp-ctx-new-file", "New File…", false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.begin_create_with_prefix(
                                            CreateKind::File,
                                            &file_prefix,
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                                .child(
                                    menu_row("exp-ctx-new-folder", "New Folder…", false).on_click(
                                        cx.listener(move |this, _, window, cx| {
                                            this.begin_create_with_prefix(
                                                CreateKind::Folder,
                                                &folder_prefix,
                                                window,
                                                cx,
                                            );
                                        }),
                                    ),
                                )
                                .when(!is_dir, |m| {
                                    let dup_path = path.clone();
                                    m.child(
                                        menu_row("exp-ctx-duplicate", "Duplicate", false).on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.context_menu = None;
                                                this.duplicate_file(dup_path.clone(), cx);
                                            }),
                                        ),
                                    )
                                })
                                .child(menu_row("exp-ctx-rename", "Rename (F2)", false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.context_menu = None;
                                        this.selected = Some(rename_path.clone());
                                        this.begin_rename(window, cx);
                                    }),
                                ))
                                .child(
                                    menu_row("exp-ctx-copy", "Copy Relative Path", false).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.context_menu = None;
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                rel.clone(),
                                            ));
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(
                                    menu_row("exp-ctx-reveal", "Reveal in File Explorer", false)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.context_menu = None;
                                            reveal_in_os_explorer(&reveal_path, is_dir);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    menu_row("exp-ctx-delete", "Delete (Recycle Bin)", true)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.context_menu = None;
                                            this.selected = Some(delete_path.clone());
                                            this.begin_delete(cx);
                                        })),
                                ),
                        ),
                )
            })
    }
}

fn reveal_in_os_explorer(path: &Path, is_dir: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let clean = crate::strip_verbatim_prefix(path);
        let mut cmd = std::process::Command::new("explorer.exe");
        if is_dir {
            cmd.arg(&clean);
        } else {
            let escaped = clean.display().to_string().replace('"', "");
            cmd.raw_arg(format!("/select,\"{escaped}\""));
        }
        let _ = cmd.creation_flags(0x0800_0000).spawn();
    }
    #[cfg(not(windows))]
    {
        let target = if is_dir {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

/// Validates a relative path entered in Explorer's New File / New Folder input
/// so `../` or absolute paths cannot escape the workspace root.
fn validate_create_relative_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Path cannot be empty.".into());
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err("Enter a path relative to the workspace root.".into());
    }
    let mut clean = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            std::path::Component::Normal(seg) => clean.push(seg),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                return Err(
                    "Path cannot escape the workspace root (avoid '..' or drive paths).".into(),
                );
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Path cannot be empty.".into());
    }
    Ok(clean)
}

/// Resolves an active file path (which may carry a Windows `\\?\` prefix or
/// differing drive casing) against `root`, returning the root-anchored target
/// and ordered ancestor directories to expand from top to bottom.
fn resolve_reveal_ancestors(root: &Path, target: &Path) -> Option<(PathBuf, Vec<PathBuf>)> {
    let root_key = crate::normalize_path_key(root);
    let target_key = crate::normalize_path_key(target);
    let rel_key = target_key.strip_prefix(&root_key).ok()?;
    let rel_depth = rel_key.components().count();
    if rel_depth == 0 {
        return None;
    }
    let clean_target = crate::strip_verbatim_prefix(target);
    let target_comps: Vec<_> = clean_target.components().collect();
    if target_comps.len() < rel_depth {
        return None;
    }
    let tail = &target_comps[target_comps.len() - rel_depth..];
    let mut cur = root.to_path_buf();
    let mut ancestors = Vec::new();
    for (ix, comp) in tail.iter().enumerate() {
        cur.push(comp.as_os_str());
        if ix + 1 < tail.len() {
            ancestors.push(cur.clone());
        }
    }
    Some((cur, ancestors))
}

/// Validates an inline rename field: `Ok(None)` means "unchanged", `Ok(Some)`
/// is the new file name, and `Err` explains why it can't be used.
fn validate_rename_name(raw: &str, current: &str) -> Result<Option<String>, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == current {
        return Ok(None);
    }
    if raw.contains(['/', '\\']) {
        return Err("Enter a name only, not a path.".into());
    }
    if raw == "." || raw == ".." {
        return Err("That name is reserved.".into());
    }
    Ok(Some(raw.to_owned()))
}

/// Moves `path` to the OS Recycle Bin on Windows; elsewhere it moves it into
/// a local trash folder instead of deleting it outright.
fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} no longer exists.", path.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::Win32::UI::Shell::{SHFileOperationW, FO_DELETE, SHFILEOPSTRUCTW};

        // SHFileOperationW wants a double-null-terminated UTF-16 path.
        let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
        from.extend([0, 0]);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: windows::core::PCWSTR(from.as_ptr()),
            // FOF_ALLOWUNDO (Recycle Bin) | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI.
            fFlags: 0x40 | 0x10 | 0x4 | 0x400,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        if code == 0 {
            Ok(())
        } else {
            Err(format!(
                "Couldn't move {} to the Recycle Bin (code {code}).",
                path.display()
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let trash = std::env::temp_dir().join("velum-trash");
        std::fs::create_dir_all(&trash).map_err(|e| format!("Couldn't open trash: {e}"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".into());
        let target = trash.join(format!("{stamp}-{name}"));
        std::fs::rename(path, &target).map_err(|e| format!("Couldn't move to trash: {e}"))
    }
}

fn is_ignored_entry(name: &str, is_dir: bool) -> bool {
    is_dir && IGNORED_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

/// Converts a gitignore / file-filter glob (`**`, `*`, `?`) into a regex fragment.
pub(crate) fn glob_to_regex(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        out.push_str("(?:.*/)?");
                        i += 3;
                    } else {
                        out.push_str(".*");
                        i += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            '.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(chars[i]);
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

#[derive(Clone)]
struct GitIgnoreRule {
    /// Trailing-slash relative prefix of the `.gitignore` directory, or empty for root.
    base_prefix: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    regex: regex::Regex,
}

#[derive(Clone, Default)]
pub(crate) struct GitIgnoreRules {
    rules: Vec<GitIgnoreRule>,
}

impl GitIgnoreRules {
    pub(crate) fn push_gitignore_str(&mut self, base_rel: &str, contents: &str) {
        let base_prefix = if base_rel.is_empty() {
            String::new()
        } else {
            format!("{}/", base_rel.trim_matches('/'))
        };
        for raw_line in contents.lines() {
            let line = raw_line.trim_end_matches('\r');
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (negated, mut pat) = if let Some(rest) = trimmed.strip_prefix('!') {
                (true, rest)
            } else if let Some(rest) = trimmed.strip_prefix(r"\#") {
                (false, rest)
            } else if let Some(rest) = trimmed.strip_prefix(r"\!") {
                (false, rest)
            } else {
                (false, trimmed)
            };
            let dir_only = pat.ends_with('/');
            if dir_only {
                pat = pat.trim_end_matches('/');
            }
            let leading_slash = pat.starts_with('/');
            if leading_slash {
                pat = pat.trim_start_matches('/');
            }
            if pat.is_empty() {
                continue;
            }
            let anchored = leading_slash || pat.contains('/');
            let expr = format!("^{}$", glob_to_regex(pat));
            if let Ok(regex) = regex::RegexBuilder::new(&expr)
                .case_insensitive(cfg!(windows))
                .build()
            {
                self.rules.push(GitIgnoreRule {
                    base_prefix: base_prefix.clone(),
                    negated,
                    dir_only,
                    anchored,
                    regex,
                });
            }
        }
    }

    fn push_dir_file(&mut self, root: &Path, dir: &Path) {
        let gi = dir.join(".gitignore");
        let Ok(contents) = std::fs::read_to_string(&gi) else {
            return;
        };
        let base_rel = dir
            .strip_prefix(root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        self.push_gitignore_str(&base_rel, &contents);
    }

    /// Loads `.gitignore` rules from `root` down through every ancestor directory of `dir`.
    fn load_for_dir(root: &Path, dir: &Path) -> Self {
        let mut rules = Self::default();
        let Ok(rel) = dir.strip_prefix(root) else {
            rules.push_dir_file(root, root);
            return rules;
        };
        let mut cur = root.to_path_buf();
        rules.push_dir_file(root, &cur);
        for comp in rel.components() {
            cur.push(comp);
            rules.push_dir_file(root, &cur);
        }
        rules
    }

    pub(crate) fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            let sub = if rule.base_prefix.is_empty() {
                rel_path
            } else if let Some(rest) = rel_path.strip_prefix(&rule.base_prefix) {
                rest
            } else {
                continue;
            };
            let target = if rule.anchored {
                sub
            } else {
                sub.rsplit('/').next().unwrap_or(sub)
            };
            if rule.regex.is_match(target) {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

fn read_dir_sorted(root: &Path, dir: &Path) -> Result<Vec<DirEntry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("Couldn't list {}: {e}", dir.display()))?;
    let gitignore = GitIgnoreRules::load_for_dir(root, dir);
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let ignored = is_ignored_entry(&name, is_dir) || gitignore.is_ignored(&rel, is_dir);
        entries.push(DirEntry {
            name: name.into(),
            path,
            is_dir,
            ignored,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

fn sort_entries(entries: &mut [DirEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
}

fn normalize_path(path: &Path) -> PathBuf {
    crate::normalize_path_key(path)
}

/// One workspace file indexed for Quick Open (`Ctrl+P`).
#[derive(Clone, Debug)]
pub struct IndexedFile {
    pub rel: String,
    pub path: PathBuf,
}

/// Recursively collects workspace source files off the UI thread, skipping
/// `.git`, build directories, and paths matched by `.gitignore` files.
pub fn index_workspace_files(root: &Path) -> Vec<IndexedFile> {
    let mut out = Vec::new();
    let mut root_rules = GitIgnoreRules::default();
    root_rules.push_dir_file(root, root);
    let mut stack = vec![(root.to_path_buf(), root_rules)];
    while let Some((dir, rules)) = stack.pop() {
        if out.len() >= MAX_INDEXED_FILES {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for item in rd.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if is_ignored_entry(&name, is_dir) || rules.is_ignored(&rel, is_dir) {
                continue;
            }
            if is_dir {
                let mut child_rules = rules.clone();
                child_rules.push_dir_file(root, &path);
                subdirs.push((path, child_rules));
            } else {
                out.push(IndexedFile { rel, path });
                if out.len() >= MAX_INDEXED_FILES {
                    break;
                }
            }
        }
        stack.extend(subdirs);
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// Fuzzy-ranks workspace files against `query`, returning up to `limit` best matches.
pub fn filter_files<'a>(
    files: &'a [IndexedFile],
    query: &str,
    limit: usize,
) -> Vec<&'a IndexedFile> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return files.iter().take(limit).collect();
    }
    let mut scored: Vec<(i32, &'a IndexedFile)> = files
        .iter()
        .filter_map(|file| fuzzy_score(&q, &file.rel).map(|score| (score, file)))
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.rel.len().cmp(&b.1.rel.len()))
    });
    scored.into_iter().take(limit).map(|(_, f)| f).collect()
}

/// Like [`filter_files`], but when `query` is empty surfaces files whose paths appear in
/// `priority_paths` first (preserving their order and deduplicating) even if they sit past
/// `limit` in `files`.
pub fn filter_files_with_priority<'a>(
    files: &'a [IndexedFile],
    query: &str,
    priority_paths: &[PathBuf],
    limit: usize,
) -> Vec<&'a IndexedFile> {
    if query.trim().is_empty() {
        let mut out: Vec<&'a IndexedFile> = Vec::with_capacity(limit.min(files.len()));
        for path in priority_paths {
            if out.len() >= limit {
                break;
            }
            if out.iter().any(|existing| &existing.path == path) {
                continue;
            }
            if let Some(file) = files.iter().find(|f| &f.path == path) {
                out.push(file);
            }
        }
        for file in files {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|existing| existing.path == file.path) {
                out.push(file);
            }
        }
        return out;
    }
    filter_files(files, query, limit)
}

fn fuzzy_score(query: &str, rel_path: &str) -> Option<i32> {
    let lower = rel_path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if file_name == query {
        return Some(10_000);
    }
    if file_name.starts_with(query) {
        return Some(8_000 - file_name.len() as i32);
    }
    if let Some(pos) = file_name.find(query) {
        return Some(6_000 - (pos as i32) * 10 - file_name.len() as i32);
    }
    if let Some(pos) = lower.find(query) {
        return Some(4_000 - (pos as i32) * 5 - lower.len() as i32);
    }
    // Subsequence match across the full relative path.
    let mut score = 2_000i32;
    let mut last_match: Option<usize> = None;
    let mut chars = lower.char_indices();
    for qc in query.chars() {
        let mut found = None;
        for (idx, hc) in chars.by_ref() {
            if hc == qc {
                found = Some(idx);
                break;
            }
        }
        let idx = found?;
        if let Some(prev) = last_match {
            if idx == prev + 1 {
                score += 25;
            } else {
                score -= (idx - prev).min(40) as i32;
            }
        }
        last_match = Some(idx);
    }
    Some(score - lower.len() as i32)
}

/// Computes a non-colliding sibling filename for Duplicating a file
/// (`foo.rs` -> `foo.copy.rs` -> `foo.copy2.rs`).
fn next_duplicate_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());
    for attempt in 1..=999usize {
        let suffix = if attempt == 1 {
            "copy".to_owned()
        } else {
            format!("copy{attempt}")
        };
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}.{suffix}.{e}"),
            _ => format!("{stem}.{suffix}"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem}.copy"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        filter_files, filter_files_with_priority, is_ignored_entry, next_duplicate_path,
        resolve_reveal_ancestors, sort_entries, validate_create_relative_path,
        validate_rename_name, DirEntry, GitIgnoreRules, IndexedFile,
    };

    #[test]
    fn sorts_directories_before_files_case_insensitively() {
        let mut items = vec![
            DirEntry {
                name: "zeta.rs".into(),
                path: PathBuf::from("zeta.rs"),
                is_dir: false,
                ignored: false,
            },
            DirEntry {
                name: "src".into(),
                path: PathBuf::from("src"),
                is_dir: true,
                ignored: false,
            },
            DirEntry {
                name: "Alpha.rs".into(),
                path: PathBuf::from("Alpha.rs"),
                is_dir: false,
                ignored: false,
            },
            DirEntry {
                name: "App".into(),
                path: PathBuf::from("App"),
                is_dir: true,
                ignored: false,
            },
        ];
        sort_entries(&mut items);
        let names: Vec<&str> = items.iter().map(|e| e.name.as_ref()).collect();
        assert_eq!(names, vec!["App", "src", "Alpha.rs", "zeta.rs"]);
    }

    #[test]
    fn ranks_filename_matches_above_path_subsequence() {
        let files = vec![
            IndexedFile {
                rel: "src-tauri/src/main.rs".into(),
                path: PathBuf::from("src-tauri/src/main.rs"),
            },
            IndexedFile {
                rel: "app/src/editor.rs".into(),
                path: PathBuf::from("app/src/editor.rs"),
            },
            IndexedFile {
                rel: "app/src/explorer.rs".into(),
                path: PathBuf::from("app/src/explorer.rs"),
            },
        ];
        let hits = filter_files(&files, "editor", 5);
        assert_eq!(hits[0].rel, "app/src/editor.rs");
        let fuzzy = filter_files(&files, "aped", 5);
        assert_eq!(fuzzy[0].rel, "app/src/editor.rs");
    }

    #[test]
    fn prioritizes_open_tabs_even_past_limit_on_empty_query() {
        let files: Vec<IndexedFile> = (0..25)
            .map(|ix| {
                let rel = format!("src/file_{ix:02}.rs");
                IndexedFile {
                    path: PathBuf::from(&rel),
                    rel,
                }
            })
            .collect();
        let open = vec![
            PathBuf::from("src/file_24.rs"),
            PathBuf::from("src/file_19.rs"),
            PathBuf::from("src/file_24.rs"),
            PathBuf::from("src/not_in_index.rs"),
        ];
        let hits = filter_files_with_priority(&files, "  ", &open, 5);
        let rels: Vec<&str> = hits.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                "src/file_24.rs",
                "src/file_19.rs",
                "src/file_00.rs",
                "src/file_01.rs",
                "src/file_02.rs",
            ]
        );
    }

    #[test]
    fn ignores_build_and_vcs_directories() {
        assert!(is_ignored_entry(".git", true));
        assert!(is_ignored_entry("target", true));
        assert!(is_ignored_entry("node_modules", true));
        assert!(!is_ignored_entry("src", true));
        assert!(!is_ignored_entry("target.rs", false));
    }

    #[test]
    fn validates_rename_names() {
        assert_eq!(validate_rename_name("  ", "a.rs"), Ok(None));
        assert_eq!(validate_rename_name("a.rs", "a.rs"), Ok(None));
        assert_eq!(
            validate_rename_name(" b.rs ", "a.rs"),
            Ok(Some("b.rs".to_owned()))
        );
        assert!(validate_rename_name("src/b.rs", "a.rs").is_err());
        assert!(validate_rename_name("..", "a.rs").is_err());
    }

    #[test]
    fn gitignore_rules_handle_globs_negation_dirs_and_nested_scopes() {
        let mut rules = GitIgnoreRules::default();
        rules.push_gitignore_str(
            "",
            "# build outputs\ndist/\n*.log\n!important.log\n/root-only.txt\n",
        );
        rules.push_gitignore_str("app", "generated/**\n");

        assert!(rules.is_ignored("dist", true));
        assert!(!rules.is_ignored("dist", false));
        assert!(rules.is_ignored("logs/app.log", false));
        assert!(!rules.is_ignored("logs/important.log", false));
        assert!(rules.is_ignored("root-only.txt", false));
        assert!(!rules.is_ignored("sub/root-only.txt", false));
        assert!(rules.is_ignored("app/generated/schema.rs", false));
        assert!(!rules.is_ignored("other/generated/schema.rs", false));
    }

    #[test]
    fn computes_non_colliding_duplicate_filenames() {
        let dir = std::env::temp_dir().join(format!(
            "velum-dup-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let orig = dir.join("demo.rs");
        std::fs::write(&orig, "fn main() {}\n").unwrap();
        let first = next_duplicate_path(&orig);
        assert_eq!(first.file_name().unwrap(), "demo.copy.rs");
        std::fs::write(&first, "fn main() {}\n").unwrap();
        let second = next_duplicate_path(&orig);
        assert_eq!(second.file_name().unwrap(), "demo.copy2.rs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocks_path_traversal_in_create_and_resolves_windows_reveal_ancestors() {
        assert!(validate_create_relative_path("../escape.rs").is_err());
        assert!(validate_create_relative_path("src/../../escape.rs").is_err());
        assert!(validate_create_relative_path(r"C:\Windows\evil.txt").is_err());
        assert_eq!(
            validate_create_relative_path("src/nested/mod.rs").unwrap(),
            PathBuf::from("src/nested/mod.rs")
        );

        let root = PathBuf::from(r"C:\Users\Dev\Repo");
        let target = PathBuf::from(r"\\?\c:\users\dev\repo\app\src\main.rs");
        let (resolved, ancestors) = resolve_reveal_ancestors(&root, &target).unwrap();
        assert_eq!(
            resolved,
            PathBuf::from(r"C:\Users\Dev\Repo\app\src\main.rs")
        );
        assert_eq!(
            ancestors,
            vec![
                PathBuf::from(r"C:\Users\Dev\Repo\app"),
                PathBuf::from(r"C:\Users\Dev\Repo\app\src"),
            ]
        );
    }
}
