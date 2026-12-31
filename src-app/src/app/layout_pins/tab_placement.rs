use std::time::Duration;

use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, TestAppContext, point, px, size};
use paneflow_config::schema::{InterfaceStyle, TabPlacement};

use super::{Rig, draw_the_window_controls_in_the_app};
use crate::ui_primitives::interface_style::set_interface_style;
use crate::ui_primitives::squircle::take_continuous_fills;

const WINDOW: (f32, f32) = (1400., 900.);

struct Shell<'a> {
    rig: Rig<'a>,
}

impl<'a> Shell<'a> {
    fn mount(cx: &'a mut TestAppContext, tabs: usize) -> Self {
        let mut rig = Rig::mount_rendered(cx);
        draw_the_window_controls_in_the_app();
        rig.cx.simulate_resize(size(px(WINDOW.0), px(WINDOW.1)));
        rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        rig.workspace("alpha");
        for _ in 1..tabs {
            rig.act(|app, window, cx| app.handle_new_tab(&crate::NewTab, window, cx));
        }
        Self { rig }
    }

    fn place(&mut self, placement: TabPlacement, style: InterfaceStyle) {
        self.rig.act(|app, _, cx| {
            app.cached_config.tab_placement = Some(placement);
            app.cached_config.interface_style = Some(style);
            set_interface_style(style, cx);
            cx.notify();
        });
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.rig.cx.update(|window, _| window.refresh());
            self.rig.cx.run_until_parked();
        }
    }

    fn find(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        self.rig.cx.debug_bounds(selector)
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.find(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
    }

    fn tabs(&mut self) -> Vec<u64> {
        self.rig.act(|app, _, _| {
            app.active_workspace()
                .expect("a workspace")
                .tabs()
                .iter()
                .map(|tab| tab.id)
                .collect()
        })
    }

    fn active_tab(&mut self) -> u64 {
        self.rig
            .act(|app, _, _| app.active_workspace().expect("a workspace").active_tab().id)
    }

    fn bar_paint(&mut self) -> Vec<String> {
        let bar = self.bounds("tab-strip");
        self.rig.cx.update(|window, cx| {
            window.refresh();
            take_continuous_fills();
            window.draw(cx).clear(cx);
            let fills = take_continuous_fills()
                .into_iter()
                .filter(|(bounds, ..)| bar.contains(&bounds.center()))
                .map(|fill| format!("{fill:?}"));
            let bar = bar.scale(window.scale_factor());
            window
                .painted_quads()
                .iter()
                .filter(|quad| {
                    bar.contains(&quad.bounds.center())
                        && quad.bounds.size.height <= bar.size.height
                })
                .map(|quad| {
                    format!(
                        "{:?} {:?} {:?} {:?} {:?}",
                        quad.bounds,
                        quad.corner_radii,
                        quad.background,
                        quad.border_widths,
                        quad.border_color
                    )
                })
                .chain(fills)
                .collect()
        })
    }

    fn style_tabs(&mut self, tabs: Option<InterfaceStyle>, glass: bool) {
        self.rig.act(|app, _, cx| {
            app.cached_config.sidebar_tab_style = tabs;
            app.cached_config.glass_panes = Some(glass);
            cx.notify();
        });
        self.settle();
    }

    fn surface(&mut self, selector: &str) -> Vec<String> {
        let card = self.bounds(selector);
        self.rig.cx.update(|window, cx| {
            window.refresh();
            take_continuous_fills();
            window.draw(cx).clear(cx);
            let fills = take_continuous_fills()
                .into_iter()
                .filter(|(fill, ..)| *fill == card)
                .map(|(_, radii, color)| format!("{radii:?} {color:?}"));
            let bounds = card.scale(window.scale_factor());
            window
                .painted_quads()
                .iter()
                .filter(|quad| quad.bounds == bounds && !quad.background.is_transparent())
                .map(|quad| format!("{:?} {:?}", quad.corner_radii, quad.background))
                .chain(fills)
                .collect()
        })
    }

    fn tab_look(&mut self, [selected, other]: [u64; 2], row: &str, close: &str) -> TabLook {
        self.rig
            .cx
            .simulate_mouse_move(point(px(600.), px(400.)), None, Modifiers::none());
        self.settle();
        let resting = self.surface(&format!("{row}-{selected}"));
        let button = format!("{close}-{other}");
        let card = self.bounds(&format!("{row}-{other}"));
        self.rig
            .cx
            .simulate_mouse_move(card.center(), None, Modifiers::none());
        self.settle();
        let hovered = self.surface(&format!("{row}-{other}"));
        let close = self.bounds(&button);
        TabLook {
            selected: resting,
            hovered,
            close: (
                close.size,
                card.right() - close.right(),
                close.top() - card.top(),
            ),
            close_hover: self.hover_fill(&button),
        }
    }

    fn hover_fill(&mut self, selector: &str) -> Vec<String> {
        let button = self.bounds(selector);
        self.rig
            .cx
            .simulate_mouse_move(button.center(), None, Modifiers::none());
        self.settle();
        self.rig.cx.update(|window, cx| {
            window.refresh();
            take_continuous_fills();
            window.draw(cx).clear(cx);
            take_continuous_fills()
                .into_iter()
                .filter(|(fill, ..)| button.contains(&fill.center()))
                .map(|(fill, radii, color)| format!("{:?} {radii:?} {color:?}", fill.size))
                .collect()
        })
    }

    fn filled(&mut self, selector: &str) -> bool {
        let button = self.bounds(selector);
        self.rig.cx.update(|window, cx| {
            window.refresh();
            take_continuous_fills();
            window.draw(cx).clear(cx);
            let hovered = take_continuous_fills()
                .iter()
                .any(|(fill, ..)| button.contains(&fill.center()));
            let button = button.scale(window.scale_factor());
            hovered
                || window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.bounds == button && !quad.background.is_transparent())
        })
    }

    fn click(&mut self, at: Point<Pixels>) {
        self.rig.cx.simulate_click(at, Modifiers::none());
        self.settle();
    }

    fn drag(&mut self, path: &[Point<Pixels>]) {
        self.hold(path);
        self.release(path[path.len() - 1]);
    }

    fn hold(&mut self, path: &[Point<Pixels>]) {
        let cx = &mut self.rig.cx;
        cx.simulate_mouse_move(path[0], None, Modifiers::none());
        cx.simulate_mouse_down(path[0], MouseButton::Left, Modifiers::none());
        for &at in &path[1..] {
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
    }

    fn release(&mut self, at: Point<Pixels>) {
        self.rig
            .cx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.settle();
    }
}

#[derive(Debug, PartialEq)]
struct TabLook {
    selected: Vec<String>,
    hovered: Vec<String>,
    close: (gpui::Size<Pixels>, Pixels, Pixels),
    close_hover: Vec<String>,
}

#[gpui::test]
fn pin_the_tabs_of_the_bar_look_like_the_sidebar_tabs_in_every_tab_style(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_tabs_of_the_bar_look_like_the_sidebar_tabs_in_every_tab_style,
    ) {
        return;
    }
    use InterfaceStyle::{Classic, Rounded};
    let mut shell = Shell::mount(cx, 2);
    let selected = shell.active_tab();
    let other = *shell
        .tabs()
        .iter()
        .find(|tab| **tab != selected)
        .expect("a second tab");
    let tabs = [selected, other];
    let mut looks = Vec::new();
    for style in [Rounded, Classic] {
        for tab_style in [None, Some(Rounded), Some(Classic)] {
            for glass in [false, true] {
                shell.style_tabs(tab_style, glass);
                shell.place(TabPlacement::Left, style);
                let sidebar = shell.tab_look(tabs, "tab-row", "tab-close");
                assert!(!sidebar.selected.is_empty() && !sidebar.hovered.is_empty());
                for placement in [TabPlacement::Above, TabPlacement::Below] {
                    shell.place(placement, style);
                    assert_eq!(
                        shell.tab_look(tabs, "strip-tab", "strip-tab-close"),
                        sidebar,
                        "{placement:?} in {style:?}, tabs {tab_style:?}, glass {glass}"
                    );
                }
                looks.push((tab_style.unwrap_or(style), glass, sidebar));
            }
        }
    }
    for (style, glass, look) in &looks {
        for (other_style, other_glass, other) in &looks {
            assert_eq!(
                look == other,
                (style, glass) == (other_style, other_glass),
                "each tab style has its own look"
            );
        }
    }
}

#[gpui::test]
fn pin_the_tab_bar_sits_above_or_below_the_panes_in_both_styles(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_tab_bar_sits_above_or_below_the_panes_in_both_styles) {
        return;
    }
    let mut shell = Shell::mount(cx, 2);
    let tabs = shell.tabs();
    for style in [InterfaceStyle::Rounded, InterfaceStyle::Classic] {
        for placement in [TabPlacement::Above, TabPlacement::Below] {
            shell.place(placement, style);
            let case = format!("{placement:?} in {style:?}");
            let strip = shell.bounds("tab-strip");
            assert_eq!(strip.size, size(px(WINDOW.0), px(38.)), "{case}");
            let first = shell.bounds(&format!("strip-tab-{}", tabs[0]));
            let second = shell.bounds(&format!("strip-tab-{}", tabs[1]));
            assert_eq!(first.size, size(px(240.), px(32.)), "{case}");
            assert_eq!(second.left() - first.right(), px(4.), "{case}");
            let new_tab = shell.bounds("tab-strip-new-tab");
            assert_eq!(
                (new_tab.size, new_tab.left() - second.right()),
                (size(px(26.), px(24.)), px(9.)),
                "{case}"
            );
            assert!(
                shell.find("sidebar-resize").is_none(),
                "no sidebar is docked: {case}"
            );
            let menu = shell.bounds("title-bar-main-menu-trigger");
            assert!(
                strip.contains(&menu.center()) && menu.right() < first.left(),
                "the menu leads the bar: {case}"
            );
            let header = shell.bounds("pane-tab-bar");
            if placement == TabPlacement::Above {
                assert_eq!((strip.top(), first.top()), (px(0.), px(6.)), "{case}");
                let panes_top = px(42.);
                assert_eq!(header.top(), panes_top, "{case}");
                if cfg!(target_os = "windows") {
                    for selector in ["wc-minimize-r", "wc-maximize-r", "wc-close-r"] {
                        let button = shell.bounds(selector);
                        assert_eq!(
                            (button.top(), button.bottom()),
                            (px(0.), panes_top),
                            "{selector} fills the space above the panes: {case}"
                        );
                    }
                }
            } else {
                assert_eq!(
                    (strip.bottom(), first.bottom()),
                    (px(WINDOW.1), px(WINDOW.1 - 6.)),
                    "{case}"
                );
                assert_eq!(
                    shell.bounds("main-panel").bottom(),
                    px(WINDOW.1 - 42.),
                    "{case}"
                );
                assert!(
                    header.top() < px(10.),
                    "the panes rise to the window top: {case}, {header:?}"
                );
            }
        }
    }
    shell.place(TabPlacement::Left, InterfaceStyle::Rounded);
    assert!(shell.find("tab-strip").is_none());
    assert!(shell.find("sidebar-resize").is_some());
}

#[gpui::test]
fn pin_the_tab_bar_paints_the_same_in_both_styles(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_tab_bar_paints_the_same_in_both_styles) {
        return;
    }
    let mut shell = Shell::mount(cx, 3);
    shell.style_tabs(Some(InterfaceStyle::Rounded), false);
    let hovered = [
        format!("strip-tab-{}", shell.tabs()[0]),
        "tab-strip-new-tab".to_owned(),
        "tab-strip-workspace".to_owned(),
        "sidebar-command-palette".to_owned(),
        "title-bar-main-menu-trigger".to_owned(),
    ];
    for placement in [TabPlacement::Above, TabPlacement::Below] {
        for selector in &hovered {
            let [rounded, classic] =
                [InterfaceStyle::Rounded, InterfaceStyle::Classic].map(|style| {
                    shell.place(placement, style);
                    let at = shell.bounds(selector).center();
                    shell
                        .rig
                        .cx
                        .simulate_mouse_move(at, None, Modifiers::none());
                    shell.settle();
                    shell.bar_paint()
                });
            assert!(!rounded.is_empty());
            assert_eq!(rounded, classic, "{placement:?}, pointer on {selector}");
        }
    }
}

#[gpui::test]
fn pin_a_pane_tab_keeps_the_same_space_above_below_and_beside_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_pane_tab_keeps_the_same_space_above_below_and_beside_it) {
        return;
    }
    let mut shell = Shell::mount(cx, 1);
    for (style, inset) in [(InterfaceStyle::Rounded, 3.), (InterfaceStyle::Classic, 6.)] {
        for placement in [
            TabPlacement::Above,
            TabPlacement::Below,
            TabPlacement::Right,
        ] {
            shell.place(placement, style);
            let header = shell.bounds("pane-tab-bar");
            let tab = shell.bounds("pane-tab-0");
            let case = format!("{placement:?} in {style:?}");
            assert_eq!(tab.top() - header.top(), px(inset), "above: {case}");
            assert_eq!(header.bottom() - tab.bottom(), px(inset), "below: {case}");
            if placement == TabPlacement::Above {
                assert_eq!(tab.left() - header.left(), px(inset), "beside: {case}");
                let close = shell.bounds("pane-btn-close");
                assert_eq!(
                    header.right() - close.right(),
                    px(inset),
                    "the pane buttons end as far from the edge as the tabs start: {case}"
                );
            }
        }
    }
}

#[gpui::test]
fn pin_the_new_tab_button_of_the_bar_lights_up_like_the_other_buttons(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_new_tab_button_of_the_bar_lights_up_like_the_other_buttons,
    ) {
        return;
    }
    let mut shell = Shell::mount(cx, 2);
    for style in [InterfaceStyle::Rounded, InterfaceStyle::Classic] {
        for placement in [TabPlacement::Above, TabPlacement::Below] {
            shell.place(placement, style);
            let palette = shell.hover_fill("sidebar-command-palette");
            assert_eq!(palette.len(), 1, "{placement:?} in {style:?}");
            assert_eq!(
                shell.hover_fill("tab-strip-new-tab"),
                palette,
                "{placement:?} in {style:?}"
            );
        }
    }
}

#[gpui::test]
fn pin_crowded_tabs_shrink_to_their_minimum_and_stop_before_the_window_controls(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_crowded_tabs_shrink_to_their_minimum_and_stop_before_the_window_controls,
    ) {
        return;
    }
    let mut shell = Shell::mount(cx, 24);
    shell.place(TabPlacement::Above, InterfaceStyle::Rounded);
    let tabs = shell.tabs();
    let last = shell.bounds(&format!("strip-tab-{}", tabs[tabs.len() - 1]));
    assert_eq!(last.size.width, px(80.));
    let list = shell.bounds("tab-strip-tabs");
    assert!(
        last.right() <= list.right() + px(0.5),
        "the active tab is scrolled into view: {last:?} in {list:?}"
    );
    let new_tab = shell.bounds("tab-strip-new-tab");
    if !cfg!(target_os = "macos") {
        let controls = shell
            .rig
            .act(|app, _, cx| app.title_bar.read(cx).trailing_origin.get());
        assert!(controls > 0.);
        assert!(
            f32::from(new_tab.right()) <= controls,
            "{new_tab:?} ends before the controls at {controls}"
        );
    }
}

#[gpui::test]
fn pin_a_tab_of_the_bar_is_picked_closed_and_reordered_with_the_pointer(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_tab_of_the_bar_is_picked_closed_and_reordered_with_the_pointer,
    ) {
        return;
    }
    let mut shell = Shell::mount(cx, 3);
    shell.place(TabPlacement::Above, InterfaceStyle::Rounded);
    let tabs = shell.tabs();
    let at = |shell: &mut Shell, tab: u64| shell.bounds(&format!("strip-tab-{tab}")).center();

    let first = at(&mut shell, tabs[0]);
    shell.click(first);
    assert_eq!(shell.active_tab(), tabs[0]);

    let third = at(&mut shell, tabs[2]);
    let step = |x: f32| point(first.x + px(x), first.y);
    shell.drag(&[first, step(20.), step(150.), step(300.), third]);
    assert_eq!(
        shell.tabs(),
        [tabs[1], tabs[2], tabs[0]],
        "the dragged tab lands where it was dropped"
    );

    let new_tab = shell.bounds("tab-strip-new-tab").center();
    shell.click(new_tab);
    assert_eq!(shell.tabs().len(), 4);

    let second = at(&mut shell, tabs[1]);
    shell
        .rig
        .cx
        .simulate_mouse_move(second, None, Modifiers::none());
    shell.settle();
    let close = shell
        .bounds(&format!("strip-tab-close-{}", tabs[1]))
        .center();
    shell.click(close);
    assert!(!shell.tabs().contains(&tabs[1]));
}

#[gpui::test]
fn pin_a_pane_held_over_a_tab_of_the_bar_opens_that_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_pane_held_over_a_tab_of_the_bar_opens_that_tab) {
        return;
    }
    let mut shell = Shell::mount(cx, 2);
    shell.place(TabPlacement::Above, InterfaceStyle::Rounded);
    let tabs = shell.tabs();
    assert_eq!(shell.active_tab(), tabs[1]);
    let pane = shell.bounds("pane-tab-0").center();
    let over = shell.bounds(&format!("strip-tab-{}", tabs[0])).center();
    shell.hold(&[pane, pane + point(px(20.), px(5.)), over]);
    shell
        .rig
        .cx
        .executor()
        .advance_clock(Duration::from_millis(500));
    shell.rig.cx.run_until_parked();
    assert_eq!(shell.active_tab(), tabs[1], "a short stop changes nothing");
    shell
        .rig
        .cx
        .executor()
        .advance_clock(Duration::from_millis(300));
    shell.rig.cx.run_until_parked();
    assert_eq!(shell.active_tab(), tabs[0]);
}

#[gpui::test]
fn pin_the_sidebar_opens_over_the_panes_on_demand_beside_the_tab_bar(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_sidebar_opens_over_the_panes_on_demand_beside_the_tab_bar)
    {
        return;
    }
    let mut shell = Shell::mount(cx, 2);
    let tabs = shell.tabs();
    for placement in [TabPlacement::Above, TabPlacement::Below] {
        shell.place(placement, InterfaceStyle::Rounded);
        let pane = shell.bounds("pane-tab-bar");
        assert!(shell.find("tab-strip-sidebar").is_none());
        shell
            .rig
            .act(|app, _, cx| app.toggle_workspaces_sidebar(cx));
        shell.settle();
        let strip = shell.bounds("tab-strip");
        let sidebar = shell.bounds("tab-strip-sidebar");
        assert!(!sidebar.intersects(&strip), "{placement:?}");
        assert_eq!(
            shell.bounds("pane-tab-bar"),
            pane,
            "the panes keep their place under it"
        );
        let target = if shell.active_tab() == tabs[0] {
            tabs[1]
        } else {
            tabs[0]
        };
        let row = shell.bounds(&format!("tab-row-{target}")).center();
        shell.click(row);
        assert_eq!(shell.active_tab(), target);
        assert!(
            shell.find("tab-strip-sidebar").is_none(),
            "picking a tab closes it: {placement:?}"
        );
    }
}

#[gpui::test]
fn pin_the_sidebar_on_the_right_mirrors_its_edge_and_its_header(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_sidebar_on_the_right_mirrors_its_edge_and_its_header) {
        return;
    }
    crate::window_state::record_sidebar(Some(360.), false);
    let mut shell = Shell::mount(cx, 1);
    let tab = shell.tabs()[0];
    for style in [InterfaceStyle::Rounded, InterfaceStyle::Classic] {
        shell.place(TabPlacement::Right, style);
        let width = shell.rig.act(|app, _, _| {
            app.sidebar_resize = crate::app::sidebar::SidebarResize::restored(Some(360.), false);
            app.sidebar_width()
        });
        shell.settle();
        let seam = WINDOW.0 - width;
        let row = shell.bounds(&format!("tab-row-{tab}"));
        assert!(
            row.left() >= px(seam) && row.right() <= px(WINDOW.0),
            "{row:?}"
        );
        let header = shell.bounds("pane-tab-bar");
        assert!(
            header.left() < px(12.) && header.right() <= px(seam + 1.),
            "the panes fill the left: {header:?} in {style:?}"
        );
        let menu = shell.bounds("title-bar-main-menu-trigger");
        assert!(
            menu.left() > px(seam),
            "the menu heads the sidebar: {menu:?}"
        );
        if let Some(palette) = shell.find("sidebar-command-palette") {
            assert!(palette.left() >= menu.right(), "{palette:?} {menu:?}");
        }

        let handle = shell.bounds("sidebar-resize");
        assert_eq!(handle.center().x, px(seam));
        let grab = point(px(seam), px(WINDOW.1 / 2.));
        shell.drag(&[
            grab,
            grab - point(px(20.), px(0.)),
            grab - point(px(40.), px(0.)),
        ]);
        let wider = shell.rig.act(|app, _, _| app.sidebar_width());
        assert_eq!(wider, width + 40., "pulling left widens it in {style:?}");
    }

    shell.rig.act(|app, _, cx| {
        app.sidebar_resize.set_collapsed(true);
        cx.notify();
    });
    shell.settle();
    let menu = shell.bounds("title-bar-main-menu-trigger");
    assert!(
        menu.left() < px(100.),
        "a hidden sidebar leaves the menu over the panes: {menu:?}"
    );
}

#[gpui::test]
fn pin_settings_keep_their_page_list_on_the_left_for_every_placement(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_settings_keep_their_page_list_on_the_left_for_every_placement)
    {
        return;
    }
    let mut shell = Shell::mount(cx, 1);
    for &placement in TabPlacement::ALL.iter() {
        shell.place(placement, InterfaceStyle::Rounded);
        let shown = shell.rig.act(|app, window, cx| {
            app.open_settings_window(window, cx);
            app.tab_placement()
        });
        shell.settle();
        assert_eq!(shown, TabPlacement::Left);
        assert!(shell.find("tab-strip").is_none(), "{placement:?}");
        shell.rig.act(|app, _, cx| app.close_settings(cx));
        shell.settle();
        assert_eq!(shell.find("tab-strip").is_some(), placement.is_horizontal());
    }
}

#[gpui::test]
fn pin_the_open_palette_leaves_the_header_buttons_at_rest(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_open_palette_leaves_the_header_buttons_at_rest) {
        return;
    }
    let mut shell = Shell::mount(cx, 2);
    let palette = "sidebar-command-palette";
    let workspace = "tab-strip-workspace";
    for style in [InterfaceStyle::Rounded, InterfaceStyle::Classic] {
        for (placement, buttons) in [
            (TabPlacement::Above, vec![palette, workspace]),
            (TabPlacement::Below, vec![palette, workspace]),
            (TabPlacement::Left, vec![palette]),
        ] {
            shell.place(placement, style);
            for &pressed in &buttons {
                let at = shell.bounds(pressed).center();
                shell
                    .rig
                    .cx
                    .simulate_mouse_move(at, None, Modifiers::none());
                shell.settle();
                assert!(shell.filled(pressed), "{pressed} answers the pointer");
                shell.click(at);
                assert!(shell.rig.act(|app, _, _| app.command_palette_open));
                for &button in &buttons {
                    assert!(
                        !shell.filled(button),
                        "{button} stays lit after {pressed}: {placement:?} in {style:?}"
                    );
                }
                shell
                    .rig
                    .act(|app, window, cx| app.close_command_palette(window, cx));
                shell.settle();
            }
        }
    }
}
