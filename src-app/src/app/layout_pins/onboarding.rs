use gpui::TestBackgroundExecutorExt as _;
use std::time::{Duration, Instant};

use gpui::{Modifiers, TestAppContext, px, size};
use paneflow_config::schema::{BackgroundStyle, InterfaceStyle, PaneFlowConfig, TabPlacement};

use super::{Rig, draw_the_window_controls_in_the_app};

fn shown(rig: &mut Rig, control: &'static str) -> bool {
    rig.cx.debug_bounds(control).is_some()
}

fn click(rig: &mut Rig, control: &'static str) {
    let target = rig
        .cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is not on screen"))
        .center();
    rig.cx.simulate_click(target, Modifiers::none());
    rig.cx.run_until_parked_with_frame();
}

fn window(cx: &mut TestAppContext) -> Rig {
    let mut rig = Rig::mount_with_the_default_layout(cx);
    rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    rig.cx.simulate_resize(size(px(1400.), px(1000.)));
    rig.cx.run_until_parked_with_frame();
    rig
}

fn first_run(rig: &mut Rig) {
    rig.act(|app, _, cx| {
        app.recent_workspaces.clear();
        app.decide_onboarding(cx);
    });
}

fn assert_the_page_reaches_the_window_top(rig: &mut Rig, page: &'static str, case: &str) {
    for _ in 0..3 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked_with_frame();
    }
    let page = rig.cx.debug_bounds(page).expect(case);
    assert_eq!(page.top(), px(0.), "{case}");
    if cfg!(target_os = "windows") {
        let close = rig.cx.debug_bounds("wc-close-r").expect(case);
        assert_eq!(close.top(), px(0.), "{case}");
    }
    rig.cx.update(|window, cx| {
        window.refresh();
        window.draw(cx);
        let scale = window.scale_factor();
        let row = crate::app::constants::title_bar_height(window.rem_size()).scale(scale);
        let line = px(1.).scale(scale);
        assert!(
            !window.painted_quads().iter().any(|quad| {
                quad.bounds.origin.y == row
                    && quad.bounds.size.height == line
                    && quad.bounds.size.width > px(200.).scale(scale)
            }),
            "no line closes the title row: {case}"
        );
    });
}

#[gpui::test]
fn pin_no_classic_page_leaves_a_bar_under_the_window_controls(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_no_classic_page_leaves_a_bar_under_the_window_controls) {
        return;
    }
    let mut rig = window(cx);
    draw_the_window_controls_in_the_app();
    rig.act(|app, _, cx| {
        app.cached_config.interface_style = Some(InterfaceStyle::Classic);
        app.cached_config.tab_placement = Some(TabPlacement::Left);
        crate::ui_primitives::interface_style::set_interface_style(InterfaceStyle::Classic, cx);
        cx.notify();
    });
    rig.act(|app, _, _| assert!(app.flush_shell()));
    let row = rig
        .cx
        .update(|window, _| crate::app::constants::title_bar_height(window.rem_size()));
    assert_the_page_reaches_the_window_top(&mut rig, "page-card", "the empty state");
    let welcome = rig.cx.debug_bounds("welcome").expect("the empty state");
    assert_eq!(welcome.top(), row, "its content clears the controls");

    rig.act(|app, window, cx| app.open_settings_window(window, cx));
    assert_the_page_reaches_the_window_top(&mut rig, "main-panel", "Settings");
    rig.act(|app, _, cx| app.close_settings(cx));

    first_run(&mut rig);
    assert_the_page_reaches_the_window_top(&mut rig, "page-card", "the onboarding");
    let page = rig.cx.debug_bounds("onboarding").expect("the walkthrough");
    assert_eq!(page.top(), row, "its content clears the controls");
    rig.act(|app, _, cx| app.migrate_for_test(cx));
    assert_the_page_reaches_the_window_top(&mut rig, "page-card", "beside a migration");
    click(&mut rig, "onboarding-cancel-migration");

    rig.act(|app, _, cx| {
        let id = crate::workspace::next_workspace_id_in(None);
        let empty =
            crate::Workspace::empty_with_cwd_and_id(id, "Empty workspace", Default::default());
        let at = app.add_workspace_in(empty, None, cx);
        app.select_workspace_through_model(at, cx);
    });
    assert_the_page_reaches_the_window_top(&mut rig, "main-panel", "an empty workspace");
}

#[gpui::test]
fn pin_a_window_without_a_workspace_offers_one_new_session(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_window_without_a_workspace_offers_one_new_session) {
        return;
    }
    let mut rig = window(cx);
    assert!(shown(&mut rig, "welcome"));
    assert!(!shown(&mut rig, "onboarding"));
    click(&mut rig, "welcome-new-session");
    rig.act(|app, _, _| assert_eq!(app.workspaces.len(), 1));
    assert!(!shown(&mut rig, "welcome"));
}

#[gpui::test]
fn pin_a_first_run_walks_from_welcome_to_a_first_session(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_first_run_walks_from_welcome_to_a_first_session) {
        return;
    }
    let mut rig = window(cx);
    rig.act(|app, window, cx| {
        app.sync_active_theme_from_window(window, cx);
        assert!(app.theme_mode == crate::ThemeMode::Light);
        assert_eq!(
            app.cached_config.theme.as_deref(),
            Some(crate::theme::DEFAULT_LIGHT_THEME)
        );
        assert!(crate::theme::active_palette().is_light());
    });
    first_run(&mut rig);
    assert!(shown(&mut rig, "onboarding-skip"));
    assert!(!shown(&mut rig, "welcome"));
    rig.act(|app, _, _| {
        let config = &app.cached_config;
        assert_eq!(config.resolved_interface_style(), InterfaceStyle::Rounded);
        assert_eq!(config.resolved_tab_placement(), TabPlacement::Above);
    });
    let tab = rig
        .cx
        .debug_bounds("strip-onboarding-tab")
        .expect("the onboarding has its tab");
    let header = rig
        .cx
        .debug_bounds("onboarding-header")
        .expect("the onboarding has its pane header");
    assert!(tab.bottom() <= header.top());
    click(&mut rig, "onboarding-continue");
    for control in [
        "onboarding-preview",
        "onboarding-scheme-System",
        "onboarding-style-Classic",
        "onboarding-background-Blended",
        "onboarding-glass",
    ] {
        assert!(shown(&mut rig, control), "{control}");
    }
    rig.cx.simulate_keystrokes("left");
    rig.cx.run_until_parked_with_frame();
    assert!(shown(&mut rig, "onboarding-skip"));
    for _ in 0..5 {
        if !shown(&mut rig, "onboarding-start") {
            rig.cx.simulate_keystrokes("s space");
            rig.cx.run_until_parked_with_frame();
        }
    }
    rig.cx.simulate_keystrokes("right");
    rig.cx.run_until_parked_with_frame();
    click(&mut rig, "onboarding-start");
    rig.act(|app, _, _| assert_eq!(app.workspaces.len(), 1));
    assert!(!shown(&mut rig, "onboarding"));
}

#[gpui::test]
fn pin_closing_the_onboarding_tab_or_pane_puts_the_onboarding_away(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_closing_the_onboarding_tab_or_pane_puts_the_onboarding_away) {
        return;
    }
    let mut rig = window(cx);
    for close in ["strip-onboarding-tab", "onboarding-close"] {
        rig.act(|app, window, cx| app.open_onboarding(window, cx));
        assert!(shown(&mut rig, "onboarding"), "{close}");
        if close == "strip-onboarding-tab" {
            let tab = rig.cx.debug_bounds(close).expect("the tab");
            let at = gpui::point(tab.right() - px(16.), tab.center().y);
            rig.cx.simulate_mouse_move(at, None, Modifiers::none());
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
            rig.cx.simulate_click(at, Modifiers::none());
            rig.cx.run_until_parked_with_frame();
        } else {
            click(&mut rig, close);
        }
        assert!(!shown(&mut rig, "onboarding"), "{close}");
        assert!(!shown(&mut rig, "strip-onboarding-tab"), "{close}");
        assert!(shown(&mut rig, "welcome"), "{close}");
    }
}

fn click_until(rig: &mut Rig, control: &'static str, done: impl Fn(&PaneFlowConfig) -> bool) {
    click(rig, control);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !rig.act(|app, _, _| done(&app.cached_config)) {
        assert!(Instant::now() < deadline, "{control} changes its setting");
        std::thread::sleep(Duration::from_millis(5));
        rig.cx.run_until_parked_with_frame();
    }
}

#[gpui::test]
fn pin_the_styling_step_keeps_the_background_and_the_glass_apart(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_styling_step_keeps_the_background_and_the_glass_apart) {
        return;
    }
    cx.executor().allow_parking();
    let mut rig = window(cx);
    first_run(&mut rig);
    click(&mut rig, "onboarding-continue");
    let looks = |config: &PaneFlowConfig| {
        (
            config.resolved_background_style(),
            config.glass_panes_enabled(),
            config.resolved_interface_style(),
        )
    };
    let (themed, blended) = (BackgroundStyle::Themed, BackgroundStyle::Blended);
    let (classic, rounded) = (InterfaceStyle::Classic, InterfaceStyle::Rounded);
    rig.act(|app, _, _| assert_eq!(looks(&app.cached_config), (themed, false, rounded)));
    for (control, expected) in [
        ("onboarding-background-Blended", (blended, false, rounded)),
        ("onboarding-glass", (blended, true, rounded)),
        ("onboarding-background-Themed", (themed, true, rounded)),
        ("onboarding-style-Classic", (themed, true, classic)),
        ("onboarding-glass", (themed, false, classic)),
    ] {
        click_until(&mut rig, control, |config| looks(config) == expected);
    }
    for (control, mode) in [
        ("onboarding-scheme-Light", crate::ThemeMode::Light),
        ("onboarding-scheme-System", crate::ThemeMode::System),
        ("onboarding-scheme-Dark", crate::ThemeMode::Dark),
    ] {
        click(&mut rig, control);
        rig.act(|app, _, _| assert!(app.theme_mode == mode, "{control}"));
    }
}

#[gpui::test]
fn pin_the_styling_controls_fit_a_narrow_and_short_window(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_styling_controls_fit_a_narrow_and_short_window) {
        return;
    }
    let mut rig = window(cx);
    first_run(&mut rig);
    click(&mut rig, "onboarding-continue");
    let preview = |rig: &mut Rig| rig.cx.debug_bounds("onboarding-preview").expect("shown");
    assert_eq!(preview(&mut rig).size, size(px(520.), px(236.)));
    rig.cx.simulate_resize(size(px(640.), px(600.)));
    for _ in 0..3 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked_with_frame();
    }
    let small = preview(&mut rig);
    assert!(small.size.height < px(236.), "{small:?}");
    for control in [
        "onboarding-scheme-System",
        "onboarding-scheme-Dark",
        "onboarding-background-Blended",
        "onboarding-glass",
    ] {
        let bounds = rig.cx.debug_bounds(control).expect(control);
        assert!(
            bounds.left() >= small.left() && bounds.right() <= small.right() + px(0.5),
            "{control} {bounds:?} leaves the card content {small:?}"
        );
    }
}

#[gpui::test]
fn pin_an_install_with_a_workspace_never_opens_the_onboarding_by_itself(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_an_install_with_a_workspace_never_opens_the_onboarding_by_itself,
    ) {
        return;
    }
    let mut rig = window(cx);
    let alpha = rig.workspace("alpha");
    first_run(&mut rig);
    assert!(!shown(&mut rig, "onboarding"));
    rig.act(|app, window, cx| app.open_onboarding(window, cx));
    assert!(shown(&mut rig, "onboarding-skip"));
    rig.act(|app, window, cx| app.select_workspace(alpha, window, cx));
    assert!(!shown(&mut rig, "onboarding"));
}

#[gpui::test]
fn pin_the_migration_runs_beside_the_onboarding_until_it_is_canceled(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_migration_runs_beside_the_onboarding_until_it_is_canceled)
    {
        return;
    }
    let mut rig = window(cx);
    first_run(&mut rig);
    rig.act(|app, _, cx| app.migrate_for_test(cx));
    rig.cx.run_until_parked_with_frame();
    let page = rig.cx.debug_bounds("onboarding").expect("the walkthrough");
    let grid = rig
        .act(|app, _, _| app.pane_grid_bounds.get())
        .expect("the agent's pane");
    assert!(grid.left() >= page.right(), "{page:?} covers {grid:?}");
    assert!(grid.size.width < page.size.width);
    click(&mut rig, "onboarding-cancel-migration");
    rig.act(|app, _, _| assert!(app.workspaces.is_empty()));
    assert!(shown(&mut rig, "onboarding-copy-prompt"));
}

#[gpui::test]
fn pin_the_integrations_step_offers_then_confirms_the_skill(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_integrations_step_offers_then_confirms_the_skill) {
        return;
    }
    cx.executor().allow_parking();
    let mut rig = window(cx);
    first_run(&mut rig);
    let deadline = Instant::now() + Duration::from_secs(30);
    while rig.act(|app, _, _| app.integration_status.is_none()) {
        assert!(Instant::now() < deadline, "the statuses are read");
        std::thread::sleep(Duration::from_millis(5));
        rig.cx.run_until_parked_with_frame();
    }
    click(&mut rig, "onboarding-continue");
    click(&mut rig, "onboarding-continue");
    let show = |rig: &mut Rig, agents: &[(&'static str, bool)], error| {
        rig.act(|app, _, cx| app.show_the_skill_for_test(agents, error, cx));
        for _ in 0..2 {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
        }
    };
    let split = |rig: &mut Rig| rig.act(|app, _, cx| app.skill_demo_is_split_for_test(cx));
    let every = [
        ("claude-code", false),
        ("codex", false),
        ("goose", false),
        ("grok", false),
        ("fx", false),
        ("vibe", false),
    ];
    show(&mut rig, &every, None);
    assert!(shown(&mut rig, "onboarding-install"));
    assert!(!split(&mut rig), "the demo waits for the install");
    let demo = rig.cx.debug_bounds("onboarding-demo").expect("the demo");
    assert_eq!(demo.size, size(px(540.), px(300.)));

    show(&mut rig, &every, Some("Could not write the skill"));
    assert!(shown(&mut rig, "onboarding-install"));

    show(&mut rig, &every.map(|(id, _)| (id, true)), None);
    assert!(shown(&mut rig, "onboarding-installed"));
    assert!(!shown(&mut rig, "onboarding-install"));
    assert!(split(&mut rig), "the demo shows the panes the agent opened");

    show(&mut rig, &[], None);
    assert!(!shown(&mut rig, "onboarding-install"));
    assert!(!shown(&mut rig, "onboarding-installed"));

    show(&mut rig, &every, None);
    for (width, height) in [(1400., 620.), (480., 620.)] {
        rig.cx.simulate_resize(size(px(width), px(height)));
        for _ in 0..3 {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
        }
        let demo = rig.cx.debug_bounds("onboarding-demo").expect("the demo");
        assert!(demo.size.height < px(300.), "{demo:?}");
        for control in ["onboarding-install", "onboarding-skill-detail"] {
            let bounds = rig.cx.debug_bounds(control).expect(control);
            assert!(
                bounds.left() >= demo.left() && bounds.right() <= demo.right() + px(0.5),
                "{control} {bounds:?} leaves the card {demo:?}"
            );
        }
        if width > 560. {
            let next = rig.cx.debug_bounds("onboarding-continue").expect("shown");
            assert!(next.bottom() <= px(height), "{next:?} at {height}");
        }
    }
}

#[gpui::test]
fn pin_the_migrate_step_follows_the_chosen_agent_and_can_be_skipped(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_migrate_step_follows_the_chosen_agent_and_can_be_skipped)
    {
        return;
    }
    let mut rig = window(cx);
    first_run(&mut rig);
    let offer = |rig: &mut Rig, agents: &[&str], sources: &[&'static str]| {
        rig.act(|app, _, cx| app.offer_migration_for_test(agents, sources, cx));
        for _ in 0..3 {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
        }
    };
    let route = |rig: &mut Rig| rig.act(|app, _, cx| app.migration_route_for_test(cx));
    let every = ["claude", "codex", "opencode", "pi"];
    offer(&mut rig, &every, &["Windows Terminal"]);
    let scene = rig.cx.debug_bounds("onboarding-route").expect("the scene");
    assert_eq!(scene.size, size(px(540.), px(250.)));
    assert_eq!(route(&mut rig), (Some("claude"), false));
    click(&mut rig, "onboarding-agent-opencode");
    assert_eq!(route(&mut rig), (Some("opencode"), false));
    for (key, agent) in [("tab", "pi"), ("tab", "claude"), ("shift-tab", "pi")] {
        rig.cx.simulate_keystrokes(key);
        rig.cx.run_until_parked_with_frame();
        assert_eq!(route(&mut rig), (Some(agent), false), "{key}");
    }

    for (width, height) in [(1400., 620.), (480., 620.), (340., 620.)] {
        rig.cx.simulate_resize(size(px(width), px(height)));
        offer(&mut rig, &every, &["Windows Terminal", "WezTerm", "tmux"]);
        let scene = rig.cx.debug_bounds("onboarding-route").expect("the scene");
        assert!(scene.size.height < px(250.), "{scene:?}");
        for control in [
            "onboarding-agent-claude",
            "onboarding-agent-pi",
            "onboarding-copy-prompt",
            "onboarding-migration-detail",
            "onboarding-continue",
            "onboarding-skip-migration",
        ] {
            let bounds = rig.cx.debug_bounds(control).expect(control);
            assert!(
                bounds.left() >= scene.left() && bounds.right() <= scene.right() + px(0.5),
                "{control} {bounds:?} leaves the card {scene:?}"
            );
        }
        if width > 560. {
            let next = rig.cx.debug_bounds("onboarding-continue").expect("shown");
            assert!(next.bottom() <= px(height), "{next:?} at {height}");
        }
    }

    rig.cx.simulate_resize(size(px(1400.), px(1000.)));
    offer(&mut rig, &["codex"], &["Windows Terminal"]);
    assert!(!shown(&mut rig, "onboarding-agent-codex"));
    assert_eq!(route(&mut rig), (Some("codex"), false));
    click(&mut rig, "onboarding-skip-migration");
    assert!(shown(&mut rig, "onboarding-devices"));

    offer(&mut rig, &[], &["Windows Terminal"]);
    assert!(shown(&mut rig, "onboarding-copy-prompt"));
    assert!(!shown(&mut rig, "onboarding-skip-migration"));
    assert_eq!(route(&mut rig), (None, false));
    click(&mut rig, "onboarding-continue");
    assert!(shown(&mut rig, "onboarding-devices"));

    rig.act(|app, _, cx| app.migrate_for_test(cx));
    rig.cx.run_until_parked_with_frame();
    assert_eq!(route(&mut rig), (Some("claude"), true));
    assert!(!shown(&mut rig, "onboarding-skip-migration"));
}

#[gpui::test]
fn pin_the_devices_step_plays_one_session_on_both_computers(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_devices_step_plays_one_session_on_both_computers) {
        return;
    }
    let mut rig = window(cx);
    first_run(&mut rig);
    let settle = |rig: &mut Rig, still: bool| {
        rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(still, cx));
        for _ in 0..3 {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
        }
    };
    let playing = |rig: &mut Rig| rig.act(|app, _, cx| app.computers_play_for_test(cx));
    rig.act(|app, _, cx| app.offer_migration_for_test(&[], &["Windows Terminal"], cx));
    settle(&mut rig, true);
    assert_eq!(playing(&mut rig), Some(false));
    click(&mut rig, "onboarding-continue");
    let scene = rig
        .cx
        .debug_bounds("onboarding-computers")
        .expect("the scene");
    assert_eq!(scene.size, size(px(540.), px(300.)));
    assert_eq!(playing(&mut rig), Some(false));
    assert!(!shown(&mut rig, "onboarding-replay"));

    for (width, height) in [(1400., 620.), (480., 620.), (340., 620.), (1400., 1000.)] {
        rig.cx.simulate_resize(size(px(width), px(height)));
        settle(&mut rig, false);
        let scene = rig
            .cx
            .debug_bounds("onboarding-computers")
            .expect("the scene");
        assert_eq!(scene.size.height < px(300.), height < 1000., "{scene:?}");
        for control in ["onboarding-replay", "onboarding-devices"] {
            let bounds = rig.cx.debug_bounds(control).expect(control);
            assert!(
                bounds.left() >= scene.left() && bounds.right() <= scene.right() + px(0.5),
                "{control} {bounds:?} leaves the card {scene:?}"
            );
        }
    }

    click(&mut rig, "onboarding-replay");
    assert_eq!(playing(&mut rig), Some(true));

    rig.act(|app, _, cx| app.end_computers_playback_for_test(cx));
    settle(&mut rig, true);
    click(&mut rig, "onboarding-previous");
    assert_eq!(playing(&mut rig), Some(false));
    settle(&mut rig, false);
    click(&mut rig, "onboarding-continue");
    assert_eq!(playing(&mut rig), Some(true));
}

#[gpui::test]
fn pin_the_finish_step_lands_the_scene_above_the_real_shortcuts(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_finish_step_lands_the_scene_above_the_real_shortcuts) {
        return;
    }
    let mut rig = window(cx);
    first_run(&mut rig);
    let home = tempfile::tempdir().expect("a home");
    let keymap = paneflow_serve::config_runtime::ConfigRuntime::new(
        home.path(),
        Duration::ZERO,
        Duration::ZERO,
        0,
    )
    .window_shortcuts();
    rig.act(|app, _, _| {
        app.effective_shortcuts = crate::keybindings::effective_shortcuts(&keymap);
    });
    let settle = |rig: &mut Rig, still: bool| {
        rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(still, cx));
        for _ in 0..3 {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked_with_frame();
        }
    };
    let playing = |rig: &mut Rig| rig.act(|app, _, cx| app.finale_plays_for_test(cx));
    rig.act(|app, _, cx| app.offer_migration_for_test(&[], &["Windows Terminal"], cx));
    settle(&mut rig, true);
    click(&mut rig, "onboarding-continue");
    assert_eq!(playing(&mut rig), Some(false));
    click(&mut rig, "onboarding-continue");
    assert_eq!(playing(&mut rig), Some(false));
    let scene = rig.cx.debug_bounds("onboarding-finale").expect("the scene");
    assert_eq!(scene.size, size(px(540.), px(244.)));

    for (width, height) in [(1400., 560.), (480., 560.), (340., 560.)] {
        rig.cx.simulate_resize(size(px(width), px(height)));
        settle(&mut rig, true);
        let scene = rig.cx.debug_bounds("onboarding-finale").expect("the scene");
        assert!(scene.size.height < px(244.), "{scene:?}");
        for key in [
            "onboarding-key-open_command_palette",
            "onboarding-key-next_workspace",
            "onboarding-key-split_vertically",
        ] {
            let caps = rig.cx.debug_bounds(key).expect(key);
            assert!(
                caps.top() >= scene.bottom()
                    && caps.left() >= scene.left()
                    && caps.right() <= scene.right() + px(0.5),
                "{key} {caps:?} leaves the card {scene:?}"
            );
        }
    }

    rig.cx.simulate_keystrokes("left");
    settle(&mut rig, false);
    assert_eq!(playing(&mut rig), Some(false));
    rig.cx.simulate_keystrokes("right");
    rig.cx.run_until_parked_with_frame();
    assert_eq!(playing(&mut rig), Some(true));
}
