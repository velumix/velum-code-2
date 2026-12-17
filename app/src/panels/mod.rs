//! Sidebar panels (Kanban, Bots, Memory, Extensions, Settings), command palette,
//! and floating modals/popovers. Data comes from the same backend stores the
//! WebView app uses; every load and mutation runs on a worker thread.
mod dashboard;
mod extensions;
mod menus;
mod modals;
mod palette;
mod settings;
mod workspace_views;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, v_flex, IconName, StyledExt as _};

use crate::hud::{HudButton, HudMaterial};
use crate::ui::UiStyled as _;
use crate::{palette as c, ViewKind, Workspace};

/// Board columns in display order, with the WebView board's labels.
pub(super) const COLUMNS: [(&str, &str); 4] = [
    ("backlog", "Backlog"),
    ("progress", "In Progress"),
    ("review", "Review"),
    ("done", "Done"),
];

/// First `n` characters of a card/note body, for previews.
pub(super) fn excerpt(text: &str, n: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(n) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Last path segment of a workspace folder.
pub(super) fn folder_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Parses a bot profile's `#rrggbb` color, falling back to the accent.
pub(crate) fn bot_color(color: &str) -> Hsla {
    let hex = color.trim_start_matches('#');
    u32::from_str_radix(hex, 16)
        .map(|value| rgb(value).into())
        .unwrap_or_else(|_| c::accent())
}

impl Workspace {
    /// Shows a view without the nav-row toggle behavior (palette actions).
    pub(crate) fn show_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        if self.view != kind {
            self.view = kind;
            self.studio_agent_dock_override = None;
            self.view_gen = self.view_gen.wrapping_add(1);
            self.panel_error = None;
            match kind {
                ViewKind::Dashboard => {
                    self.refresh_forge_status(cx);
                    self.refresh_beads_hub(cx);
                    self.load_velum_skills(cx);
                }
                ViewKind::Colab => self.refresh_colab_hub(cx),
                ViewKind::Gojo => self.open_gojo_view(cx),
                ViewKind::Beads => self.open_beads_view(cx),
                ViewKind::Email => self.load_email_inbox(false, cx),
                ViewKind::GitHub => self.load_github_hub(cx),
                ViewKind::Diff => self.diff_panel.update(cx, |d, cx| d.refresh(cx)),
                ViewKind::Kanban => self.load_board(cx),
                ViewKind::Automations => self.load_automations(cx),
                ViewKind::Bots => self.load_bots(cx),
                ViewKind::Team => self.open_team(cx),
                ViewKind::Memory => self.load_memory(cx),
                ViewKind::Extensions => self.refresh_extensions_view(cx),
                ViewKind::Settings => {
                    self.refresh_provider_auth(cx);
                    self.refresh_agent_tools(cx);
                    self.refresh_remote_status(cx);
                }
                ViewKind::Chat | ViewKind::Editor | ViewKind::Notebook => {}
            }
        }
        cx.notify();
    }

    /// Panel chrome: header with title, folder context and a way back.
    pub(crate) fn panel_frame(
        &self,
        title: &'static str,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .row_tall()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .flex_none()
                    .bg(HudMaterial::chrome_bar(
                        c::surface(),
                        c::accent(),
                        false,
                        0.14,
                    ))
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_body()
                            .font_semibold()
                            .text_color(c::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(folder_name(&self.workspace_path())),
                    )
                    .child(
                        HudButton::new("panel-back", "Back to editor")
                            .icon(IconName::ArrowRight)
                            .accent(c::accent())
                            .compact()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                            )
                            .build(),
                    ),
            )
            .when_some(self.panel_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_meta()
                        .text_color(c::red())
                        .border_b_1()
                        .border_color(c::border())
                        .child(error),
                )
            })
            .child(content)
            .into_any_element()
    }
}
