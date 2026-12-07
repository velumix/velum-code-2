//! Workspace-wide literal and regex search (`Ctrl+Shift+F`) for the left dock.
//! Runs off the UI thread, groups hits by file, and jumps straight to the
//! matching `line:col` inside `EditorPane`.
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
const MAX_SEARCH_HITS: usize = 500;
const MAX_SNIPPET_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub line: u32,
    pub column: u32,
    pub preview: String,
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
    FilesReplaced(Vec<PathBuf>),
}

impl EventEmitter<SearchEvent> for SearchPanel {}

pub struct SearchPanel {
    workspace: String,
    query: Entity<TextareaState>,
    replace_input: Entity<TextareaState>,
    replace_open: bool,
    case_sensitive: bool,
    use_regex: bool,
    searching: bool,
    replacing: bool,
    truncated: bool,
    total_hits: usize,
    results: Vec<FileMatches>,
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
                    this.replace_all(cx);
                }
            },
        );
        Self {
            workspace,
            query,
            replace_input,
            replace_open: false,
            case_sensitive: false,
            use_regex: false,
            searching: false,
            replacing: false,
            truncated: false,
            total_hits: 0,
            results: Vec::new(),
            notice: None,
            error: None,
            generation: 0,
            _subs: vec![sub, rep_sub],
        }
    }

    pub fn set_workspace(&mut self, workspace: String, cx: &mut Context<Self>) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.results.clear();
        self.total_hits = 0;
        self.truncated = false;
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

    fn replace_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let raw = self.query.read(cx).value().trim().to_owned();
        if raw.is_empty() || paths.is_empty() || self.replacing {
            return;
        }
        let replacement = self.replace_input.read(cx).value().to_string();
        let case_sensitive = self.case_sensitive;
        let use_regex = self.use_regex;
        self.replacing = true;
        self.notice = None;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(replace_in_files(
                &paths,
                &raw,
                &replacement,
                case_sensitive,
                use_regex,
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.replacing = false;
                match result {
                    Ok((files_changed, count, changed_paths)) => {
                        this.notice = Some(format!(
                            "Replaced {count} occurrence{} across {files_changed} file{}.",
                            if count == 1 { "" } else { "s" },
                            if files_changed == 1 { "" } else { "s" },
                        ));
                        if !changed_paths.is_empty() {
                            cx.emit(SearchEvent::FilesReplaced(changed_paths));
                        }
                        this.run_search(cx);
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
        self.replace_files(paths, cx);
    }

    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let raw = self.query.read(cx).value().trim().to_owned();
        self.generation = self.generation.wrapping_add(1);
        let gen = self.generation;
        if raw.is_empty() {
            self.searching = false;
            self.results.clear();
            self.total_hits = 0;
            self.truncated = false;
            self.error = None;
            cx.notify();
            return;
        }

        let workspace = self.workspace.clone();
        let case_sensitive = self.case_sensitive;
        let use_regex = self.use_regex;
        self.searching = true;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(search_workspace(
                Path::new(&workspace),
                &raw,
                case_sensitive,
                use_regex,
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
                        this.error = None;
                    }
                    Err(err) => {
                        this.results.clear();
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
                                            this.replace_all(cx);
                                        })),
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
                                        this.run_search(cx);
                                    }),
                                ),
                            )
                            .child(toggle_chip("search-regex", ".*", self.use_regex).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.use_regex = !this.use_regex;
                                    this.run_search(cx);
                                }),
                            ))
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
                    .children(self.results.iter().enumerate().map(|(file_ix, group)| {
                        let lang_color = languages::detect_for_path(&group.path, None).hsla();
                        v_flex()
                            .id(("search-file", file_ix))
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .px_1p5()
                                    .py_0p5()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(c::text())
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
                                                    this.replace_files(vec![file_path.clone()], cx);
                                                }))
                                                .child(Icon::new(IconName::Replace).xsmall()),
                                        )
                                    }),
                            )
                            .children(group.hits.iter().enumerate().map(|(hit_ix, hit)| {
                                let path = group.path.clone();
                                let row = hit.line;
                                let col = hit.column;
                                h_flex()
                                    .id(("search-hit", file_ix * 1000 + hit_ix))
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
                                            .w(px(34.))
                                            .flex_none()
                                            .font_family(MONO)
                                            .text_color(c::text_placeholder())
                                            .child(format!("{row}")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(MONO)
                                            .text_color(c::text_muted())
                                            .child(hit.preview.clone()),
                                    )
                            }))
                    })),
            )
    }
}

fn search_workspace(
    root: &Path,
    query: &str,
    case_sensitive: bool,
    use_regex: bool,
) -> Result<SearchOutcome, String> {
    let pattern = if use_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}"))?;

    let indexed = explorer::index_workspace_files(root);
    let mut files = Vec::new();
    let mut total_hits = 0usize;
    let mut truncated = false;

    for file in indexed {
        if total_hits >= MAX_SEARCH_HITS {
            truncated = true;
            break;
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

fn search_text(text: &str, regex: &regex::Regex, max_hits: usize) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    for (line_ix, line) in text.lines().enumerate() {
        if let Some(m) = regex.find(line) {
            let column = line[..m.start()].chars().count() as u32 + 1;
            let trimmed = line.trim();
            let preview = match trimmed.char_indices().nth(MAX_SNIPPET_CHARS) {
                Some((cut, _)) => format!("{}…", &trimmed[..cut]),
                None => trimmed.to_owned(),
            };
            hits.push(SearchHit {
                line: line_ix as u32 + 1,
                column,
                preview,
            });
            if hits.len() >= max_hits {
                break;
            }
        }
    }
    hits
}

fn replace_in_text(
    text: &str,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
    use_regex: bool,
) -> Result<(String, usize), String> {
    let pattern = if use_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}"))?;
    let count = regex.find_iter(text).count();
    if count == 0 {
        return Ok((text.to_owned(), 0));
    }
    let replaced = if use_regex {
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
    case_sensitive: bool,
    use_regex: bool,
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
        let (updated, count) =
            replace_in_text(text, query, replacement, case_sensitive, use_regex)?;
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

    use super::{replace_in_text, search_text};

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
        let (out, n) = replace_in_text("price = OLD + OLD", "OLD", "$100", true, false).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "price = $100 + $100");

        let (out_re, n_re) =
            replace_in_text("fn foo_1() {}", r"foo_(\d+)", "bar_$1", true, true).unwrap();
        assert_eq!(n_re, 1);
        assert_eq!(out_re, "fn bar_1() {}");
    }
}
