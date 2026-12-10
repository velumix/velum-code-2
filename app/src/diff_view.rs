//! Syntax-highlighted Git Source Control & Diff Viewer powered by
//! `gpui-component`'s `Diff` and `DiffState`.
//!
//! Supports:
//! - Live `git status --porcelain=v1` listing Staged vs Unstaged/Untracked files
//! - Stage (`git add`), Stage All (`git add -A`), Unstage (`git restore --staged`),
//!   Discard (`git restore`), and Commit (`git commit -m`)
//! - Working Tree, Staged, and All (HEAD) diff scopes in Split or Unified layouts
//! - Click-to-open any changed file directly in the built-in editor.
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    diff::{Diff, DiffFile, DiffMode, DiffParseOptions, DiffState},
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::languages;
use crate::palette as c;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DiffScope {
    WorkingTree,
    Staged,
    AllHead,
}

impl DiffScope {
    fn label(self) -> &'static str {
        match self {
            Self::WorkingTree => "Working Tree",
            Self::Staged => "Staged",
            Self::AllHead => "All (HEAD)",
        }
    }

    fn git_args(self) -> &'static [&'static str] {
        match self {
            Self::WorkingTree => &["diff", "--no-color", "--unified=3"],
            Self::Staged => &["diff", "--cached", "--no-color", "--unified=3"],
            Self::AllHead => &["diff", "HEAD", "--no-color", "--unified=3"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitStatusEntry {
    pub path: String,
    pub index: char,
    pub worktree: char,
}

impl GitStatusEntry {
    pub fn is_untracked(&self) -> bool {
        self.index == '?' && self.worktree == '?'
    }

    pub fn is_staged(&self) -> bool {
        self.index != ' ' && self.index != '?'
    }

    pub fn is_unstaged(&self) -> bool {
        self.worktree != ' '
    }
}

pub enum DiffPanelEvent {
    OpenFile(PathBuf),
    Committed,
    WorkingTreeChanged,
    DraftCommitWithAgent(String),
}

impl EventEmitter<DiffPanelEvent> for DiffPanel {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftTab {
    Changes,
    History,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitEntry {
    pub hash: String,
    pub short_hash: String,
    pub author: String,
    pub relative_time: String,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranch {
    pub name: String,
    pub is_current: bool,
    pub upstream: Option<String>,
}

struct LoadedGitState {
    files: Vec<DiffFile>,
    raw_file_diffs: HashMap<String, String>,
    status: Vec<GitStatusEntry>,
    commits: Vec<CommitEntry>,
}

pub struct DiffPanel {
    workspace: String,
    scope: DiffScope,
    mode: DiffMode,
    left_tab: LeftTab,
    state: Entity<DiffState>,
    commit_input: Entity<TextareaState>,
    all_files: Vec<DiffFile>,
    raw_file_diffs: HashMap<String, String>,
    status_entries: Vec<GitStatusEntry>,
    commits: Vec<CommitEntry>,
    selected_file: Option<SharedString>,
    selected_hunk: usize,
    selected_commit: Option<String>,
    amend_last: bool,
    loading: bool,
    busy: bool,
    confirm_discard: Option<String>,
    notice: Option<(String, bool)>,
    error: Option<String>,
    refresh_generation: u64,
}

impl DiffPanel {
    pub fn new(workspace: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| DiffState::new(Vec::new(), cx));
        let commit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder("Commit message… (Ctrl+Enter to commit)")
        });
        let mut this = Self {
            workspace,
            scope: DiffScope::AllHead,
            mode: DiffMode::Split,
            left_tab: LeftTab::Changes,
            state,
            commit_input,
            all_files: Vec::new(),
            raw_file_diffs: HashMap::new(),
            status_entries: Vec::new(),
            commits: Vec::new(),
            selected_file: None,
            selected_hunk: 0,
            selected_commit: None,
            amend_last: false,
            loading: false,
            busy: false,
            confirm_discard: None,
            notice: None,
            error: None,
            refresh_generation: 0,
        };
        this.state
            .update(cx, |s, cx| s.set_mode(DiffMode::Split, cx));
        this.refresh(cx);
        this
    }

    pub fn set_workspace(&mut self, workspace: String, cx: &mut Context<Self>) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.selected_file = None;
        self.selected_commit = None;
        self.left_tab = LeftTab::Changes;
        self.confirm_discard = None;
        self.notice = None;
        self.refresh(cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let gen = self.refresh_generation;
        let workspace = self.workspace.clone();
        let scope = self.scope;
        self.loading = true;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(load_git_state(&workspace, scope));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.refresh_generation != gen {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(loaded) => {
                        this.status_entries = loaded.status;
                        this.all_files = loaded.files;
                        this.raw_file_diffs = loaded.raw_file_diffs;
                        this.commits = loaded.commits;
                        if let Some(selected) = &this.selected_file {
                            if !this.all_files.iter().any(|f| f.path() == selected) {
                                this.selected_file = None;
                                this.selected_hunk = 0;
                            }
                        }
                        this.error = None;
                        if this.left_tab == LeftTab::Changes {
                            this.apply_filter(cx);
                        }
                    }
                    Err(err) => {
                        this.all_files.clear();
                        this.raw_file_diffs.clear();
                        this.status_entries.clear();
                        this.commits.clear();
                        this.selected_file = None;
                        this.selected_commit = None;
                        this.state.update(cx, |s, cx| s.set_files(Vec::new(), cx));
                        this.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_git_action(
        &mut self,
        args: Vec<String>,
        success_msg: Option<String>,
        emit_committed: bool,
        cx: &mut Context<Self>,
    ) {
        self.run_git_action_with_reload(args, None, success_msg, emit_committed, false, cx);
    }

    fn run_git_action_with_reload(
        &mut self,
        args: Vec<String>,
        fallback_args: Option<Vec<String>>,
        success_msg: Option<String>,
        emit_committed: bool,
        emit_working_tree_changed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        cx.notify();

        let workspace = self.workspace.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = exec_git(&workspace, &args).or_else(|err| match fallback_args {
                Some(fb) => exec_git(&workspace, &fb),
                None => Err(err),
            });
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        if let Some(msg) = success_msg {
                            this.notice = Some((msg, false));
                        }
                        if emit_committed {
                            cx.emit(DiffPanelEvent::Committed);
                        }
                        if emit_working_tree_changed {
                            cx.emit(DiffPanelEvent::WorkingTreeChanged);
                        }
                        this.refresh(cx);
                    }
                    Err(err) => {
                        this.notice = Some((err, true));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn stage_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.run_git_action(vec!["add".into(), "--".into(), path], None, false, cx);
    }

    fn stage_all(&mut self, cx: &mut Context<Self>) {
        self.run_git_action(
            vec!["add".into(), "-A".into()],
            Some("Staged all changes.".into()),
            false,
            cx,
        );
    }

    fn unstage_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.run_git_action_with_reload(
            vec![
                "restore".into(),
                "--staged".into(),
                "--".into(),
                path.clone(),
            ],
            Some(vec!["rm".into(), "--cached".into(), "--".into(), path]),
            None,
            false,
            false,
            cx,
        );
    }

    fn unstage_all(&mut self, cx: &mut Context<Self>) {
        self.run_git_action_with_reload(
            vec!["reset".into(), "HEAD".into(), "--".into()],
            Some(vec![
                "rm".into(),
                "--cached".into(),
                "-r".into(),
                "--".into(),
                ".".into(),
            ]),
            Some("Unstaged all changes.".into()),
            false,
            false,
            cx,
        );
    }

    fn render_discard_btn(
        &self,
        ix: usize,
        discard_path: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let armed = self.confirm_discard.as_deref() == Some(discard_path.as_str());
        div()
            .id(("discard-btn", ix))
            .px_1()
            .py_0p5()
            .rounded_sm()
            .when(armed, |d| {
                d.bg(c::red().opacity(0.18))
                    .text_color(c::red())
                    .font_semibold()
            })
            .when(!armed, |d| {
                d.text_color(c::text_placeholder())
                    .hover(|s| s.bg(c::element()).text_color(c::red()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if this.confirm_discard.as_deref() == Some(discard_path.as_str()) {
                    this.discard_file(discard_path.clone(), cx);
                } else {
                    this.confirm_discard = Some(discard_path.clone());
                    cx.notify();
                }
            }))
            .when(armed, |d| d.child("Discard?"))
            .when(!armed, |d| d.child(Icon::new(IconName::Undo).xsmall()))
            .into_any_element()
    }

    fn discard_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.confirm_discard = None;
        self.run_git_action_with_reload(
            vec!["restore".into(), "--".into(), path.clone()],
            None,
            Some(format!("Discarded changes in {path}.")),
            false,
            true,
            cx,
        );
    }

    fn stash_push(&mut self, cx: &mut Context<Self>) {
        self.run_git_action_with_reload(
            vec![
                "stash".into(),
                "push".into(),
                "-u".into(),
                "-m".into(),
                "VelumCode quick stash".into(),
            ],
            None,
            Some("Stashed working tree changes.".into()),
            false,
            true,
            cx,
        );
    }

    fn stash_pop(&mut self, cx: &mut Context<Self>) {
        self.run_git_action_with_reload(
            vec!["stash".into(), "pop".into()],
            None,
            Some("Popped latest stash.".into()),
            false,
            true,
            cx,
        );
    }

    fn apply_selected_hunk(
        &mut self,
        args: Vec<String>,
        success_msg: String,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(selected) = self.selected_file.as_ref().map(|s| s.to_string()) else {
            return;
        };
        let Some(raw) = self.raw_file_diffs.get(&selected) else {
            return;
        };
        let Some((patch, total)) = build_single_hunk_patch(raw, self.selected_hunk) else {
            return;
        };
        if self.selected_hunk >= total {
            self.selected_hunk = total.saturating_sub(1);
        }
        self.busy = true;
        self.notice = None;
        cx.notify();

        let modifies_worktree = !args.iter().any(|a| a == "--cached");
        let workspace = self.workspace.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(exec_git_with_stdin(&workspace, &args, &patch));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.notice = Some((success_msg, false));
                        if modifies_worktree {
                            cx.emit(DiffPanelEvent::WorkingTreeChanged);
                        }
                        this.refresh(cx);
                    }
                    Err(err) => {
                        this.notice = Some((err, true));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn toggle_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.amend_last = !self.amend_last;
        if self.amend_last && self.commit_input.read(cx).value().trim().is_empty() {
            if let Some(last) = self.commits.first() {
                let subj = last.subject.clone();
                self.commit_input
                    .update(cx, |s, cx| s.set_value(subj, window, cx));
            }
        }
        cx.notify();
    }

    fn draft_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets: Vec<GitStatusEntry> = {
            let staged: Vec<GitStatusEntry> = self
                .status_entries
                .iter()
                .filter(|e| e.is_staged())
                .cloned()
                .collect();
            if !staged.is_empty() {
                staged
            } else {
                self.status_entries.clone()
            }
        };
        if targets.is_empty() {
            self.notice = Some((
                "No changes available to draft a commit message.".into(),
                false,
            ));
            cx.notify();
            return;
        }
        let msg = draft_conventional_commit(&targets, &self.raw_file_diffs);
        self.commit_input
            .update(cx, |s, cx| s.set_value(msg, window, cx));
        self.notice = Some(("Drafted commit message from changed files.".into(), false));
        cx.notify();
    }

    fn ask_agent_commit_message(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let staged = exec_git(&workspace, &["diff".into(), "--cached".into()])
                .ok()
                .filter(|s| !s.trim().is_empty());
            let diff = staged
                .unwrap_or_else(|| exec_git(&workspace, &["diff".into()]).unwrap_or_default());
            let status =
                exec_git(&workspace, &["status".into(), "--short".into()]).unwrap_or_default();
            let _ = tx.send((status, diff));
        });
        cx.spawn(async move |this, cx| {
            let Ok((status, diff)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if status.trim().is_empty() && diff.trim().is_empty() {
                    this.notice = Some(("No git changes to summarize.".into(), false));
                    cx.notify();
                    return;
                }
                let snippet: String = diff.chars().take(6000).collect();
                let prompt = format!(
                    "Write a concise Conventional Commits message (subject line <= 72 chars + optional short bullet body) for these git changes. Reply with only the commit message.\n\nStatus:\n```\n{}\n```\n\nDiff:\n```diff\n{}\n```",
                    status.trim(),
                    snippet.trim()
                );
                cx.emit(DiffPanelEvent::DraftCommitWithAgent(prompt));
            });
        })
        .detach();
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let message = self.commit_input.read(cx).value().trim().to_owned();
        let staged_count = self.status_entries.iter().filter(|e| e.is_staged()).count();
        if self.amend_last {
            if self.commits.is_empty() {
                self.notice = Some(("No previous commit to amend.".into(), true));
                cx.notify();
                return;
            }
            if message.is_empty() && staged_count == 0 {
                self.notice = Some(("Stage changes or edit the message to amend.".into(), true));
                cx.notify();
                return;
            }
        } else {
            if message.is_empty() {
                self.notice = Some(("Enter a commit message first.".into(), true));
                cx.notify();
                return;
            }
            if staged_count == 0 {
                self.notice = Some((
                    "No staged changes to commit. Stage files first.".into(),
                    true,
                ));
                cx.notify();
                return;
            }
        }
        self.busy = true;
        self.notice = None;
        cx.notify();

        let workspace = self.workspace.clone();
        let amend = self.amend_last;
        let args = if amend {
            if message.is_empty() {
                vec!["commit".into(), "--amend".into(), "--no-edit".into()]
            } else {
                vec!["commit".into(), "--amend".into(), "-m".into(), message]
            }
        } else {
            vec!["commit".into(), "-m".into(), message]
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(exec_git(&workspace, &args));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.amend_last = false;
                        this.commit_input
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        let msg = if amend {
                            "Amended last commit."
                        } else {
                            "Committed staged changes."
                        };
                        this.notice = Some((msg.into(), false));
                        cx.emit(DiffPanelEvent::Committed);
                        this.refresh(cx);
                    }
                    Err(err) => {
                        this.notice = Some((err, true));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn set_scope(&mut self, scope: DiffScope, cx: &mut Context<Self>) {
        self.left_tab = LeftTab::Changes;
        self.selected_commit = None;
        if self.scope == scope {
            self.apply_filter(cx);
            cx.notify();
            return;
        }
        self.scope = scope;
        self.selected_file = None;
        self.refresh(cx);
    }

    fn git_fetch(&mut self, cx: &mut Context<Self>) {
        self.run_git_action(
            vec!["fetch".into(), "--all".into(), "--prune".into()],
            Some("Fetched remotes.".into()),
            true,
            cx,
        );
    }

    fn git_pull(&mut self, cx: &mut Context<Self>) {
        self.run_git_action(
            vec!["pull".into(), "--ff-only".into()],
            Some("Pulled latest changes.".into()),
            true,
            cx,
        );
    }

    fn git_push(&mut self, cx: &mut Context<Self>) {
        self.run_git_action(
            vec!["push".into()],
            Some("Pushed branch to remote.".into()),
            true,
            cx,
        );
    }

    fn switch_left_tab(&mut self, tab: LeftTab, cx: &mut Context<Self>) {
        if self.left_tab == tab {
            return;
        }
        self.left_tab = tab;
        if tab == LeftTab::Changes {
            self.selected_commit = None;
            self.apply_filter(cx);
        } else if let Some(first) = self.commits.first().map(|c| c.hash.clone()) {
            self.inspect_commit(first, cx);
            return;
        }
        cx.notify();
    }

    fn inspect_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let gen = self.refresh_generation;
        self.left_tab = LeftTab::History;
        self.selected_commit = Some(hash.clone());
        self.loading = true;
        self.error = None;
        cx.notify();

        let workspace = self.workspace.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = exec_git(
                &workspace,
                &[
                    "show".into(),
                    "--format=".into(),
                    "--unified=3".into(),
                    "--no-color".into(),
                    hash,
                ],
            )
            .and_then(|patch| {
                if patch.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true))
                        .map_err(|e| format!("Couldn't parse commit diff: {e}"))
                }
            });
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.refresh_generation != gen {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(files) => {
                        this.state.update(cx, |s, cx| s.set_files(files, cx));
                    }
                    Err(err) => {
                        this.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.state.update(cx, |s, cx| s.set_mode(mode, cx));
        cx.notify();
    }

    fn select_file(
        &mut self,
        scope: DiffScope,
        path: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.scope != scope {
            self.scope = scope;
            self.selected_file = path;
            self.selected_hunk = 0;
            self.refresh(cx);
            return;
        }
        self.selected_file = path;
        self.selected_hunk = 0;
        self.apply_filter(cx);
        cx.notify();
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let filtered: Vec<DiffFile> = match &self.selected_file {
            Some(target) => self
                .all_files
                .iter()
                .filter(|f| f.path() == target)
                .cloned()
                .collect(),
            None => self.all_files.clone(),
        };
        self.state.update(cx, |s, cx| s.set_files(filtered, cx));
    }

    fn badge_for_char(ch: char) -> (&'static str, Hsla) {
        match ch {
            'A' | '?' => ("A", c::green()),
            'D' => ("D", c::red()),
            'R' => ("R", c::purple()),
            'C' => ("C", c::accent()),
            _ => ("M", c::yellow()),
        }
    }
}

impl Render for DiffPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total_add: usize = self.all_files.iter().map(|f| f.additions()).sum();
        let total_del: usize = self.all_files.iter().map(|f| f.deletions()).sum();
        let file_count = self.all_files.len();

        let staged: Vec<GitStatusEntry> = self
            .status_entries
            .iter()
            .filter(|e| e.is_staged())
            .cloned()
            .collect();
        let unstaged: Vec<GitStatusEntry> = self
            .status_entries
            .iter()
            .filter(|e| e.is_unstaged())
            .cloned()
            .collect();
        let workspace = PathBuf::from(&self.workspace);

        let scope_btn = |id: &'static str, scope: DiffScope, active: bool| {
            h_flex()
                .id(id)
                .px_2()
                .h(px(22.))
                .rounded_sm()
                .text_xs()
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
                .child(scope.label())
        };

        v_flex()
            .size_full()
            .bg(c::editor_dark())
            .child(
                h_flex()
                    .h(px(34.))
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text())
                            .child("SOURCE CONTROL"),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                scope_btn(
                                    "diff-scope-head",
                                    DiffScope::AllHead,
                                    self.scope == DiffScope::AllHead,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| this.set_scope(DiffScope::AllHead, cx),
                                )),
                            )
                            .child(
                                scope_btn(
                                    "diff-scope-work",
                                    DiffScope::WorkingTree,
                                    self.scope == DiffScope::WorkingTree,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| this.set_scope(DiffScope::WorkingTree, cx),
                                )),
                            )
                            .child(
                                scope_btn(
                                    "diff-scope-staged",
                                    DiffScope::Staged,
                                    self.scope == DiffScope::Staged,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| this.set_scope(DiffScope::Staged, cx),
                                )),
                            ),
                    )
                    .child(div().flex_1())
                    .when(file_count > 0, |d| {
                        d.child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .child(div().text_color(c::text_muted()).child(format!(
                                    "{file_count} diff{}",
                                    if file_count == 1 { "" } else { "s" }
                                )))
                                .child(div().text_color(c::green()).child(format!("+{total_add}")))
                                .child(div().text_color(c::red()).child(format!("-{total_del}"))),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                Button::new("diff-mode-split")
                                    .ghost()
                                    .xsmall()
                                    .label("Split")
                                    .when(self.mode == DiffMode::Split, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_mode(DiffMode::Split, cx);
                                    })),
                            )
                            .child(
                                Button::new("diff-mode-unified")
                                    .ghost()
                                    .xsmall()
                                    .label("Unified")
                                    .when(self.mode == DiffMode::Unified, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_mode(DiffMode::Unified, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                Button::new("git-fetch")
                                    .ghost()
                                    .xsmall()
                                    .label("Fetch")
                                    .disabled(self.busy)
                                    .tooltip("git fetch --all --prune")
                                    .on_click(cx.listener(|this, _, _, cx| this.git_fetch(cx))),
                            )
                            .child(
                                Button::new("git-pull")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowDown)
                                    .label("Pull")
                                    .disabled(self.busy)
                                    .tooltip("git pull --ff-only")
                                    .on_click(cx.listener(|this, _, _, cx| this.git_pull(cx))),
                            )
                            .child(
                                Button::new("git-push")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowUp)
                                    .label("Push")
                                    .disabled(self.busy)
                                    .tooltip("git push")
                                    .on_click(cx.listener(|this, _, _, cx| this.git_push(cx))),
                            ),
                    )
                    .child(
                        Button::new("diff-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh git status & diff")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::red())
                        .text_xs()
                        .text_color(c::red())
                        .child(err),
                )
            })
            .when_some(self.notice.clone(), |d, (msg, is_error)| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(if is_error { c::red() } else { c::green() })
                        .text_xs()
                        .text_color(if is_error { c::red() } else { c::green() })
                        .child(div().flex_1().child(msg))
                        .child(
                            div()
                                .id("dismiss-git-notice")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.notice = None;
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        v_flex()
                            .w(px(268.))
                            .h_full()
                            .flex_none()
                            .bg(c::surface())
                            .border_r_1()
                            .border_color(c::border())
                            .child(
                                h_flex()
                                    .h(px(28.))
                                    .flex_none()
                                    .px_1p5()
                                    .gap_1()
                                    .border_b_1()
                                    .border_color(c::border())
                                    .child(
                                        h_flex()
                                            .id("git-tab-changes")
                                            .flex_1()
                                            .h(px(22.))
                                            .justify_center()
                                            .rounded_sm()
                                            .text_xs()
                                            .cursor_pointer()
                                            .when(self.left_tab == LeftTab::Changes, |d| {
                                                d.bg(c::element_selected())
                                                    .text_color(c::text())
                                                    .font_medium()
                                            })
                                            .when(self.left_tab != LeftTab::Changes, |d| {
                                                d.text_color(c::text_muted()).hover(|s| {
                                                    s.bg(c::element_hover()).text_color(c::text())
                                                })
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.switch_left_tab(LeftTab::Changes, cx);
                                            }))
                                            .child(format!(
                                                "Changes ({})",
                                                self.status_entries.len()
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .id("git-tab-history")
                                            .flex_1()
                                            .h(px(22.))
                                            .justify_center()
                                            .rounded_sm()
                                            .text_xs()
                                            .cursor_pointer()
                                            .when(self.left_tab == LeftTab::History, |d| {
                                                d.bg(c::element_selected())
                                                    .text_color(c::text())
                                                    .font_medium()
                                            })
                                            .when(self.left_tab != LeftTab::History, |d| {
                                                d.text_color(c::text_muted()).hover(|s| {
                                                    s.bg(c::element_hover()).text_color(c::text())
                                                })
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.switch_left_tab(LeftTab::History, cx);
                                            }))
                                            .child(format!("History ({})", self.commits.len())),
                                    ),
                            )
                            .when(self.left_tab == LeftTab::Changes, |sidebar| {
                                sidebar
                                    .child(
                                        v_flex()
                                            .p_2()
                                            .gap_1p5()
                                            .flex_none()
                                            .border_b_1()
                                            .border_color(c::border())
                                            .child(
                                                div()
                                                    .rounded_md()
                                                    .border_1()
                                                    .border_color(c::border_strong())
                                                    .bg(c::editor_dark())
                                                    .px_2()
                                                    .py_1()
                                                    .on_key_down(cx.listener(
                                                        |this, event: &KeyDownEvent, window, cx| {
                                                            if event.keystroke.modifiers.control
                                                                && event.keystroke.key == "enter"
                                                            {
                                                                this.commit(window, cx);
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .child(
                                                        Textarea::new(&self.commit_input)
                                                            .appearance(false)
                                                            .bordered(false),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_wrap()
                                                    .gap_1()
                                                    .child(
                                                        Button::new("git-commit-btn")
                                                            .primary()
                                                            .xsmall()
                                                            .icon(IconName::Check)
                                                            .label(if self.amend_last {
                                                                "Amend".to_owned()
                                                            } else {
                                                                format!("Commit ({})", staged.len())
                                                            })
                                                            .disabled(self.busy)
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.commit(window, cx);
                                                                },
                                                            )),
                                                    )
                                                    .child({
                                                        let btn = Button::new("git-amend-toggle")
                                                            .xsmall()
                                                            .label("Amend")
                                                            .disabled(
                                                                self.busy
                                                                    || self.commits.is_empty(),
                                                            );
                                                        let btn = if self.amend_last {
                                                            btn.primary()
                                                        } else {
                                                            btn.ghost()
                                                        };
                                                        btn.on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.toggle_amend(window, cx);
                                                            },
                                                        ))
                                                    })
                                                    .child(
                                                        Button::new("git-draft-commit")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::FileText)
                                                            .label("Draft")
                                                            .tooltip(
                                                                "Draft conventional commit message from changes",
                                                            )
                                                            .disabled(
                                                                self.busy
                                                                    || self
                                                                        .status_entries
                                                                        .is_empty(),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.draft_commit_message(
                                                                        window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("git-ai-commit")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::Bot)
                                                            .label("AI")
                                                            .tooltip(
                                                                "Ask Velum Agent to write a commit message from diff",
                                                            )
                                                            .disabled(
                                                                self.busy
                                                                    || self
                                                                        .status_entries
                                                                        .is_empty(),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.ask_agent_commit_message(
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("git-stage-all")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::Plus)
                                                            .label("Stage All")
                                                            .disabled(
                                                                self.busy || unstaged.is_empty(),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.stage_all(cx);
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("git-stash-push")
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Stash")
                                                            .disabled(
                                                                self.busy
                                                                    || self
                                                                        .status_entries
                                                                        .is_empty(),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.stash_push(cx);
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("git-stash-pop")
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Pop")
                                                            .disabled(self.busy)
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.stash_pop(cx);
                                                                },
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .id("git-status-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .p_1p5()
                                            .gap_1()
                                            .child(
                                                h_flex()
                                                    .id("diff-all-files")
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .text_xs()
                                                    .cursor_pointer()
                                                    .when(self.selected_file.is_none(), |d| {
                                                        d.bg(c::element_selected())
                                                            .text_color(c::text())
                                                            .font_medium()
                                                    })
                                                    .when(self.selected_file.is_some(), |d| {
                                                        d.text_color(c::text_muted())
                                                            .hover(|s| s.bg(c::element_hover()))
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        let scope = this.scope;
                                                        this.select_file(scope, None, cx);
                                                    }))
                                                    .child(format!("All Diffs ({file_count})")),
                                            )
                                            .when(!staged.is_empty(), |d| {
                                                let ws = workspace.clone();
                                                d.child(
                                                    h_flex()
                                                        .px_2()
                                                        .pt_1p5()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .text_xs()
                                                                .font_semibold()
                                                                .text_color(c::text_placeholder())
                                                                .child(format!(
                                                                    "STAGED ({})",
                                                                    staged.len()
                                                                )),
                                                        )
                                                        .child(
                                                            Button::new("unstage-all-btn")
                                                                .ghost()
                                                                .xsmall()
                                                                .label("Unstage All")
                                                                .disabled(self.busy)
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.unstage_all(cx);
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .children(staged.into_iter().enumerate().map(
                                                    |(ix, entry)| {
                                                        let rel: SharedString =
                                                            entry.path.clone().into();
                                                        let is_selected =
                                                            self.selected_file.as_ref()
                                                                == Some(&rel)
                                                                && self.scope == DiffScope::Staged;
                                                        let (badge, badge_color) =
                                                            Self::badge_for_char(entry.index);
                                                        let lang_color =
                                                            languages::detect_for_path(
                                                                Path::new(&entry.path),
                                                                None,
                                                            )
                                                            .hsla();
                                                        let file_name = entry
                                                            .path
                                                            .rsplit('/')
                                                            .next()
                                                            .unwrap_or(&entry.path)
                                                            .to_owned();
                                                        let unstage_path = entry.path.clone();
                                                        let open_path = ws.join(&entry.path);
                                                        h_flex()
                                                            .id(("staged-row", ix))
                                                            .px_2()
                                                            .py_1()
                                                            .gap_1()
                                                            .rounded_sm()
                                                            .text_xs()
                                                            .cursor_pointer()
                                                            .when(is_selected, |d| {
                                                                d.bg(c::element_selected())
                                                                    .text_color(c::text())
                                                            })
                                                            .when(!is_selected, |d| {
                                                                d.text_color(c::text_muted()).hover(
                                                                    |s| s.bg(c::element_hover()),
                                                                )
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.select_file(
                                                                        DiffScope::Staged,
                                                                        Some(rel.clone()),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(lang_color)
                                                                    .flex_none(),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .child(file_name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_semibold()
                                                                    .text_color(badge_color)
                                                                    .child(badge),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(("unstage-btn", ix))
                                                                    .p_0p5()
                                                                    .rounded_sm()
                                                                    .text_color(
                                                                        c::text_placeholder(),
                                                                    )
                                                                    .hover(|s| {
                                                                        s.bg(c::element())
                                                                            .text_color(c::text())
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.unstage_file(
                                                                                unstage_path
                                                                                    .clone(),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(IconName::Minus)
                                                                            .xsmall(),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(("staged-open", ix))
                                                                    .p_0p5()
                                                                    .rounded_sm()
                                                                    .text_color(
                                                                        c::text_placeholder(),
                                                                    )
                                                                    .hover(|s| {
                                                                        s.bg(c::element())
                                                                            .text_color(c::accent())
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |_, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            cx.emit(
                                                                        DiffPanelEvent::OpenFile(
                                                                            open_path.clone(),
                                                                        ),
                                                                    );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(
                                                                            IconName::FileText,
                                                                        )
                                                                        .xsmall(),
                                                                    ),
                                                            )
                                                    },
                                                ))
                                            })
                                            .when(!unstaged.is_empty(), |d| {
                                                let ws = workspace.clone();
                                                d.child(
                                                    div()
                                                        .px_2()
                                                        .pt_1p5()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(c::text_placeholder())
                                                        .child(format!(
                                                            "CHANGES ({})",
                                                            unstaged.len()
                                                        )),
                                                )
                                                .children(unstaged.into_iter().enumerate().map(
                                                    |(ix, entry)| {
                                                        let rel: SharedString =
                                                            entry.path.clone().into();
                                                        let is_selected = self
                                                            .selected_file
                                                            .as_ref()
                                                            == Some(&rel)
                                                            && self.scope == DiffScope::WorkingTree;
                                                        let untracked = entry.is_untracked();
                                                        let (badge, badge_color) = if untracked {
                                                            ("U", c::green())
                                                        } else {
                                                            Self::badge_for_char(entry.worktree)
                                                        };
                                                        let lang_color =
                                                            languages::detect_for_path(
                                                                Path::new(&entry.path),
                                                                None,
                                                            )
                                                            .hsla();
                                                        let file_name = entry
                                                            .path
                                                            .rsplit('/')
                                                            .next()
                                                            .unwrap_or(&entry.path)
                                                            .to_owned();
                                                        let stage_path = entry.path.clone();
                                                        let discard_path = entry.path.clone();
                                                        let open_path = ws.join(&entry.path);
                                                        h_flex()
                                                            .id(("unstaged-row", ix))
                                                            .px_2()
                                                            .py_1()
                                                            .gap_1()
                                                            .rounded_sm()
                                                            .text_xs()
                                                            .cursor_pointer()
                                                            .when(is_selected, |d| {
                                                                d.bg(c::element_selected())
                                                                    .text_color(c::text())
                                                            })
                                                            .when(!is_selected, |d| {
                                                                d.text_color(c::text_muted()).hover(
                                                                    |s| s.bg(c::element_hover()),
                                                                )
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.select_file(
                                                                        DiffScope::WorkingTree,
                                                                        Some(rel.clone()),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(lang_color)
                                                                    .flex_none(),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .child(file_name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_semibold()
                                                                    .text_color(badge_color)
                                                                    .child(badge),
                                                            )
                                                            .when(!untracked, |row| {
                                                                row.child(self.render_discard_btn(
                                                                    ix,
                                                                    discard_path.clone(),
                                                                    cx,
                                                                ))
                                                            })
                                                            .child(
                                                                div()
                                                                    .id(("stage-btn", ix))
                                                                    .p_0p5()
                                                                    .rounded_sm()
                                                                    .text_color(
                                                                        c::text_placeholder(),
                                                                    )
                                                                    .hover(|s| {
                                                                        s.bg(c::element())
                                                                            .text_color(c::green())
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.stage_file(
                                                                                stage_path.clone(),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(IconName::Plus)
                                                                            .xsmall(),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(("unstaged-open", ix))
                                                                    .p_0p5()
                                                                    .rounded_sm()
                                                                    .text_color(
                                                                        c::text_placeholder(),
                                                                    )
                                                                    .hover(|s| {
                                                                        s.bg(c::element())
                                                                            .text_color(c::accent())
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |_, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            cx.emit(
                                                                        DiffPanelEvent::OpenFile(
                                                                            open_path.clone(),
                                                                        ),
                                                                    );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(
                                                                            IconName::FileText,
                                                                        )
                                                                        .xsmall(),
                                                                    ),
                                                            )
                                                    },
                                                ))
                                            }),
                                    )
                            })
                            .when(self.left_tab == LeftTab::History, |sidebar| {
                                let commits = self.commits.clone();
                                let selected_hash = self.selected_commit.clone();
                                sidebar.child(
                                    v_flex()
                                        .id("git-history-scroll")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .p_1p5()
                                        .gap_1()
                                        .when(commits.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .px_2()
                                                    .py_3()
                                                    .text_xs()
                                                    .text_color(c::text_placeholder())
                                                    .child("No commits yet."),
                                            )
                                        })
                                        .children(commits.into_iter().enumerate().map(
                                            |(ix, commit)| {
                                                let active = selected_hash.as_deref()
                                                    == Some(commit.hash.as_str());
                                                let hash = commit.hash.clone();
                                                v_flex()
                                                    .id(("commit-row", ix))
                                                    .px_2()
                                                    .py_1p5()
                                                    .gap_0p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .when(active, |d| {
                                                        d.bg(c::element_selected())
                                                            .text_color(c::text())
                                                    })
                                                    .when(!active, |d| {
                                                        d.text_color(c::text_muted())
                                                            .hover(|s| s.bg(c::element_hover()))
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.inspect_commit(hash.clone(), cx);
                                                    }))
                                                    .child(
                                                        h_flex()
                                                            .gap_1p5()
                                                            .text_xs()
                                                            .child(
                                                                div()
                                                                    .font_semibold()
                                                                    .text_color(c::accent())
                                                                    .child(commit.short_hash),
                                                            )
                                                            .child(div().flex_1())
                                                            .child(
                                                                div()
                                                                    .text_color(
                                                                        c::text_placeholder(),
                                                                    )
                                                                    .child(commit.relative_time),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(c::text())
                                                            .truncate()
                                                            .child(commit.subject),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(c::text_placeholder())
                                                            .truncate()
                                                            .child(commit.author),
                                                    )
                                            },
                                        )),
                                )
                            }),
                    )
                    .child(
                        if self.loading
                            && self.all_files.is_empty()
                            && self.selected_commit.is_none()
                        {
                            div()
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(c::text_muted())
                                .child("Loading git diff…")
                                .into_any_element()
                        } else if self.left_tab == LeftTab::Changes && self.all_files.is_empty() {
                            v_flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::CircleCheck)
                                        .large()
                                        .text_color(c::green()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(c::text_muted())
                                        .child(format!("No diff in {}.", self.scope.label())),
                                )
                                .into_any_element()
                        } else {
                            let hunk_count = if self.left_tab == LeftTab::Changes
                                && matches!(self.scope, DiffScope::WorkingTree | DiffScope::Staged)
                            {
                                self.selected_file
                                    .as_ref()
                                    .and_then(|sel| self.raw_file_diffs.get(sel.as_ref()))
                                    .map(|raw| count_diff_hunks(raw))
                                    .unwrap_or(0)
                            } else {
                                0
                            };
                            let active_hunk = if hunk_count == 0 {
                                0
                            } else {
                                self.selected_hunk.min(hunk_count - 1)
                            };
                            let is_staged_scope = self.scope == DiffScope::Staged;
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .bg(c::editor_dark())
                                .when(hunk_count > 0, |pane| {
                                    pane.child(
                                        h_flex()
                                            .flex_none()
                                            .h(px(28.))
                                            .px_2p5()
                                            .gap_1p5()
                                            .bg(c::surface())
                                            .border_b_1()
                                            .border_color(c::border())
                                            .text_xs()
                                            .child(div().text_color(c::text_muted()).child(
                                                format!("Hunk {} / {hunk_count}", active_hunk + 1),
                                            ))
                                            .when(hunk_count > 1, |bar| {
                                                bar.child(
                                                    Button::new("git-hunk-prev")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Prev")
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.selected_hunk =
                                                                    if active_hunk == 0 {
                                                                        hunk_count - 1
                                                                    } else {
                                                                        active_hunk - 1
                                                                    };
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("git-hunk-next")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Next")
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.selected_hunk =
                                                                    (active_hunk + 1) % hunk_count;
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                            })
                                            .child(div().flex_1())
                                            .when(!is_staged_scope, |bar| {
                                                bar.child(
                                                    Button::new("git-hunk-stage")
                                                        .primary()
                                                        .xsmall()
                                                        .label("Stage Hunk")
                                                        .disabled(self.busy)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.apply_selected_hunk(
                                                                vec![
                                                                    "apply".into(),
                                                                    "--cached".into(),
                                                                    "--unidiff-zero".into(),
                                                                    "-".into(),
                                                                ],
                                                                "Staged hunk.".into(),
                                                                cx,
                                                            );
                                                        })),
                                                )
                                                .child(
                                                    Button::new("git-hunk-revert")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Revert Hunk")
                                                        .disabled(self.busy)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.apply_selected_hunk(
                                                                vec![
                                                                    "apply".into(),
                                                                    "-R".into(),
                                                                    "--unidiff-zero".into(),
                                                                    "-".into(),
                                                                ],
                                                                "Reverted hunk.".into(),
                                                                cx,
                                                            );
                                                        })),
                                                )
                                            })
                                            .when(is_staged_scope, |bar| {
                                                bar.child(
                                                    Button::new("git-hunk-unstage")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Unstage Hunk")
                                                        .disabled(self.busy)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.apply_selected_hunk(
                                                                vec![
                                                                    "apply".into(),
                                                                    "--cached".into(),
                                                                    "-R".into(),
                                                                    "--unidiff-zero".into(),
                                                                    "-".into(),
                                                                ],
                                                                "Unstaged hunk.".into(),
                                                                cx,
                                                            );
                                                        })),
                                                )
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .w_full()
                                        .child(Diff::new(&self.state).line_number(true)),
                                )
                                .into_any_element()
                        },
                    ),
            )
    }
}

fn exec_git(workspace: &str, args: &[String]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args([
        "-c",
        "core.quotePath=false",
        "--no-optional-locks",
        "-C",
        workspace,
    ])
    .args(args)
    .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().map_err(|e| format!("Couldn't run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "Git command failed.".into()
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn exec_git_with_stdin(workspace: &str, args: &[String], input: &str) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args([
        "-c",
        "core.quotePath=false",
        "--no-optional-locks",
        "-C",
        workspace,
    ])
    .args(args)
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't run git: {e}"))?;
    let stdin_writer = child.stdin.take().map(|mut stdin| {
        let payload = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        })
    });
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Couldn't wait for git: {e}"))?;
    if let Some(handle) = stdin_writer {
        let _ = handle.join();
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "Git command failed.".into()
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Extracts a clean relative file path from a `diff --git ...` header or
/// subsequent `+++ b/...` / `--- a/...` headers, handling spaces and `" b/"`
/// inside directory names.
fn extract_diff_chunk_path(chunk: &str) -> Option<String> {
    for line in chunk.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            let p = rest.trim_end().trim_matches('"');
            if !p.is_empty() {
                return Some(p.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("+++ \"b/") {
            let p = rest.trim_end().trim_end_matches('"');
            if !p.is_empty() {
                return Some(p.to_owned());
            }
        } else if line.starts_with("@@ ") {
            break;
        }
    }
    for line in chunk.lines() {
        if let Some(rest) = line.strip_prefix("--- a/") {
            let p = rest.trim_end().trim_matches('"');
            if !p.is_empty() {
                return Some(p.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            let p = rest.trim_end().trim_matches('"');
            if !p.is_empty() {
                return Some(p.to_owned());
            }
        } else if line.starts_with("@@ ") {
            break;
        }
    }
    let first = chunk
        .lines()
        .next()?
        .strip_prefix("diff --git ")?
        .trim_end();
    if let Some(rest) = first.strip_prefix("a/") {
        if rest.len() > 3 {
            let mid = rest.len() / 2;
            if rest.is_char_boundary(mid) {
                let left = &rest[..mid.saturating_sub(1)];
                if rest[mid.saturating_sub(1)..].strip_prefix(" b/") == Some(left) {
                    return Some(left.trim_matches('"').to_owned());
                }
            }
        }
    }
    first
        .rsplit(" b/")
        .next()
        .map(|s| s.trim_matches('"').to_owned())
        .filter(|s| !s.is_empty())
}

/// Splits a multi-file `git diff` string into a map keyed by relative file path.
fn split_raw_file_diffs(patch: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chunks: Vec<String> = Vec::new();
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            chunks.push(line.to_owned());
        } else if let Some(cur) = chunks.last_mut() {
            cur.push_str(line);
        }
    }
    for chunk in chunks {
        if let Some(path) = extract_diff_chunk_path(&chunk) {
            map.insert(path, chunk);
        }
    }
    map
}

fn count_diff_hunks(file_diff: &str) -> usize {
    file_diff.lines().filter(|l| l.starts_with("@@ ")).count()
}

/// Builds a standalone unified patch containing only the `hunk_index`-th hunk
/// of a single-file `git diff`, returning `(patch, total_hunks)`.
fn build_single_hunk_patch(file_diff: &str, hunk_index: usize) -> Option<(String, usize)> {
    let mut header = String::new();
    let mut hunks: Vec<String> = Vec::new();
    for line in file_diff.split_inclusive('\n') {
        if line.starts_with("@@ ") {
            hunks.push(line.to_owned());
        } else if let Some(cur) = hunks.last_mut() {
            cur.push_str(line);
        } else {
            header.push_str(line);
        }
    }
    if hunks.is_empty() {
        return None;
    }
    let total = hunks.len();
    let idx = hunk_index.min(total - 1);
    let mut out = header;
    out.push_str(&hunks[idx]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Some((out, total))
}

/// Generates a concise Conventional Commits message from changed git entries
/// and their optional unified diffs.
pub fn draft_conventional_commit(
    entries: &[GitStatusEntry],
    raw_diffs: &HashMap<String, String>,
) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    let all_docs = paths
        .iter()
        .all(|p| p.ends_with(".md") || p.starts_with("docs/"));
    let all_tests = paths
        .iter()
        .all(|p| p.contains("test") || p.contains("spec"));
    let all_chore = paths.iter().all(|p| {
        p.ends_with(".toml")
            || p.ends_with(".lock")
            || p.ends_with(".yml")
            || p.ends_with(".yaml")
            || p.ends_with(".json")
            || p.starts_with(".github/")
    });
    let any_added = entries.iter().any(|e| e.index == 'A' || e.is_untracked());
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut mentions_fix = false;
    for path in &paths {
        if let Some(diff) = raw_diffs.get(*path) {
            for line in diff.lines() {
                if line.starts_with('+') && !line.starts_with("+++") {
                    additions += 1;
                    let lower = line.to_ascii_lowercase();
                    if lower.contains("fix") || lower.contains("bug") {
                        mentions_fix = true;
                    }
                } else if line.starts_with('-') && !line.starts_with("---") {
                    deletions += 1;
                }
            }
        }
    }
    let kind = if all_docs {
        "docs"
    } else if all_tests {
        "test"
    } else if all_chore {
        "chore"
    } else if any_added || additions > deletions.saturating_mul(2) + 8 {
        "feat"
    } else if mentions_fix {
        "fix"
    } else {
        "refactor"
    };

    let scope = infer_commit_scope(&paths);
    let names: Vec<&str> = paths
        .iter()
        .map(|p| p.rsplit('/').next().unwrap_or(p))
        .collect();
    let verb = if entries.iter().all(|e| e.index == 'A' || e.is_untracked()) {
        "add"
    } else if entries.iter().all(|e| e.index == 'D' || e.worktree == 'D') {
        "remove"
    } else {
        "update"
    };
    let summary = match names.as_slice() {
        [one] => format!("{verb} {one}"),
        [a, b] => format!("{verb} {a} and {b}"),
        _ => format!("{verb} {} files", names.len()),
    };
    let header = match scope {
        Some(sc) => format!("{kind}({sc}): {summary}"),
        None => format!("{kind}: {summary}"),
    };
    if names.len() <= 2 {
        header
    } else {
        let bullets: Vec<String> = paths.iter().take(8).map(|p| format!("- {p}")).collect();
        format!("{header}\n\n{}", bullets.join("\n"))
    }
}

fn infer_commit_scope(paths: &[&str]) -> Option<String> {
    let stems: Vec<String> = paths
        .iter()
        .filter_map(|p| {
            let trimmed = p
                .trim_start_matches("app/src/")
                .trim_start_matches("src-tauri/src/")
                .trim_start_matches("src/");
            let first = trimmed.split('/').next()?;
            let stem = first.split('.').next().unwrap_or(first);
            if stem.is_empty() || stem == "mod" || stem == "lib" || stem == "main" {
                None
            } else {
                Some(stem.to_ascii_lowercase())
            }
        })
        .collect();
    let first = stems.first()?;
    if stems.iter().all(|s| s == first) {
        Some(first.clone())
    } else {
        None
    }
}

fn load_git_state(workspace: &str, scope: DiffScope) -> Result<LoadedGitState, String> {
    let status_out = exec_git(
        workspace,
        &["status".into(), "--porcelain=v1".into(), "-uall".into()],
    )?;
    let status = parse_porcelain_status(&status_out);

    let diff_args: Vec<String> = scope.git_args().iter().map(|s| (*s).to_owned()).collect();
    let patch = exec_git(workspace, &diff_args).unwrap_or_else(|_| {
        if scope == DiffScope::AllHead {
            // Unborn repository (no HEAD commit yet): combine staged and unstaged diffs.
            let mut combined = exec_git(
                workspace,
                &["diff".into(), "--cached".into(), "--unified=3".into()],
            )
            .unwrap_or_default();
            if let Ok(wt) = exec_git(workspace, &["diff".into(), "--unified=3".into()]) {
                combined.push_str(&wt);
            }
            combined
        } else {
            String::new()
        }
    });
    let raw_file_diffs = split_raw_file_diffs(&patch);
    let mut files = if patch.trim().is_empty() {
        Vec::new()
    } else {
        DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true))
            .map_err(|e| format!("Couldn't parse diff patch: {e}"))?
    };

    if scope != DiffScope::Staged {
        for entry in &status {
            if entry.is_untracked() {
                if let Some(synth) = synthesize_untracked_diff(workspace, &entry.path) {
                    files.push(synth);
                }
            }
        }
    }

    let commits = exec_git(
        workspace,
        &[
            "log".into(),
            "-n".into(),
            "40".into(),
            "--pretty=format:%H%x1f%h%x1f%an%x1f%ar%x1f%s".into(),
        ],
    )
    .map(|out| parse_git_log(&out))
    .unwrap_or_default();

    Ok(LoadedGitState {
        files,
        raw_file_diffs,
        status,
        commits,
    })
}

pub fn workspace_git_status_map(workspace: &str) -> std::collections::HashMap<String, char> {
    let mut map = std::collections::HashMap::new();
    let Ok(out) = exec_git(
        workspace,
        &["status".into(), "--porcelain=v1".into(), "-uall".into()],
    ) else {
        return map;
    };
    for entry in parse_porcelain_status(&out) {
        let code = if entry.is_untracked() {
            'U'
        } else if entry.worktree != ' ' {
            entry.worktree
        } else {
            entry.index
        };
        map.insert(entry.path.replace('\\', "/"), code);
    }
    map
}

pub fn synthesize_untracked_diff(workspace: &str, rel_path: &str) -> Option<DiffFile> {
    let full = Path::new(workspace).join(rel_path);
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() || meta.len() > 512 * 1024 {
        return None;
    }
    let bytes = std::fs::read(&full).ok()?;
    if bytes[..bytes.len().min(4096)].contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let rel = rel_path.replace('\\', "/");
    let lines: Vec<&str> = text.lines().collect();
    let count = lines.len().max(1);
    let mut patch = format!(
        "diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{count} @@\n"
    );
    if lines.is_empty() {
        patch.push_str("+\n");
    } else {
        for line in lines {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
    }
    DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true))
        .ok()
        .and_then(|mut parsed| parsed.drain(..).next())
}

pub fn list_branches(workspace: &str) -> Result<Vec<GitBranch>, String> {
    let out = exec_git(
        workspace,
        &[
            "for-each-ref".into(),
            "--sort=-committerdate".into(),
            "--format=%(HEAD)%1f%(refname:short)%1f%(upstream:short)".into(),
            "refs/heads".into(),
        ],
    )?;
    Ok(parse_git_branches(&out))
}

pub fn checkout_branch(workspace: &str, branch: &str) -> Result<String, String> {
    exec_git(workspace, &["checkout".into(), branch.to_owned()])
}

pub fn create_branch(workspace: &str, branch: &str) -> Result<String, String> {
    exec_git(
        workspace,
        &["checkout".into(), "-b".into(), branch.to_owned()],
    )
}

/// Computes a forward-slash path relative to `workspace`, stripping Windows
/// `\\?\` verbatim prefixes and handling case-insensitive drive/folder prefixes.
fn workspace_rel_git_path(workspace: &str, path: &Path) -> String {
    let clean_ws = crate::strip_verbatim_prefix(Path::new(workspace));
    let clean_path = crate::strip_verbatim_prefix(path);
    let ws_key = crate::normalize_path_key(&clean_ws);
    let path_key = crate::normalize_path_key(&clean_path);
    if let Ok(rel_key) = path_key.strip_prefix(&ws_key) {
        let rel_depth = rel_key.components().count();
        let comps: Vec<_> = clean_path.components().collect();
        if comps.len() >= rel_depth {
            let mut rel = PathBuf::new();
            for comp in &comps[comps.len() - rel_depth..] {
                rel.push(comp.as_os_str());
            }
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    clean_path
        .strip_prefix(&clean_ws)
        .unwrap_or(&clean_path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Returns `(additions, deletions)` for a single workspace file against `HEAD`
/// (falling back to working-tree diff if `HEAD` is unborn).
pub fn file_diff_numstat(workspace: &str, path: &Path) -> Option<(usize, usize)> {
    let rel = workspace_rel_git_path(workspace, path);
    let out = exec_git(
        workspace,
        &[
            "diff".into(),
            "HEAD".into(),
            "--numstat".into(),
            "--".into(),
            rel.clone(),
        ],
    )
    .or_else(|_| {
        exec_git(
            workspace,
            &["diff".into(), "--numstat".into(), "--".into(), rel],
        )
    })
    .ok()?;
    out.lines().find_map(parse_numstat_line)
}

pub fn parse_numstat_line(line: &str) -> Option<(usize, usize)> {
    let mut parts = line.split('\t');
    let add = parts.next()?.trim().parse::<usize>().ok()?;
    let del = parts.next()?.trim().parse::<usize>().ok()?;
    Some((add, del))
}

/// Returns a concise single-line `git blame` summary for 1-based `line`.
pub fn line_blame_summary(workspace: &str, path: &Path, line: u32) -> Result<String, String> {
    let rel = workspace_rel_git_path(workspace, path);
    let range = format!("{line},{line}");
    let out = exec_git(
        workspace,
        &[
            "blame".into(),
            "-L".into(),
            range,
            "--porcelain".into(),
            "--".into(),
            rel,
        ],
    )?;
    parse_blame_porcelain(&out).ok_or_else(|| "No git blame info for this line.".to_owned())
}

pub fn parse_blame_porcelain(stdout: &str) -> Option<String> {
    let mut lines = stdout.lines();
    let header = lines.next()?;
    let hash = header.split_whitespace().next()?;
    if hash.chars().all(|c| c == '0') {
        return Some("Not committed yet".to_owned());
    }
    let short = &hash[..hash.len().min(7)];
    let mut author = String::new();
    let mut summary = String::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("author ") {
            author = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("summary ") {
            summary = rest.trim().to_owned();
        }
    }
    let mut out = short.to_owned();
    if !author.is_empty() {
        out.push_str(" · ");
        out.push_str(&author);
    }
    if !summary.is_empty() {
        out.push_str(" — ");
        out.push_str(&summary);
    }
    Some(out)
}

pub fn parse_git_log(stdout: &str) -> Vec<CommitEntry> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let hash = parts.next()?.trim().to_owned();
            let short_hash = parts.next()?.trim().to_owned();
            let author = parts.next()?.trim().to_owned();
            let relative_time = parts.next()?.trim().to_owned();
            let subject = parts.next()?.trim().to_owned();
            if hash.is_empty() {
                return None;
            }
            Some(CommitEntry {
                hash,
                short_hash,
                author,
                relative_time,
                subject,
            })
        })
        .collect()
}

pub fn parse_git_branches(stdout: &str) -> Vec<GitBranch> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let head = parts.next()?.trim();
            let name = parts.next()?.trim().to_owned();
            let upstream = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if name.is_empty() {
                return None;
            }
            Some(GitBranch {
                name,
                is_current: head == "*",
                upstream,
            })
        })
        .collect()
}

pub fn parse_porcelain_status(stdout: &str) -> Vec<GitStatusEntry> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let mut chars = line.chars();
        let Some(index) = chars.next() else {
            continue;
        };
        let Some(worktree) = chars.next() else {
            continue;
        };
        let raw_path = line[3..].trim();
        let path = raw_path
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(raw_path)
            .trim_matches('"')
            .to_owned();
        if !path.is_empty() {
            out.push(GitStatusEntry {
                path,
                index,
                worktree,
            });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkKind {
    Added,
    Modified,
    Deleted,
}

/// One zero-context (`git diff -U0`) hunk for gutter bars and inline revert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub kind: HunkKind,
    pub removed_lines: Vec<String>,
    pub added_lines: Vec<String>,
}

impl GitHunk {
    /// 1-based line number in the new file where this hunk sits (for navigation).
    pub fn focus_line_1based(&self) -> u32 {
        self.new_start.max(1) as u32
    }
}

/// Runs `git diff -U0 -- <file>` against HEAD (or index) and parses hunks.
pub fn file_git_hunks(workspace: &str, path: &Path) -> Vec<GitHunk> {
    let rel = workspace_rel_git_path(workspace, path);
    let out = exec_git(
        workspace,
        &[
            "diff".into(),
            "-U0".into(),
            "HEAD".into(),
            "--".into(),
            rel.clone(),
        ],
    )
    .or_else(|_| exec_git(workspace, &["diff".into(), "-U0".into(), "--".into(), rel]));
    match out {
        Ok(stdout) => parse_unified_zero_hunks(&stdout),
        Err(_) => Vec::new(),
    }
}

fn parse_range_pair(token: &str) -> Option<(usize, usize)> {
    let trimmed = token.trim_start_matches(['-', '+']);
    if let Some((a, b)) = trimmed.split_once(',') {
        Some((a.parse().ok()?, b.parse().ok()?))
    } else {
        Some((trimmed.parse().ok()?, 1))
    }
}

/// Parses `git diff -U0` output into exact `GitHunk`s.
pub fn parse_unified_zero_hunks(patch: &str) -> Vec<GitHunk> {
    let mut hunks = Vec::new();
    let mut current: Option<GitHunk> = None;

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            let Some((range_part, _)) = rest.split_once(" @@") else {
                continue;
            };
            let mut parts = range_part.split_whitespace();
            let Some(old_tok) = parts.next() else {
                continue;
            };
            let Some(new_tok) = parts.next() else {
                continue;
            };
            let (Some((old_start, old_count)), Some((new_start, new_count))) =
                (parse_range_pair(old_tok), parse_range_pair(new_tok))
            else {
                continue;
            };
            let kind = match (old_count, new_count) {
                (0, n) if n > 0 => HunkKind::Added,
                (o, 0) if o > 0 => HunkKind::Deleted,
                _ => HunkKind::Modified,
            };
            current = Some(GitHunk {
                old_start,
                old_count,
                new_start,
                new_count,
                kind,
                removed_lines: Vec::new(),
                added_lines: Vec::new(),
            });
            continue;
        }
        if let Some(h) = current.as_mut() {
            if line.starts_with("diff --git ") {
                if let Some(done) = current.take() {
                    hunks.push(done);
                }
            } else if let Some(removed) = line.strip_prefix('-') {
                if h.removed_lines.len() < h.old_count {
                    h.removed_lines.push(removed.to_owned());
                } else if line.starts_with("--- ") {
                    if let Some(done) = current.take() {
                        hunks.push(done);
                    }
                }
            } else if let Some(added) = line.strip_prefix('+') {
                if h.added_lines.len() < h.new_count {
                    h.added_lines.push(added.to_owned());
                } else if line.starts_with("+++ ") {
                    if let Some(done) = current.take() {
                        hunks.push(done);
                    }
                }
            }
        }
    }
    if let Some(h) = current {
        hunks.push(h);
    }
    hunks
}

/// Applies the reverse of a single `GitHunk` onto an LF-normalized buffer.
pub fn revert_hunk_in_text(text: &str, hunk: &GitHunk) -> String {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(str::to_owned).collect()
    };

    if hunk.new_count == 0 {
        // Pure deletion: re-insert removed_lines right after `new_start` (1-based).
        let insert_at = hunk.new_start.min(lines.len());
        lines.splice(insert_at..insert_at, hunk.removed_lines.iter().cloned());
    } else {
        let start = hunk.new_start.saturating_sub(1).min(lines.len());
        let end = (start + hunk.new_count).min(lines.len());
        lines.splice(start..end, hunk.removed_lines.iter().cloned());
    }

    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use gpui_component::diff::{DiffFile, DiffParseOptions};

    use super::{
        build_single_hunk_patch, count_diff_hunks, draft_conventional_commit,
        parse_blame_porcelain, parse_git_branches, parse_git_log, parse_numstat_line,
        parse_porcelain_status, parse_unified_zero_hunks, revert_hunk_in_text,
        split_raw_file_diffs, GitStatusEntry, HunkKind,
    };

    #[test]
    fn parses_standard_unified_patch() {
        let patch = concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "index 1111111..2222222 100644\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -1,3 +1,4 @@\n",
            " pub fn hello() {\n",
            "-    println!(\"old\");\n",
            "+    println!(\"new\");\n",
            "+    println!(\"more\");\n",
            " }\n",
        );
        let files =
            DiffFile::parse_with(patch, DiffParseOptions::new().truncated_hunks(true)).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path().as_ref(), "src/lib.rs");
        assert_eq!(files[0].additions(), 2);
        assert_eq!(files[0].deletions(), 1);
    }

    #[test]
    fn parses_git_porcelain_status_lines() {
        let raw = concat!(
            "M  app/Cargo.toml\n",
            " M app/src/main.rs\n",
            "MM app/src/editor.rs\n",
            "?? app/src/preview.rs\n",
            "R  old.rs -> new.rs\n",
        );
        let entries = parse_porcelain_status(raw);
        assert_eq!(entries.len(), 5);
        assert!(entries[0].is_staged() && !entries[0].is_unstaged());
        assert!(!entries[1].is_staged() && entries[1].is_unstaged());
        assert!(entries[2].is_staged() && entries[2].is_unstaged());
        assert!(entries[3].is_untracked() && entries[3].is_unstaged() && !entries[3].is_staged());
        assert_eq!(entries[4].path, "new.rs");
    }

    #[test]
    fn parses_git_log_and_branches() {
        let log_raw = "abcdef123456\x1fabcdef1\x1fNeon\x1f2 hours ago\x1fAdd Wave 3 IDE features\n";
        let commits = parse_git_log(log_raw);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].short_hash, "abcdef1");
        assert_eq!(commits[0].subject, "Add Wave 3 IDE features");

        let branch_raw = "*\x1fmain\x1forigin/main\n \x1ffeat/symbols\x1f\n";
        let branches = parse_git_branches(branch_raw);
        assert_eq!(branches.len(), 2);
        assert!(branches[0].is_current);
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(!branches[1].is_current);
        assert_eq!(branches[1].name, "feat/symbols");
    }

    #[test]
    fn parses_numstat_and_blame_porcelain() {
        assert_eq!(parse_numstat_line("14\t3\tapp/src/main.rs"), Some((14, 3)));
        assert_eq!(parse_numstat_line("-\t-\tbinary.png"), None);

        let committed = concat!(
            "4fd90491234567890abcdef1234567890abcdef1 10 10 1\n",
            "author Neon\n",
            "author-time 1796600000\n",
            "summary Add editor blame bar\n",
            "\tfn main() {}\n",
        );
        assert_eq!(
            parse_blame_porcelain(committed).as_deref(),
            Some("4fd9049 · Neon — Add editor blame bar")
        );

        let uncommitted =
            "0000000000000000000000000000000000000000 1 1 1\nauthor Not Committed Yet\n";
        assert_eq!(
            parse_blame_porcelain(uncommitted).as_deref(),
            Some("Not committed yet")
        );
    }

    #[test]
    fn parses_u0_hunks_and_reverts_single_hunk_cleanly() {
        let patch = concat!(
            "diff --git a/demo.rs b/demo.rs\n",
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -2,1 +2,2 @@\n",
            "-let a = 1;\n",
            "+let a = 2;\n",
            "+let b = 3;\n",
            "@@ -5,2 +6,0 @@\n",
            "-// old 1\n",
            "-// old 2\n",
        );
        let hunks = parse_unified_zero_hunks(patch);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].kind, HunkKind::Modified);
        assert_eq!(hunks[1].kind, HunkKind::Deleted);

        let modified = "fn main() {\nlet a = 2;\nlet b = 3;\nlet c = 4;\nlet d = 5;\n}\n";
        let reverted_first = revert_hunk_in_text(modified, &hunks[0]);
        assert_eq!(
            reverted_first,
            "fn main() {\nlet a = 1;\nlet c = 4;\nlet d = 5;\n}\n"
        );
    }

    #[test]
    fn splits_raw_file_diffs_and_extracts_single_hunk_patch() {
        let raw = concat!(
            "diff --git a/src/a.rs b/src/a.rs\n",
            "--- a/src/a.rs\n",
            "+++ b/src/a.rs\n",
            "@@ -1,2 +1,2 @@\n",
            "-let x = 1;\n",
            "+let x = 2;\n",
            "@@ -10,2 +10,2 @@\n",
            "-let y = 3;\n",
            "+let y = 4;\n",
            "diff --git a/src/b.rs b/src/b.rs\n",
            "--- a/src/b.rs\n",
            "+++ b/src/b.rs\n",
            "@@ -1,1 +1,1 @@\n",
            "-old\n",
            "+new\n",
        );
        let map = split_raw_file_diffs(raw);
        assert_eq!(map.len(), 2);
        let a_diff = map.get("src/a.rs").unwrap();
        assert_eq!(count_diff_hunks(a_diff), 2);
        let (hunk2, total) = build_single_hunk_patch(a_diff, 1).unwrap();
        assert_eq!(total, 2);
        assert!(hunk2.contains("--- a/src/a.rs"));
        assert!(hunk2.contains("-let y = 3;"));
        assert!(!hunk2.contains("-let x = 1;"));
    }

    #[test]
    fn drafts_conventional_commit_messages_from_staged_changes() {
        let docs = vec![GitStatusEntry {
            index: 'M',
            worktree: ' ',
            path: "docs/shortcuts.md".into(),
        }];
        assert_eq!(
            draft_conventional_commit(&docs, &std::collections::HashMap::new()),
            "docs(docs): update shortcuts.md"
        );

        let added = vec![GitStatusEntry {
            index: 'A',
            worktree: ' ',
            path: "app/src/lsp.rs".into(),
        }];
        assert_eq!(
            draft_conventional_commit(&added, &std::collections::HashMap::new()),
            "feat(lsp): add lsp.rs"
        );
    }

    #[test]
    fn parse_unified_zero_hunks_preserves_removed_double_dash_comments() {
        let patch = concat!(
            "diff --git a/script.lua b/script.lua\n",
            "--- a/script.lua\n",
            "+++ b/script.lua\n",
            "@@ -1,2 +1,1 @@\n",
            "--- header comment\n",
            "-local a = 1\n",
            "+local a = 2\n",
        );
        let hunks = parse_unified_zero_hunks(patch);
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            hunks[0].removed_lines,
            vec!["-- header comment".to_owned(), "local a = 1".to_owned()]
        );
        let reverted = revert_hunk_in_text("local a = 2\n", &hunks[0]);
        assert_eq!(reverted, "-- header comment\nlocal a = 1\n");
    }

    #[test]
    fn splits_diffs_with_spaces_and_b_slash_in_paths() {
        let raw = concat!(
            "diff --git a/docs/a b/note.md b/docs/a b/note.md\n",
            "--- a/docs/a b/note.md\n",
            "+++ b/docs/a b/note.md\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
        );
        let map = split_raw_file_diffs(raw);
        assert!(map.contains_key("docs/a b/note.md"));
        assert_eq!(
            super::workspace_rel_git_path(
                r"C:\Users\Dev\Repo",
                std::path::Path::new(r"\\?\c:\users\dev\repo\docs\a b\note.md")
            ),
            "docs/a b/note.md"
        );
    }
}
