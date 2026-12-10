//! Workspace-wide literal and regex search (`Ctrl+Shift+F`) for the left dock.
//! Runs off the UI thread, groups hits by file, and jumps straight to the
//! matching `line:col` inside `EditorPane`.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use regex::{NoExpand, RegexBuilder};

use crate::explorer;
use crate::languages;
use crate::palette as c;
use crate::MONO;

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SEARCH_HITS: usize = 2_000;
const MAX_SNIPPET_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, Default)]
struct SearchOptions {
    case_sensitive: bool,
    use_regex: bool,
    whole_word: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub line: u32,
    pub column: u32,
    pub preview: String,
    pub match_start: usize,
    pub match_end: usize,
}

#[derive(Clone, Debug)]
pub struct FileMatches {
    pub rel: String,
    pub path: PathBuf,
    pub hits: Vec<SearchHit>,
}

struct SearchOutcome {
    files: Vec<FileMatches>,
    total_hits: usize,
    truncated: bool,
}

pub enum SearchEvent {
    OpenLocation {
        path: PathBuf,
        row: u32,
        column: u32,
    },
    RequestReplace {
        paths: Vec<PathBuf>,
        is_all: bool,
    },
    FilesReplaced(Vec<PathBuf>),
}

impl EventEmitter<SearchEvent> for SearchPanel {}

pub struct SearchPanel {
    workspace: String,
    query: Entity<TextareaState>,
    replace_input: Entity<TextareaState>,
    files_filter: Entity<TextareaState>,
    replace_open: bool,
    filter_open: bool,
    case_sensitive: bool,
    use_regex: bool,
    whole_word: bool,
    searching: bool,
    has_searched: bool,
    replacing: bool,
    confirm_replace_all: bool,
    truncated: bool,
    total_hits: usize,
    results: Vec<FileMatches>,
    last_search_query: String,
    last_search_options: SearchOptions,
    collapsed_files: HashSet<PathBuf>,
    notice: Option<String>,
    error: Option<String>,
    generation: u64,
    _subs: Vec<Subscription>,
}

impl SearchPanel {
    pub fn new(workspace: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Search in workspace — Enter")
        });
        let replace_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Replace with…")
        });
        let files_filter = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Files glob (e.g. *.rs, src/**, !tests/**)")
        });
        let sub = cx.subscribe_in(&query, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.run_search(cx);
            }
        });
        let rep_sub = cx.subscribe_in(
            &replace_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    if !this.results.is_empty() && !this.replacing {
                        this.confirm_replace_all = true;
                        cx.notify();
                    }
                }
            },
        );
        let filter_sub = cx.subscribe_in(
            &files_filter,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.run_search(cx);
                }
            },
        );
        Self {
            workspace,
            query,
            replace_input,
            files_filter,
            replace_open: false,
            filter_open: false,
            case_sensitive: false,
            use_regex: false,
            whole_word: false,
            searching: false,
            has_searched: false,
            replacing: false,
            confirm_replace_all: false,
            truncated: false,
            total_hits: 0,
            results: Vec::new(),
            last_search_query: String::new(),
            last_search_options: SearchOptions::default(),
            collapsed_files: HashSet::new(),
            notice: None,
            error: None,
            generation: 0,
            _subs: vec![sub, rep_sub, filter_sub],
        }
    }

    fn search_options(&self) -> SearchOptions {
        SearchOptions {
            case_sensitive: self.case_sensitive,
            use_regex: self.use_regex,
            whole_word: self.whole_word,
        }
    }

    pub fn set_workspace(&mut self, workspace: String, cx: &mut Context<Self>) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.generation = self.generation.wrapping_add(1);
        self.searching = false;
        self.results.clear();
        self.last_search_query.clear();
        self.collapsed_files.clear();
        self.has_searched = false;
        self.total_hits = 0;
        self.truncated = false;
        self.confirm_replace_all = false;
        self.notice = None;
        self.error = None;
        cx.notify();
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn focus_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_open = true;
        if self.query.read(cx).value().trim().is_empty() {
            self.query.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.replace_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn request_replace_files(&mut self, paths: Vec<PathBuf>, is_all: bool, cx: &mut Context<Self>) {
        if paths.is_empty() || self.replacing {
            return;
        }
        cx.emit(SearchEvent::RequestReplace { paths, is_all });
    }

    pub fn execute_replace(
        &mut self,
        paths: Vec<PathBuf>,
        is_all: bool,
        dirty_open_paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let (raw, options) = if !self.last_search_query.is_empty() {
            (self.last_search_query.clone(), self.last_search_options)
        } else {
            let current = self
                .query
                .read(cx)
                .value()
                .trim_matches(['\r', '\n'])
                .to_owned();
            (current, self.search_options())
        };
        if raw.is_empty() || paths.is_empty() || self.replacing {
            return;
        }
        let dirty_keys: HashSet<String> = dirty_open_paths
            .iter()
            .map(|p| normalize_cmp_path(p))
            .collect();
        let mut clean_paths = Vec::with_capacity(paths.len());
        let mut skipped_dirty = 0usize;
        for path in paths {
            if dirty_keys.contains(&normalize_cmp_path(&path)) {
                skipped_dirty += 1;
            } else {
                clean_paths.push(path);
            }
        }
        if clean_paths.is_empty() {
            self.confirm_replace_all = false;
            self.error = Some(format!(
                "Save {} unsaved open file{} before replacing so edits aren't overwritten.",
                skipped_dirty,
                if skipped_dirty == 1 { "" } else { "s" },
            ));
            cx.notify();
            return;
        }
        let replacement = self.replace_input.read(cx).value().to_string();
        let was_truncated = is_all && self.truncated;
        self.replacing = true;
        self.confirm_replace_all = false;
        self.notice = None;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(replace_in_files(&clean_paths, &raw, &replacement, options));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.replacing = false;
                match result {
                    Ok((files_changed, count, changed_paths)) => {
                        let mut msg = format!(
                            "Replaced {count} occurrence{} across {files_changed} file{}.",
                            if count == 1 { "" } else { "s" },
                            if files_changed == 1 { "" } else { "s" },
                        );
                        if skipped_dirty > 0 {
                            msg.push_str(&format!(
                                " Skipped {skipped_dirty} unsaved open file{} (save first).",
                                if skipped_dirty == 1 { "" } else { "s" },
                            ));
                        }
                        if was_truncated {
                            msg.push_str(
                                " Results were capped at 2,000 hits — search again for remaining files.",
                            );
                        }
                        this.notice = Some(msg);
                        if !changed_paths.is_empty() {
                            cx.emit(SearchEvent::FilesReplaced(changed_paths));
                        }
                        this.run_search_keep_notice(cx);
                    }
                    Err(err) => {
                        this.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn replace_all(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.results.iter().map(|g| g.path.clone()).collect();
        self.request_replace_files(paths, true, cx);
    }

    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.run_search_keep_notice(cx);
    }

    fn run_search_keep_notice(&mut self, cx: &mut Context<Self>) {
        self.confirm_replace_all = false;
        let raw = self
            .query
            .read(cx)
            .value()
            .trim_matches(['\r', '\n'])
            .to_owned();
        self.generation = self.generation.wrapping_add(1);
        let gen = self.generation;
        if raw.is_empty() {
            self.searching = false;
            self.has_searched = false;
            self.results.clear();
            self.last_search_query.clear();
            self.collapsed_files.clear();
            self.total_hits = 0;
            self.truncated = false;
            self.error = None;
            cx.notify();
            return;
        }

        let workspace = self.workspace.clone();
        let options = self.search_options();
        let query_snapshot = raw.clone();
        let filter_raw = if self.filter_open {
            self.files_filter.read(cx).value().trim().to_owned()
        } else {
            String::new()
        };
        self.searching = true;
        self.has_searched = true;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(search_workspace(
                Path::new(&workspace),
                &raw,
                options,
                &filter_raw,
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.generation != gen {
                    return;
                }
                this.searching = false;
                match result {
                    Ok(outcome) => {
                        this.results = outcome.files;
                        this.total_hits = outcome.total_hits;
                        this.truncated = outcome.truncated;
                        this.last_search_query = query_snapshot;
                        this.last_search_options = options;
                        this.error = None;
                    }
                    Err(err) => {
                        this.results.clear();
                        this.last_search_query.clear();
                        this.total_hits = 0;
                        this.truncated = false;
                        this.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle_chip = |id: &'static str, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .px_1p5()
                .h(px(20.))
                .rounded_sm()
                .text_xs()
                .font_family(MONO)
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(c::accent()).text_color(c::bg()).font_semibold()
                })
                .when(!active, |d| {
                    d.bg(c::element())
                        .text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                })
                .child(label)
        };

        v_flex()
            .size_full()
            .bg(c::surface())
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
                            .px_1p5()
                            .py_0p5()
                            .child(Textarea::new(&self.query).appearance(false).bordered(false)),
                    )
                    .when(self.replace_open, |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(c::border_strong())
                                        .bg(c::editor_dark())
                                        .px_1p5()
                                        .py_0p5()
                                        .child(
                                            Textarea::new(&self.replace_input)
                                                .appearance(false)
                                                .bordered(false),
                                        ),
                                )
                                .child(
                                    Button::new("search-replace-all")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Replace)
                                        .label("All")
                                        .tooltip("Replace in all matching files")
                                        .disabled(self.replacing || self.results.is_empty())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if !this.results.is_empty() && !this.replacing {
                                                this.confirm_replace_all = true;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        )
                    })
                    .when(self.confirm_replace_all && !self.results.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .px_2()
                                .py_1()
                                .gap_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(c::yellow())
                                .bg(c::editor_dark())
                                .text_xs()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(c::text())
                                        .child(format!(
                                            "Replace {} match{} in {} file{}?",
                                            self.total_hits,
                                            if self.total_hits == 1 { "" } else { "es" },
                                            self.results.len(),
                                            if self.results.len() == 1 { "" } else { "s" },
                                        )),
                                )
                                .child(
                                    Button::new("search-replace-confirm")
                                        .danger()
                                        .xsmall()
                                        .label("Replace")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.replace_all(cx);
                                        })),
                                )
                                .child(
                                    Button::new("search-replace-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_replace_all = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(self.filter_open, |d| {
                        d.child(
                            div()
                                .rounded_md()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::editor_dark())
                                .px_1p5()
                                .py_0p5()
                                .child(
                                    Textarea::new(&self.files_filter)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                toggle_chip("search-case", "Aa", self.case_sensitive).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.case_sensitive = !this.case_sensitive;
                                        this.run_search_keep_notice(cx);
                                    }),
                                ),
                            )
                            .child(
                                toggle_chip("search-whole-word", r"\b", self.whole_word).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.whole_word = !this.whole_word;
                                        this.run_search_keep_notice(cx);
                                    }),
                                ),
                            )
                            .child(toggle_chip("search-regex", ".*", self.use_regex).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.use_regex = !this.use_regex;
                                    this.run_search_keep_notice(cx);
                                }),
                            ))
                            .child(
                                toggle_chip("search-toggle-filter", "*.*", self.filter_open)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.filter_open = !this.filter_open;
                                        if this.filter_open {
                                            this.files_filter
                                                .update(cx, |s, cx| s.focus(window, cx));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                toggle_chip("search-toggle-replace", "⇄", self.replace_open)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.replace_open = !this.replace_open;
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("search-run")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Search)
                                    .label("Find")
                                    .on_click(cx.listener(|this, _, _, cx| this.run_search(cx))),
                            ),
                    )
                    .when_some(self.notice.clone(), |d, msg| {
                        d.child(div().text_xs().text_color(c::green()).child(msg))
                    })
                    .when(self.searching, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::accent())
                                .child("Searching workspace…"),
                        )
                    })
                    .when(!self.searching && self.total_hits > 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(format!(
                                    "{}{} match{} in {} file{}",
                                    self.total_hits,
                                    if self.truncated { "+" } else { "" },
                                    if self.total_hits == 1 { "" } else { "es" },
                                    self.results.len(),
                                    if self.results.len() == 1 { "" } else { "s" },
                                )),
                        )
                    }),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .px_2()
                        .py_1p5()
                        .text_xs()
                        .text_color(c::red())
                        .child(err),
                )
            })
            .child(
                v_flex()
                    .id("search-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .gap_1()
                    .when(
                        self.has_searched
                            && !self.searching
                            && self.results.is_empty()
                            && self.error.is_none(),
                        |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_3()
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .child("No matches found."),
                            )
                        },
                    )
                    .children(self.results.iter().enumerate().map(|(file_ix, group)| {
                        let lang_color = languages::detect_for_path(&group.path, None).hsla();
                        let collapsed = self.collapsed_files.contains(&group.path);
                        let toggle_path = group.path.clone();
                        v_flex()
                            .id(("search-file", file_ix))
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .id(("search-file-hdr", file_ix))
                                    .px_1p5()
                                    .py_0p5()
                                    .gap_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.collapsed_files.remove(&toggle_path) {
                                            this.collapsed_files.insert(toggle_path.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child(
                                        Icon::new(if collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .xsmall()
                                        .text_color(c::text_placeholder()),
                                    )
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
                                            .child(group.rel.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1()
                                            .rounded_full()
                                            .bg(c::element())
                                            .text_color(c::text_muted())
                                            .child(group.hits.len().to_string()),
                                    )
                                    .when(self.replace_open, |row| {
                                        let file_path = group.path.clone();
                                        row.child(
                                            div()
                                                .id(("replace-file", file_ix))
                                                .p_0p5()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .text_color(c::text_placeholder())
                                                .hover(|s| {
                                                    s.bg(c::element()).text_color(c::accent())
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.request_replace_files(
                                                        vec![file_path.clone()],
                                                        false,
                                                        cx,
                                                    );
                                                }))
                                                .child(Icon::new(IconName::Replace).xsmall()),
                                        )
                                    }),
                            )
                            .when(!collapsed, |d| {
                                d.children(group.hits.iter().enumerate().map(|(hit_ix, hit)| {
                                    let path = group.path.clone();
                                    let row = hit.line;
                                    let col = hit.column;
                                    let (before, matched, after) = split_highlight(
                                        &hit.preview,
                                        hit.match_start,
                                        hit.match_end,
                                    );
                                    h_flex()
                                        .id(("search-hit", file_ix * 10_000 + hit_ix))
                                        .pl_4()
                                        .pr_1p5()
                                        .py_0p5()
                                        .gap_1p5()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_xs()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(SearchEvent::OpenLocation {
                                                path: path.clone(),
                                                row,
                                                column: col,
                                            });
                                        }))
                                        .child(
                                            div()
                                                .w(px(46.))
                                                .flex_none()
                                                .font_family(MONO)
                                                .text_color(c::text_placeholder())
                                                .child(format!("{row}:{col}")),
                                        )
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .font_family(MONO)
                                                .text_color(c::text_muted())
                                                .when(!before.is_empty(), |r| r.child(before))
                                                .when(!matched.is_empty(), |r| {
                                                    r.child(
                                                        div()
                                                            .px_0p5()
                                                            .rounded_sm()
                                                            .bg(c::accent().opacity(0.24))
                                                            .text_color(c::text())
                                                            .child(matched),
                                                    )
                                                })
                                                .when(!after.is_empty(), |r| {
                                                    r.child(div().truncate().child(after))
                                                }),
                                        )
                                }))
                            })
                    })),
            )
    }
}

struct GlobMatcher {
    match_full_path: bool,
    regex: regex::Regex,
}

impl GlobMatcher {
    fn compile(pattern: &str) -> Result<Self, String> {
        let normalized = pattern.trim().replace('\\', "/");
        let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
        let match_full_path = trimmed.contains('/');
        let expr = format!("^{}$", explorer::glob_to_regex(trimmed));
        let regex = RegexBuilder::new(&expr)
            .case_insensitive(cfg!(windows))
            .build()
            .map_err(|e| format!("Invalid file filter `{pattern}`: {e}"))?;
        Ok(Self {
            match_full_path,
            regex,
        })
    }

    fn is_match(&self, rel: &str) -> bool {
        let target = if self.match_full_path {
            rel
        } else {
            rel.rsplit('/').next().unwrap_or(rel)
        };
        self.regex.is_match(target)
    }
}

#[derive(Default)]
struct FileGlobFilter {
    includes: Vec<GlobMatcher>,
    excludes: Vec<GlobMatcher>,
}

impl FileGlobFilter {
    fn parse(raw: &str) -> Result<Self, String> {
        let mut filter = Self::default();
        for token in raw.split([',', ';']) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(neg) = trimmed.strip_prefix('!') {
                let neg = neg.trim();
                if !neg.is_empty() {
                    filter.excludes.push(GlobMatcher::compile(neg)?);
                }
            } else {
                filter.includes.push(GlobMatcher::compile(trimmed)?);
            }
        }
        Ok(filter)
    }

    fn matches(&self, rel: &str) -> bool {
        let included = self.includes.is_empty() || self.includes.iter().any(|g| g.is_match(rel));
        included && !self.excludes.iter().any(|g| g.is_match(rel))
    }
}

fn normalize_cmp_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    #[cfg(windows)]
    {
        stripped.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.to_owned()
    }
}

fn build_search_regex(query: &str, options: SearchOptions) -> Result<regex::Regex, String> {
    let base = if options.use_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let pattern = if options.whole_word {
        format!(r"\b(?:{base})\b")
    } else {
        base
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}"))
}

fn search_workspace(
    root: &Path,
    query: &str,
    options: SearchOptions,
    files_filter: &str,
) -> Result<SearchOutcome, String> {
    let regex = build_search_regex(query, options)?;
    let glob_filter = FileGlobFilter::parse(files_filter)?;

    let indexed = explorer::index_workspace_files(root);
    let mut files = Vec::new();
    let mut total_hits = 0usize;
    let mut truncated = false;

    for file in indexed {
        if total_hits >= MAX_SEARCH_HITS {
            truncated = true;
            break;
        }
        if !glob_filter.matches(&file.rel) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&file.path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file.path) else {
            continue;
        };
        if bytes[..bytes.len().min(4096)].contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let remaining = MAX_SEARCH_HITS - total_hits;
        let hits = search_text(text, &regex, remaining);
        if !hits.is_empty() {
            total_hits += hits.len();
            files.push(FileMatches {
                rel: file.rel,
                path: file.path,
                hits,
            });
            if total_hits >= MAX_SEARCH_HITS {
                truncated = true;
                break;
            }
        }
    }

    Ok(SearchOutcome {
        files,
        total_hits,
        truncated,
    })
}

fn split_highlight(preview: &str, start: usize, end: usize) -> (String, String, String) {
    if start < end
        && end <= preview.len()
        && preview.is_char_boundary(start)
        && preview.is_char_boundary(end)
    {
        (
            preview[..start].to_owned(),
            preview[start..end].to_owned(),
            preview[end..].to_owned(),
        )
    } else {
        (preview.to_owned(), String::new(), String::new())
    }
}

fn build_match_snippet(line: &str, m_start: usize, m_end: usize) -> (String, usize, usize) {
    let lead_trim = line.len() - line.trim_start().len();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (String::new(), 0, 0);
    }
    let rel_start = m_start.saturating_sub(lead_trim).min(trimmed.len());
    let rel_end = m_end.saturating_sub(lead_trim).min(trimmed.len());
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    if chars.len() <= MAX_SNIPPET_CHARS {
        return (trimmed.to_owned(), rel_start, rel_end);
    }
    let match_char = chars.partition_point(|&(b, _)| b < rel_start);
    let win_start_char = match_char.saturating_sub(36);
    let win_end_char = (win_start_char + MAX_SNIPPET_CHARS).min(chars.len());
    let byte_start = chars[win_start_char].0;
    let byte_end = if win_end_char < chars.len() {
        chars[win_end_char].0
    } else {
        trimmed.len()
    };
    let mut out = String::new();
    let mut prefix_len = 0usize;
    if win_start_char > 0 {
        out.push('…');
        prefix_len = '…'.len_utf8();
    }
    out.push_str(&trimmed[byte_start..byte_end]);
    if win_end_char < chars.len() {
        out.push('…');
    }
    let adj_start = prefix_len + rel_start.saturating_sub(byte_start);
    let adj_end = (prefix_len + rel_end.saturating_sub(byte_start)).min(out.len());
    (out, adj_start, adj_end)
}

fn search_text(text: &str, regex: &regex::Regex, max_hits: usize) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    for (line_ix, line) in text.lines().enumerate() {
        for m in regex.find_iter(line) {
            let column = line[..m.start()].chars().count() as u32 + 1;
            let (preview, match_start, match_end) = build_match_snippet(line, m.start(), m.end());
            hits.push(SearchHit {
                line: line_ix as u32 + 1,
                column,
                preview,
                match_start,
                match_end,
            });
            if hits.len() >= max_hits || m.is_empty() {
                break;
            }
        }
        if hits.len() >= max_hits {
            break;
        }
    }
    hits
}

fn replace_in_text(
    text: &str,
    query: &str,
    replacement: &str,
    options: SearchOptions,
) -> Result<(String, usize), String> {
    let regex = build_search_regex(query, options)?;
    let count = regex.find_iter(text).count();
    if count == 0 {
        return Ok((text.to_owned(), 0));
    }
    let replaced = if options.use_regex {
        regex.replace_all(text, replacement).into_owned()
    } else {
        regex.replace_all(text, NoExpand(replacement)).into_owned()
    };
    Ok((replaced, count))
}

fn replace_in_files(
    paths: &[PathBuf],
    query: &str,
    replacement: &str,
    options: SearchOptions,
) -> Result<(usize, usize, Vec<PathBuf>), String> {
    let mut files_changed = 0usize;
    let mut total_count = 0usize;
    let mut changed_paths = Vec::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes[..bytes.len().min(4096)].contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let (updated, count) = replace_in_text(text, query, replacement, options)?;
        if count > 0 && updated != text {
            std::fs::write(path, updated.as_bytes())
                .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
            files_changed += 1;
            total_count += count;
            changed_paths.push(path.clone());
        }
    }
    Ok((files_changed, total_count, changed_paths))
}

#[cfg(test)]
mod tests {
    use regex::RegexBuilder;

    use super::{build_search_regex, replace_in_text, search_text, FileGlobFilter, SearchOptions};

    #[test]
    fn finds_literal_and_case_sensitive_matches() {
        let sample = "fn Alpha() {}\nfn alpha() {}\nlet beta = 1;\n";
        let ci = RegexBuilder::new(&regex::escape("alpha"))
            .case_insensitive(true)
            .build()
            .unwrap();
        let hits = search_text(sample, &ci, 50);
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].line, hits[0].column), (1, 4));
        assert_eq!((hits[1].line, hits[1].column), (2, 4));

        let cs = RegexBuilder::new(&regex::escape("Alpha"))
            .case_insensitive(false)
            .build()
            .unwrap();
        let hits_cs = search_text(sample, &cs, 50);
        assert_eq!(hits_cs.len(), 1);
        assert_eq!(hits_cs[0].line, 1);
    }

    #[test]
    fn finds_multiple_matches_on_the_same_line() {
        let sample = "foo + bar + foo + foo\n";
        let re = build_search_regex(
            "foo",
            SearchOptions {
                case_sensitive: true,
                use_regex: false,
                whole_word: false,
            },
        )
        .unwrap();
        let hits = search_text(sample, &re, 50);
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits.iter().map(|h| (h.line, h.column)).collect::<Vec<_>>(),
            vec![(1, 1), (1, 13), (1, 19)]
        );
    }

    #[test]
    fn supports_whole_word_search_and_replace() {
        let sample = "let foo = foobar + foo;\n";
        let opts = SearchOptions {
            case_sensitive: true,
            use_regex: false,
            whole_word: true,
        };
        let re = build_search_regex("foo", opts).unwrap();
        let hits = search_text(sample, &re, 50);
        assert_eq!(hits.len(), 2);
        let (out, count) = replace_in_text(sample, "foo", "baz", opts).unwrap();
        assert_eq!(count, 2);
        assert_eq!(out, "let baz = foobar + baz;\n");
    }

    #[test]
    fn filters_files_with_include_and_exclude_globs() {
        let filter = FileGlobFilter::parse("*.rs, src/**, !tests/**, !*_test.rs").unwrap();
        assert!(filter.matches("app/src/main.rs"));
        assert!(filter.matches("src/assets/icon.svg"));
        assert!(!filter.matches("docs/index.html"));
        assert!(!filter.matches("tests/integration.rs"));
        assert!(!filter.matches("app/src/foo_test.rs"));

        let empty = FileGlobFilter::parse("").unwrap();
        assert!(empty.matches("anything/file.txt"));
    }

    #[test]
    fn supports_regex_patterns() {
        let sample = "let x1 = 10;\nlet y2 = 20;\n";
        let re = RegexBuilder::new(r"[xy]\d\s*=\s*\d+")
            .case_insensitive(false)
            .build()
            .unwrap();
        let hits = search_text(sample, &re, 50);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn replaces_literal_and_regex_matches_safely() {
        let lit = SearchOptions {
            case_sensitive: true,
            use_regex: false,
            whole_word: false,
        };
        let (out, n) = replace_in_text("price = OLD + OLD", "OLD", "$100", lit).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "price = $100 + $100");

        let re = SearchOptions {
            case_sensitive: true,
            use_regex: true,
            whole_word: false,
        };
        let (out_re, n_re) = replace_in_text("fn foo_1() {}", r"foo_(\d+)", "bar_$1", re).unwrap();
        assert_eq!(n_re, 1);
        assert_eq!(out_re, "fn bar_1() {}");
    }

    #[test]
    fn windows_long_lines_around_match_with_exact_highlight_bounds() {
        let prefix = "a".repeat(160);
        let sample = format!("{prefix}NEEDLE_TOKEN suffix");
        let re = RegexBuilder::new("NEEDLE_TOKEN").build().unwrap();
        let hits = search_text(&sample, &re, 10);
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert!(h.preview.starts_with('…'));
        assert_eq!(&h.preview[h.match_start..h.match_end], "NEEDLE_TOKEN");
    }

    #[test]
    fn multiline_regex_replace_matches_line_anchors_on_lf_and_crlf() {
        let re = SearchOptions {
            case_sensitive: true,
            use_regex: true,
            whole_word: false,
        };
        let sample = "alpha;\r\nbeta;\r\ngamma;";
        let (out, count) = replace_in_text(sample, r"^(\w+);$", "${1}_ok;", re).unwrap();
        assert_eq!(count, 3);
        assert_eq!(out, "alpha_ok;\r\nbeta_ok;\r\ngamma_ok;");
    }
}
