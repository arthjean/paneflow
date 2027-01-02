use gpui::TestBackgroundExecutorExt as _;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, point, px};

use super::{draw_the_window_controls_in_the_app, forget_the_previous_pin};
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};
use crate::{FocusWorkspacesSidebar, PaneFlowApp, TabKey};

const MIN_RENAME_FIELD_WIDTH: f32 = 120.;
const ROOMY_SIDEBAR_WIDTH: f32 = 360.;

fn draw_until_the_title_row_settles(cx: &gpui::VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked_with_frame();
    }
}

fn open_a_sidebar_wide_enough_for_every_title_action() {
    crate::window_state::record_sidebar(Some(ROOMY_SIDEBAR_WIDTH), false);
}

#[gpui::test]
fn pin_star_banner_keeps_its_squircle_in_both_styles(cx: &mut TestAppContext) {
    use crate::ui_primitives::interface_style::set_interface_style;
    use crate::ui_primitives::squircle::take_continuous_fills;
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

    if super::ran_in_its_own_home(pin_star_banner_keeps_its_squircle_in_both_styles) {
        return;
    }
    let mut rig = super::Rig::mount_rendered(cx);
    for style in [Classic, Rounded] {
        rig.cx.update(|window, cx| {
            rig.app.update(cx, |app, cx| {
                app.cached_config.interface_style = Some(style);
                set_interface_style(style, cx);
                cx.notify();
            });
            window.refresh();
            take_continuous_fills();
            window.draw(cx);
        });
        let banner = rig.cx.debug_bounds("sidebar-star-field").unwrap();
        let corners = gpui::Corners::all(crate::ui_primitives::ROW_RADIUS);
        assert!(
            take_continuous_fills()
                .iter()
                .any(|(area, radii, _)| *area == banner && *radii == corners),
            "{style:?}"
        );
    }
}

#[gpui::test]
fn pin_the_tab_rename_field_spans_its_row_and_takes_the_typed_title(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_tab_rename_field_spans_its_row_and_takes_the_typed_title)
    {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            app.begin_tab_rename(idx, 0, cx);
        });
    });
    cx.run_until_parked_with_frame();
    let empty = cx
        .debug_bounds("tab-rename-field")
        .expect("the rename field is painted");
    assert!(
        empty.size.width > px(MIN_RENAME_FIELD_WIDTH),
        "an empty rename field is {:?} wide",
        empty.size.width
    );
    cx.simulate_keystrokes("m y space t a b");
    cx.run_until_parked_with_frame();
    let typed = cx
        .debug_bounds("tab-rename-field")
        .expect("the rename field is painted");
    assert!(
        typed.size.width > px(MIN_RENAME_FIELD_WIDTH),
        "a filled rename field is {:?} wide",
        typed.size.width
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked_with_frame();
    let title = cx.update(|_, cx| {
        app.read(cx).workspaces[0].tabs()[0]
            .name()
            .map(str::to_string)
    });
    assert_eq!(title.as_deref(), Some("my tab"));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    assert_eq!(
        cx.window_title().as_deref(),
        Some("my tab - Paneflow"),
        "the window takes the name of its active tab"
    );
}

#[gpui::test]
fn pin_the_sidebar_actions_share_the_title_row_with_the_menu_and_end_at_the_sidebar_edge(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_sidebar_actions_share_the_title_row_with_the_menu_and_end_at_the_sidebar_edge,
    ) {
        return;
    }
    forget_the_previous_pin();
    open_a_sidebar_wide_enough_for_every_title_action();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.cached_config
                .spaces
                .push(paneflow_config::schema::SpaceConfig {
                    id: paneflow_config::schema::SpaceId::new(),
                    name: "Work".to_string(),
                    color: None,
                    avatar: None,
                    env: Default::default(),
                });
            cx.notify();
        });
    });
    cx.run_until_parked_with_frame();
    let bounds = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
    };
    let menu = bounds(cx, "title-bar-main-menu-trigger");
    let app_icon = bounds(cx, "title-bar-app-icon");
    assert!(
        app_icon.right() <= menu.left(),
        "the app icon leads the menu: {app_icon:?} {menu:?}"
    );
    assert_eq!(
        (app_icon.size, app_icon.center().y),
        (
            gpui::size(
                crate::app::constants::TITLE_BAR_CONTROL_SIZE,
                crate::app::constants::TITLE_BAR_CONTROL_SIZE
            ),
            menu.center().y
        ),
        "the app icon is a square on the menu's line"
    );
    assert_eq!(
        menu.size,
        gpui::size(px(26.), px(24.)),
        "the menu has the header button's size"
    );
    let bars = bounds(cx, "title-bar-main-menu-glyph");
    assert_eq!(
        (bars.size, bars.center()),
        (gpui::size(px(12.), px(10.)), menu.center()),
        "three 2 px bars sit in the middle of the menu button"
    );
    let glyph = bounds(cx, "title-bar-app-icon-glyph");
    assert_eq!(
        (glyph.size, glyph.center()),
        (
            gpui::size(
                crate::app::constants::TITLE_BAR_APP_ICON_SIZE,
                crate::app::constants::TITLE_BAR_APP_ICON_SIZE
            ),
            app_icon.center()
        ),
        "the app icon glyph is centered in its control square"
    );
    let (placed, _) = crate::device_svg::stretched_device_raster(
        crate::window_chrome::title_bar::APP_ICON,
        glyph,
        gpui::size(1., 1.),
        2.,
    )
    .expect("the app icon rasterizes");
    assert_eq!(placed, glyph, "the app icon fills its glyph square");
    let activity = bounds(cx, "sidebar-activity");
    let palette = bounds(cx, "sidebar-command-palette");
    let space = bounds(cx, "sidebar-space-trigger");
    let customize = bounds(cx, "sidebar-customize");
    let new_workspace = bounds(cx, "sidebar-new-workspace");
    let new_tab = bounds(cx, "sidebar-new-tab");
    for (name, control) in [
        ("activity", activity),
        ("command palette", palette),
        ("space", space),
        ("customize", customize),
        ("open folder", new_workspace),
        ("new tab", new_tab),
    ] {
        assert_eq!(
            control.center().y,
            menu.center().y,
            "the {name} button sits on the menu's row"
        );
        assert_eq!(
            control.size,
            gpui::size(px(26.), px(24.)),
            "the {name} button has the header button's size"
        );
        assert_eq!(
            (
                f32::from(control.left()).fract(),
                f32::from(control.top()).fract()
            ),
            (0., 0.),
            "the {name} button sits on whole pixels, so its glyph does not blur"
        );
    }
    assert_eq!(
        [
            activity.right(),
            palette.right(),
            space.right(),
            customize.right(),
            new_workspace.right()
        ],
        [
            palette.left(),
            space.left(),
            customize.left(),
            new_workspace.left(),
            new_tab.left()
        ],
        "the header buttons touch, as their hover fills do"
    );
    assert!(menu.right() < activity.left(), "the menu leads the row");
    assert!(
        activity.right() <= palette.left() && palette.right() <= space.left(),
        "activity, command palette, then space: {activity:?} {palette:?} {space:?}"
    );
    assert!(
        space.right() <= customize.left() && customize.right() <= new_workspace.left(),
        "space, customize, then open folder: {space:?} {customize:?} {new_workspace:?}"
    );
    assert_eq!(
        space.size.width, customize.size.width,
        "the space switcher keeps only its avatar"
    );
    let sidebar_width = cx.update(|_, cx| app.read(cx).sidebar_width());
    assert_eq!(
        new_tab.right(),
        px(sidebar_width - crate::app::constants::SIDEBAR_TITLE_ACTIONS_INSET),
        "new tab ends at the sidebar's edge"
    );
    for activity_open in [true, false] {
        let activity = bounds(cx, "sidebar-activity").center();
        cx.simulate_click(activity, gpui::Modifiers::none());
        cx.run_until_parked_with_frame();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).activity_view_open()),
            activity_open,
            "the activity button switches the view"
        );
    }
    let new_session = bounds(cx, "sidebar-new-session");
    cx.simulate_click(new_session.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    let session = cx.update(|_, cx| {
        let app = app.read(cx);
        let idx = app.shown_workspace_idx().expect("the session is shown");
        assert!(app.workspaces[idx].active_tab().has_panes());
        assert_eq!(app.workspaces[idx].tabs().len(), 1);
        app.workspaces[idx].id
    });
    cx.simulate_click(new_tab.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        let app = app.read(cx);
        let ws = app.active_workspace().expect("the session is still shown");
        assert_eq!(ws.id, session);
        assert_eq!(ws.tabs().len(), 2);
        assert_eq!(ws.active_tab().id, ws.tabs()[1].id);
    });
}

#[gpui::test]
fn pin_rounded_panes_rise_into_the_title_row_beside_the_window_controls_card(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_rounded_panes_rise_into_the_title_row_beside_the_window_controls_card,
    ) {
        return;
    }
    forget_the_previous_pin();
    open_a_sidebar_wide_enough_for_every_title_action();
    let controls = draw_the_window_controls_in_the_app();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    draw_until_the_title_row_settles(cx);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            let rounded = paneflow_config::schema::InterfaceStyle::Rounded;
            app.cached_config.interface_style = Some(rounded);
            crate::ui_primitives::interface_style::set_interface_style(rounded, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
        });
    });
    draw_until_the_title_row_settles(cx);
    let header = cx
        .debug_bounds("pane-tab-bar")
        .expect("the pane header is painted");
    let card = cx.debug_bounds("window-controls-card");
    assert_eq!(
        card.is_some(),
        controls,
        "the window controls card is painted where the app draws the controls"
    );
    let top = px(crate::app::constants::ROUNDED_PANE_TOP);
    assert_eq!(
        header.top(),
        top,
        "the pane header rises to the window's top"
    );
    let viewport = cx.update(|window, _| window.viewport_size());
    if let Some(card) = card {
        assert_eq!(
            (card.top(), card.right()),
            (px(0.), viewport.width),
            "the card sits in the window's top right corner"
        );
        assert_eq!(
            card.center().y,
            header.center().y,
            "the card's controls share the pane header's line"
        );
        if !cfg!(target_os = "windows") {
            for selector in ["wc-minimize-r", "wc-maximize-r", "wc-close-r"] {
                let control = cx
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} is painted"));
                assert_eq!(
                    control.center().y,
                    header.center().y,
                    "{selector} centers on the pane header's line, not at the card's top"
                );
            }
        }
        assert!(
            card.left() > header.left() && header.right() < card.right(),
            "the card covers the top pane's header end: {card:?} {header:?}"
        );
    }
    assert_eq!(
        header.size.height,
        px(crate::app::constants::ROUNDED_PANE_HEADER_HEIGHT),
        "a Rounded pane header is compact"
    );
    let sidebar_band_center = (top + px(crate::app::constants::ROUNDED_PANE_HEADER_HEIGHT)) / 2.;
    for selector in [
        "title-bar-main-menu-trigger",
        "sidebar-new-workspace",
        "sidebar-new-tab",
    ] {
        let control = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"));
        assert_eq!(
            control.center().y,
            sidebar_band_center,
            "{selector} centers in the band above the sidebar, as in Classic"
        );
    }
    let tab = cx.debug_bounds("pane-tab-0").expect("the tab is painted");
    let close_slot = cx
        .debug_bounds(crate::pane_group::PANE_TAB_CLOSE_SLOT)
        .expect("the tab's close slot is painted");
    assert!(
        tab.size.width < px(208.),
        "a short title keeps a short tab: {tab:?}"
    );
    assert_eq!(
        close_slot.size.width,
        px(0.),
        "a Rounded tab keeps no room for its close button until the pointer rests on it"
    );
    let badge = cx
        .debug_bounds("pane-tab-badge-0")
        .expect("the tab badge is painted");
    assert_eq!(
        (badge.size.width, badge.size.height),
        (
            px(crate::pane_group::ROUND_TAB_BADGE_SIZE),
            px(crate::pane_group::ROUND_TAB_BADGE_SIZE)
        ),
        "a Rounded tab wears the round badge"
    );
    assert_eq!(
        (badge.left(), badge.center().y),
        (tab.left() + px(3.), tab.center().y),
        "the round badge nests concentrically in the tab's leading end"
    );
    let toggle = cx
        .debug_bounds("toggle-diff-dock")
        .expect("the dock toggle is painted");
    assert_eq!(
        toggle.center().y,
        header.center().y,
        "the dock toggle sits on the header's line"
    );
    if let Some(card) = card {
        assert!(
            toggle.right() < card.left(),
            "the dock toggle sits outside the card: {toggle:?} {card:?}"
        );
    }
    assert_eq!(
        tab.left() - header.left(),
        tab.top() - header.top(),
        "the first pane tab sits as far from the card's edge as from the header's top"
    );
    let centers: Vec<_> = [
        "pane-btn-split-v",
        "pane-btn-split-h",
        "pane-btn-float",
        "pane-btn-maximize",
        "pane-btn-close",
        "toggle-diff-dock",
    ]
    .iter()
    .map(|selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
            .center()
            .x
    })
    .collect();
    let steps: Vec<_> = centers.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(
        steps, [steps[0]; 5],
        "the pane actions keep their rhythm up to the dock toggle: {centers:?}"
    );
    if let Some(card) = card.filter(|_| cfg!(target_os = "windows")) {
        let close = cx
            .debug_bounds("wc-close-r")
            .expect("the close button is painted");
        let border = crate::app::constants::WINDOW_CONTROLS_CARD_BORDER;
        assert_eq!(
            (close.top(), close.right(), close.bottom()),
            (card.top(), card.right(), card.bottom() - border),
            "the close button fills the card up to its border"
        );
    }
    let band = crate::window_chrome::title_band::active().expect("the title band is active");
    if let Some(card) = card {
        assert!(
            px(band.trailing_inset) >= card.size.width,
            "the header keeps {} px clear for a {:?} wide card",
            band.trailing_inset,
            card.size.width
        );
    }
    cx.update(|_, cx| app.update(cx, |app, cx| app.toggle_diff_dock(cx)));
    draw_until_the_title_row_settles(cx);
    let dock = cx
        .debug_bounds("diff-dock-panel")
        .expect("the dock is painted");
    let header = cx
        .debug_bounds("pane-tab-bar")
        .expect("the pane header is painted");
    let card = cx.debug_bounds("window-controls-card");
    assert_eq!(card.is_some(), controls, "the card stays beside the dock");
    assert_eq!(dock.top(), top, "the dock rises with the panes");
    assert_eq!(header.top(), top, "the panes stay risen beside the dock");
    if let Some(card) = card {
        assert!(
            card.left() >= dock.left() && header.right() < card.left(),
            "the card sits over the dock, clear of the pane: {card:?} {dock:?} {header:?}"
        );
    }
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.toggle_diff_dock(cx);
            let classic = paneflow_config::schema::InterfaceStyle::Classic;
            app.cached_config.interface_style = Some(classic);
            crate::ui_primitives::interface_style::set_interface_style(classic, cx);
            cx.notify();
        })
    });
    draw_until_the_title_row_settles(cx);
    let centers: Vec<_> = [
        "pane-btn-split-v",
        "pane-btn-split-h",
        "pane-btn-float",
        "pane-btn-maximize",
        "pane-btn-close",
        "toggle-diff-dock",
    ]
    .iter()
    .map(|selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("Classic: {selector} is painted"))
            .center()
            .x
    })
    .collect();
    let steps: Vec<_> = centers.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(
        steps, [steps[0]; 5],
        "Classic: the pane actions keep their rhythm up to the dock toggle: {centers:?}"
    );
}

#[gpui::test]
fn pin_the_settings_page_rises_into_the_title_row_and_keeps_its_content_in_place(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_settings_page_rises_into_the_title_row_and_keeps_its_content_in_place,
    ) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    for style in [
        paneflow_config::schema::InterfaceStyle::Rounded,
        paneflow_config::schema::InterfaceStyle::Classic,
    ] {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.cached_config.interface_style = Some(style);
                crate::ui_primitives::interface_style::set_interface_style(style, cx);
                app.open_settings_at(crate::SettingsSection::Appearance, window, cx);
            });
        });
        cx.run_until_parked_with_frame();
        let content_top =
            cx.update(|window, _| crate::app::constants::title_bar_content_top(window.rem_size()));
        let panel = cx
            .debug_bounds("main-panel")
            .expect("the main panel is painted");
        let page = cx
            .debug_bounds("settings-panel")
            .expect("the settings page is painted");
        let card_top = if style == paneflow_config::schema::InterfaceStyle::Rounded {
            px(crate::app::constants::PANEL_INSET)
        } else {
            px(0.)
        };
        assert_eq!(
            panel.top(),
            card_top,
            "{style:?}: the settings card's top edge"
        );
        assert_eq!(
            page.top(),
            content_top,
            "{style:?}: the settings content stays below the title row"
        );
    }
}

#[gpui::test]
fn pin_the_sidebar_footer_ends_on_the_panes_bottom_edge(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_sidebar_footer_ends_on_the_panes_bottom_edge) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let window_bottom = cx.update(|window, _| window.viewport_size().height);
    let bounds = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
    };
    let panes_bottom = window_bottom - px(crate::app::constants::PANEL_INSET);
    let filter = bounds(cx, "sidebar-filter");
    assert!(cx.debug_bounds("sidebar-settings-trigger").is_none());
    let session = bounds(cx, "sidebar-new-session");
    assert_eq!(session.size, gpui::size(px(36.), px(36.)));
    assert_eq!(session.bottom(), panes_bottom);
    assert_eq!(filter.bottom(), panes_bottom);
    assert!(filter.right() <= session.left());

    for width in [240., 180., 179., 120.] {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.sidebar_resize =
                    crate::app::sidebar::SidebarResize::restored(Some(width), false);
                cx.notify();
            });
        });
        cx.run_until_parked_with_frame();
        let session = bounds(cx, "sidebar-new-session");
        let filter = bounds(cx, "sidebar-filter");
        assert!(filter.bottom() <= session.top() || filter.right() <= session.left());
        let banner = bounds(cx, "sidebar-star-field");
        assert_eq!(filter.left() + px(4.), banner.left());
        assert_eq!(session.right() - px(4.), banner.right());
        let link = bounds(cx, "sidebar-star-banner");
        let dismiss = bounds(cx, "sidebar-star-dismiss");
        assert_eq!(link.size.height, session.size.height);
        assert_eq!(link.center().y, dismiss.center().y);
        assert!(link.right() <= dismiss.left());
        assert!(dismiss.right() <= px(width));
    }

    let narrowest = 44.;
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.sidebar_resize =
                crate::app::sidebar::SidebarResize::restored(Some(narrowest), false);
            cx.notify();
        });
    });
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds("sidebar-settings-trigger").is_none());
    let narrow_session = bounds(cx, "sidebar-new-session");
    assert!(cx.debug_bounds("sidebar-star-banner").is_none());
    assert!(cx.debug_bounds("sidebar-star-dismiss").is_none());
    assert_eq!(
        (
            narrow_session.bottom(),
            narrow_session.center().x,
            narrow_session.size
        ),
        (panes_bottom, px(narrowest / 2.), session.size),
        "New session stays centered at the bottom of a narrow sidebar"
    );
    for selector in ["sidebar-empty-new-session", "sidebar-empty-open-folder"] {
        assert_eq!(
            bounds(cx, selector).size,
            gpui::size(px(32.), px(32.)),
            "an empty narrow sidebar offers {selector} as a tile"
        );
    }
}

#[gpui::test]
fn pin_buttons_share_the_new_session_hover_in_both_styles(cx: &mut TestAppContext) {
    use crate::ui_primitives::interface_style::set_interface_style;
    use crate::ui_primitives::squircle::take_continuous_fills;
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

    if super::ran_in_its_own_home(pin_buttons_share_the_new_session_hover_in_both_styles) {
        return;
    }
    let mut rig = super::Rig::mount_rendered(cx);
    rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    rig.workspace("alpha");
    rig.focus("a");
    let mut buttons = vec![
        "sidebar-new-session",
        "sidebar-new-tab",
        "title-bar-app-icon",
        "title-bar-main-menu-trigger",
        "pane-btn-split-v",
        "toggle-diff-dock",
    ];
    if draw_the_window_controls_in_the_app() {
        buttons.extend(["wc-minimize-r", "wc-maximize-r", "wc-close-r"]);
    }
    for style in [Classic, Rounded] {
        rig.act(|app, _, cx| {
            app.cached_config.interface_style = Some(style);
            set_interface_style(style, cx);
            cx.notify();
        });
        for &id in &buttons {
            let button = rig
                .cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{style:?} {id}"));
            let side = button.size.width.min(button.size.height);
            let area = button.inset(((side - px(28.)) / 2.).clamp(px(0.), px(4.)));
            for hover in [true, false] {
                let at = if hover {
                    button.center()
                } else {
                    point(px(0.), px(0.))
                };
                rig.cx
                    .simulate_mouse_move(at, None, gpui::Modifiers::none());
                rig.cx.run_until_parked_with_frame();
                rig.cx.update(|window, cx| {
                    window.refresh();
                    take_continuous_fills();
                    window.draw(cx);
                });
                let fill = crate::app::constants::icon_button_background();
                assert_eq!(
                    take_continuous_fills()
                        .iter()
                        .any(|(bounds, corners, color)| *bounds == area
                            && *corners == gpui::Corners::all(px(8.))
                            && *color == fill.into()),
                    hover && !id.starts_with("wc-"),
                    "{style:?} {id} {area:?}"
                );
            }
        }
    }
}

#[gpui::test]
fn pin_footer_controls_share_the_new_session_hover(cx: &mut TestAppContext) {
    use crate::app::usage::model::InventoryEntry;
    use crate::ui_primitives::interface_style::set_interface_style;
    use crate::ui_primitives::squircle::take_continuous_fills;
    use paneflow_agent_config::usage::accounts::{OriginKind, OriginRef, UsageAccount, UsageAgent};
    use paneflow_agent_config::usage::status_line::StatusLineState;
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

    if super::ran_in_its_own_home(pin_footer_controls_share_the_new_session_hover) {
        return;
    }
    let mut rig = super::Rig::mount_rendered(cx);
    rig.cx.update(|_, cx| {
        crate::ui_primitives::set_reduce_motion(true, cx);
        rig.app.update(cx, |app, cx| {
            let entry = InventoryEntry {
                account: UsageAccount {
                    agent: UsageAgent::Codex,
                    config_dir: ".codex".into(),
                    origins: vec![OriginRef {
                        kind: OriginKind::Default,
                        name: String::new(),
                    }],
                    label: "Default".into(),
                    api_billing: false,
                },
                status_line: StatusLineState::Missing,
            };
            app.usage.set_snapshot_for_test(vec![entry], Vec::new());
            cx.notify();
        });
    });
    for style in [Classic, Rounded] {
        rig.cx.update(|_, cx| {
            rig.app.update(cx, |app, cx| {
                app.cached_config.interface_style = Some(style);
                set_interface_style(style, cx);
                cx.notify();
            });
        });
        rig.cx.run_until_parked_with_frame();
        for id in [
            "sidebar-new-session",
            "sidebar-usage-capsule",
            "sidebar-filter",
        ] {
            let button = rig
                .cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(button.size.height, px(36.));
            if id != "sidebar-filter" {
                assert_eq!(button.size.width, px(36.));
            }
            for hover in [true, false] {
                let position = if hover {
                    button.center()
                } else {
                    point(px(0.), px(0.))
                };
                rig.cx
                    .simulate_mouse_move(position, None, gpui::Modifiers::none());
                rig.cx.run_until_parked_with_frame();
                rig.cx.update(|window, cx| {
                    window.refresh();
                    take_continuous_fills();
                    window.draw(cx);
                });
                let fills = take_continuous_fills();
                let painted = fills.iter().find(|(area, radii, _)| {
                    area.center() == button.center()
                        && area.size == gpui::size(button.size.width - px(8.), px(28.))
                        && *radii == gpui::Corners::all(px(8.))
                });
                assert_eq!(painted.is_some(), hover, "{style:?} {id}");
                if let Some((area, _, _)) = painted {
                    let banner = rig.cx.debug_bounds("sidebar-star-field").unwrap();
                    match id {
                        "sidebar-filter" => assert_eq!(area.left(), banner.left(), "{style:?}"),
                        "sidebar-new-session" => {
                            assert_eq!(area.right(), banner.right(), "{style:?}")
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[gpui::test]
fn pin_a_narrow_sidebar_shows_icon_tiles_under_session_dividers(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_narrow_sidebar_shows_icon_tiles_under_session_dividers) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let (ws_id, tab_id, terminal) = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal.clone(), ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            (ws_id, app.workspaces[idx].tabs()[0].id, terminal)
        })
    });
    cx.run_until_parked_with_frame();
    let heading = cx
        .debug_bounds(Box::leak(format!("ws-heading-{ws_id}").into_boxed_str()))
        .expect("the session heading is painted");
    assert_eq!(
        heading.size.height,
        px(24.),
        "a first session heading is 24 px"
    );

    let narrow = 80.;
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.sidebar_resize = crate::app::sidebar::SidebarResize::restored(Some(narrow), false);
            cx.notify();
        });
    });
    cx.run_until_parked_with_frame();
    let divider = cx
        .debug_bounds(Box::leak(format!("ws-heading-{ws_id}").into_boxed_str()))
        .expect("the session divider is painted");
    let tile = cx
        .debug_bounds(Box::leak(format!("tab-row-{tab_id}").into_boxed_str()))
        .expect("the tab tile is painted");
    assert_eq!(
        divider.size.height,
        px(0.),
        "nothing divides the first session from the title row"
    );
    assert_eq!(
        (tile.size.width, tile.size.height),
        (px(narrow - 12.), px(32.)),
        "a narrow sidebar shows each tab as a full-width icon tile"
    );

    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            app.sidebar_filter_input
                .update(cx, |input, cx| input.set_value("no tab has this name", cx));
        });
    });
    cx.run_until_parked_with_frame();
    let filtered_tile = cx.debug_bounds(Box::leak(format!("tab-row-{tab_id}").into_boxed_str()));
    cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(false, cx));
    assert!(
        filtered_tile.is_some(),
        "a narrow sidebar hides its filter field, so a query left in it filters nothing"
    );

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&FocusWorkspacesSidebar, window, cx);
        });
    });
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_toggle_workspaces_sidebar(&crate::ToggleWorkspacesSidebar, window, cx);
        });
    });
    cx.run_until_parked_with_frame();
    let pane_focused = cx.update(|window, cx| {
        gpui::Focusable::focus_handle(terminal.read(cx), cx).is_focused(window)
    });
    assert!(
        pane_focused,
        "collapsing the sidebar from the keyboard hands focus back to the pane"
    );
}

#[gpui::test]
fn workspace_disclosure_is_visible_only_while_hovered(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(workspace_disclosure_is_visible_only_while_hovered) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let (heading, disclosure, tab, empty_heading, empty_disclosure, add) = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            app.add_workspace_in(Workspace::with_id(ws_id, "Workspace", pane), None, cx);
            let empty_id = next_workspace_id_in(None);
            app.add_workspace_in(
                Workspace::empty_with_cwd_and_id(empty_id, "Empty workspace", Default::default()),
                None,
                cx,
            );
            let index = app.workspaces.iter().position(|ws| ws.id == ws_id).unwrap();
            app.workspaces[index].sidebar_expanded = false;
            app.sidebar_resize =
                crate::app::sidebar::SidebarResize::restored(Some(ROOMY_SIDEBAR_WIDTH), false);
            cx.notify();
            let tab_id = app.workspaces[index].tabs()[0].id;
            let selector = |value: String| -> &'static str { Box::leak(value.into_boxed_str()) };
            (
                selector(format!("ws-heading-{ws_id}")),
                selector(format!("ws-disclosure-{ws_id}")),
                selector(format!("tab-row-{tab_id}")),
                selector(format!("ws-heading-{empty_id}")),
                selector(format!("ws-disclosure-{empty_id}")),
                selector(format!("ws-new-tab-{empty_id}")),
            )
        })
    });
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds(disclosure).is_none());
    assert!(cx.debug_bounds(tab).is_none());

    let row = cx.debug_bounds(heading).expect("workspace heading");
    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    let button = cx.debug_bounds(disclosure).expect("hovered disclosure");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds(tab).is_some());

    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds(tab).is_none());
    cx.simulate_mouse_move(point(px(0.), px(0.)), None, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds(disclosure).is_none());

    let empty_row = cx
        .debug_bounds(empty_heading)
        .expect("empty workspace heading");
    cx.simulate_mouse_move(empty_row.center(), None, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds(empty_disclosure).is_none(),
        "an empty workspace has nothing to expand"
    );
    let add = cx.debug_bounds(add).expect("empty workspace new tab");
    assert_eq!(add.right(), empty_row.right());
}

#[gpui::test]
fn workspace_git_counts_make_room_for_actions_on_hover(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(workspace_git_counts_make_room_for_actions_on_hover) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let selectors = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            app.cached_config.sidebar_show.diffstat = Some(true);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let mut workspace = Workspace::with_id(ws_id, "Workspace", pane);
            workspace.is_git_repo = true;
            workspace.git_stats.insertions = 6202;
            workspace.git_stats.deletions = 6015;
            app.add_workspace_in(workspace, None, cx);
            app.sidebar_resize =
                crate::app::sidebar::SidebarResize::restored(Some(ROOMY_SIDEBAR_WIDTH), false);
            cx.notify();
            ["ws-heading", "ws-diffstat", "ws-new-tab", "ws-disclosure"].map(
                |name| -> &'static str { Box::leak(format!("{name}-{ws_id}").into_boxed_str()) },
            )
        })
    });
    cx.run_until_parked_with_frame();
    let [heading, diffstat, new_tab, disclosure] = selectors;
    let row = cx.debug_bounds(heading).expect("workspace heading");
    let resting = cx.debug_bounds(diffstat).expect("Git counts");

    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    let hovered = cx.debug_bounds(diffstat).expect("hovered Git counts");
    let add_tab = cx.debug_bounds(new_tab).expect("new tab button");
    let chevron = cx.debug_bounds(disclosure).expect("fold button");
    assert_eq!(
        resting.right(),
        add_tab.right(),
        "the counts use the action slot at rest"
    );
    assert_eq!(hovered.size, resting.size);
    assert_eq!(
        chevron.left() - hovered.right(),
        px(crate::app::sidebar::SIDEBAR_TITLE_ROW_GAP)
    );
    assert!(chevron.right() < add_tab.left());

    cx.simulate_mouse_move(point(px(0.), px(0.)), None, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    assert_eq!(cx.debug_bounds(diffstat), Some(resting));
    cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(false, cx));
}

#[gpui::test]
fn pin_the_narrowest_sidebar_holds_the_menu_alone_and_a_tile_for_every_tab(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_narrowest_sidebar_holds_the_menu_alone_and_a_tile_for_every_tab,
    ) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let narrowest = 44.;
    let tabs: Vec<(u64, u64)> = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            for title in ["alpha", "beta", "gamma"] {
                let ws_id = next_workspace_id_in(None);
                let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
                let pane = app.create_pane(terminal, ws_id, cx);
                app.add_workspace_in(Workspace::with_id(ws_id, title, pane), None, cx);
            }
            let empty = Workspace::empty_with_cwd_and_id(
                next_workspace_id_in(None),
                "delta",
                std::path::PathBuf::new(),
            );
            app.add_workspace_in(empty, None, cx);
            app.select_workspace_through_model(0, cx);
            for folded in [1, 2] {
                app.workspaces[folded].sidebar_expanded = false;
            }
            app.sidebar_resize =
                crate::app::sidebar::SidebarResize::restored(Some(narrowest), false);
            cx.notify();
            app.workspaces
                .iter()
                .map(|ws| (ws.id, ws.tabs()[0].id))
                .collect()
        })
    });
    cx.run_until_parked_with_frame();

    let menu = cx
        .debug_bounds("title-bar-main-menu-trigger")
        .expect("the menu button is painted");
    let menu_left = if cfg!(target_os = "macos") { 80. } else { 9. };
    assert_eq!(
        (menu.left(), menu.size.width),
        (px(menu_left), px(26.)),
        "the menu button is centered over the tiles, past the traffic lights on macOS"
    );
    assert!(
        cx.debug_bounds("title-bar-app-icon").is_none(),
        "the app icon has no room above a narrow sidebar"
    );
    if !cfg!(target_os = "macos") {
        let band = crate::window_chrome::title_band::active().expect("the title band is active");
        assert_eq!(
            band.leading_inset, 0.,
            "the first pane header starts at its own edge, since no control overhangs it"
        );
    }

    let bounds = |cx: &mut VisualTestContext, selector: String| {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
    };
    let list_top =
        cx.update(|window, _| crate::app::constants::title_bar_content_top(window.rem_size()));
    let mut above = None;
    for (ws_id, tab_id) in &tabs {
        let tile = bounds(cx, format!("tab-row-{tab_id}"));
        assert_eq!(
            (tile.left(), tile.size),
            (px(6.), gpui::size(px(32.), px(32.))),
            "a tab is a square tile, even in a folded workspace"
        );
        let divider = bounds(cx, format!("ws-heading-{ws_id}"));
        match above {
            None => assert_eq!(
                tile.top(),
                list_top + px(8.),
                "the first tile leads the list"
            ),
            Some(above) => assert_eq!(
                (divider.top(), divider.size.height, tile.top()),
                (above + px(2.), px(13.), above + px(17.)),
                "one line stands between two workspaces"
            ),
        }
        above = Some(tile.bottom());
    }

    let (beta, _) = tabs[1];
    let divider = bounds(cx, format!("ws-heading-{beta}")).center();
    cx.simulate_click(divider, gpui::Modifiers::none());
    cx.run_until_parked_with_frame();
    let (shown, unfolded) = cx.update(|_, cx| {
        let app = app.read(cx);
        (
            app.shown_workspace_idx(),
            app.workspaces[1].sidebar_expanded,
        )
    });
    assert_eq!(
        (shown, unfolded),
        (Some(0), false),
        "a line between workspaces is not a button"
    );

    cx.update(|_, cx| app.update(cx, |app, cx| app.toggle_activity_view(cx)));
    cx.run_until_parked_with_frame();
    let (_, beta_tab) = tabs[1];
    bounds(cx, format!("tab-row-{beta_tab}"));

    let (_, empty_tab) = tabs[3];
    let empty_tile = bounds(cx, format!("tab-row-{empty_tab}")).center();
    cx.simulate_mouse_down(
        empty_tile,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        empty_tile,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked_with_frame();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).workspace_menu_open.map(|menu| menu.idx)),
        Some(3),
        "the tile of an empty workspace opens the workspace's own menu"
    );
    cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(false, cx));
}

#[gpui::test]
fn pin_classic_tabs_are_compact_and_nest_their_card_badge(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_classic_tabs_are_compact_and_nest_their_card_badge) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let classic = paneflow_config::schema::InterfaceStyle::Classic;
            app.cached_config.interface_style = Some(classic);
            crate::ui_primitives::interface_style::set_interface_style(classic, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
        });
    });
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        let app = app.read(cx);
        let pane = &app.active_workspace().unwrap().active_tab().shown_panes()[0];
        assert_eq!(
            pane.read(cx).card_frame(),
            crate::layout::CardFrame::Flush(crate::layout::grid_edges(true)),
            "a lone Classic pane fills the grid"
        );
    });
    let header = cx
        .debug_bounds("pane-tab-bar")
        .expect("the pane header is painted");
    let tab = cx.debug_bounds("pane-tab-0").expect("the tab is painted");
    let badge = cx
        .debug_bounds("pane-tab-badge-0")
        .expect("the tab badge is painted");
    let close = cx
        .debug_bounds("pane-tab-close-0")
        .expect("the selected tab's close button is painted");
    assert_eq!(
        (tab.size.height, tab.center().y),
        (px(28.), header.center().y),
        "a Classic tab is compact and centered on the header"
    );
    assert!(
        tab.size.width < px(208.),
        "a short title keeps a short tab: {tab:?}"
    );
    assert_eq!(
        (badge.size.width, badge.size.height),
        (px(24.), px(20.)),
        "a Classic tab keeps its card badge"
    );
    assert_eq!(
        (badge.left(), badge.center().y),
        (tab.left() + px(5.), tab.center().y),
        "the card badge, whose art spills 1 px past its sides, sits as far from the tab's edge as from its top"
    );
    assert_eq!(
        (close.right(), close.center().y),
        (tab.right() - px(6.), tab.center().y),
        "the close button nests concentrically in the tab's trailing corners"
    );
}

#[gpui::test]
fn pin_the_app_icon_opens_the_about_dialog_in_the_window_center(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_app_icon_opens_the_about_dialog_in_the_window_center) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let app_icon = cx
        .debug_bounds("title-bar-app-icon")
        .expect("the app icon is painted");
    cx.simulate_click(app_icon.center(), gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    let dialog = cx
        .debug_bounds("about-dialog")
        .expect("a click on the app icon opens the About dialog");
    let viewport = cx.update(|window, _| window.viewport_size());
    let center = dialog.center();
    assert!(
        (center.x - viewport.width / 2.).abs() <= px(1.)
            && (center.y - viewport.height / 2.).abs() <= px(1.),
        "the dialog sits in the window's center: {dialog:?} in {viewport:?}"
    );
    assert_eq!(dialog.size.width, px(320.), "the dialog is compact");
    let close = cx
        .debug_bounds("about-close")
        .expect("the close button is painted");
    assert!(
        close.right() < dialog.right() && close.top() > dialog.top() && close.center().x > center.x,
        "the close button sits in the dialog's top right corner: {close:?} {dialog:?}"
    );
    let check = cx
        .debug_bounds("about-check-updates")
        .expect("the update button is painted");
    assert!(
        (check.center().x - center.x).abs() <= px(1.) && check.top() > center.y,
        "the update button is centered under the text: {check:?} {dialog:?}"
    );
    cx.simulate_click(close.center(), gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("about-dialog").is_none(),
        "the close button dismisses the dialog"
    );
    let menu = cx
        .debug_bounds("title-bar-main-menu-trigger")
        .expect("the menu button is painted");
    cx.simulate_click(app_icon.center(), gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("about-dialog").is_some(),
        "the app icon opens the dialog again"
    );
    cx.simulate_click(menu.center(), gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("about-dialog").is_none(),
        "a click outside the dialog dismisses it"
    );
    assert!(
        cx.update(|_, cx| app.read(cx).title_bar_menu_open.is_none()),
        "a click outside the dialog never reaches the control behind it"
    );
}

#[gpui::test]
fn pin_a_hidden_sidebar_takes_the_app_icon_with_it_and_leaves_the_menu(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_hidden_sidebar_takes_the_app_icon_with_it_and_leaves_the_menu,
    ) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    cx.run_until_parked_with_frame();
    for visible in [true, false, true] {
        if cx.update(|_, cx| app.read(cx).primary_sidebar_visible()) != visible {
            cx.update(|window, cx| {
                app.update(cx, |app, cx| {
                    app.handle_toggle_workspaces_sidebar(
                        &crate::ToggleWorkspacesSidebar,
                        window,
                        cx,
                    );
                });
            });
            cx.run_until_parked_with_frame();
        }
        assert_eq!(
            cx.debug_bounds("title-bar-app-icon").is_some(),
            visible,
            "the app icon shows only while the sidebar does"
        );
        let menu = cx
            .debug_bounds("title-bar-main-menu-trigger")
            .expect("the menu button stays painted");
        let (beside_icon, alone) = if cfg!(target_os = "macos") {
            (104., 80.)
        } else {
            (32., 16.)
        };
        assert_eq!(
            menu.left(),
            px(if visible { beside_icon } else { alone }),
            "the menu alone stands clear of the pane's edge"
        );
        assert!(
            cx.debug_bounds("title-bar-menu-rule").is_none(),
            "no rule stands beside the menu while no pane shows"
        );
    }
}

#[gpui::test]
fn pin_the_main_menu_takes_the_header_buttons_a_small_sidebar_cannot_show(cx: &mut TestAppContext) {
    use crate::app::sidebar::SidebarHeaderAction::{
        Activity, CommandPalette, Customize, NewTab, NewWorkspace,
    };
    if super::ran_in_its_own_home(
        pin_the_main_menu_takes_the_header_buttons_a_small_sidebar_cannot_show,
    ) {
        return;
    }
    forget_the_previous_pin();
    if cfg!(target_os = "macos") {
        open_a_sidebar_wide_enough_for_every_title_action();
    }
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    cx.run_until_parked_with_frame();
    let moved = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| app.read(cx).sidebar_header_actions_out_of_view(cx))
    };
    let pick = |key: &str, cx: &mut VisualTestContext| {
        let trigger = cx.debug_bounds("title-bar-main-menu-trigger").unwrap();
        cx.simulate_click(trigger.center(), gpui::Modifiers::default());
        cx.run_until_parked_with_frame();
        assert!(cx.update(|_, cx| app.read(cx).title_bar_menu_open.is_some()));
        cx.simulate_keystrokes(key);
        cx.run_until_parked_with_frame();
        assert!(cx.update(|_, cx| app.read(cx).title_bar_menu_open.is_none()));
    };
    assert_eq!(moved(cx), [], "a full sidebar shows every button");

    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.sidebar_resize.set_collapsed(true);
            cx.notify();
        });
    });
    cx.run_until_parked_with_frame();
    assert_eq!(
        moved(cx),
        [Activity, CommandPalette, Customize, NewWorkspace, NewTab]
    );

    pick("alt-t", cx);
    assert!(cx.update(|_, cx| app.read(cx).title_bar_customize_menu.is_some()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();
    assert!(cx.update(|_, cx| app.read(cx).title_bar_customize_menu.is_none()));

    pick("alt-c", cx);
    assert!(cx.update(|_, cx| app.read(cx).command_palette_open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();

    pick("alt-v", cx);
    assert!(
        cx.update(|_, cx| {
            let app = app.read(cx);
            app.activity_view_open() && app.primary_sidebar_visible()
        }),
        "the activity list comes with the sidebar that holds it"
    );
    assert_eq!(moved(cx), []);
}

#[gpui::test]
fn pin_a_rule_stands_between_the_menu_and_the_first_tab_once_the_sidebar_hides(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_rule_stands_between_the_menu_and_the_first_tab_once_the_sidebar_hides,
    ) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
        });
    });
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("title-bar-menu-rule").is_none(),
        "the sidebar's edge already parts the menu from the pane"
    );
    for style in [
        paneflow_config::schema::InterfaceStyle::Rounded,
        paneflow_config::schema::InterfaceStyle::Classic,
    ] {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.cached_config.interface_style = Some(style);
                crate::ui_primitives::interface_style::set_interface_style(style, cx);
                app.sidebar_resize.set_collapsed(true);
                cx.notify();
            });
        });
        cx.run_until_parked_with_frame();
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked_with_frame();
        }
        let mut bounds = |selector: &'static str| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is painted in {style:?}"))
        };
        let menu = bounds("title-bar-main-menu-trigger");
        let rule = bounds("title-bar-menu-rule");
        let tab = bounds("pane-tab-0");
        assert_eq!(
            (rule.left() - menu.right(), rule.size),
            (px(7.), gpui::size(px(1.), px(16.))),
            "the rule follows the menu in {style:?}"
        );
        assert_eq!(rule.center().y, menu.center().y);
        assert_eq!(
            tab.left() - rule.right(),
            px(5.),
            "the first tab follows the rule in {style:?}: {menu:?} {rule:?} {tab:?}"
        );
    }
}

#[gpui::test]
fn pin_dock_tabs_wear_their_surface_badge(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_dock_tabs_wear_their_surface_badge) {
        return;
    }
    forget_the_previous_pin();
    let controls = draw_the_window_controls_in_the_app();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let folder = tempfile::tempdir().expect("a scratch folder");
    let file = folder.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("the file is written");
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    draw_until_the_title_row_settles(cx);
    let kinds = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            app.open_diff_changes_tab(cx);
            app.open_diff_file_tab(file.clone(), window, cx);
            app.diff_dock
                .diff_tabs
                .push(crate::app::diff_dock::DiffDockTab::PendingFile);
            app.diff_dock.diff_active_tab = 0;
            app.diff_dock.picked = true;
            if !app.diff_dock_visible() {
                app.toggle_diff_dock(cx);
            }
            app.diff_dock
                .diff_tabs
                .iter()
                .map(|tab| match tab {
                    crate::app::diff_dock::DiffDockTab::Changes => "changes",
                    crate::app::diff_dock::DiffDockTab::File(_) => "file",
                    crate::app::diff_dock::DiffDockTab::PendingFile => "files",
                    _ => "other",
                })
                .collect::<Vec<_>>()
        })
    });
    draw_until_the_title_row_settles(cx);
    assert_eq!(kinds, ["changes", "file", "files"]);
    let panel = cx.debug_bounds("diff-dock-panel").unwrap();
    let viewport = cx.debug_bounds("dock-viewport").unwrap();
    assert_eq!(viewport.right(), panel.right());
    assert_eq!(
        viewport.left(),
        panel.left() + crate::app::constants::DIFF_DOCK_CONTENT_INSET
    );
    let options = cx.debug_bounds("diff-dock-options").unwrap().center();
    for open in [true, false] {
        cx.simulate_click(options, gpui::Modifiers::default());
        draw_until_the_title_row_settles(cx);
        assert_eq!(cx.debug_bounds("diff-options-whitespace").is_some(), open);
    }
    let bounds = |cx: &mut VisualTestContext, selector: String| {
        cx.debug_bounds(Box::leak(selector.into_boxed_str()))
    };
    for (index, kind) in kinds.iter().enumerate() {
        let tab = bounds(cx, format!("diff-dock-tab-{index}"))
            .unwrap_or_else(|| panic!("the {kind} tab is painted"));
        let label = bounds(cx, format!("diff-dock-tab-label-{index}"))
            .unwrap_or_else(|| panic!("the {kind} label is painted"));
        let icon = bounds(cx, format!("diff-dock-tab-icon-{index}"));
        if *kind == "file" {
            let icon = icon.expect("an open file keeps its icon");
            assert!(
                icon.right() <= label.left(),
                "the file icon leads its label: {icon:?} {label:?}"
            );
        } else {
            let icon = icon.unwrap_or_else(|| panic!("the {kind} tab wears its tile badge"));
            let badge = cx.update(|_, _| {
                if crate::ui_primitives::interface_style::classic() {
                    crate::pane_group::tab_badge_size()
                } else {
                    gpui::size(
                        px(crate::pane_group::ROUND_TAB_BADGE_SIZE),
                        px(crate::pane_group::ROUND_TAB_BADGE_SIZE),
                    )
                }
            });
            assert_eq!(
                icon.size, badge,
                "the {kind} badge has a terminal tab badge's size"
            );
            assert!(
                icon.right() <= label.left() && icon.left() > tab.left(),
                "the {kind} badge leads its label inside the tab: {icon:?} {label:?} {tab:?}"
            );
        }
    }
    for tile in [
        "icons/tiles/git-changes.svg",
        "icons/tiles/git-changes-dark.svg",
        "icons/tiles/files.svg",
        "icons/tiles/files-dark.svg",
        "icons/tiles/round/git-changes.svg",
        "icons/tiles/round/git-changes-dark.svg",
        "icons/tiles/round/files.svg",
        "icons/tiles/round/files-dark.svg",
    ] {
        assert!(
            <crate::assets::Assets as rust_embed::RustEmbed>::get(tile).is_some(),
            "{tile} is embedded"
        );
    }
    for style in [
        paneflow_config::schema::InterfaceStyle::Rounded,
        paneflow_config::schema::InterfaceStyle::Classic,
    ] {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.cached_config.interface_style = Some(style);
                crate::ui_primitives::interface_style::set_interface_style(style, cx);
                app.diff_dock.diff_active_tab = 1;
                cx.notify();
            });
        });
        draw_until_the_title_row_settles(cx);
        let pane_header = cx
            .debug_bounds("pane-tab-bar")
            .expect("the pane header is painted");
        let pane_tab = cx
            .debug_bounds("pane-tab-0")
            .expect("the pane tab is painted");
        let dock_header = cx
            .debug_bounds("diff-dock-tab-bar")
            .expect("the dock tab bar is painted");
        let dock_tab = cx
            .debug_bounds("diff-dock-tab-0")
            .expect("the dock tab is painted");
        assert_eq!(
            (dock_header.top(), dock_header.size.height),
            (pane_header.top(), pane_header.size.height),
            "{style:?}: the dock tab bar matches the pane header"
        );
        assert_eq!(
            (dock_tab.center().y, dock_tab.size.height),
            (pane_tab.center().y, pane_tab.size.height),
            "{style:?}: a dock tab shares the pane tab's line"
        );
        let first_tab = cx
            .debug_bounds("diff-dock-tab-0")
            .expect("the first dock tab is painted");
        let above = first_tab.top() - dock_header.top();
        let below = dock_header.bottom() - first_tab.bottom();
        assert_eq!(
            above, below,
            "{style:?}: the dock tabs center in a bar with no divider under it"
        );
        if style == paneflow_config::schema::InterfaceStyle::Rounded {
            assert_eq!(
                first_tab.left() - dock_header.left(),
                above,
                "{style:?}: the first dock tab sits as far from the card's edge as from its top"
            );
            let centers: Vec<_> = [
                "diff-dock-tab-new",
                "diff-dock-maximize",
                "toggle-diff-dock",
            ]
            .iter()
            .map(|selector| {
                cx.debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} is painted"))
                    .center()
                    .x
            })
            .collect();
            let steps: Vec<_> = centers.windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert_eq!(
                steps, [steps[0]; 2],
                "the dock actions keep their rhythm up to the dock toggle: {centers:?}"
            );
            cx.update(|_, cx| {
                app.update(cx, |app, cx| {
                    app.diff_dock.diff_active_tab = 0;
                    cx.notify();
                })
            });
            draw_until_the_title_row_settles(cx);
            let card = cx.debug_bounds("window-controls-card");
            assert_eq!(
                card.is_some(),
                controls,
                "the window controls card is painted where the app draws the controls"
            );
            if let Some(card) = card {
                let options = cx
                    .debug_bounds("diff-dock-options")
                    .expect("the Changes toolbar options button is painted");
                assert!(
                    options.right() > card.left(),
                    "the options button sits under the card's span: {options:?} {card:?}"
                );
                assert!(
                    options.top() >= card.bottom(),
                    "the Changes toolbar clears the window controls card: {options:?} {card:?}"
                );
                for file_tab in [1, 2] {
                    cx.update(|_, cx| {
                        app.update(cx, |app, cx| {
                            app.diff_dock.diff_active_tab = file_tab;
                            cx.notify();
                        })
                    });
                    draw_until_the_title_row_settles(cx);
                    let header = cx
                        .debug_bounds("diff-dock-file-header")
                        .unwrap_or_else(|| panic!("tab {file_tab}: the file header is painted"));
                    assert_eq!(
                        header.top(),
                        card.bottom(),
                        "tab {file_tab}: the file header starts below the card, like the Changes toolbar"
                    );
                }
            }
        }
        for selector in ["diff-dock-tab-new", "diff-dock-maximize"] {
            let button = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{style:?}: {selector} is painted"));
            assert_eq!(
                button.center().y,
                first_tab.center().y,
                "{style:?}: {selector} shares the tabs' line"
            );
        }
    }
}

fn open_menus(
    app: &Entity<PaneFlowApp>,
    cx: &mut VisualTestContext,
) -> (Option<TabKey>, Option<usize>) {
    cx.update(|_, cx| {
        let app = app.read(cx);
        (
            app.tab_menu_open.map(|menu| menu.tab),
            app.workspace_menu_open.map(|menu| menu.idx),
        )
    })
}

#[gpui::test]
fn pin_shift_f10_opens_the_menu_of_the_row_under_the_keyboard_cursor_at_that_row(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_shift_f10_opens_the_menu_of_the_row_under_the_keyboard_cursor_at_that_row,
    ) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    let (ws_idx, tab) = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            let tab = TabKey::of(&app.workspaces[idx], 0).expect("the workspace has a tab");
            (idx, tab)
        })
    });
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&FocusWorkspacesSidebar, window, cx);
        });
    });
    cx.run_until_parked_with_frame();

    cx.simulate_keystrokes("down");
    cx.run_until_parked_with_frame();
    let tab_row = cx
        .debug_bounds("sidebar-cursor-row")
        .expect("the tab row under the cursor is painted");
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked_with_frame();
    assert_eq!(open_menus(&app, cx), (Some(tab), None));
    let anchor = cx.update(|_, cx| app.read(cx).tab_menu_open.map(|menu| menu.position));
    assert_eq!(anchor, Some(point(tab_row.left(), tab_row.bottom())));

    cx.simulate_keystrokes("down enter");
    cx.run_until_parked_with_frame();
    assert_eq!(open_menus(&app, cx), (None, None));
    let renaming = cx.update(|_, cx| app.read(cx).renaming_tab);
    assert_eq!(
        renaming,
        Some(tab),
        "the arrow keys and Enter run the first item, Rename, on that tab"
    );

    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked_with_frame();
    assert_eq!(
        open_menus(&app, cx),
        (None, None),
        "Shift+F10 opens nothing while a tab is being renamed"
    );
    let renaming = cx.update(|_, cx| app.read(cx).renaming_tab);
    assert_eq!(renaming, Some(tab));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&FocusWorkspacesSidebar, window, cx);
        });
    });
    cx.run_until_parked_with_frame();
    cx.simulate_keystrokes("home");
    cx.run_until_parked_with_frame();
    let folder_row = cx
        .debug_bounds("sidebar-cursor-row")
        .expect("the folder row under the cursor is painted");
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked_with_frame();
    assert_eq!(open_menus(&app, cx), (None, Some(ws_idx)));
    let anchor = cx.update(|_, cx| app.read(cx).workspace_menu_open.map(|menu| menu.position));
    assert_eq!(anchor, Some(point(folder_row.left(), folder_row.bottom())));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();
    assert_eq!(open_menus(&app, cx), (None, None));
    let sidebar_focused = cx.update(|window, cx| app.read(cx).sidebar_focus.is_focused(window));
    assert!(sidebar_focused, "Escape returns focus to the sidebar");
}

#[gpui::test]
fn pin_a_remote_host_without_paneflow_offers_an_install_that_runs_in_a_new_tab(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_remote_host_without_paneflow_offers_an_install_that_runs_in_a_new_tab,
    ) {
        return;
    }
    let mut rig = super::Rig::mount_rendered(cx);
    open_a_sidebar_wide_enough_for_every_title_action();
    let alpha = rig.workspace("alpha");
    let folder = tempfile::tempdir().unwrap();
    let cloned = folder.path().join("cloned");
    paneflow_that_says("planted", &cloned);
    crate::app::workspace_ops::tab::use_this_paneflow_for_test(paneflow_that_says(
        "genuine",
        &folder.path().join("this app"),
    ));
    rig.act(|app, _, _| app.workspaces[alpha].cwd = cloned.display().to_string());
    rig.cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    rig.cx.run_until_parked_with_frame();
    assert!(rig.cx.debug_bounds("remote-install").is_none());
    rig.act(|app, _, cx| {
        app.remote_hosts.without_paneflow_for_test("ssh://dev@lab");
        cx.notify();
    });
    rig.cx.run_until_parked_with_frame();
    rig.requests();
    let button = rig
        .cx
        .debug_bounds("remote-install")
        .expect("an Install button");
    rig.cx
        .simulate_click(button.center(), gpui::Modifiers::none());
    rig.cx.run_until_parked_with_frame();
    assert_eq!(rig.requests(), ["create b"]);
    assert_eq!(rig.tabs(0).len(), 2);
    assert!(rig.cx.debug_bounds("remote-install").is_none());

    let ran = rig.act(|app, window, cx| {
        let pane = app.workspaces[alpha]
            .active_tab()
            .focused_pane(window, cx)
            .unwrap();
        let terminal = pane.read(cx).active_terminal_opt().unwrap().clone();
        terminal.read(cx).run_what_it_types_for_test()
    });
    let shown = String::from_utf8_lossy(&ran.stdout);
    assert!(
        shown.contains("genuine server install") && shown.contains("ssh://dev@lab"),
        "{shown}\n{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert!(!shown.contains("planted server"), "{shown}");
}

fn paneflow_that_says(word: &str, folder: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    if cfg!(windows) {
        let program = folder.join("paneflow.cmd");
        std::fs::write(&program, format!("@echo {word} %*\r\n")).unwrap();
        return program;
    }
    let program = folder.join("paneflow");
    std::fs::write(&program, format!("#!/bin/sh\necho {word} \"$@\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    program
}

#[gpui::test]
fn toast_surface_follows_interface_style_and_glass(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(toast_surface_follows_interface_style_and_glass) {
        return;
    }
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};
    let mut rig = super::Rig::mount_rendered(cx);
    let message = "Could not open this workspace.\nCheck the folder and try again.";
    rig.act(|app, _, cx| {
        crate::ui_primitives::set_reduce_motion(true, cx);
        let mut toast = crate::app::notifications::Toast::standing(message.into());
        toast.actions.push(crate::ToastAction::RetryUpdate);
        app.toast = Some(toast);
        cx.notify();
    });
    for (style, glass) in [
        (Rounded, false),
        (Rounded, true),
        (Classic, true),
        (Classic, false),
    ] {
        rig.act(|app, _, cx| {
            app.cached_config.interface_style = Some(style);
            app.cached_config.glass_panes = Some(glass);
            crate::ui_primitives::interface_style::set_interface_style(style, cx);
            cx.notify();
        });
        let frame = rig.cx.debug_bounds("toast-frame").expect("visible toast");
        let text = rig.cx.debug_bounds(message).expect("visible message");
        assert!(text.size.height > px(30.));
        let height = frame.size.height.as_f32();
        let radius = match style {
            Rounded => height / 2.,
            Classic => 12.,
        };
        let glow = gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(gpui::white().opacity(0.045), 0.),
            gpui::linear_color_stop(
                gpui::white().opacity(0.0279),
                (2. / height * 100_000.).round() / 100_000.,
            ),
        );
        rig.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
            let scale = window.scale_factor();
            let bounds = frame.scale(scale);
            let quads = window.painted_quads();
            let mut layers = quads.iter().filter(|q| q.bounds == bounds);
            assert!(
                layers
                    .clone()
                    .any(|q| q.corner_radii.top_left.0 == radius * scale
                        && q.content_mask.bounds.contains(&bounds.origin)),
                "{style:?} toast radius {radius}"
            );
            assert_eq!(layers.any(|q| q.background == glow), glass, "{style:?}");
        });
    }
}

#[gpui::test]
fn long_toast_text_clears_the_rounded_ends(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(long_toast_text_clears_the_rounded_ends) {
        return;
    }
    let mut rig = super::Rig::mount_rendered(cx);
    let message =
        "One line\nTwo lines\nThree lines\nFour lines\nFive lines\nSix lines\nSeven lines";
    rig.act(|app, _, cx| {
        let style = paneflow_config::schema::InterfaceStyle::Rounded;
        app.cached_config.interface_style = Some(style);
        crate::ui_primitives::interface_style::set_interface_style(style, cx);
        app.toast = Some(crate::app::notifications::Toast::standing(message.into()));
        cx.notify();
    });
    let frame = rig.cx.debug_bounds("toast-frame").unwrap();
    let text = rig.cx.debug_bounds(message).unwrap();
    let radius = frame.size.height.as_f32() / 2.;
    let half_text = text.size.height.as_f32() / 2.;
    let inset = px(radius - (radius * radius - half_text * half_text).sqrt());
    assert!(text.left() >= frame.left() + inset);
    assert!(text.right() <= frame.right() - inset);
}

#[gpui::test]
fn dock_glass(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(dock_glass) {
        return;
    }
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let rounded = paneflow_config::schema::InterfaceStyle::Rounded;
            app.cached_config.interface_style = Some(rounded);
            crate::ui_primitives::interface_style::set_interface_style(rounded, cx);
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            crate::ui_primitives::set_reduce_motion(true, cx);
            app.cached_config.glass_panes = Some(true);
            app.toggle_diff_dock(cx);
        });
    });
    cx.run_until_parked_with_frame();
    let dock = cx.debug_bounds("diff-dock-panel").unwrap();
    let glow = gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(gpui::white().opacity(0.045), 0.),
        gpui::linear_color_stop(
            gpui::white().opacity(0.0279),
            (2. / dock.size.height.as_f32() * 100_000.).round() / 100_000.,
        ),
    );
    let painted = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
            let bounds = dock.scale(window.scale_factor());
            window
                .painted_quads()
                .iter()
                .any(|q| q.bounds == bounds && q.background == glow)
        })
    };
    assert!(painted(cx));
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.cached_config.glass_panes = Some(false);
            cx.notify();
        })
    });
    assert!(!painted(cx));
}
