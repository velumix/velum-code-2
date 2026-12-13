//! Interactive VelumCode 2.0 Workspace Preview rendered directly with GPUI + Ely
//! components (`SegmentedControl`, `MessageBubble`, `ThinkingBlock`, `ToolCallCard`,
//! `FileChangeCard`, `CodeBlock`, `Badge`, `Card`, `Kbd`, `Icon`).
use std::time::Duration;

use ely_agent::{ChangeState, FileChange, FileChangeCard};
use ely_chat::{CodeBlock, MessageAvatar, MessageBubble, Role, StepState, ThinkingBlock};
use ely_core::{
    buttons::SegmentedControl,
    data_display::{Badge, Tone},
    layout::{Card, CardHeader},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::{Code, Kbd, Overline, Paragraph},
};
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, Styled, Window, div, prelude::*, px, rems,
};

use crate::{
    VelumSite,
    data::{DEMO_CHATS, EditorFileTab, PreviewView},
};

impl VelumSite {
    pub(crate) fn render_ide_preview(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = self.preview_view;
        let body = match view {
            PreviewView::Chat => self.render_preview_chat(cx).into_any_element(),
            PreviewView::Editor => self.render_preview_editor(cx).into_any_element(),
            PreviewView::TeamRoom => self.render_preview_team(cx).into_any_element(),
            PreviewView::WebGpuForge => self.render_preview_webgpu(cx).into_any_element(),
            PreviewView::Extensions => self.render_preview_extensions(cx).into_any_element(),
        };

        let site = cx.entity().downgrade();
        let mut seg = SegmentedControl::new("preview-mode-seg", view.id())
            .size(ControlSize::Sm)
            .on_change(move |value, _, cx| {
                if let Some(next) = PreviewView::from_id(value.as_ref()) {
                    let _ = site.update(cx, |this, cx| {
                        this.preview_view = next;
                        cx.notify();
                    });
                }
            });
        for v in PreviewView::ALL {
            seg = seg.segment(v.id(), v.label(), Some(v.icon()));
        }

        let (colors, radius_lg, radius_md, text_xs, mono_family) = {
            let theme = cx.theme();
            (
                theme.colors.clone(),
                theme.radius(Radius::Lg),
                theme.radius(Radius::Md),
                theme.text_size(TextSize::Xs),
                theme.mono_family.clone(),
            )
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(radius_lg)
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.surface)
            .overflow_hidden()
            // Top IDE Chrome / Title Bar
            .child(
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .bg(colors.sunken)
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Badge::new("VelumCode 2.0").tone(Tone::Accent))
                            .child(Code::new("main"))
                            .child(Badge::new("Gojo Sync").tone(Tone::Info))
                            .child(Badge::new("Velum Forge").tone(Tone::Neutral))
                            .child(Badge::new("Ed25519 Verified").tone(Tone::Success).dot()),
                    )
                    .child(seg),
            )
            // Interactive Shell Body (Activity Bar + Active View)
            .child(
                div()
                    .w_full()
                    .flex()
                    .min_h(px(430.))
                    .bg(colors.bg)
                    // Activity Bar
                    .child(
                        div()
                            .w_11()
                            .flex_none()
                            .py_2()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1p5()
                            .bg(colors.sunken)
                            .border_r_1()
                            .border_color(colors.border)
                            .children(PreviewView::ALL.iter().copied().enumerate().map(|(ix, pv)| {
                                let active = pv == view;
                                div()
                                    .id(("preview-act", ix))
                                    .size_8()
                                    .rounded(radius_md)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |el| el.bg(colors.active))
                                    .when(!active, |el| el.hover(|s| s.bg(colors.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.preview_view = pv;
                                        cx.notify();
                                    }))
                                    .child(Icon::new(pv.icon()).size(IconSize::Sm).color(
                                        if active {
                                            colors.accent
                                        } else {
                                            colors.fg_muted
                                        },
                                    ))
                            })),
                    )
                    // Active Pane Slot
                    .child(div().flex_1().min_w_0().flex().child(body)),
            )
            // Bottom Status Bar
            .child(
                div()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .bg(colors.sunken)
                    .border_t_1()
                    .border_color(colors.border)
                    .text_size(text_xs)
                    .font_family(mono_family)
                    .text_color(colors.fg_subtle)
                    .child("0 Problems · 91/91 Tests Passing · ConPTY + LSP + Gojo Ready")
                    .child("Live GPUI Interactive Preview · Try clicking chats, diffs & tabs"),
            )
    }

    fn render_preview_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let chat_ix = self.preview_chat_ix.min(DEMO_CHATS.len() - 1);
        let chat = &DEMO_CHATS[chat_ix];
        let diff_state = self.preview_diff_states[chat_ix];
        let site = cx.entity().downgrade();

        let change = FileChange {
            path: chat.edit_path.into(),
            old: chat.edit_old.into(),
            new: chat.edit_new.into(),
            state: diff_state,
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            // Hermes-inspired Chats Sidebar
            .child(
                div()
                    .w(rems(15.))
                    .flex_none()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .bg(colors.surface)
                    .border_r_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(theme.text_size(TextSize::Lg))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(colors.fg)
                                    .child("Chats"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .size_6()
                                            .rounded(theme.radius(Radius::Sm))
                                            .border_1()
                                            .border_color(colors.border)
                                            .bg(colors.bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::SlidersHorizontal)
                                                    .size(IconSize::Xs)
                                                    .color(colors.fg_muted),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .size_6()
                                            .rounded(theme.radius(Radius::Sm))
                                            .border_1()
                                            .border_color(colors.border)
                                            .bg(colors.bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::Search)
                                                    .size(IconSize::Xs)
                                                    .color(colors.fg_muted),
                                            ),
                                    ),
                            ),
                    )
                    // Full-width New Chat button with Ctrl+N keycaps
                    .child(
                        div()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .rounded(theme.radius(Radius::Md))
                            .border_1()
                            .border_color(colors.border_strong)
                            .bg(colors.bg)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(theme.text_size(TextSize::Sm))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colors.fg)
                                    .child(
                                        Icon::new(IconName::Plus)
                                            .size(IconSize::Xs)
                                            .color(colors.accent),
                                    )
                                    .child("New chat"),
                            )
                            .child(Kbd::new("ctrl-n")),
                    )
                    // Workspace card + Active Agent Hero + Nested Chats
                    .child(
                        div()
                            .w_full()
                            .p_2()
                            .rounded(theme.radius(Radius::Lg))
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.bg)
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .px_1()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_size(theme.text_size(TextSize::Xs))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(colors.fg)
                                            .child(
                                                div()
                                                    .size_1p5()
                                                    .rounded_full()
                                                    .bg(colors.success),
                                            )
                                            .child("VelumCode 2.0"),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.text_size(TextSize::Xs))
                                            .text_color(colors.success)
                                            .child("Connected"),
                                    ),
                            )
                            // Active Agent Hero Card
                            .child(
                                div()
                                    .w_full()
                                    .px_2p5()
                                    .py_2()
                                    .rounded(theme.radius(Radius::Md))
                                    .bg(colors.accent.opacity(0.16))
                                    .border_1()
                                    .border_color(colors.accent.opacity(0.6))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size_6()
                                            .rounded_full()
                                            .bg(colors.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::Bot)
                                                    .size(IconSize::Xs)
                                                    .color(colors.on_accent),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(theme.text_size(TextSize::Sm))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(colors.fg)
                                                    .child("Velum · Claude"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme.text_size(TextSize::Xs))
                                                    .text_color(colors.fg_muted)
                                                    .child("3 chats · 1 working"),
                                            ),
                                    ),
                            )
                            // Clickable Chat Threads
                            .children(DEMO_CHATS.iter().enumerate().map(|(ix, item)| {
                                let selected = ix == chat_ix;
                                div()
                                    .id(("demo-chat-row", ix))
                                    .w_full()
                                    .px_2()
                                    .py_1p5()
                                    .rounded(theme.radius(Radius::Md))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .when(selected, |el| {
                                        el.bg(colors.active)
                                            .border_1()
                                            .border_color(colors.accent.opacity(0.45))
                                    })
                                    .when(!selected, |el| el.hover(|s| s.bg(colors.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.preview_chat_ix = ix;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(theme.text_size(TextSize::Xs))
                                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                                            .text_color(if selected {
                                                colors.fg
                                            } else {
                                                colors.fg_muted
                                            })
                                            .child(item.title),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(theme.text_size(TextSize::Xs))
                                            .text_color(if item.working {
                                                colors.accent
                                            } else {
                                                colors.fg_subtle
                                            })
                                            .child(item.status),
                                    )
                            })),
                    ),
            )
            // Main Chat Stream using REAL Ely Chat & Ely Agent Components!
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    // Framed Chat Title Pill Top Bar
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(colors.border)
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(theme.radius(Radius::Md))
                                    .border_1()
                                    .border_color(colors.border)
                                    .bg(colors.surface)
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(theme.text_size(TextSize::Sm))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.fg)
                                    .child(chat.title),
                            )
                            .child(Badge::new("Interactive Ely Chat + Agent").tone(Tone::Info)),
                    )
                    // Conversation Canvas
                    .child(
                        div()
                            .flex_1()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                MessageBubble::new(Role::User)
                                    .avatar(MessageAvatar::new("demo-user", Role::User, "You"))
                                    .child(chat.user_prompt),
                            )
                            .child(ThinkingBlock::new(
                                ("demo-thinking", chat_ix),
                                chat.thought_body,
                                false,
                                Duration::from_secs(chat.thought_secs),
                            ))
                            .children(chat.tools.iter().enumerate().map(|(t_ix, tool)| {
                                ely_agent::ToolCallCard::new(
                                    ("demo-tool", chat_ix * 10 + t_ix),
                                    tool.name,
                                    StepState::Done,
                                )
                                .summary(tool.summary)
                                .took(Duration::from_millis(tool.ms))
                                .arguments(tool.args)
                                .result(tool.result)
                            }))
                            .child(
                                FileChangeCard::new(("demo-diff", chat_ix), change).on_decide(
                                    move |accepted, _, cx| {
                                        let _ = site.update(cx, |this, cx| {
                                            this.preview_diff_states[chat_ix] = if accepted {
                                                ChangeState::Accepted
                                            } else {
                                                ChangeState::Rejected
                                            };
                                            cx.notify();
                                        });
                                    },
                                ),
                            )
                            .child(
                                MessageBubble::new(Role::Assistant)
                                    .avatar(MessageAvatar::new(
                                        "demo-assistant",
                                        Role::Assistant,
                                        "Velum",
                                    ))
                                    .child(chat.reply),
                            ),
                    )
                    // Floating Hermes Composer Bar
                    .child(
                        div().px_4().pb_3().child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(theme.radius(Radius::Lg))
                                .border_1()
                                .border_color(colors.border_strong)
                                .bg(colors.surface)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_size(theme.text_size(TextSize::Sm))
                                        .text_color(colors.fg_subtle)
                                        .child(
                                            Icon::new(IconName::Plus)
                                                .size(IconSize::Sm)
                                                .color(colors.fg_muted),
                                        )
                                        .child("Ask Velum anything — @ files, / commands"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_size(theme.text_size(TextSize::Xs))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(colors.fg)
                                                .child("Claude Opus 4.6"),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme.text_size(TextSize::Xs))
                                                .text_color(colors.fg_muted)
                                                .child("High"),
                                        )
                                        .child(
                                            div()
                                                .size_7()
                                                .rounded_full()
                                                .bg(colors.fg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    Icon::new(if chat.working {
                                                        IconName::Square
                                                    } else {
                                                        IconName::ArrowUp
                                                    })
                                                    .size(IconSize::Xs)
                                                    .color(colors.bg),
                                                ),
                                        ),
                                ),
                        ),
                    ),
            )
    }

    fn render_preview_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let active_tab = self.preview_editor_tab;
        let (add, del) = active_tab.diff_stat();

        div()
            .flex_1()
            .min_w_0()
            .flex()
            // Explorer Sidebar
            .child(
                div()
                    .w(rems(13.))
                    .flex_none()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .bg(colors.surface)
                    .border_r_1()
                    .border_color(colors.border)
                    .child(Overline::new("EXPLORER"))
                    .children(EditorFileTab::ALL.iter().copied().enumerate().map(|(ix, tab)| {
                        let selected = tab == active_tab;
                        div()
                            .id(("ed-tree", ix))
                            .px_2()
                            .py_1p5()
                            .rounded(theme.radius(Radius::Md))
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(selected, |el| el.bg(colors.active))
                            .when(!selected, |el| el.hover(|s| s.bg(colors.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview_editor_tab = tab;
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::FileCode).size(IconSize::Xs).color(
                                if selected {
                                    colors.accent
                                } else {
                                    colors.fg_muted
                                },
                            ))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme.text_size(TextSize::Xs))
                                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(if selected {
                                        colors.fg
                                    } else {
                                        colors.fg_muted
                                    })
                                    .child(tab.name()),
                            )
                    })),
            )
            // Editor Pane with Ely Syntax-Highlighted CodeBlock
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .font_family(theme.mono_family.clone())
                                    .text_size(theme.text_size(TextSize::Xs))
                                    .text_color(colors.fg_muted)
                                    .child(active_tab.breadcrumb()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(Badge::new(add).tone(Tone::Success))
                                    .child(Badge::new(del).tone(Tone::Danger)),
                            ),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .rounded(theme.radius(Radius::Md))
                            .bg(colors.surface)
                            .border_1()
                            .border_color(colors.border)
                            .font_family(theme.mono_family.clone())
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child(active_tab.blame()),
                    )
                    .child(
                        CodeBlock::new(("ed-code", active_tab as usize), active_tab.code())
                            .language(active_tab.language()),
                    ),
            )
    }

    fn render_preview_team(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let cards = [
            (
                "Architect · Claude",
                "Active",
                Tone::Success,
                "Moved Kanban card #14 Ed25519 Updater -> In Review and handed off verification to @SecurityBot.",
            ),
            (
                "SecurityBot · Codex",
                "Handoff",
                Tone::Info,
                "Verified Ed25519 manifest signature + Windows DPAPI secret round-trip. 91/91 workspace tests green.",
            ),
            (
                "Morning Triage Routine",
                "0 9 * * 1-5",
                Tone::Warning,
                "Timezone-aware cron routine scans open PRs, appends findings to persistent <routine-notepad>, and posts digests.",
            ),
            (
                "Velum Market · 1-Click",
                "Catalog",
                Tone::Accent,
                "Install curated Skills, Routines, Bots, and workspace Presets directly into any repo with zero JSON hand-editing.",
            ),
        ];

        div()
            .flex_1()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Md))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child("Team Room, Bots Studio & Scheduled Routines"),
                    )
                    .child(Badge::new("Multi-Bot War Room").tone(Tone::Success).dot()),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_3()
                    .children(cards.into_iter().map(|(title, status, tone, desc)| {
                        Card::new()
                            .header(
                                CardHeader::new(title)
                                    .action(Badge::new(status).tone(tone)),
                            )
                            .child(Paragraph::new(desc))
                    })),
            )
    }

    fn render_preview_webgpu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let cards = [
            (
                "Native wgpu Shader Playground",
                "120 FPS · DX12/Vulkan",
                Tone::Accent,
                "Zero-browser child HWND compiles .wgsl live with u.resolution, u.time, u.mouse, FPS HUD, and 0.0% idle GPU draw when paused.",
            ),
            (
                "Cook-Torrance PBR 3D Viewer",
                ".glb / .gltf / .obj",
                Tone::Success,
                "Inspect multi-material PBR textures, Lit / Wireframe / Normals shading, orbit/pan/zoom, and bounding-box triangle stats.",
            ),
            (
                "Velum Forge CAD + Blender PBR",
                "Built-In Standalone",
                Tone::Info,
                "Generate precision B-Rep CAD geometry, bake Blender 5.2+ Cycles GPU PBR maps, and export 4-tier game LODs right from VelumCode.",
            ),
            (
                "Native Android GPUI Companion",
                "mobile-gpui APK",
                Tone::Warning,
                "Control sessions, steer active turns, approve tools, and trigger Routines from Android over LAN, Tailscale, Cloudflare Tunnel, or USB.",
            ),
        ];

        div()
            .flex_1()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Md))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child("Native WebGPU Viewport, Velum Forge & Mobile GPUI"),
                    )
                    .child(Badge::new("Zero Browser Chrome").tone(Tone::Accent)),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_3()
                    .children(cards.into_iter().map(|(title, badge, tone, desc)| {
                        Card::new()
                            .header(CardHeader::new(title).action(Badge::new(badge).tone(tone)))
                            .child(Paragraph::new(desc))
                    })),
            )
    }

    fn render_preview_extensions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let cards = [
            (
                "~40 Named Theme Roles",
                "THEME_SCHEMA 2",
                Tone::Success,
                "Switch themes in the top header right now — every surface, chart, code block, and Ely component follows the exact same semantic role pipeline.",
            ),
            (
                "Zed + Open VSX + Velum Market",
                "Unified Storefront",
                Tone::Accent,
                "Browse Zed themes, Open VSX icon packs, Node.js extensions (with fail-closed runtime consent), and 1-click Velum Market presets.",
            ),
            (
                "Built-In Gojo Roblox Sync",
                "Pull / Push / Dry Run",
                Tone::Info,
                "Native standalone Gojo sync detects place.json workspaces and syncs .luau scripts directly with Roblox Studio alongside luau-lsp.",
            ),
            (
                "Notebooks, Colab & GitHub Hub",
                "In-Process Hubs",
                Tone::Warning,
                "Run .ipynb cells locally or on Google Colab GPUs, browse GitHub PRs/Issues, and click Send to Agent on any issue.",
            ),
        ];

        div()
            .flex_1()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Md))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child("Extensions, Themes, Gojo Sync & Cloud Hubs"),
                    )
                    .child(Badge::new(self.theme_id.full_label()).tone(Tone::Accent)),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_3()
                    .children(cards.into_iter().map(|(title, badge, tone, desc)| {
                        Card::new()
                            .header(CardHeader::new(title).action(Badge::new(badge).tone(tone)))
                            .child(Paragraph::new(desc))
                    })),
            )
    }
}
