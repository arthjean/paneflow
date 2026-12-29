use std::time::Duration;

use super::*;
use crate::app::activity::{ACTIVITY_GROUPS, ActivityRow, now_ms};
use crate::pane_state::PaneState;
use crate::ui_primitives::scroll_edge_fade::EdgeFadeLine;

const ACTIVITY_HEADER_HEIGHT: f32 = 26.;
const ACTIVITY_HEADER_INSET: f32 = SIDEBAR_ROW_MARGIN_X + SIDEBAR_ROW_PADDING_LEFT;
const ACTIVITY_DETAIL_SIZE: f32 = 8.5 * 4. / 3.;
const ACTIVITY_DETAIL_LINE_HEIGHT: f32 = 15.;
const ACTIVITY_LOGO_WIDTH: f32 = 20.;
const ACTIVITY_LOGO_HEIGHT: f32 = 16.;
const ACTIVITY_AGE_REFRESH: Duration = Duration::from_secs(1);
const ACTIVITY_EMPTY: &str = "No processes are reporting activity";

fn activity_heading(state: PaneState) -> &'static str {
    match state {
        PaneState::Error => "Error",
        _ => crate::app::activity::heading(state),
    }
}

fn report_age(updated: u64, now: u64) -> String {
    if updated == 0 {
        return String::new();
    }
    let seconds = now.saturating_sub(updated) / 1000;
    match seconds {
        0..60 => "now".into(),
        604_800.. => format!("{}w", seconds / 604_800),
        _ => crate::app::activity::age_label(seconds),
    }
}

fn state_key(state: PaneState) -> &'static str {
    state.wire()
}

pub(super) fn activity_groups(rows: &[ActivityRow]) -> Vec<(PaneState, Vec<&ActivityRow>)> {
    ACTIVITY_GROUPS
        .into_iter()
        .filter_map(|state| {
            let members: Vec<&ActivityRow> = rows
                .iter()
                .filter(|row| {
                    row.state == state || (state == PaneState::Done && row.state == PaneState::Idle)
                })
                .collect();
            (!members.is_empty()).then_some((state, members))
        })
        .collect()
}

fn render_activity_heading(
    state: PaneState,
    count: usize,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    let key = state_key(state);
    let label = activity_heading(state);
    let noun = if count == 1 { "pane" } else { "panes" };
    div()
        .id(SharedString::from(format!("activity-group-{key}")))
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(SharedString::from(format!("{label}, {count} {noun}")))
        .flex_none()
        .h(px(ACTIVITY_HEADER_HEIGHT))
        .px(px(ACTIVITY_HEADER_INSET))
        .flex()
        .flex_row()
        .items_center()
        .whitespace_nowrap()
        .text_size(px(SIDEBAR_HEADING_TEXT_SIZE))
        .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
        .font_weight(FontWeight::BOLD)
        .text_color(ui.text_muted_color.opacity(0.7))
        .debug_selector(move || format!("activity-group-{key}"))
        .child(label)
}

impl PaneFlowApp {
    pub(super) fn activity_rows_shown(&self) -> bool {
        self.activity_view_open() && !sidebar_is_compact(self.sidebar_width())
    }

    pub(crate) fn activity_toggle_shows_activity(&self) -> bool {
        !(self.primary_sidebar_visible() && self.activity_rows_shown())
    }

    pub(crate) fn switch_activity_from_the_main_menu(&mut self, cx: &mut Context<Self>) {
        if self.activity_view_open() != self.activity_toggle_shows_activity() {
            self.toggle_activity_view(cx);
        }
        self.show_primary_sidebar_in_full(cx);
    }

    pub(super) fn agents_section_shown(&self) -> bool {
        self.cached_config.sidebar_show.agents_enabled() && !self.activity_view_open()
    }

    fn schedule_activity_age_refresh(&self, cx: &mut Context<Self>) {
        let mut activity = self.activity.borrow_mut();
        if activity.age_refresh.is_some() {
            return;
        }
        activity.age_refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ACTIVITY_AGE_REFRESH).await;
            let _ = this.update(cx, |this, cx| {
                this.activity.borrow_mut().age_refresh = None;
                if let Some(sidebar) = this.sidebar_view.clone() {
                    sidebar.update(cx, |_, cx| cx.notify());
                }
            });
        }));
    }

    fn render_activity_row(
        &self,
        row: &ActivityRow,
        now_ms: u64,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let surface_id = row.surface_id;
        let group = SharedString::from(format!("activity-row-group-{surface_id}"));
        let age = report_age(row.receipt.updated_at_ms, now_ms);
        let ink = if row.focused {
            ui.text_color
        } else {
            ui.text_muted_color
        };
        let secondary = ink.opacity(0.6);
        let working = row.state == PaneState::Working;
        let logo = self
            .cached_config
            .sidebar_show
            .agent_icons_enabled()
            .then(|| {
                let alert = match row.state {
                    PaneState::Blocked => Some(pane_fan::FanAlert::NeedsInput),
                    PaneState::Error => Some(pane_fan::FanAlert::Errored),
                    PaneState::Done => Some(pane_fan::FanAlert::Finished),
                    _ => None,
                };
                let light = ui.background.l > 0.5;
                let slot = div()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .w(px(ACTIVITY_LOGO_WIDTH))
                    .debug_selector(move || format!("activity-logo-{surface_id}"));
                if alert.is_none() {
                    return slot.child(crate::pane_group::sized_badge(
                        row.agent,
                        light,
                        gpui::size(px(ACTIVITY_LOGO_WIDTH), px(ACTIVITY_LOGO_HEIGHT)),
                    ));
                }
                slot.child(pane_fan::render_pane_fan(
                    surface_id,
                    &[pane_fan::FanPane {
                        key: surface_id,
                        agent: row.agent,
                        focused: row.focused,
                        alert,
                    }],
                    pane_fan::FanStyle {
                        compact: false,
                        light,
                        needs_input: crate::app::constants::status_blocked_color(),
                        errored: ui.danger_color,
                        finished: crate::app::constants::status_done_color(),
                        working: None,
                        dot_ring: if light { gpui::white() } else { ui.background },
                        on_screen: row.focused,
                        animated: self
                            .cached_config
                            .notifications
                            .animate_blocked_tabs_enabled(),
                        flagged: self.cached_config.sidebar_show.status_cards_enabled(),
                        lifted: false,
                    },
                ))
            });
        let title = div()
            .min_w_0()
            .flex_1()
            .truncate()
            .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
            .line_height(px(19.))
            .text_color(ink)
            .group_hover(group.clone(), move |style| style.text_color(ui.text_color))
            .debug_selector(move || format!("activity-label-{surface_id}"))
            .child(row.label.clone());
        let project = div()
            .min_w_0()
            .flex_1()
            .truncate()
            .debug_selector(move || format!("activity-project-{surface_id}"))
            .child(row.workspace.clone());
        let stack = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(title)
                    .when(working, |line| {
                        line.child(lane::render_working_dots(ink, 1.))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(secondary)
                    .child(project)
                    .child(
                        div()
                            .flex_none()
                            .font_features(tabular_numerals())
                            .debug_selector(move || format!("activity-age-{surface_id}"))
                            .child(age.clone()),
                    ),
            );
        let inset = if logo.is_some() {
            ACTIVITY_LOGO_WIDTH + SIDEBAR_TITLE_ROW_GAP
        } else {
            0.
        };
        let content = div()
            .flex()
            .items_center()
            .gap(px(SIDEBAR_TITLE_ROW_GAP))
            .children(logo)
            .child(stack);
        let shell = sidebar_card_shell()
            .mx(px(10.))
            .px(px(8.))
            .gap(px(4.))
            .text_size(px(ACTIVITY_DETAIL_SIZE))
            .line_height(px(ACTIVITY_DETAIL_LINE_HEIGHT))
            .id(SharedString::from(format!("activity-row-{surface_id}")))
            .debug_selector(move || format!("activity-row-{surface_id}"));
        with_tab_style(self.cached_config.activity_tab_style, || {
            let radius = sidebar_row_radius();
            with_sidebar_row_shape(|| {
                squircle_skin(
                    shell,
                    group,
                    radius,
                    None,
                    (!row.focused).then(sidebar_row_hover_color),
                )
            })
            .when(row.focused, |card| {
                card.child(sidebar_focus_surface(
                    ui,
                    radius,
                    ui.text_color.opacity(0.08),
                    self.cached_config.glass_panes_enabled(),
                ))
            })
        })
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{}, {}, {}, {age}",
            row.label, row.workspace, row.detail
        )))
        .aria_selected(row.focused)
        .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.open_activity_row(surface_id, window, cx);
        }))
        .child(content)
        .when(row.has_message, |card| {
            card.child(
                div().ml(px(inset)).flex().min_w_0().child(
                    div()
                        .min_w_0()
                        .truncate()
                        .rounded_full()
                        .px(px(8.))
                        .py(px(2.))
                        .bg(ui.text_color.opacity(0.05))
                        .text_color(ui.text_muted_color)
                        .debug_selector(move || format!("activity-detail-{surface_id}"))
                        .child(row.detail.clone()),
                ),
            )
        })
    }

    pub(super) fn render_activity_rows(
        &self,
        mut list: gpui::Stateful<gpui::Div>,
        edge_fade: &EdgeFadeLine,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let rows = self.listed_activity_rows(cx);
        if rows.is_empty() {
            return list.child(
                div()
                    .id("activity-empty")
                    .flex_none()
                    .min_h(px(32.))
                    .flex()
                    .items_center()
                    .px(px(ACTIVITY_HEADER_INSET))
                    .text_size(px(9.5 * 4. / 3.))
                    .text_color(ui.text_muted_color)
                    .debug_selector(|| "activity-empty".to_string())
                    .child(ACTIVITY_EMPTY),
            );
        }
        self.schedule_activity_age_refresh(cx);
        let now = now_ms();
        let reveal = std::mem::take(&mut self.activity.borrow_mut().reveal);
        let mut item = 1;
        for (state, members) in activity_groups(&rows) {
            list = list.child(edge_faded(
                render_activity_heading(state, members.len(), ui),
                edge_fade,
            ));
            item += 1;
            for (position, row) in members.iter().enumerate() {
                if reveal && row.focused {
                    self.sidebar_scroll.scroll_to_item(item);
                }
                let element = self
                    .render_activity_row(row, now, ui, cx)
                    .aria_position_in_set(position + 1)
                    .aria_size_of_set(members.len())
                    .when(position > 0, |row| row.mt(px(SIDEBAR_ROW_SPACING)));
                list = list.child(edge_faded(element, edge_fade));
                item += 1;
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane_state::Receipt;

    #[test]
    fn report_age_uses_whole_units_and_omits_missing_timestamps() {
        assert_eq!(report_age(0, 1000), "");
        for (elapsed, label) in [
            (0, "now"),
            (59, "now"),
            (60, "1m"),
            (18000, "5h"),
            (86400, "1d"),
            (604800, "1w"),
        ] {
            assert_eq!(report_age(1, 1 + elapsed * 1000), label);
        }
    }

    fn row(surface_id: u64, state: PaneState) -> ActivityRow {
        ActivityRow {
            surface_id,
            state,
            receipt: Receipt {
                session_id: format!("s{surface_id}"),
                record_id: String::new(),
                updated_at_ms: surface_id,
            },
            label: String::new(),
            workspace: String::new(),
            agent: None,
            has_message: false,
            detail: String::new(),
            focused: false,
        }
    }

    #[test]
    fn the_groups_read_blocked_error_working_done_and_skip_empty_ones() {
        let rows = [
            row(1, PaneState::Done),
            row(2, PaneState::Blocked),
            row(3, PaneState::Done),
        ];
        let groups: Vec<(&str, Vec<u64>)> = activity_groups(&rows)
            .into_iter()
            .map(|(state, members)| {
                (
                    activity_heading(state),
                    members.iter().map(|row| row.surface_id).collect(),
                )
            })
            .collect();
        assert_eq!(groups, [("Blocked", vec![2]), ("Done", vec![1, 3])]);
        assert_eq!(
            ACTIVITY_GROUPS.map(activity_heading),
            ["Blocked", "Error", "Working", "Done"]
        );
    }
}
