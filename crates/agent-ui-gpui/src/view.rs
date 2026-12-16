//! GPU-accelerated [`AgentSessionView`] rendering virtualized conversation turns
//! via `gpui_component::message_scroller`, a `ProviderRegistry`-driven switcher
//! bar, cached incremental code/diff blocks, and non-blocking inline tool
//! approval cards with `Cmd/Ctrl+Enter` and `Esc` keyboard shortcuts.

use std::path::PathBuf;

use agent_core::{ApprovalDecision, SessionConfig};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};

use crate::batcher::{DiffLineKind, MarkdownSegment, StyledDiffLine};
use crate::model::{
    AgentSessionModel, ConversationItem, SessionModelEvent, ToolCardStatus,
};

actions!(
    agent_session_view,
    [ApprovePendingTool, DenyPendingTool, CancelActiveTurn]
);

/// Registers default keybindings (`cmd/ctrl-enter` to approve, `escape` to deny/cancel).
pub fn bind_default_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", ApprovePendingTool, Some("AgentSessionView")),
        KeyBinding::new("cmd-enter", ApprovePendingTool, Some("AgentSessionView")),
        KeyBinding::new("escape", DenyPendingTool, Some("AgentSessionView")),
    ]);
}

/// Virtualized GPUI view observing an [`AgentSessionModel`] entity.
pub struct AgentSessionView {
    model: Entity<AgentSessionModel>,
    workspace_root: PathBuf,
    scroller: Entity<MessageScrollerState>,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl AgentSessionView {
    pub fn new(
        model: Entity<AgentSessionModel>,
        workspace_root: impl Into<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_len = model.read(cx).items().len();
        let scroller = cx.new(|cx| MessageScrollerState::new(initial_len, cx));
        let scroller_ref = scroller.clone();
        let subscription = cx.subscribe(&model, move |_this, _model, event, cx| {
            match event {
                SessionModelEvent::ItemsAppended(count) => {
                    scroller_ref.update(cx, |s, cx| {
                        s.append(*count, cx);
                        s.scroll_to_end(cx);
                    });
                }
                SessionModelEvent::ItemUpdated(ix) => {
                    let ix = *ix;
                    scroller_ref.update(cx, |s, cx| {
                        s.remeasure_items(ix..ix + 1, cx);
                    });
                }
                SessionModelEvent::ItemsReset(count) => {
                    scroller_ref.update(cx, |s, cx| s.reset(*count, cx));
                }
                SessionModelEvent::ApprovalRequested(_)
                | SessionModelEvent::ProviderSwitched(_)
                | SessionModelEvent::Error(_) => {}
            }
            cx.notify();
        });
        Self {
            model,
            workspace_root: workspace_root.into(),
            scroller,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    pub fn model(&self) -> &Entity<AgentSessionModel> {
        &self.model
    }

    fn on_approve_pending(
        &mut self,
        _: &ApprovePendingTool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self.model.read(cx).pending_approval_call_id();
        if let Some(call_id) = pending {
            self.model.update(cx, |m, cx| {
                m.respond_approval(call_id, ApprovalDecision::ApproveOnce, cx)
            });
        }
    }

    fn on_deny_or_cancel(
        &mut self,
        _: &DenyPendingTool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self.model.read(cx).pending_approval_call_id();
        if let Some(call_id) = pending {
            self.model.update(cx, |m, cx| {
                m.respond_approval(call_id, ApprovalDecision::Deny, cx)
            });
        } else {
            self.model.update(cx, |m, cx| m.cancel_active_turn(cx));
        }
    }

    fn on_cancel_turn(
        &mut self,
        _: &CancelActiveTurn,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| m.cancel_active_turn(cx));
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let active = model.active_provider();
        let providers = model.providers();
        let busy = model.is_busy();
        let usage = model.telemetry().clone();
        let workspace = self.workspace_root.clone();

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3()
            .py_2()
            .gap_2()
            .bg(rgb(0x14171f))
            .border_b_1()
            .border_color(rgb(0x262c3a))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .children(providers.into_iter().enumerate().map(|(ix, desc)| {
                        let is_active = desc.kind == active;
                        let kind = desc.kind;
                        let ws = workspace.clone();
                        div()
                            .id(("agent-provider-tab", ix))
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if is_active { rgb(0x283552) } else { rgb(0x1b202b) })
                            .border_1()
                            .border_color(if is_active {
                                rgb(0x5b8cff)
                            } else {
                                rgb(0x2a3142)
                            })
                            .text_color(if is_active {
                                rgb(0xf4f7ff)
                            } else {
                                rgb(0xa3aec2)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.model.update(cx, |m, cx| {
                                    m.open_provider(kind, SessionConfig::new(ws.clone()), None, cx);
                                });
                            }))
                            .child(desc.display_name)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(usage.input_tokens > 0 || usage.output_tokens > 0, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8e9bb3))
                                .child(format!(
                                    "in {} · out {}",
                                    usage.input_tokens, usage.output_tokens
                                )),
                        )
                    })
                    .when(busy, |row| {
                        row.child(
                            div()
                                .id("agent-cancel-turn")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x472329))
                                .border_1()
                                .border_color(rgb(0xc94a59))
                                .text_xs()
                                .text_color(rgb(0xffd6dc))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.model.update(cx, |m, cx| m.cancel_active_turn(cx));
                                }))
                                .child("Cancel (Esc)"),
                        )
                    }),
            )
    }

    fn render_item(
        &self,
        ix: usize,
        item: &ConversationItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match item {
            ConversationItem::User { source, text } => div()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(rgb(0x1f283d))
                .border_1()
                .border_color(rgb(0x324264))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x82a7ff))
                        .child(format!("You ({source})")),
                )
                .child(div().text_sm().text_color(rgb(0xf2f5fc)).child(text.clone()))
                .into_any_element(),

            ConversationItem::Reasoning {
                text, collapsed, ..
            } => div()
                .id(("reasoning-block", ix))
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(rgb(0x171a24))
                .border_1()
                .border_color(rgb(0x272d3d))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.update(cx, |m, cx| m.toggle_reasoning(ix, cx));
                }))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xa48bff))
                        .child(if *collapsed {
                            "▸ Reasoning (collapsed)"
                        } else {
                            "▾ Reasoning"
                        }),
                )
                .when(!*collapsed, |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9ca7bc))
                            .child(text.clone()),
                    )
                })
                .into_any_element(),

            ConversationItem::Assistant {
                markdown,
                streaming,
                ..
            } => {
                let segments = markdown.segments();
                div()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(0x13161e))
                    .border_1()
                    .border_color(rgb(0x232836))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(segments.into_iter().map(|seg| match seg {
                        MarkdownSegment::Prose(p) => div()
                            .text_sm()
                            .text_color(rgb(0xe8edf7))
                            .child(p)
                            .into_any_element(),
                        MarkdownSegment::CodeFence { language, code, .. } => div()
                            .rounded_md()
                            .bg(rgb(0x0c0e14))
                            .border_1()
                            .border_color(rgb(0x242a38))
                            .p_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(!language.is_empty(), |box_el| {
                                box_el.child(
                                    div().text_xs().text_color(rgb(0x7c8aa6)).child(language),
                                )
                            })
                            .child(div().text_xs().text_color(rgb(0xd7e3ff)).child(code))
                            .into_any_element(),
                    }))
                    .when(*streaming, |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x5b8cff))
                                .child("Streaming…"),
                        )
                    })
                    .into_any_element()
            }

            ConversationItem::Tool {
                call_id,
                tool_name,
                arguments,
                preview_diff,
                parsed_diff,
                status,
                resolved_by,
                ..
            } => {
                let awaiting = *status == ToolCardStatus::AwaitingApproval;
                let border = match status {
                    ToolCardStatus::AwaitingApproval => rgb(0xd4a442),
                    ToolCardStatus::Completed { success: true } => rgb(0x3ba56c),
                    ToolCardStatus::Completed { success: false } => rgb(0xc94a59),
                    _ => rgb(0x30384a),
                };
                let status_text = match status {
                    ToolCardStatus::Running => "Running…".to_owned(),
                    ToolCardStatus::AwaitingApproval => "Approval required".to_owned(),
                    ToolCardStatus::SubmittingDecision => "Submitting decision…".to_owned(),
                    ToolCardStatus::Completed { success: true } => match resolved_by {
                        Some(src) => format!("Completed (approved in {src})"),
                        None => "Completed".to_owned(),
                    },
                    ToolCardStatus::Completed { success: false } => "Denied / Failed".to_owned(),
                };
                let cid_once = call_id.clone();
                let cid_session = call_id.clone();
                let cid_deny = call_id.clone();

                div()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(0x171b26))
                    .border_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xf4f7ff))
                                    .child(format!("Tool · {tool_name}")),
                            )
                            .child(div().text_xs().text_color(rgb(0x9ca7bc)).child(status_text)),
                    )
                    .when(!arguments.is_null(), |card| {
                        card.child(
                            div()
                                .rounded_sm()
                                .bg(rgb(0x0d1017))
                                .p_1p5()
                                .text_xs()
                                .text_color(rgb(0x9cb0d4))
                                .child(
                                    serde_json::to_string_pretty(arguments).unwrap_or_default(),
                                ),
                        )
                    })
                    .when_some(preview_diff.as_ref(), |card, diff| {
                        card.child(render_diff_block(
                            &diff.path.display().to_string(),
                            parsed_diff,
                        ))
                    })
                    .when(awaiting, |card| {
                        card.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id(("approve-once", ix))
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(0x26593f))
                                        .text_xs()
                                        .text_color(rgb(0xe8fff1))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.model.update(cx, |m, cx| {
                                                m.respond_approval(
                                                    cid_once.clone(),
                                                    ApprovalDecision::ApproveOnce,
                                                    cx,
                                                )
                                            });
                                        }))
                                        .child("Approve Once (Ctrl+Enter)"),
                                )
                                .child(
                                    div()
                                        .id(("approve-session", ix))
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(0x243454))
                                        .text_xs()
                                        .text_color(rgb(0xdbe8ff))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.model.update(cx, |m, cx| {
                                                m.respond_approval(
                                                    cid_session.clone(),
                                                    ApprovalDecision::ApproveForSession,
                                                    cx,
                                                )
                                            });
                                        }))
                                        .child("Approve for Session"),
                                )
                                .child(
                                    div()
                                        .id(("deny-tool", ix))
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(0x4a2329))
                                        .text_xs()
                                        .text_color(rgb(0xffd6dc))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.model.update(cx, |m, cx| {
                                                m.respond_approval(
                                                    cid_deny.clone(),
                                                    ApprovalDecision::Deny,
                                                    cx,
                                                )
                                            });
                                        }))
                                        .child("Deny (Esc)"),
                                ),
                        )
                    })
                    .into_any_element()
            }

            ConversationItem::Artifact { path, summary, .. } => div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(rgb(0x14222b))
                .border_1()
                .border_color(rgb(0x284e63))
                .text_xs()
                .text_color(rgb(0x9fdfff))
                .child(format!("Artifact · {} — {summary}", path.display()))
                .into_any_element(),

            ConversationItem::Error {
                code,
                message,
                recoverable,
                ..
            } => div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(0x2f181c))
                .border_1()
                .border_color(rgb(0xc94a59))
                .text_xs()
                .text_color(rgb(0xffcfd6))
                .child(format!(
                    "[{}] {message}{}",
                    code,
                    if *recoverable { " (retrying)" } else { "" }
                ))
                .into_any_element(),
        }
    }
}

fn render_diff_block(path: &str, lines: &[StyledDiffLine]) -> AnyElement {
    div()
        .rounded_sm()
        .bg(rgb(0x0b0e14))
        .border_1()
        .border_color(rgb(0x232938))
        .p_1p5()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(div().text_xs().text_color(rgb(0x8e9bb3)).child(path.to_owned()))
        .children(lines.iter().take(60).map(|line| {
            let color = match line.kind {
                DiffLineKind::Added => rgb(0x7be0a2),
                DiffLineKind::Removed => rgb(0xff8c99),
                DiffLineKind::HunkHeader => rgb(0x7ba9ff),
                DiffLineKind::FileHeader => rgb(0x9ca7bc),
                DiffLineKind::Context => rgb(0xc4cee0),
            };
            div().text_xs().text_color(color).child(line.text.clone())
        }))
        .into_any_element()
}

impl Focusable for AgentSessionView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentSessionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_entity = self.model.clone();
        let view_entity = cx.entity().clone();

        div()
            .key_context("AgentSessionView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_approve_pending))
            .on_action(cx.listener(Self::on_deny_or_cancel))
            .on_action(cx.listener(Self::on_cancel_turn))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x0f1117))
            .child(self.render_header(cx))
            .child(
                div().flex_1().min_h_0().w_full().child(
                    MessageScroller::new(
                        "agent-session-list",
                        self.scroller.clone(),
                        move |ix, _window, cx| {
                            let item = model_entity.read(cx).items().get(ix).cloned();
                            match item {
                                Some(item) => {
                                    view_entity.update(cx, |v, cx| v.render_item(ix, &item, cx))
                                }
                                None => div().into_any_element(),
                            }
                        },
                    )
                    .p_3()
                    .gap_2(),
                ),
            )
    }
}
