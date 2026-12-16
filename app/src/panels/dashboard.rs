//! Native GPUI Home Dashboard (`ViewKind::Dashboard`): a crisp, even
//! obsidian-glass bento deck powered by Velum's DX12 WGSL shader kit
//! (`crate::hud`) with glowing radial ring dials, slim slider gauges, and
//! strict equal-height grid symmetry.

use gpui::*;
use gpui_component::{h_flex, v_flex, Icon, IconName, StyledExt as _};

use super::folder_name;
use crate::hud::{
    hud_badge, hud_gauge_animated, hud_metric_row, hud_ring_dial_animated, HudButton,
    HudChamfer as _, HudMaterial, HudPanel,
};
use crate::motion;
use crate::ui::UiStyled as _;
use crate::{palette as c, ViewKind, Workspace};

#[derive(Clone, Copy)]
enum DashTarget {
    View(ViewKind),
    ForgeExtension,
}

impl DashTarget {
    fn open(self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        match self {
            Self::View(kind) => ws.open_view(kind, cx),
            Self::ForgeExtension => ws.open_forge_extension(cx),
        }
    }
}

fn launch_button(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    accent: Hsla,
    meta: Option<String>,
    target: DashTarget,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let mut btn = HudButton::new(id, label)
        .icon(icon)
        .accent(accent)
        .compact()
        .fill_width()
        .on_click(cx.listener(move |this, _, _, cx| target.open(this, cx)));
    if let Some(tag) = meta {
        btn = btn.meta(tag);
    }
    div()
        .flex_1()
        .min_w_0()
        .child(btn.build())
        .into_any_element()
}

struct MiniRingSpec {
    id: &'static str,
    title: &'static str,
    sub: String,
    ring_value: String,
    ratio: f32,
    accent: Hsla,
    target: DashTarget,
    gen: u64,
}

fn mini_ring_stat(spec: MiniRingSpec, cx: &mut Context<Workspace>) -> AnyElement {
    let surf = c::surface();
    let accent = spec.accent;
    let target = spec.target;
    let anim_id = (spec.id, spec.gen);
    h_flex()
        .id(spec.id)
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .px_2()
        .py_2()
        .chamfer_tile()
        .border_1()
        .border_color(c::border().opacity(0.55))
        .bg(HudMaterial::tile(surf, accent, 0.0, 0.0))
        .cursor_pointer()
        .hover(move |s| {
            s.border_color(accent.opacity(0.75))
                .bg(HudMaterial::tile(surf, accent, 0.75, 0.0))
        })
        .on_click(cx.listener(move |this, _, _, cx| target.open(this, cx)))
        .child(hud_ring_dial_animated(
            anim_id,
            px(40.),
            spec.ratio,
            0.14,
            spec.ring_value,
            None,
            accent,
        ))
        .child(
            v_flex()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::text())
                        .truncate()
                        .child(spec.title),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .truncate()
                        .child(spec.sub),
                ),
        )
        .into_any_element()
}

fn compact_counter(
    id: &'static str,
    label: &'static str,
    value: String,
    icon: IconName,
    accent: Hsla,
    target: DashTarget,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let surf = c::surface();
    h_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_1p5()
        .h(px(32.))
        .px_2()
        .chamfer_button()
        .border_1()
        .border_color(c::border().opacity(0.50))
        .bg(HudMaterial::tile(surf, accent, 0.0, 0.0))
        .cursor_pointer()
        .hover(move |s| {
            s.border_color(accent.opacity(0.70))
                .bg(HudMaterial::tile(surf, accent, 0.70, 0.0))
        })
        .on_click(cx.listener(move |this, _, _, cx| target.open(this, cx)))
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .child(Icon::new(icon).size(px(11.)).text_color(accent))
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .truncate()
                        .child(label),
                ),
        )
        .child(
            div()
                .text_label()
                .font_semibold()
                .text_color(c::text())
                .flex_none()
                .child(value),
        )
        .into_any_element()
}

impl Workspace {
    pub(crate) fn dashboard_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let workspace_name = folder_name(&self.workspace_path());
        let workspace_path = self.workspace_path();
        let primary = c::accent();

        // ── Forge telemetry ───────────────────────────────────────────────
        let (
            forge_ready,
            forge_known,
            forge_assets_count,
            forge_qa_pass,
            blender_ok,
            venv_ok,
            skills_bundled,
        ) = match &self.forge_report {
            Some(rep) => {
                let qa_pass = rep
                    .assets
                    .iter()
                    .filter(|a| a.qa_status.as_deref() == Some("pass"))
                    .count();
                (
                    rep.ready,
                    true,
                    rep.assets.len(),
                    qa_pass,
                    rep.blender_exe.is_some(),
                    rep.python_exe.is_some(),
                    rep.skills_bundled_count,
                )
            }
            None => (false, false, 0, 0, false, false, 0),
        };
        let forge_qa_ratio = if forge_assets_count > 0 {
            forge_qa_pass as f32 / forge_assets_count as f32
        } else {
            0.0
        };
        let forge_qa_pct = (forge_qa_ratio * 100.0).round() as u32;

        // ── Beads telemetry ───────────────────────────────────────────────
        let snap = self.beads_hub.snapshot.as_ref();
        let count = |key: &str| {
            snap.and_then(|s| s["prime"]["counts"][key].as_u64())
                .unwrap_or(0)
        };
        let beads_ready = count("ready");
        let beads_in_progress = count("in_progress");
        let beads_total = count("total");
        let beads_closed = count("closed");
        let beads_memories = snap
            .and_then(|s| s["memories"].as_array().map(|a| a.len() as u64))
            .unwrap_or(0);
        let beads_initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);
        let beads_ratio = if beads_total > 0 {
            beads_closed as f32 / beads_total as f32
        } else {
            0.0
        };
        let beads_pct = (beads_ratio * 100.0).round() as u32;

        // ── Agent & diagnostics telemetry ─────────────────────────────────
        let running = self.threads.iter().filter(|t| t.running).count();
        let active_title = self
            .threads
            .get(self.active)
            .map(|t| t.title.to_string())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "New conversation".into());
        let agent_load_ratio = if self.threads.is_empty() {
            0.0
        } else {
            ((running as f32) / (self.threads.len().min(6) as f32)).clamp(0.0, 1.0)
        };

        let diag_health_ratio = if self.lsp_errors > 0 {
            (1.0 - (self.lsp_errors.min(10) as f32) * 0.09).clamp(0.1, 0.9)
        } else if self.lsp_warnings > 0 {
            (1.0 - (self.lsp_warnings.min(10) as f32) * 0.03).clamp(0.7, 0.95)
        } else {
            1.0
        };
        let diag_pct = (diag_health_ratio * 100.0).round() as u32;
        let diag_accent = if self.lsp_errors > 0 {
            c::red()
        } else if self.lsp_warnings > 0 {
            c::yellow()
        } else {
            c::green()
        };

        // Composite workspace readiness score for the hero radial ring dial.
        let readiness_ratio = (diag_health_ratio * 0.45
            + if forge_ready { 0.25 } else { 0.10 }
            + if beads_initialized {
                0.15 + beads_ratio * 0.15
            } else {
                0.05
            })
        .clamp(0.05, 1.0);
        let readiness_pct = (readiness_ratio * 100.0).round() as u32;

        // ── Top Slim Command Strip ────────────────────────────────────────
        let status_badge = if self.lsp_errors > 0 {
            hud_badge(
                "dash-hero-health",
                format!("{} Errors", self.lsp_errors),
                c::red(),
                true,
            )
        } else if running > 0 {
            hud_badge(
                "dash-hero-health",
                format!("{running} Active"),
                primary,
                true,
            )
        } else {
            hud_badge("dash-hero-health", "Nominal", c::green(), false)
        };

        let command_strip = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3p5()
            .py_2p5()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.65))
            .bg(HudMaterial::panel(c::surface(), primary, 0.35, 0.0))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_semibold()
                                    .text_color(c::text())
                                    .truncate()
                                    .child(workspace_name.clone()),
                            )
                            .child(status_badge),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .truncate()
                            .child(workspace_path),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(
                        HudButton::new("dash-new-chat", "New Chat")
                            .icon(IconName::Plus)
                            .accent(primary)
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_thread(cx);
                                this.show_view(ViewKind::Chat, cx);
                            }))
                            .build(),
                    )
                    .child(
                        HudButton::new("dash-hero-editor", "Editor")
                            .icon(IconName::FileText)
                            .accent(primary)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.open_view(ViewKind::Editor, cx)),
                            )
                            .build(),
                    )
                    .child(
                        HudButton::new("dash-refresh", "Sync")
                            .icon(IconName::RefreshCw)
                            .accent(primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_forge_status(cx);
                                this.refresh_beads_hub(cx);
                                this.load_velum_skills(cx);
                                cx.notify();
                            }))
                            .build(),
                    ),
            );

        let gen = self.view_gen;
        // ── Hero Telemetry Bento Row (Rings + Counters | Hero Ring Dial) ──
        let telemetry_left = v_flex()
            .flex_1()
            .min_w(px(320.))
            .p_3()
            .gap_2p5()
            .justify_between()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.65))
            .bg(HudMaterial::panel(c::surface(), primary, 0.30, 0.0))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(mini_ring_stat(
                        MiniRingSpec {
                            id: "dash-kpi-qa",
                            title: "QA",
                            sub: format!("{forge_qa_pass}/{forge_assets_count} pass"),
                            ring_value: if forge_known {
                                format!("{forge_qa_pct}%")
                            } else {
                                "—".into()
                            },
                            ratio: forge_qa_ratio,
                            accent: primary,
                            target: DashTarget::ForgeExtension,
                            gen,
                        },
                        cx,
                    ))
                    .child(mini_ring_stat(
                        MiniRingSpec {
                            id: "dash-kpi-beads",
                            title: "Beads",
                            sub: format!("{beads_closed}/{beads_total} done"),
                            ring_value: format!("{beads_pct}%"),
                            ratio: beads_ratio,
                            accent: primary,
                            target: DashTarget::View(ViewKind::Beads),
                            gen,
                        },
                        cx,
                    ))
                    .child(mini_ring_stat(
                        MiniRingSpec {
                            id: "dash-kpi-health",
                            title: "Health",
                            sub: if self.lsp_errors == 0 {
                                "Clean".into()
                            } else {
                                format!("{} err", self.lsp_errors)
                            },
                            ring_value: format!("{diag_pct}%"),
                            ratio: diag_health_ratio,
                            accent: diag_accent,
                            target: DashTarget::View(ViewKind::Editor),
                            gen,
                        },
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(compact_counter(
                        "dash-kpi-forge",
                        "Assets",
                        if forge_known {
                            forge_assets_count.to_string()
                        } else {
                            "—".into()
                        },
                        IconName::Cpu,
                        primary,
                        DashTarget::ForgeExtension,
                        cx,
                    ))
                    .child(compact_counter(
                        "dash-kpi-agent",
                        "Chats",
                        self.threads.len().to_string(),
                        IconName::Bot,
                        primary,
                        DashTarget::View(ViewKind::Chat),
                        cx,
                    ))
                    .child(compact_counter(
                        "dash-kpi-ext",
                        "Plugins",
                        self.installed_extensions.len().to_string(),
                        IconName::Frame,
                        primary,
                        DashTarget::View(ViewKind::Extensions),
                        cx,
                    ))
                    .child(compact_counter(
                        "dash-kpi-skills",
                        "Memory",
                        beads_memories.to_string(),
                        IconName::BookOpen,
                        primary,
                        DashTarget::View(ViewKind::Memory),
                        cx,
                    )),
            );

        let hero_dial_panel = v_flex()
            .w(px(142.))
            .flex_none()
            .p_2p5()
            .items_center()
            .justify_center()
            .gap_1()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.65))
            .bg(HudMaterial::panel(c::surface(), primary, 0.45, 0.0))
            .child(hud_ring_dial_animated(
                ("dash-hero-ring", gen),
                px(102.),
                readiness_ratio,
                0.13,
                format!("{readiness_pct}%"),
                Some("READY".into()),
                primary,
            ));

        let hero_bento = h_flex()
            .w_full()
            .items_stretch()
            .gap_2p5()
            .child(telemetry_left)
            .child(hero_dial_panel);

        // ── Core Subsystems 2x2 Even Bento Grid ───────────────────────────
        let forge_badge = if !forge_known {
            hud_badge("dash-b-forge", "Scanning", primary, true)
        } else if forge_ready {
            hud_badge("dash-b-forge", "Ready", c::green(), false)
        } else {
            hud_badge("dash-b-forge", "Setup", c::yellow(), false)
        };

        let forge_panel = HudPanel::new("Velum Forge")
            .kicker("3D Engine")
            .icon(IconName::Cpu)
            .accent(primary)
            .badge(forge_badge)
            .rail_span(0.35)
            .child(hud_metric_row(
                "Blender",
                if !forge_known {
                    "Checking…"
                } else if blender_ok {
                    "Online"
                } else {
                    "Missing"
                },
                Some(if blender_ok { c::green() } else { c::yellow() }),
            ))
            .child(hud_metric_row(
                "Python Venv",
                if !forge_known {
                    "Checking…"
                } else if venv_ok {
                    "Online"
                } else {
                    "Missing"
                },
                Some(if venv_ok { c::green() } else { c::yellow() }),
            ))
            .child(hud_metric_row(
                "Skills",
                format!("{skills_bundled} bundled"),
                None,
            ))
            .child(div().pt_1().child(hud_gauge_animated(
                ("dash-gauge-forge", gen),
                "QA Pass Rate",
                format!("{forge_qa_pass}/{forge_assets_count}"),
                forge_qa_ratio,
                16,
                primary,
            )))
            .footer_action(
                HudButton::new("dash-open-forge", "Open Forge Extension")
                    .icon(IconName::ArrowRight)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.open_forge_extension(cx)))
                    .build(),
            )
            .build();

        let beads_badge = if beads_initialized {
            hud_badge("dash-b-beads", "Online", c::green(), false)
        } else {
            hud_badge("dash-b-beads", "Idle", c::yellow(), false)
        };

        let beads_panel = HudPanel::new("Velum Beads")
            .kicker("Work Graph")
            .icon(IconName::LayoutDashboard)
            .accent(primary)
            .badge(beads_badge)
            .rail_span(0.35)
            .child(hud_metric_row(
                "Ready",
                format!("{beads_ready} task(s)"),
                Some(if beads_ready > 0 { primary } else { c::text() }),
            ))
            .child(hud_metric_row(
                "In Progress",
                format!("{beads_in_progress} active"),
                None,
            ))
            .child(hud_metric_row(
                "Memories",
                format!("{beads_memories} fact(s)"),
                None,
            ))
            .child(div().pt_1().child(hud_gauge_animated(
                ("dash-gauge-beads", gen),
                "Completion",
                format!("{beads_closed}/{beads_total}"),
                beads_ratio,
                16,
                primary,
            )))
            .footer_action(
                HudButton::new("dash-open-beads", "Open Beads")
                    .icon(IconName::ArrowRight)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Beads, cx)))
                    .build(),
            )
            .build();

        let agent_badge = if running > 0 {
            hud_badge("dash-b-agent", format!("{running} Active"), primary, true)
        } else {
            hud_badge("dash-b-agent", "Standby", c::green(), false)
        };

        let agent_panel = HudPanel::new("Agent")
            .kicker("AI Runtime")
            .icon(IconName::Bot)
            .accent(primary)
            .badge(agent_badge)
            .rail_span(0.35)
            .child(hud_metric_row("Thread", active_title, None))
            .child(hud_metric_row(
                "Conversations",
                format!("{} total", self.threads.len()),
                None,
            ))
            .child(hud_metric_row(
                "Active Turns",
                format!("{running} running"),
                None,
            ))
            .child(div().pt_1().child(hud_gauge_animated(
                ("dash-gauge-agent", gen),
                "Activity",
                format!("{running} active"),
                agent_load_ratio,
                12,
                primary,
            )))
            .footer_action(
                HudButton::new("dash-open-chat", "Open Chat")
                    .icon(IconName::ArrowRight)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Chat, cx)))
                    .build(),
            )
            .footer_action(
                HudButton::new("dash-agent-new", "New Thread")
                    .icon(IconName::Plus)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.new_thread(cx);
                        this.show_view(ViewKind::Chat, cx);
                    }))
                    .build(),
            )
            .build();

        let diag_badge = if self.lsp_errors > 0 {
            hud_badge(
                "dash-b-diag",
                format!("{} Errors", self.lsp_errors),
                c::red(),
                true,
            )
        } else if self.lsp_warnings > 0 {
            hud_badge(
                "dash-b-diag",
                format!("{} Warn", self.lsp_warnings),
                c::yellow(),
                false,
            )
        } else {
            hud_badge("dash-b-diag", "Clean", c::green(), false)
        };

        let workspace_panel = HudPanel::new("Workspace")
            .kicker("Codebase")
            .icon(IconName::Folder)
            .accent(primary)
            .badge(diag_badge)
            .rail_span(0.35)
            .child(hud_metric_row("Root", workspace_name, None))
            .child(hud_metric_row(
                "Errors",
                self.lsp_errors.to_string(),
                Some(if self.lsp_errors > 0 {
                    c::red()
                } else {
                    c::green()
                }),
            ))
            .child(hud_metric_row(
                "Warnings",
                self.lsp_warnings.to_string(),
                None,
            ))
            .child(div().pt_1().child(hud_gauge_animated(
                ("dash-gauge-diag", gen),
                "Diagnostics",
                format!("{diag_pct}%"),
                diag_health_ratio,
                16,
                diag_accent,
            )))
            .footer_action(
                HudButton::new("dash-open-editor", "Editor")
                    .icon(IconName::FileText)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Editor, cx)))
                    .build(),
            )
            .footer_action(
                HudButton::new("dash-open-diff", "Diff")
                    .icon(IconName::Search)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Diff, cx)))
                    .build(),
            )
            .build();

        let subsystems_row_1 = h_flex()
            .w_full()
            .items_stretch()
            .gap_2p5()
            .child(forge_panel)
            .child(beads_panel);

        let subsystems_row_2 = h_flex()
            .w_full()
            .items_stretch()
            .gap_2p5()
            .child(agent_panel)
            .child(workspace_panel);

        // ── Balanced 3x3 Quick-Launch Bento Panel ─────────────────────────
        let quick_launch = v_flex()
            .w_full()
            .p_2p5()
            .gap_2()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.65))
            .bg(HudMaterial::panel(c::surface(), primary, 0.25, 0.0))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(launch_button(
                        "dash-q-forge",
                        "Forge",
                        IconName::Cpu,
                        primary,
                        forge_known.then(|| forge_assets_count.to_string()),
                        DashTarget::ForgeExtension,
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-beads",
                        "Beads",
                        IconName::LayoutDashboard,
                        primary,
                        beads_initialized.then(|| format!("{beads_ready}")),
                        DashTarget::View(ViewKind::Beads),
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-gojo",
                        "Gojo",
                        IconName::Globe,
                        primary,
                        None,
                        DashTarget::View(ViewKind::Gojo),
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(launch_button(
                        "dash-q-kanban",
                        "Kanban",
                        IconName::Inbox,
                        primary,
                        None,
                        DashTarget::View(ViewKind::Kanban),
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-bots",
                        "Bots",
                        IconName::Bot,
                        primary,
                        None,
                        DashTarget::View(ViewKind::Bots),
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-team",
                        "Team",
                        IconName::User,
                        primary,
                        None,
                        DashTarget::View(ViewKind::Team),
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(launch_button(
                        "dash-q-memory",
                        "Memory",
                        IconName::BookOpen,
                        primary,
                        Some(beads_memories.to_string()),
                        DashTarget::View(ViewKind::Memory),
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-extensions",
                        "Extensions",
                        IconName::Frame,
                        primary,
                        Some(self.installed_extensions.len().to_string()),
                        DashTarget::View(ViewKind::Extensions),
                        cx,
                    ))
                    .child(launch_button(
                        "dash-q-settings",
                        "Settings",
                        IconName::Settings,
                        primary,
                        None,
                        DashTarget::View(ViewKind::Settings),
                        cx,
                    )),
            );

        let content = v_flex()
            .id("dashboard-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .bg(HudMaterial::stage(c::editor_dark(), primary, 0.35, 0.25))
            .p_3()
            .gap_2p5()
            .child(motion::appear_stagger(
                ("dash-stagger-0", gen),
                0,
                35,
                6.0,
                command_strip,
            ))
            .child(motion::appear_stagger(
                ("dash-stagger-1", gen),
                1,
                35,
                8.0,
                hero_bento,
            ))
            .child(motion::appear_stagger(
                ("dash-stagger-2", gen),
                2,
                35,
                8.0,
                subsystems_row_1,
            ))
            .child(motion::appear_stagger(
                ("dash-stagger-3", gen),
                3,
                35,
                8.0,
                subsystems_row_2,
            ))
            .child(motion::appear_stagger(
                ("dash-stagger-4", gen),
                4,
                35,
                8.0,
                quick_launch,
            ))
            .into_any_element();

        self.panel_frame("Dashboard", content, cx)
    }
}
