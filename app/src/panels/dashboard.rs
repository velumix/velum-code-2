//! Native GPUI home dashboard (`ViewKind::Dashboard`): a flat, theme-native
//! overview of the workspace — Forge engine/assets, Beads work graph,
//! conversations, and extensions/skills — with quick actions into each
//! studio view. All data comes from the same cached snapshots the dedicated
//! panels use (`forge_report`, `beads_hub.snapshot`, threads, extensions).

use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use super::folder_name;
use crate::ui::UiStyled as _;
use crate::{palette as c, ViewKind, Workspace};

fn stat_card(label: &str, value: String, sub: String) -> AnyElement {
    v_flex()
        .w(px(172.))
        .flex_none()
        .p_3()
        .gap_1()
        .radius_surface()
        .bg(c::surface())
        .border_1()
        .border_color(c::border())
        .child(
            div()
                .text_caption()
                .font_semibold()
                .text_color(c::text_subtle())
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(22.))
                .font_semibold()
                .text_color(c::text())
                .child(value),
        )
        .child(div().text_caption().text_color(c::text_subtle()).child(sub))
        .into_any_element()
}

fn detail_card(
    title: &str,
    rows: Vec<String>,
    action_id: &'static str,
    action_label: &'static str,
    kind: ViewKind,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let mut card = v_flex()
        .w(px(384.))
        .flex_none()
        .p_3()
        .gap_2()
        .radius_surface()
        .bg(c::surface())
        .border_1()
        .border_color(c::border())
        .child(
            div()
                .text_body()
                .font_semibold()
                .text_color(c::text())
                .child(title.to_owned()),
        );
    for row in rows {
        card = card.child(div().text_meta().text_color(c::text_subtle()).child(row));
    }
    card.child(
        Button::new(action_id)
            .ghost()
            .xsmall()
            .label(action_label)
            .on_click(cx.listener(move |this, _, _, cx| this.open_view(kind, cx))),
    )
    .into_any_element()
}

fn quick_action(
    id: &'static str,
    label: &'static str,
    kind: ViewKind,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .on_click(cx.listener(move |this, _, _, cx| this.open_view(kind, cx)))
        .into_any_element()
}

impl Workspace {
    pub(crate) fn dashboard_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let workspace_name = folder_name(&self.workspace_path());
        let workspace_path = self.workspace_path();

        // Forge summary from the cached doctor report.
        let (forge_assets, forge_qa_pass, forge_line, forge_sub) = match &self.forge_report {
            Some(rep) => {
                let qa_pass = rep
                    .assets
                    .iter()
                    .filter(|a| a.qa_status.as_deref() == Some("pass"))
                    .count();
                (
                    rep.assets.len().to_string(),
                    qa_pass.to_string(),
                    format!(
                        "Blender {} · venv {} · {} skill(s) bundled",
                        if rep.blender_exe.is_some() {
                            "ready"
                        } else {
                            "missing"
                        },
                        if rep.python_exe.is_some() {
                            "ready"
                        } else {
                            "missing"
                        },
                        rep.skills_bundled_count,
                    ),
                    format!("{} asset(s) discovered", rep.assets.len()),
                )
            }
            None => (
                "—".into(),
                "—".into(),
                "Scanning Velum Forge engine…".into(),
                "Open Forge to install".into(),
            ),
        };

        // Beads summary from the hub snapshot.
        let snap = self.beads_hub.snapshot.as_ref();
        let count = |key: &str| {
            snap.and_then(|s| s["prime"]["counts"][key].as_u64())
                .unwrap_or(0)
        };
        let beads_ready = count("ready");
        let beads_total = count("total");
        let beads_closed = count("closed");
        let beads_memories = snap
            .and_then(|s| s["memories"].as_array().map(|a| a.len() as u64))
            .unwrap_or(0);
        let beads_initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);

        let running = self.threads.iter().filter(|t| t.running).count();
        let active_title = self
            .threads
            .get(self.active)
            .map(|t| t.title.to_string())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "New conversation".into());

        let kpis = h_flex()
            .flex_wrap()
            .gap_3()
            .child(stat_card("FORGE ASSETS", forge_assets, forge_sub))
            .child(stat_card(
                "QA PASSED",
                forge_qa_pass,
                "assets passing QA".into(),
            ))
            .child(stat_card(
                "BEADS READY",
                beads_ready.to_string(),
                format!("{beads_closed}/{beads_total} done"),
            ))
            .child(stat_card(
                "CONVERSATIONS",
                self.threads.len().to_string(),
                format!("{running} running"),
            ))
            .child(stat_card(
                "EXTENSIONS",
                self.installed_extensions.len().to_string(),
                format!("{} plugin(s)", self.velum_plugins.len()),
            ))
            .child(stat_card(
                "SKILLS",
                self.velum_skills.len().to_string(),
                "installed skills".into(),
            ));

        let row1 = h_flex()
            .flex_wrap()
            .gap_3()
            .child(detail_card(
                "Velum Forge",
                vec![
                    forge_line,
                    match &self.forge_report {
                        Some(rep) if rep.ready => "Engine ready — generate, QA, bake.".into(),
                        Some(_) => "Engine incomplete — open Forge to provision.".into(),
                        None => "Engine status unknown yet.".into(),
                    },
                ],
                "dash-open-forge",
                "Open Forge Studio",
                ViewKind::Forge,
                cx,
            ))
            .child(detail_card(
                "Velum Beads",
                vec![
                    if beads_initialized {
                        format!(
                            "{beads_ready} ready · {} in progress · {beads_closed}/{beads_total} done",
                            count("in_progress")
                        )
                    } else {
                        "Beads not initialized for this workspace.".into()
                    },
                    format!("{beads_memories} durable memory fact(s)"),
                ],
                "dash-open-beads",
                "Open Beads",
                ViewKind::Beads,
                cx,
            ));

        let row2 = h_flex()
            .flex_wrap()
            .gap_3()
            .child(detail_card(
                "Agent",
                vec![
                    format!("Active: {active_title}"),
                    format!(
                        "{} conversation(s) · {} running",
                        self.threads.len(),
                        running
                    ),
                ],
                "dash-open-chat",
                "Open Agent Chat",
                ViewKind::Chat,
                cx,
            ))
            .child(detail_card(
                "Workspace",
                vec![
                    workspace_path.clone(),
                    format!(
                        "Diagnostics: {} error(s) · {} warning(s)",
                        self.lsp_errors, self.lsp_warnings
                    ),
                ],
                "dash-open-editor",
                "Back to Editor",
                ViewKind::Editor,
                cx,
            ));

        let actions = h_flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("dash-new-chat")
                    .primary()
                    .small()
                    .label("New Chat")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.new_thread(cx);
                        this.show_view(ViewKind::Chat, cx);
                    })),
            )
            .child(quick_action("dash-q-forge", "Forge", ViewKind::Forge, cx))
            .child(quick_action("dash-q-beads", "Beads", ViewKind::Beads, cx))
            .child(quick_action("dash-q-gojo", "Gojo", ViewKind::Gojo, cx))
            .child(quick_action(
                "dash-q-kanban",
                "Kanban",
                ViewKind::Kanban,
                cx,
            ))
            .child(quick_action("dash-q-bots", "Bots", ViewKind::Bots, cx))
            .child(quick_action("dash-q-team", "Team", ViewKind::Team, cx))
            .child(quick_action(
                "dash-q-memory",
                "Memory",
                ViewKind::Memory,
                cx,
            ))
            .child(quick_action(
                "dash-q-extensions",
                "Extensions",
                ViewKind::Extensions,
                cx,
            ))
            .child(quick_action(
                "dash-q-settings",
                "Settings",
                ViewKind::Settings,
                cx,
            ))
            .child(
                Button::new("dash-refresh")
                    .ghost()
                    .small()
                    .icon(KitIcon::RotateCcw)
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_forge_status(cx);
                        this.refresh_beads_hub(cx);
                        this.load_velum_skills(cx);
                        cx.notify();
                    })),
            );

        let content = v_flex()
            .id("dashboard-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_semibold()
                            .text_color(c::text())
                            .child(format!("{workspace_name} — Dashboard")),
                    )
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(workspace_path),
                    ),
            )
            .child(actions)
            .child(kpis)
            .child(row1)
            .child(row2)
            .into_any_element();
        self.panel_frame("Dashboard", content, cx)
    }
}
