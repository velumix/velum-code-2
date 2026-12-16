//! Empty conversation and suggested prompts.
use super::*;
use crate::sample::Entry;

type Starter = (&'static str, &'static str, &'static str, IconName);

impl Workspace {
    fn starter_card(
        &self,
        ix: usize,
        (title, detail, prompt, icon): Starter,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tint = match ix {
            1 => c::purple(),
            2 => c::green(),
            3 => c::yellow(),
            _ => c::accent(),
        };
        let group = SharedString::from(format!("starter-{ix}"));
        let card = v_flex()
            .id(("welcome-starter", ix))
            .group(group.clone())
            .flex_grow_1()
            .flex_basis(px(204.))
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded(px(12.))
            .border_1()
            .border_color(c::border())
            .bg(c::surface())
            .cursor_pointer()
            .hover(move |s| s.bg(c::element_hover()).border_color(tint.opacity(0.55)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.composer.update(cx, |s, cx| {
                    s.set_value(prompt, window, cx);
                    s.focus(window, cx);
                });
                this.send(window, cx);
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_none()
                            .size(px(26.))
                            .rounded(px(8.))
                            .justify_center()
                            .bg(tint.opacity(0.12))
                            .child(Icon::new(icon).small().text_color(tint)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_label()
                            .font_semibold()
                            .text_color(c::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .opacity(0.35)
                            .group_hover(group, |s| s.opacity(1.))
                            .child(Icon::new(IconName::ArrowRight).xsmall().text_color(tint)),
                    ),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(c::text_muted())
                    .child(detail),
            );
        motion::appear_stagger(("starter-in", ix), ix, 35, 5., card)
    }

    /// True until the active thread has anything but status notices in it.
    pub(super) fn conversation_is_empty(&self) -> bool {
        self.threads.get(self.active).is_some_and(|t| {
            !t.running && t.entries.iter().all(|e| matches!(e, Entry::Notice { .. }))
        })
    }

    pub(super) fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const STARTERS: [Starter; 4] = [
            (
                "Map this codebase",
                "Explore modules and how they connect",
                "Give me a tour of this codebase: its layout, main modules and how they fit together.",
                IconName::FolderOpen,
            ),
            (
                "Find a bug",
                "Diagnose the open file and suggest a fix",
                "Look for a bug in the open file, explain it, and propose a fix.",
                IconName::Search,
            ),
            (
                "Write tests",
                "Cover the active file with unit tests",
                "Write tests for the code in the open file.",
                IconName::Check,
            ),
            (
                "Review changes",
                "Check the diff for risks and regressions",
                "Review my uncommitted changes for bugs and anything that could be simpler.",
                IconName::Replace,
            ),
        ];
        let notices: Vec<(SharedString, bool)> = self
            .threads
            .get(self.active)
            .map(|t| {
                t.entries
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Notice { text, error } => Some((text.clone(), *error)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let folder = self
            .threads
            .get(self.active)
            .map(|t| t.workspace.clone())
            .unwrap_or_default();
        let folder = folder
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_owned();

        let beads_welcome = self.beads_welcome_strip(cx);

        let quick_pill = |id: &'static str, label: &'static str, accent: Hsla, view: ViewKind| {
            crate::hud::HudButton::new(id, label)
                .accent(accent)
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| this.open_view(view, cx)))
                .build()
        };

        v_flex()
            .id("agent-welcome")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .bg(HudMaterial::stage(c::bg(), c::accent(), 0.25, 0.12))
            .items_center()
            .py_4()
            .px_4()
            .child(
                v_flex()
                    .w_full()
                    .my_auto()
                    .flex_none()
                    .max_w(px(CONTENT_WIDTH))
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .items_center()
                                    .child(crate::hud::hud_badge(
                                        "welcome-provider-badge",
                                        format!(
                                            "{} · {}",
                                            self.active_provider().label(),
                                            self.model_label()
                                        ),
                                        c::accent(),
                                        false,
                                    ))
                                    .when(!folder.is_empty(), |row| {
                                        row.child(crate::hud::hud_badge(
                                            "welcome-folder-badge",
                                            folder.clone(),
                                            c::purple(),
                                            false,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_xl()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("What are we building today?"),
                            )
                            .child(
                                div()
                                    .text_label()
                                    .text_color(c::text_subtle())
                                    .child("Use @ to attach files or / to browse commands."),
                            ),
                    )
                    .child(motion::appear_stagger(
                        "welcome-beads-stagger",
                        0,
                        40,
                        6.0,
                        div().child(beads_welcome),
                    ))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(crate::hud::hud_section_header(
                                "01",
                                "Suggested prompts",
                                Some("Click to send".into()),
                                c::accent(),
                            ))
                            .children(STARTERS.chunks(2).enumerate().map(|(row, pair)| {
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .items_stretch()
                                    .gap_2()
                                    .children(pair.iter().cloned().enumerate().map(
                                        |(col, starter)| {
                                            self.starter_card(row * 2 + col, starter, cx)
                                        },
                                    ))
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child("Open"),
                            )
                            .child(quick_pill(
                                "welcome-beads",
                                "Beads",
                                c::accent(),
                                ViewKind::Beads,
                            ))
                            .child(quick_pill(
                                "welcome-market",
                                "Market",
                                c::accent(),
                                ViewKind::Extensions,
                            ))
                            .child(quick_pill(
                                "welcome-routines",
                                "Routines",
                                c::accent(),
                                ViewKind::Automations,
                            ))
                            .child(quick_pill(
                                "welcome-bots",
                                "Bots",
                                c::accent(),
                                ViewKind::Bots,
                            ))
                            .child(quick_pill(
                                "welcome-team",
                                "Team",
                                c::accent(),
                                ViewKind::Team,
                            )),
                    )
                    .children(notices.into_iter().map(|(text, error)| {
                        h_flex()
                            .gap_1p5()
                            .text_meta()
                            .text_color(if error { c::error() } else { c::text_subtle() })
                            .child(dot(if error { c::error() } else { c::success() }))
                            .child(text)
                    })),
            )
    }
}
