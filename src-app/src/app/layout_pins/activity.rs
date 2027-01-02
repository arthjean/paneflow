use gpui::TestBackgroundExecutorExt as _;
use gpui::{AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::{Value, json};

use super::forget_the_previous_pin;
use crate::PaneFlowApp;
use crate::app::activity::{ActivityRow, NOTHING_NEEDS_YOU, now_ms};
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::pane_state::PaneState;
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::ui_primitives::squircle::take_continuous_fills;
use crate::workspace::{Workspace, next_workspace_id_in};

fn record(id: &str, state: &str, updated_at_ms: u64, msg: &str) -> Value {
    json!({"id": id, "state": state, "updated_at_ms": updated_at_ms, "msg": msg})
}

struct Desk {
    app: Entity<PaneFlowApp>,
    cx: VisualTestContext,
}

impl Desk {
    fn mount(cx: &mut TestAppContext, workspaces: &[(&str, usize)]) -> Self {
        forget_the_previous_pin();
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(DisplayOnlyTerminals);
            cx.set_global(FakeHost::default());
        });
        let (app, mut cx) =
            cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
        cx.run_until_parked_with_frame();
        for &(title, tabs) in workspaces {
            cx.update(|window, cx| {
                app.update(cx, |app, cx| {
                    let ws_id = next_workspace_id_in(None);
                    let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
                    let pane = app.create_pane(terminal, ws_id, cx);
                    let idx =
                        app.add_workspace_in(Workspace::with_id(ws_id, title, pane), None, cx);
                    app.select_workspace_through_model(idx, cx);
                    for _ in 1..tabs {
                        app.open_tab_with_surface(
                            idx,
                            TerminalSurfaceProfile::Normal,
                            SurfaceLaunch::default(),
                            window,
                            cx,
                        );
                    }
                });
            });
            cx.run_until_parked_with_frame();
        }
        cx.deactivate_window();
        let mut desk = Self { app, cx };
        desk.draw();
        desk
    }

    fn draw(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked_with_frame();
    }

    fn terminal(&mut self, ws: usize, tab: usize) -> Entity<TerminalView> {
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            app.read(cx).workspaces[ws].tabs()[tab].collect_panes()[0]
                .read(cx)
                .active_terminal_opt()
                .cloned()
                .expect("a terminal")
        })
    }

    fn surface(&mut self, ws: usize, tab: usize) -> u64 {
        let terminal = self.terminal(ws, tab);
        self.cx.read(|cx| terminal.read(cx).surface_id())
    }

    fn report(&mut self, ws: usize, tab: usize, records: Vec<Value>) -> u64 {
        let terminal = self.terminal(ws, tab);
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            let frame = json!({
                "session": terminal.read(cx).terminal.session_id.to_string(),
                "live": true,
                "facts": {"program_records": records},
            });
            app.update(cx, |app, cx| app.apply_host_agent_event(&frame, cx));
        });
        self.draw();
        self.cx.read(|cx| terminal.read(cx).surface_id())
    }

    fn hide_idle_processes(&mut self) {
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            app.update(cx, |app, _| {
                app.cached_config.notifications.idle_in_activity = Some(false);
            });
        });
    }

    fn rows(&mut self) -> Vec<ActivityRow> {
        let app = self.app.clone();
        self.cx.update(|_, cx| app.read(cx).activity_rows(cx))
    }

    fn click(&mut self, selector: &'static str) {
        let target = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
            .center();
        self.cx.simulate_click(target, Modifiers::none());
        self.draw();
    }

    fn painted(&mut self, selector: String) -> Option<gpui::Bounds<gpui::Pixels>> {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        self.cx.debug_bounds(selector)
    }

    fn open_activity(&mut self) {
        self.click("sidebar-activity");
        assert!(
            self.cx
                .update(|_, cx| self.app.read(cx).activity_view_open()),
            "the activity button opens the view"
        );
    }

    fn select(&mut self, ws: usize, tab: usize) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.select_workspace_through_model(ws, cx);
                app.select_workspace_tab(ws, tab, window, cx);
            });
        });
        self.draw();
    }

    fn see_viewed(&mut self) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked_with_frame();
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            let active = window.is_window_active();
            app.update(cx, |app, cx| app.mark_viewed_records_seen(active, cx));
        });
        self.cx.deactivate_window();
        self.draw();
    }
}

fn states(rows: &[ActivityRow]) -> Vec<PaneState> {
    rows.iter().map(|row| row.state).collect()
}

#[gpui::test]
fn pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces,
    ) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 2), ("beta", 2)]);
    let now = now_ms();
    let blocked = desk.report(0, 0, vec![record("", "blocked", now - 4_000, "")]);
    let error = desk.report(0, 1, vec![record("", "error", now - 3_000, "")]);
    let working = desk.report(1, 0, vec![record("", "working", now - 2_000, "")]);
    let done = desk.report(1, 1, vec![record("", "done", now - 1_000, "")]);
    desk.open_activity();

    let rows = desk.rows();
    assert_eq!(
        states(&rows),
        [
            PaneState::Blocked,
            PaneState::Error,
            PaneState::Working,
            PaneState::Done
        ]
    );
    assert_eq!(
        rows.iter().map(|row| row.surface_id).collect::<Vec<_>>(),
        [blocked, error, working, done]
    );
    assert_eq!(
        rows.iter()
            .map(|row| row.detail.as_str())
            .collect::<Vec<_>>(),
        ["Needs input", "Failed", "Working", "Done"],
        "an empty msg reads as the state wording"
    );
    for row in &rows {
        assert_eq!(row.label, "Shell", "the first line is the pane text");
    }

    let headings: Vec<f32> = ["blocked", "error", "working", "done"]
        .into_iter()
        .map(|key| {
            desk.painted(format!("activity-group-{key}"))
                .unwrap_or_else(|| panic!("the {key} heading is painted"))
                .origin
                .y
                .into()
        })
        .collect();
    assert!(
        headings.windows(2).all(|pair| pair[0] < pair[1]),
        "Blocked, Failed, Working, Done top to bottom: {headings:?}"
    );
    for row in &rows {
        let id = row.surface_id;
        let label = desk
            .painted(format!("activity-label-{id}"))
            .expect("the pane text is painted");
        let project = desk
            .painted(format!("activity-project-{id}"))
            .expect("each surface names its workspace");
        let age = desk
            .painted(format!("activity-age-{id}"))
            .expect("the age is painted");
        assert!(label.origin.y < project.origin.y);
        assert_eq!(project.origin.y, age.origin.y, "age beside the workspace");
        assert!(desk.painted(format!("activity-detail-{id}")).is_none());
    }
    assert!(desk.painted("activity-empty".to_string()).is_none());

    desk.select(0, 0);
    let target = format!("activity-row-{done}");
    let target: &'static str = Box::leak(target.into_boxed_str());
    desk.click(target);
    let app = desk.app.clone();
    let done_terminal = desk.terminal(1, 1);
    let (shown, tab, focused) = desk.cx.update(|window, cx| {
        let app = app.read(cx);
        let shown = app.shown_workspace_idx();
        let tab = shown.map(|ws| app.workspaces[ws].active_tab_idx());
        let pane = app.workspaces[1].tabs()[1].collect_panes()[0].clone();
        let focused = pane.read(cx).focus_handle(cx).is_focused(window)
            && pane.read(cx).active_terminal_opt() == Some(&done_terminal);
        (shown, tab, focused)
    });
    assert_eq!(
        (shown, tab),
        (Some(1), Some(1)),
        "its workspace and tab are active"
    );
    assert!(focused, "its pane is focused");
}

#[gpui::test]
fn pin_glass_and_interface_style_apply_to_all_three_sidebar_selections(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_glass_and_interface_style_apply_to_all_three_sidebar_selections,
    ) {
        return;
    }
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};
    let mut desk = Desk::mount(cx, &[("web", 2)]);
    let terminal = desk.terminal(0, 0);
    let app = desk.app.clone();
    let (tab, surface) = desk.cx.update(|_, cx| {
        crate::ui_primitives::set_reduce_motion(true, cx);
        let surface = terminal.read(cx).surface_id();
        let session = terminal.read(cx).terminal.session_id.to_string();
        app.update(cx, |app, cx| {
            app.apply_host_agent_event(&json!({
                "session": session, "live": true,
                "agent": {"tool": "claude", "state": "finished", "source": "hook", "updated_at_ms": 30},
                "foreground_runtime_id": "com.anthropic.claude-code",
                "program_status_capable": true,
                "facts": {"program_records": [record("", "done", now_ms(), "Written")]},
            }), cx);
            (app.workspaces[0].tabs()[0].id, surface)
        })
    });
    for (selectors, rounded_radius) in [
        (
            vec![format!("tab-row-{tab}"), format!("agent-row-{surface}")],
            None,
        ),
        (vec![format!("activity-row-{surface}")], Some(16.)),
    ] {
        for (style, glass, sidebar, activity) in [
            (Classic, false, None, None),
            (Classic, true, None, None),
            (Rounded, true, None, None),
            (Rounded, false, None, None),
            (Classic, true, Some(Rounded), Some(Classic)),
            (Classic, false, Some(Classic), Some(Rounded)),
            (Rounded, true, Some(Rounded), Some(Classic)),
            (Rounded, false, Some(Classic), Some(Rounded)),
        ] {
            let row_style = if rounded_radius.is_some() {
                activity
            } else {
                sidebar
            }
            .unwrap_or(style);
            let expected_radius = |height: f32| match row_style {
                Classic => crate::ui_primitives::ROW_RADIUS.as_f32(),
                Rounded => rounded_radius.unwrap_or(height / 2.),
            };
            desk.select(0, 0);
            desk.cx.update(|_, cx| {
                app.update(cx, |app, cx| {
                    app.cached_config.interface_style = Some(style);
                    app.cached_config.sidebar_tab_style = sidebar;
                    app.cached_config.activity_tab_style = activity;
                    app.cached_config.glass_panes = Some(glass);
                    crate::ui_primitives::interface_style::set_interface_style(style, cx);
                    cx.notify();
                });
            });
            desk.draw();
            for selector in &selectors {
                let card = desk
                    .painted(selector.clone())
                    .unwrap_or_else(|| panic!("missing {selector}"));
                let height = card.size.height.as_f32();
                let radius = expected_radius(height);
                let glow = gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(gpui::white().opacity(0.045), 0.),
                    gpui::linear_color_stop(
                        gpui::white().opacity(0.0279),
                        (2. / height * 100_000.).round() / 100_000.,
                    ),
                );
                desk.cx.update(|window, cx| {
                    window.refresh();
                    take_continuous_fills();
                    window.draw(cx);
                    let fills = take_continuous_fills();
                    let scale = window.scale_factor();
                    let bounds = card.scale(scale);
                    let quads = window.painted_quads();
                    let mut layers = quads.iter().filter(|q| q.bounds == bounds);
                    if row_style == Classic {
                        let mut paths = fills.iter().filter(|(area, corners, _)| {
                            *area == card && *corners == gpui::Corners::all(gpui::px(radius))
                        });
                        assert!(
                            paths.clone().any(|(_, _, color)| color != &glow),
                            "{selector} selected"
                        );
                        assert_eq!(
                            paths.any(|(_, _, color)| color == &glow),
                            glass,
                            "{selector} glass"
                        );
                        return;
                    }
                    assert!(
                        layers
                            .clone()
                            .any(|q| q.corner_radii.top_left.0 == radius * scale),
                        "{selector} {row_style:?} in {style:?} radius {radius}"
                    );
                    assert_eq!(
                        layers.any(|q| q.background == glow),
                        glass,
                        "{selector} {style:?}"
                    );
                });
            }
            desk.select(0, 1);
            for selector in &selectors {
                let card = desk.painted(selector.clone()).expect("inactive row");
                desk.cx
                    .simulate_mouse_move(card.center(), None, Modifiers::none());
                desk.draw();
                desk.cx.update(|window, cx| {
                    window.refresh();
                    take_continuous_fills();
                    window.draw(cx);
                    let fills = take_continuous_fills();
                    let scale = window.scale_factor();
                    let bounds = card.scale(scale);
                    let radius = expected_radius(card.size.height.as_f32()) * scale;
                    if row_style == Classic {
                        assert!(
                            fills.iter().any(|(area, corners, _)| {
                                *area == card
                                    && *corners
                                        == gpui::Corners::all(crate::ui_primitives::ROW_RADIUS)
                            }),
                            "{selector} hover"
                        );
                        return;
                    }
                    assert!(
                        window.painted_quads().iter().any(|q| {
                            q.bounds == bounds
                                && q.content_mask.bounds.contains(&bounds.origin)
                                && q.corner_radii.top_left.0 == radius
                        }),
                        "{selector} hover should match the {row_style:?} selection"
                    );
                });
            }
        }
        desk.click("sidebar-activity");
    }
}

#[gpui::test]
fn pin_the_glass_edge_follows_the_focused_activity_row(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_glass_edge_follows_the_focused_activity_row) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("web", 2)]);
    desk.cx.update(|_, cx| {
        desk.app
            .update(cx, |app, _| app.cached_config.glass_panes = Some(true))
    });
    let now = now_ms();
    let first = desk.report(0, 0, vec![record("", "working", now, "Reading")]);
    let second = desk.report(0, 1, vec![record("", "working", now, "Writing")]);
    desk.open_activity();
    for (tab, selected) in [(0, first), (1, second)] {
        desk.select(0, tab);
        for id in [first, second] {
            let card = desk.painted(format!("activity-row-{id}")).expect("row");
            let stop = (2. / card.size.height.as_f32() * 100_000.).round() / 100_000.;
            for (angle, start, end) in [(180., 0.045, 0.0279), (0., 0.06, 0.0372)] {
                let glow = gpui::linear_gradient(
                    angle,
                    gpui::linear_color_stop(gpui::white().opacity(start), 0.),
                    gpui::linear_color_stop(gpui::white().opacity(end), stop),
                );
                let painted = desk.cx.update(|window, cx| {
                    window.refresh();
                    take_continuous_fills();
                    window.draw(cx);
                    let bounds = card.scale(window.scale_factor());
                    take_continuous_fills()
                        .iter()
                        .any(|(area, _, color)| *area == card && *color == glow)
                        || window
                            .painted_quads()
                            .iter()
                            .any(|q| q.bounds == bounds && q.background == glow)
                });
                assert_eq!(painted, id == selected, "row {id}, angle {angle}");
            }
        }
    }
}

#[gpui::test]
fn pin_the_later_of_two_working_panes_comes_first_with_its_msg(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_later_of_two_working_panes_comes_first_with_its_msg) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 2)]);
    let now = now_ms();
    let earlier = desk.report(0, 0, vec![record("", "working", now - 9_000, "Reading")]);
    let mut report = record("", "working", now - 1_000, "Writing");
    report["app"] = json!("claude");
    let later = desk.report(0, 1, vec![report]);
    let rows = desk.rows();
    assert_eq!(
        rows.iter().map(|row| row.surface_id).collect::<Vec<_>>(),
        [later, earlier]
    );
    assert_eq!(rows[0].detail, "Writing");
    assert_eq!(rows[0].workspace, "alpha");
    assert_eq!(
        rows[0].agent.expect("declared agent").display_name(),
        "Claude Code"
    );
    desk.open_activity();
    let bounds = |desk: &mut Desk, part: &str| {
        desk.painted(format!("activity-{part}-{later}"))
            .unwrap_or_else(|| panic!("missing {part}"))
    };
    let card = bounds(&mut desk, "row");
    assert_eq!(card.size.height, gpui::px(69.));
    let title = bounds(&mut desk, "label");
    let logo = bounds(&mut desk, "logo");
    let project = bounds(&mut desk, "project");
    let message = bounds(&mut desk, "detail");
    let age = bounds(&mut desk, "age");
    assert!(logo.right() < title.left());
    assert_eq!(title.left(), project.left());
    assert_eq!(project.left(), message.left());
    assert_eq!(project.top(), age.top());
    assert!(project.bottom() <= message.top() && message.bottom() <= card.bottom());
    assert!(desk.painted("sidebar-loader-waltz".into()).is_some());
    assert!(desk.painted("activity-clear-button".into()).is_none());
}

#[gpui::test]
fn pin_opening_activity_reveals_the_current_surface_past_other_groups(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_opening_activity_reveals_the_current_surface_past_other_groups,
    ) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 16)]);
    let now = now_ms();
    for tab in 0..15 {
        desk.report(0, tab, vec![record("", "blocked", now, "Needs input")]);
    }
    let current = desk.report(0, 15, vec![record("", "working", now, "Writing")]);
    desk.select(0, 15);
    desk.open_activity();
    let viewport = desk
        .cx
        .update(|_, cx| desk.app.read(cx).sidebar_scroll.bounds());
    let card = desk
        .painted(format!("activity-row-{current}"))
        .expect("current activity");
    assert!(
        card.top() >= viewport.top() && card.bottom() <= viewport.bottom(),
        "{card:?} in {viewport:?}"
    );
}

#[gpui::test]
fn pin_a_seen_result_is_kept_until_the_activity_view_closes(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_seen_result_is_kept_until_the_activity_view_closes) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 3)]);
    desk.hide_idle_processes();
    let now = now_ms();
    let idle = desk.report(0, 2, vec![record("", "idle", now, "")]);
    desk.select(0, 0);
    let seen = desk.report(0, 0, vec![record("", "done", now - 5_000, "")]);
    desk.see_viewed();
    let rows = desk.rows();
    assert!(
        rows.iter().all(|row| row.surface_id != seen),
        "a seen done has no row: {rows:?}"
    );
    assert!(
        rows.iter().all(|row| row.surface_id != idle),
        "an idle pane has no row"
    );

    let kept = desk.report(0, 1, vec![record("", "done", now - 1_000, "")]);
    desk.open_activity();
    assert_eq!(
        desk.rows()
            .iter()
            .map(|row| row.surface_id)
            .collect::<Vec<_>>(),
        [kept]
    );
    desk.select(0, 1);
    desk.see_viewed();
    assert_eq!(
        desk.rows()
            .iter()
            .map(|row| row.surface_id)
            .collect::<Vec<_>>(),
        [kept],
        "a row listed while the view is open stays once seen"
    );
    assert!(desk.painted(format!("activity-row-{kept}")).is_some());

    desk.click("sidebar-activity");
    desk.open_activity();
    assert!(
        desk.rows().is_empty(),
        "closing the view drops the kept rows whose records are seen"
    );
    assert!(desk.painted("activity-empty".to_string()).is_some());
}

#[gpui::test]
fn pin_an_empty_activity_view_replaces_the_tree_until_the_next_click(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_an_empty_activity_view_replaces_the_tree_until_the_next_click)
    {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 1)]);
    let tab_id = desk
        .cx
        .update(|_, cx| desk.app.read(cx).workspaces[0].tabs()[0].id);
    assert!(desk.painted(format!("tab-row-{tab_id}")).is_some());
    desk.open_activity();
    assert!(desk.painted("activity-empty".to_string()).is_some());
    assert!(desk.painted(format!("tab-row-{tab_id}")).is_none());
    assert!(desk.painted("activity-clear-button".into()).is_none());

    desk.click("sidebar-activity");
    assert!(
        !desk
            .cx
            .update(|_, cx| desk.app.read(cx).activity_view_open())
    );
    assert!(desk.painted("activity-empty".to_string()).is_none());
    assert!(
        desk.painted(format!("tab-row-{tab_id}")).is_some(),
        "the workspace tree returns"
    );
}

#[gpui::test]
fn pin_a_retired_group_by_status_config_loads_and_shows_the_workspace_tree(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_retired_group_by_status_config_loads_and_shows_the_workspace_tree,
    ) {
        return;
    }
    let path = paneflow_config::loader::config_path().expect("a config path");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("the config directory");
    }
    std::fs::write(
        &path,
        r#"{"theme": "One Dark", "sidebar_group_by": "status", "tab_placement": "left"}"#,
    )
    .expect("the config is written");
    let mut desk = Desk::mount(cx, &[("alpha", 1)]);
    std::fs::remove_file(&path).expect("the config is removed");
    let (open, theme, tab_id) = desk.cx.update(|_, cx| {
        let app = desk.app.read(cx);
        (
            app.activity_view_open(),
            app.cached_config.theme.clone(),
            app.workspaces[0].tabs()[0].id,
        )
    });
    assert!(!open);
    assert_eq!(theme.as_deref(), Some("One Dark"), "the config loaded");
    assert!(desk.painted(format!("tab-row-{tab_id}")).is_some());
}

#[gpui::test]
fn pin_the_palette_lists_activity_with_state_words_and_marks_the_current_pane(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_palette_lists_activity_with_state_words_and_marks_the_current_pane,
    ) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 2)]);
    desk.select(0, 0);
    let now = now_ms();
    desk.report(0, 0, vec![record("", "working", now - 1_000, "Thinking")]);
    let blocked = desk.report(0, 1, vec![record("", "blocked", now - 2_000, "Apply?")]);
    let app = desk.app.clone();
    desk.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_command_palette(window, cx);
            app.command_palette_filter("activity", cx);
        });
    });
    desk.draw();
    desk.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.command_palette_choose("View activity", window, cx)
        });
    });
    desk.draw();
    let entries: Vec<String> = desk.cx.update(|_, cx| {
        app.read(cx)
            .command_palette_entries(cx)
            .into_iter()
            .map(|(label, _)| label)
            .collect()
    });
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries[0].starts_with("Blocked"), "{entries:?}");
    assert!(entries[1].starts_with("Working"), "{entries:?}");
    assert!(
        entries[1].ends_with("Current"),
        "the focused pane: {entries:?}"
    );
    assert!(!entries[0].contains("Current"), "{entries:?}");

    let chosen = entries[0].clone();
    desk.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.command_palette_choose(&chosen, window, cx)
        });
    });
    desk.draw();
    let focused = desk.cx.update(|_, cx| {
        app.read(cx)
            .focused_terminal(cx)
            .map(|terminal| terminal.read(cx).surface_id())
    });
    assert_eq!(focused, Some(blocked), "choosing a row focuses its pane");
}

#[gpui::test]
fn pin_the_palette_activity_page_says_nothing_needs_you_when_empty(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_palette_activity_page_says_nothing_needs_you_when_empty) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 1)]);
    let app = desk.app.clone();
    desk.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_command_palette(window, cx);
            app.command_palette_filter("activity", cx);
        });
    });
    desk.draw();
    desk.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.command_palette_choose("View activity", window, cx)
        });
    });
    desk.draw();
    let (entries, notice) = desk.cx.update(|_, cx| {
        let app = app.read(cx);
        (
            app.command_palette_entries(cx),
            app.palette_empty_notice(cx),
        )
    });
    assert!(entries.is_empty());
    assert_eq!(notice, NOTHING_NEEDS_YOU);
}

#[gpui::test]
fn pin_a_pane_with_only_idle_records_has_no_activity_row(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_pane_with_only_idle_records_has_no_activity_row) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 1)]);
    let surface = desk.surface(0, 0);
    desk.report(0, 0, vec![record("a", "idle", now_ms(), "")]);
    assert!(
        desk.rows().iter().any(|row| row.surface_id == surface),
        "idle processes are listed until their switch is off"
    );
    desk.hide_idle_processes();
    desk.open_activity();
    assert!(desk.rows().iter().all(|row| row.surface_id != surface));
    assert!(desk.painted("activity-empty".to_string()).is_some());
}

#[gpui::test]
fn pin_the_open_view_keeps_only_the_receipts_of_records_still_reported(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_open_view_keeps_only_the_receipts_of_records_still_reported,
    ) {
        return;
    }
    let mut desk = Desk::mount(cx, &[("alpha", 1)]);
    desk.open_activity();
    let now = now_ms();
    for step in 0..20 {
        desk.report(
            0,
            0,
            vec![record("", "working", now - 20_000 + step, "Step")],
        );
    }
    let kept = desk
        .cx
        .update(|_, cx| desk.app.read(cx).activity.borrow().kept.len());
    assert_eq!(kept, 1, "a replaced report leaves the kept set");
}
