use std::time::Duration;

use super::*;
use crate::app::activity::{
    ACTIVITY_GROUPS, ActivityRow, NOTHING_NEEDS_YOU, heading as activity_heading, now_ms,
};
use crate::pane_state::PaneState;
use crate::ui_primitives::scroll_edge_fade::EdgeFadeLine;

const ACTIVITY_HEADER_HEIGHT: f32 = 24.;
const ACTIVITY_HEADER_INSET: f32 = SIDEBAR_ROW_MARGIN_X + SIDEBAR_ROW_PADDING_LEFT;
const ACTIVITY_GROUP_SPACING: f32 = SIDEBAR_TITLE_ROW_GAP;
const ACTIVITY_DETAIL_SIZE: f32 = 12.;
const ACTIVITY_DETAIL_LINE_HEIGHT: f32 = 16.;
const ACTIVITY_EMPTY_HEIGHT: f32 = 32.;
const ACTIVITY_AGE_REFRESH: Duration = Duration::from_secs(1);
const ACTIVITY_CLEAR_LABEL: &str = "Clear";

fn state_key(state: PaneState) -> &'static str {
    state.wire()
}

fn heading_color(state: PaneState, ui: crate::theme::ColorPalette) -> gpui::Hsla {
    match state {
        PaneState::Blocked => crate::app::constants::status_blocked_color(),
        PaneState::Error => ui.danger_color,
        PaneState::Done => crate::app::constants::status_done_color(),
        PaneState::Working | PaneState::Idle => ui.text_muted_color,
    }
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
    leads: bool,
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
        .when(!leads, |header| header.mt(px(ACTIVITY_GROUP_SPACING)))
        .px(px(ACTIVITY_HEADER_INSET))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .whitespace_nowrap()
        .text_size(crate::ui_primitives::BODY)
        .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
        .font_weight(FontWeight::MEDIUM)
        .debug_selector(move || format!("activity-group-{key}"))
        .child(
            div()
                .flex_none()
                .text_color(heading_color(state, ui))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .text_color(ui.text_muted_color)
                .child(count.to_string()),
        )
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
        let (resting, hovered) = sidebar_row_fills(row.focused);
        let age = row.age(now_ms);
        let label = div()
            .w_full()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(crate::ui_primitives::TITLE)
            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ui.text_color)
            .debug_selector(move || format!("activity-label-{surface_id}"))
            .child(row.label.clone());
        let second = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SIDEBAR_TITLE_ROW_GAP))
            .w_full()
            .min_w_0()
            .text_size(px(ACTIVITY_DETAIL_SIZE))
            .line_height(px(ACTIVITY_DETAIL_LINE_HEIGHT))
            .text_color(ui.text_muted_color)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .debug_selector(move || format!("activity-detail-{surface_id}"))
                    .child(row.detail.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .font_features(tabular_numerals())
                    .debug_selector(move || format!("activity-age-{surface_id}"))
                    .child(age.clone()),
            );
        let shell = sidebar_row_shell()
            .mx(px(SIDEBAR_ROW_MARGIN_X))
            .id(SharedString::from(format!("activity-row-{surface_id}")))
            .debug_selector(move || format!("activity-row-{surface_id}"));
        with_sidebar_row_shape(|| {
            squircle_skin(shell, group, sidebar_row_radius(), resting, hovered)
        })
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{}, {}, {age}",
            row.label, row.detail
        )))
        .aria_selected(row.focused)
        .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.open_activity_row(surface_id, window, cx);
        }))
        .child(label)
        .child(second)
    }

    fn render_activity_clear(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id("activity-clear")
            .flex_none()
            .flex()
            .flex_row()
            .justify_end()
            .px(px(ACTIVITY_HEADER_INSET))
            .child(
                div()
                    .id("activity-clear-button")
                    .role(Role::Button)
                    .aria_label(ACTIVITY_CLEAR_LABEL)
                    .cursor_pointer()
                    .text_size(px(ACTIVITY_DETAIL_SIZE))
                    .text_color(ui.text_muted_color)
                    .hover(move |style| style.text_color(ui.text_color))
                    .debug_selector(|| "activity-clear-button".to_string())
                    .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.clear_activity(cx);
                    }))
                    .child(ACTIVITY_CLEAR_LABEL),
            )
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
                    .h(px(ACTIVITY_EMPTY_HEIGHT))
                    .flex()
                    .items_center()
                    .px(px(ACTIVITY_HEADER_INSET))
                    .text_size(crate::ui_primitives::BODY_EMPHASIS)
                    .text_color(ui.text_muted_color)
                    .debug_selector(|| "activity-empty".to_string())
                    .child(NOTHING_NEEDS_YOU),
            );
        }
        self.schedule_activity_age_refresh(cx);
        let now = now_ms();
        list = list.child(self.render_activity_clear(ui, cx));
        for (index, (state, members)) in activity_groups(&rows).into_iter().enumerate() {
            list = list.child(edge_faded(
                render_activity_heading(state, members.len(), index == 0, ui),
                edge_fade,
            ));
            for (position, row) in members.iter().enumerate() {
                let element = self
                    .render_activity_row(row, now, ui, cx)
                    .aria_position_in_set(position + 1)
                    .aria_size_of_set(members.len())
                    .when(position > 0, |row| row.mt(px(SIDEBAR_ROW_SPACING)));
                list = list.child(edge_faded(element, edge_fade));
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane_state::Receipt;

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
            detail: String::new(),
            focused: false,
        }
    }

    #[test]
    fn the_groups_read_blocked_failed_working_done_and_skip_empty_ones() {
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
            ["Blocked", "Failed", "Working", "Done"]
        );
    }
}
