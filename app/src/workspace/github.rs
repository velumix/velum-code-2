//! Built-in GitHub Hub (`ViewKind::GitHub`): repository overview, live Pull Requests
//! & Issues browser, inline issue creation, and one-click "Send to Agent" actions.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{self, GitHubIssue, GitHubPullRequest};
use crate::ui::UiStyled as _;
use crate::{palette as c, SettingsCategory, ViewKind, Workspace, MONO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitHubHubTab {
    Pulls,
    Issues,
    NewIssue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitHubStateFilter {
    Open,
    Closed,
    All,
}

impl GitHubStateFilter {
    pub(crate) const ALL: [Self; 3] = [Self::Open, Self::Closed, Self::All];

    pub(crate) fn as_api_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Closed => "Closed",
            Self::All => "All",
        }
    }
}

impl Workspace {
    /// Refreshes GitHub profile, repository details, pull requests, and issues off the UI thread.
    pub(crate) fn load_github_hub(&mut self, cx: &mut Context<Self>) {
        if self.github_loading {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let raw_repo = self.github_repo_input.read(cx).value().trim().to_owned();
        let repo_override = if raw_repo.is_empty() {
            None
        } else {
            Some(raw_repo)
        };
        let filter = self.github_filter.as_api_str().to_owned();

        self.github_loading = true;
        self.github_error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let profile = backend::github_user_profile(&app).ok();
            let repo_ref = repo_override.as_deref();
            let details = backend::github_repo_details(&app, &workspace, repo_ref);
            let (pulls, issues, err) = match &details {
                Ok(_) => {
                    let pulls =
                        backend::github_repo_pulls(&app, &workspace, repo_ref, Some(&filter))
                            .unwrap_or_default();
                    let issues =
                        backend::github_repo_issues(&app, &workspace, repo_ref, Some(&filter))
                            .unwrap_or_default();
                    (pulls, issues, None)
                }
                Err(e) => (Vec::new(), Vec::new(), Some(e.clone())),
            };
            let _ = tx.send((profile, details.ok(), pulls, issues, err));
        });
        cx.spawn(async move |this, cx| {
            let Ok((profile, repo, pulls, issues, err)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.github_loading = false;
                this.github_profile = profile;
                this.github_repo = repo;
                this.github_pulls = pulls;
                this.github_issues = issues;
                this.github_error = err;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn create_github_issue_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.github_creating {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let title = self.github_issue_title.read(cx).value().trim().to_owned();
        if title.is_empty() {
            self.github_notice = Some(("Enter an issue title first.".into(), true));
            cx.notify();
            return;
        }
        let body = self.github_issue_body.read(cx).value().trim().to_owned();
        let workspace = self.workspace_path();
        let raw_repo = self.github_repo_input.read(cx).value().trim().to_owned();
        let repo_override = if raw_repo.is_empty() {
            None
        } else {
            Some(raw_repo)
        };

        self.github_creating = true;
        self.github_notice = Some(("Creating GitHub issue…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = backend::github_create_issue(
                &app,
                &workspace,
                repo_override.as_deref(),
                &title,
                &body,
            );
            let _ = tx.send(res);
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.github_creating = false;
                    match res {
                        Ok(issue) => {
                            let num = issue.number;
                            this.github_issue_title
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.github_issue_body
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.github_issues.insert(0, issue);
                            this.github_tab = GitHubHubTab::Issues;
                            this.github_notice =
                                Some((format!("Created GitHub issue #{num}."), false));
                        }
                        Err(err) => {
                            this.github_notice = Some((err, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn send_pr_to_agent(
        &mut self,
        pr: &GitHubPullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = format_pr_agent_prompt(pr);
        self.prefill_agent_composer(prompt, window, cx);
    }

    /// Fetches the real GitHub PR unified diff off-thread and immediately dispatches a
    /// structured code review to the active AI Agent without overwriting unsent drafts.
    pub(crate) fn review_pr_with_agent(
        &mut self,
        pr: &GitHubPullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let raw_repo = self.github_repo_input.read(cx).value().trim().to_owned();
        let repo_override = (!raw_repo.is_empty()).then_some(raw_repo);
        let pr_owned = pr.clone();
        let pr_num = pr.number;

        self.github_notice = Some((
            format!("Fetching unified diff for PR #{pr_num} for AI Review…"),
            false,
        ));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::github_pr_diff(
                &app,
                &workspace,
                repo_override.as_deref(),
                pr_num,
            ));
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| match res {
                    Ok(diff) => {
                        let prompt = format_pr_ai_review_prompt(&pr_owned, &diff);
                        let saved_draft = this.composer.read(cx).value().to_string();
                        if this.view != ViewKind::Chat {
                            this.agent_dock_open = true;
                        }
                        this.composer
                            .update(cx, |s, cx| s.set_value(prompt, window, cx));
                        this.send(window, cx);
                        if !saved_draft.trim().is_empty() {
                            this.composer
                                .update(cx, |s, cx| s.set_value(saved_draft, window, cx));
                        }
                        this.github_notice = Some((
                            format!("Dispatched AI code review for PR #{pr_num}."),
                            false,
                        ));
                        cx.notify();
                    }
                    Err(err) => {
                        this.github_notice = Some((err, true));
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn toggle_pr_diff(&mut self, number: u64, cx: &mut Context<Self>) {
        if self.github_pr_diff_open == Some(number) {
            self.github_pr_diff_open = None;
            self.github_pr_diff_text = None;
            self.github_pr_diff_loading = false;
            cx.notify();
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let raw_repo = self.github_repo_input.read(cx).value().trim().to_owned();
        let repo_override = (!raw_repo.is_empty()).then_some(raw_repo);
        self.github_pr_diff_open = Some(number);
        self.github_pr_diff_text = None;
        self.github_pr_diff_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::github_pr_diff(
                &app,
                &workspace,
                repo_override.as_deref(),
                number,
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.github_pr_diff_open != Some(number) {
                    return;
                }
                this.github_pr_diff_loading = false;
                match res {
                    Ok(diff) => {
                        this.github_pr_diff_text = Some(diff);
                    }
                    Err(err) => {
                        this.github_notice = Some((err, true));
                        this.github_pr_diff_open = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn post_pr_review_now(
        &mut self,
        number: u64,
        event: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.github_pr_review_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let body = self
            .github_pr_review_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if body.is_empty() && event != "APPROVE" {
            self.github_notice = Some(("Write a review comment first.".into(), true));
            cx.notify();
            return;
        }
        let workspace = self.workspace_path();
        let raw_repo = self.github_repo_input.read(cx).value().trim().to_owned();
        let repo_override = (!raw_repo.is_empty()).then_some(raw_repo);
        self.github_pr_review_busy = true;
        self.github_notice = Some((format!("Posting {event} review on PR #{number}…"), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::github_post_pr_review(
                &app,
                &workspace,
                repo_override.as_deref(),
                number,
                event,
                &body,
            ));
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.github_pr_review_busy = false;
                    match res {
                        Ok(msg) => {
                            this.github_pr_review_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.github_notice = Some((msg, false));
                        }
                        Err(err) => {
                            this.github_notice = Some((err, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn send_issue_to_agent(
        &mut self,
        issue: &GitHubIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = format_issue_agent_prompt(issue);
        self.prefill_agent_composer(prompt, window, cx);
    }

    pub(crate) fn prefill_agent_composer(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        self.composer.update(cx, |s, cx| {
            s.set_value(prompt, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn github_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let profile = self.github_profile.clone();
        let repo = self.github_repo.clone();
        let tab = self.github_tab;
        let filter = self.github_filter;
        let pulls_count = self.github_pulls.len();
        let issues_count = self.github_issues.len();

        let (acct_label, acct_color) = match &profile {
            Some(p) => {
                let rl = match (p.rate_limit_remaining, p.rate_limit_limit) {
                    (Some(rem), Some(lim)) => format!(" · {rem}/{lim} API"),
                    _ => String::new(),
                };
                (format!("@{} ({}){rl}", p.login, p.auth_source), c::green())
            }
            None if self.github_loading => ("Connecting…".into(), c::text_muted()),
            None => ("Unauthenticated".into(), c::yellow()),
        };

        let header = h_flex()
            .h(px(44.))
            .flex_none()
            .px_4()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .items_center()
            .child(Icon::new(IconName::Github).small().text_color(c::accent()))
            .child(
                div()
                    .text_body()
                    .font_semibold()
                    .text_color(c::text())
                    .child("GitHub Hub"),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .rounded_full()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(acct_color))
                    .child(div().text_meta().text_color(acct_color).child(acct_label)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w(px(210.))
                    .px_2()
                    .py_0p5()
                    .radius_control()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::bg())
                    .child(
                        Textarea::new(&self.github_repo_input)
                            .appearance(false)
                            .bordered(false),
                    ),
            )
            .child(
                Button::new("gh-hub-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label(if self.github_loading {
                        "Loading…"
                    } else {
                        "Refresh"
                    })
                    .disabled(self.github_loading)
                    .on_click(cx.listener(|this, _, _, cx| this.load_github_hub(cx))),
            )
            .child(
                Button::new("gh-hub-auth-settings")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Settings)
                    .label("Auth")
                    .tooltip("Configure GitHub OAuth or PAT in Settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_category = SettingsCategory::ProvidersAuth;
                        this.open_view(ViewKind::Settings, cx);
                    })),
            );

        let mut body = v_flex()
            .id("github-hub-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_3();

        if let Some((msg, is_err)) = self.github_notice.clone() {
            body = body.child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
                    .child(
                        Button::new("gh-hub-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.github_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        if let Some(err) = self.github_error.clone() {
            body = body.child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::yellow())
                    .child(div().text_meta().text_color(c::yellow()).child(err))
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child("Tip: Enter any `owner/repo` in the top bar (e.g. `velumix/velum-code-2`) and press Enter, or connect GitHub OAuth/PAT in Settings."),
                    ),
            );
        }

        if let Some(details) = repo {
            let repo_url = details.html_url.clone();
            let stats = format!(
                "★ {}  ·  ⑂ {}  ·  {} open issues  ·  branch {}",
                details.stars, details.forks, details.open_issues_count, details.default_branch
            );
            body = body.child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(details.full_name),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(details.visibility),
                            )
                            .child(div().flex_1())
                            .when(!repo_url.is_empty(), |r| {
                                r.child(
                                    Button::new("gh-open-repo")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .label("Open on GitHub")
                                        .on_click(move |_, _, _| {
                                            crate::workspace::open_external_url(&repo_url);
                                        }),
                                )
                            }),
                    )
                    .when_some(details.description, |d, desc| {
                        d.child(div().text_meta().text_color(c::text_muted()).child(desc))
                    })
                    .child(
                        div()
                            .text_meta()
                            .font_family(MONO)
                            .text_color(c::text_subtle())
                            .child(stats),
                    )
                    .when(!details.topics.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().gap_1().children(
                            details.topics.into_iter().take(10).map(|topic| {
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(c::element_selected())
                                    .text_meta()
                                    .text_color(c::accent())
                                    .child(topic)
                            }),
                        ))
                    }),
            );
        }

        // Tabs + state filter row.
        let tab_pill = |id: &'static str, label: String, active: bool| {
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .radius_control()
                .border_1()
                .border_color(if active { c::accent() } else { c::border() })
                .bg(if active {
                    c::element_selected()
                } else {
                    c::surface()
                })
                .text_meta()
                .font_medium()
                .text_color(if active { c::text() } else { c::text_muted() })
                .cursor_pointer()
                .hover(|s| s.bg(c::element_hover()))
                .child(label)
        };

        body =
            body.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        tab_pill(
                            "gh-tab-pulls",
                            format!("Pull Requests ({pulls_count})"),
                            tab == GitHubHubTab::Pulls,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.github_tab = GitHubHubTab::Pulls;
                            cx.notify();
                        })),
                    )
                    .child(
                        tab_pill(
                            "gh-tab-issues",
                            format!("Issues ({issues_count})"),
                            tab == GitHubHubTab::Issues,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.github_tab = GitHubHubTab::Issues;
                            cx.notify();
                        })),
                    )
                    .child(
                        tab_pill(
                            "gh-tab-new-issue",
                            "+ New Issue".into(),
                            tab == GitHubHubTab::NewIssue,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.github_tab = GitHubHubTab::NewIssue;
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1())
                    .when(tab != GitHubHubTab::NewIssue, |row| {
                        row.children(GitHubStateFilter::ALL.into_iter().enumerate().map(
                            |(ix, f)| {
                                let active = filter == f;
                                let btn = Button::new(("gh-filter", ix)).xsmall().label(f.label());
                                let btn = if active { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    if this.github_filter != f {
                                        this.github_filter = f;
                                        this.load_github_hub(cx);
                                    }
                                }))
                            },
                        ))
                    }),
            );

        match tab {
            GitHubHubTab::Pulls => {
                if self.github_pulls.is_empty() {
                    body = body.child(div().py_6().text_meta().text_color(c::text_muted()).child(
                        if self.github_loading {
                            "Loading pull requests…"
                        } else {
                            "No pull requests match the current filter."
                        },
                    ));
                } else {
                    body = body.children(self.github_pulls.iter().enumerate().map(|(ix, pr)| {
                        let pr_for_agent = pr.clone();
                        let pr_for_review = pr.clone();
                        let pr_num = pr.number;
                        let diff_open = self.github_pr_diff_open == Some(pr_num);
                        let diff_loading = diff_open && self.github_pr_diff_loading;
                        let diff_preview = if diff_open {
                            self.github_pr_diff_text
                                .as_deref()
                                .map(|d| truncate_multiline(d, 4500))
                        } else {
                            None
                        };
                        let url = pr.html_url.clone();
                        let (state_text, state_color) = if pr.draft {
                            ("Draft", c::text_muted())
                        } else if pr.state == "open" {
                            ("Open", c::green())
                        } else {
                            ("Closed", c::red())
                        };
                        let excerpt = pr
                            .body
                            .as_deref()
                            .map(|b| trim_excerpt(b, 180))
                            .filter(|s| !s.is_empty());

                        v_flex()
                            .id(("gh-pr-card", ix))
                            .p_2p5()
                            .gap_1p5()
                            .radius_control()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_meta()
                                            .text_color(c::accent())
                                            .child(format!("#{}", pr.number)),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(c::bg())
                                            .border_1()
                                            .border_color(c::border())
                                            .text_meta()
                                            .text_color(state_color)
                                            .child(state_text),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_body()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child(pr.title.clone()),
                                    )
                                    .child(
                                        Button::new(("gh-pr-ai-review", ix))
                                            .primary()
                                            .xsmall()
                                            .icon(IconName::Bot)
                                            .label("AI Review")
                                            .tooltip(
                                                "Fetch full PR unified diff and run an AI code review",
                                            )
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.review_pr_with_agent(
                                                    &pr_for_review,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(("gh-pr-diff", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::FileText)
                                            .label(if diff_open { "Hide Diff" } else { "Diff" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.toggle_pr_diff(pr_num, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("gh-pr-agent", ix))
                                            .ghost()
                                            .xsmall()
                                            .label("Send to Agent")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.send_pr_to_agent(&pr_for_agent, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("gh-pr-open", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ExternalLink)
                                            .on_click(move |_, _, _| {
                                                crate::workspace::open_external_url(&url);
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .font_family(MONO)
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(format!("{} → {}", pr.head_ref, pr.base_ref)),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child(format!("by @{}", pr.user_login)),
                                    ),
                            )
                            .when_some(excerpt, |d, text| {
                                d.child(div().text_meta().text_color(c::text_muted()).child(text))
                            })
                            .when(diff_open, |d| {
                                let review_busy = self.github_pr_review_busy;
                                d.child(
                                    v_flex()
                                        .mt_1()
                                        .p_2()
                                        .gap_2()
                                        .radius_control()
                                        .bg(c::editor_dark())
                                        .border_1()
                                        .border_color(c::border())
                                        .when(diff_loading, |b| {
                                            b.child(
                                                div()
                                                    .text_meta()
                                                    .text_color(c::text_muted())
                                                    .child("Loading PR unified diff…"),
                                            )
                                        })
                                        .when_some(diff_preview, |b, diff_text| {
                                            b.child(
                                                div()
                                                    .id(("gh-pr-diff-body", ix))
                                                    .max_h(px(260.))
                                                    .overflow_y_scroll()
                                                    .font_family(MONO)
                                                    .text_label()
                                                    .text_color(c::text_muted())
                                                    .child(diff_text),
                                            )
                                        })
                                        .child(
                                            v_flex()
                                                .gap_1p5()
                                                .pt_1()
                                                .border_t_1()
                                                .border_color(c::border())
                                                .child(
                                                    div()
                                                        .radius_control()
                                                        .border_1()
                                                        .border_color(c::border_strong())
                                                        .bg(c::bg())
                                                        .px_2()
                                                        .py_1()
                                                        .child(
                                                            Textarea::new(
                                                                &self.github_pr_review_input,
                                                            )
                                                            .appearance(false)
                                                            .bordered(false),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .child(
                                                            Button::new((
                                                                "gh-pr-review-comment",
                                                                ix,
                                                            ))
                                                            .primary()
                                                            .xsmall()
                                                            .label("Comment")
                                                            .disabled(review_busy)
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.post_pr_review_now(
                                                                        pr_num,
                                                                        "COMMENT",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                        .child(
                                                            Button::new((
                                                                "gh-pr-review-approve",
                                                                ix,
                                                            ))
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Approve")
                                                            .disabled(review_busy)
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.post_pr_review_now(
                                                                        pr_num,
                                                                        "APPROVE",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                        .child(
                                                            Button::new((
                                                                "gh-pr-review-changes",
                                                                ix,
                                                            ))
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Request Changes")
                                                            .disabled(review_busy)
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.post_pr_review_now(
                                                                        pr_num,
                                                                        "REQUEST_CHANGES",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                        ),
                                                ),
                                        ),
                                )
                            })
                    }));
                }
            }
            GitHubHubTab::Issues => {
                if self.github_issues.is_empty() {
                    body = body.child(div().py_6().text_meta().text_color(c::text_muted()).child(
                        if self.github_loading {
                            "Loading issues…"
                        } else {
                            "No issues match the current filter."
                        },
                    ));
                } else {
                    body =
                        body.children(self.github_issues.iter().enumerate().map(|(ix, issue)| {
                            let issue_for_agent = issue.clone();
                            let url = issue.html_url.clone();
                            let (state_text, state_color) = if issue.state == "open" {
                                ("Open", c::green())
                            } else {
                                ("Closed", c::red())
                            };
                            let excerpt = issue
                                .body
                                .as_deref()
                                .map(|b| trim_excerpt(b, 180))
                                .filter(|s| !s.is_empty());

                            v_flex()
                                .id(("gh-issue-card", ix))
                                .p_2p5()
                                .gap_1p5()
                                .radius_control()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::accent())
                                                .child(format!("#{}", issue.number)),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(c::bg())
                                                .border_1()
                                                .border_color(c::border())
                                                .text_meta()
                                                .text_color(state_color)
                                                .child(state_text),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_body()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child(issue.title.clone()),
                                        )
                                        .child(
                                            Button::new(("gh-issue-agent", ix))
                                                .primary()
                                                .xsmall()
                                                .icon(IconName::Bot)
                                                .label("Send to Agent")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.send_issue_to_agent(
                                                            &issue_for_agent,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("gh-issue-open", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ExternalLink)
                                                .on_click(move |_, _, _| {
                                                    crate::workspace::open_external_url(&url);
                                                }),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .flex_wrap()
                                        .child(
                                            div().text_meta().text_color(c::text_subtle()).child(
                                                format!(
                                                    "by @{} · {} comments",
                                                    issue.user_login, issue.comments
                                                ),
                                            ),
                                        )
                                        .children(issue.labels.iter().take(6).map(|lbl| {
                                            let color = parse_label_hex(&lbl.color);
                                            h_flex()
                                                .px_1p5()
                                                .py_0p5()
                                                .gap_1()
                                                .rounded_full()
                                                .bg(c::bg())
                                                .border_1()
                                                .border_color(c::border())
                                                .items_center()
                                                .child(div().size(px(6.)).rounded_full().bg(color))
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_muted())
                                                        .child(lbl.name.clone()),
                                                )
                                        })),
                                )
                                .when_some(excerpt, |d, text| {
                                    d.child(
                                        div().text_meta().text_color(c::text_muted()).child(text),
                                    )
                                })
                        }));
                }
            }
            GitHubHubTab::NewIssue => {
                body = body.child(
                    v_flex()
                        .p_3()
                        .gap_2p5()
                        .radius_control()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .text_meta()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child("CREATE GITHUB ISSUE"),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .child(
                                    Textarea::new(&self.github_issue_title)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            div()
                                .min_h(px(120.))
                                .px_2()
                                .py_1()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .child(
                                    Textarea::new(&self.github_issue_body)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("gh-create-issue-submit")
                                        .primary()
                                        .small()
                                        .label(if self.github_creating {
                                            "Creating…"
                                        } else {
                                            "Create Issue"
                                        })
                                        .disabled(self.github_creating)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.create_github_issue_now(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("gh-create-issue-cancel")
                                        .ghost()
                                        .small()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.github_tab = GitHubHubTab::Issues;
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
        }

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(body)
            .into_any_element()
    }
}

fn trim_excerpt(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match collapsed.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", &collapsed[..cut]),
        None => collapsed,
    }
}

fn parse_label_hex(hex: &str) -> Hsla {
    let trimmed = hex.trim().trim_start_matches('#');
    u32::from_str_radix(trimmed, 16)
        .map(|val| rgb(val).into())
        .unwrap_or_else(|_| c::accent())
}

fn truncate_multiline(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}\n… (truncated)", &text[..cut]),
        None => text.to_owned(),
    }
}

fn format_pr_ai_review_prompt(pr: &GitHubPullRequest, diff: &str) -> String {
    let diff_snippet = truncate_multiline(diff, 14_000);
    format!(
        "Perform a thorough, concrete code review of GitHub Pull Request #{}: {}\n\
Branch: {} -> {}\nAuthor: @{}\nURL: {}\n\n\
Please organize your review into:\n\
1. **Summary & Verdict** (Approve / Request Changes / Comment)\n\
2. **Bugs, Regressions & Security Risks** (cite exact file paths & line numbers)\n\
3. **Edge Cases & Suggested Fixes** (concrete snippets where helpful)\n\n\
```diff\n{diff_snippet}\n```",
        pr.number, pr.title, pr.head_ref, pr.base_ref, pr.user_login, pr.html_url
    )
}

fn format_pr_agent_prompt(pr: &GitHubPullRequest) -> String {
    let mut out = format!(
        "Review GitHub Pull Request #{}: {}\nBranch: {} -> {}\nAuthor: @{}\nURL: {}",
        pr.number, pr.title, pr.head_ref, pr.base_ref, pr.user_login, pr.html_url
    );
    if let Some(body) = pr.body.as_deref() {
        let excerpt = trim_excerpt(body, 600);
        if !excerpt.is_empty() {
            out.push_str("\n\nDescription:\n");
            out.push_str(&excerpt);
        }
    }
    out
}

fn format_issue_agent_prompt(issue: &GitHubIssue) -> String {
    let labels = if issue.labels.is_empty() {
        String::new()
    } else {
        format!(
            "\nLabels: {}",
            issue
                .labels
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut out = format!(
        "Investigate and fix GitHub Issue #{}: {}\nAuthor: @{}{}\nURL: {}",
        issue.number, issue.title, issue.user_login, labels, issue.html_url
    );
    if let Some(body) = issue.body.as_deref() {
        let excerpt = trim_excerpt(body, 600);
        if !excerpt.is_empty() {
            out.push_str("\n\nDescription:\n");
            out.push_str(&excerpt);
        }
    }
    out
}
