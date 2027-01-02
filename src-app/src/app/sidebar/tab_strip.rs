use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui::{
    Entity, Hsla, Pixels, Point, Render, ScrollHandle, Stateful, Subscription, Task, WeakEntity,
    WindowControlArea, canvas, point,
};
use paneflow_config::schema::TabPlacement;

use super::*;
use crate::app::layout_bridge::sync::{RemoteChange, RemoteTabKey, RemoteWorkspace};
use crate::ui_primitives::AnimatedHoverExt as _;
use crate::ui_primitives::interface_style::{self, Shape};

pub(crate) const TAB_STRIP_HEIGHT: f32 = 38.;
pub(crate) const TAB_STRIP_EDGE: f32 = 6.;
const STRIP_END_PADDING: f32 = 10.;
const TAB_HEIGHT: f32 = TAB_STRIP_HEIGHT - TAB_STRIP_EDGE;
const TAB_RADIUS: f32 = TAB_HEIGHT / 2.;
const TAB_WIDTH: f32 = 240.;
const TAB_MIN_WIDTH: f32 = 80.;
const TAB_GAP: f32 = 4.;
const TAB_PADDING_X: f32 = 12.;
const TAB_ICON_GAP: f32 = 6.;
const ICON_CARD_WIDTH: f32 = 23.;
const ICON_CARD_HEIGHT: f32 = 18.;
const TAB_CLOSE_GAP: f32 = 4.;
const TAB_CLOSE_INSET: f32 = (TAB_HEIGHT - SIDEBAR_GLYPH_HOVER_SIZE) / 2.;
const TAB_CLOSE_ROOM: f32 = SIDEBAR_GLYPH_HOVER_SIZE + TAB_CLOSE_INSET - TAB_PADDING_X;
const DIVIDER_HEIGHT: f32 = 16.;
const DROP_EDGE: f32 = 10.;
const DROP_LINE_INSET: f32 = 6.;
const DROP_LINE_WIDTH: f32 = 2.;
const NEW_TAB_WIDTH: f32 = 44.;
const NEW_TAB_GLYPH: f32 = 40. / 3.;
const WORKSPACE_BUTTON_MAX_WIDTH: f32 = 200.;
const WORKSPACE_BUTTON_FROM_WINDOW: f32 = 800.;
const INACTIVE_WINDOW_TEXT: f32 = 0.5;
const SPRING_BLINK_AFTER: Duration = Duration::from_millis(330);
const SPRING_BLINK_STEP: Duration = Duration::from_millis(80);
const SPRING_OPEN_AFTER: Duration = Duration::from_millis(650);
const SWITCH_WORKSPACE_LABEL: &str = "Switch workspace";
const NEW_TAB_LABEL: &str = "New tab";

#[derive(Clone, Copy, Debug, PartialEq)]
struct SpringHover {
    tab_id: u64,
    since: Instant,
}

impl SpringHover {
    fn lit(self, now: Instant) -> bool {
        let held = now.saturating_duration_since(self.since);
        held.checked_sub(SPRING_BLINK_AFTER).is_none_or(|blinking| {
            (blinking.as_millis() / SPRING_BLINK_STEP.as_millis()).is_multiple_of(2)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RightSidebarHeader {
    pub(crate) holds_brand: bool,
    pub(crate) covers_controls: bool,
    pub(crate) brand_extent: f32,
    pub(crate) trailing: f32,
}

#[derive(Default)]
pub(crate) struct TabStrip {
    view: Option<Entity<TabStripView>>,
    scroll: ScrollHandle,
    revealed: Option<u64>,
    hovered: Option<u64>,
    spring: Option<(SpringHover, Task<()>)>,
    sidebar_open: bool,
    reserved_end: f32,
    window_width: f32,
    pub(crate) right_header: Option<RightSidebarHeader>,
}

impl TabStrip {
    pub(crate) fn sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    pub(crate) fn close_sidebar(&mut self) {
        self.sidebar_open = false;
    }
}

pub(crate) struct TabStripView {
    app: WeakEntity<PaneFlowApp>,
    clock: SpinnerClock,
    _app_changes: Subscription,
}

impl Render for TabStripView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let strip = self
            .app
            .update(cx, |app, cx| app.render_tab_strip(window, cx))
            .unwrap_or_else(|_| div().into_any_element());
        self.clock.sync(cx);
        if pane_fan::take_frame_wanted() {
            window.request_animation_frame();
        }
        strip
    }
}

#[derive(Clone, Copy)]
struct TabNeighbors {
    index: usize,
    last: bool,
    quiet: bool,
    quiet_before: bool,
}

impl TabNeighbors {
    fn divider_before(self) -> bool {
        self.index > 0 && self.quiet && self.quiet_before
    }

    fn divider_after(self) -> bool {
        self.last && self.quiet
    }
}

struct StripTab {
    name: String,
    id: u64,
    text: crate::tab_text::TabText,
    signals: tab_row::TabSignals,
    selected: bool,
    renaming: bool,
    muted: bool,
    offset: f32,
    lifted: bool,
    sprung: bool,
    window_active: bool,
}

fn transposed(position: Point<Pixels>) -> Point<Pixels> {
    point(position.y, position.x)
}

fn host_name() -> SharedString {
    static NAME: OnceLock<SharedString> = OnceLock::new();
    NAME.get_or_init(|| {
        gethostname::gethostname()
            .to_string_lossy()
            .into_owned()
            .into()
    })
    .clone()
}

impl PaneFlowApp {
    pub(crate) fn tab_placement(&self) -> TabPlacement {
        if self.settings_section.is_some() {
            TabPlacement::Left
        } else {
            self.cached_config.resolved_tab_placement()
        }
    }

    pub(super) fn tab_strip_shown(&self) -> bool {
        self.tab_placement().is_horizontal()
    }

    pub(crate) fn toggle_strip_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.tab_strip.sidebar_open {
            self.commit_rename(cx);
        }
        self.tab_strip.sidebar_open = !self.tab_strip.sidebar_open;
        cx.notify();
    }

    pub(crate) fn tab_strip_view(
        &mut self,
        window_width: f32,
        reserved_end: f32,
        cx: &mut Context<Self>,
    ) -> Entity<TabStripView> {
        let view = match &self.tab_strip.view {
            Some(view) => view.clone(),
            None => {
                let app = cx.entity();
                let view = cx.new(|cx| TabStripView {
                    app: app.downgrade(),
                    clock: SpinnerClock::default(),
                    _app_changes: cx.observe(&app, |_, _, cx| cx.notify()),
                });
                self.tab_strip.view = Some(view.clone());
                view
            }
        };
        let strip = &mut self.tab_strip;
        if strip.window_width != window_width || strip.reserved_end != reserved_end {
            strip.window_width = window_width;
            strip.reserved_end = reserved_end;
            view.update(cx, |_, cx| cx.notify());
        }
        view
    }

    pub(crate) fn render_strip_sidebar(
        &self,
        sidebar: gpui::AnyView,
        inset: gpui::Edges<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let width = self.sidebar_width();
        let fill = Hsla {
            a: 1.,
            ..ui.title_bar_color
        };
        let panel = div()
            .absolute()
            .left(px(inset.left))
            .top(px(inset.top))
            .bottom(px(inset.bottom))
            .w(px(width))
            .occlude()
            .debug_selector(|| "tab-strip-sidebar".into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.tab_strip.close_sidebar();
                    this.return_focus_to_active_pane(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                crate::settings::components::menu_surface_filled(div(), fill, ui)
                    .size_full()
                    .overflow_hidden()
                    .py(px(TAB_STRIP_EDGE))
                    .child(crate::ui_primitives::view_cache::cached_view(
                        sidebar,
                        view::SidebarView::cached_style(width),
                    )),
            );
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("tab-strip-sidebar-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.commit_rename(cx);
                        this.tab_strip.close_sidebar();
                        cx.notify();
                    })),
            )
            .child(crate::ui_primitives::menu_reveal(
                "tab-strip-sidebar-reveal",
                panel,
            ))
            .into_any_element()
    }

    fn render_tab_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        interface_style::with_rounded_shape(|| self.build_tab_strip(window, cx))
    }

    fn build_tab_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let placement = self.tab_placement();
        if !placement.is_horizontal() {
            return div().into_any_element();
        }
        pane_fan::begin_sidebar_frame(window.is_window_active());
        self.sync_sidebar_drop();
        if !cx.has_active_drag() {
            self.tab_strip.spring = None;
        }
        let ui = crate::theme::active_palette();
        let below = placement == TabPlacement::Below;
        let brand = self
            .title_bar
            .update(cx, |title_bar, cx| title_bar.render_brand(window, cx));
        let actions = self.render_strip_actions(ui, window, cx);
        let tabs = self.render_strip_tabs(ui, window, cx);
        let new_tab = self.render_strip_new_tab(ui, window, cx);
        if self.sidebar_tab_drag.is_animating(Instant::now()) {
            window.request_animation_frame();
        }
        div()
            .id("tab-strip")
            .debug_selector(|| "tab-strip".into())
            .size_full()
            .font_family("Geist")
            .flex()
            .flex_row()
            .map(|strip| {
                if below {
                    strip.pb(px(TAB_STRIP_EDGE))
                } else {
                    strip.pt(px(TAB_STRIP_EDGE))
                }
            })
            .pr(px(STRIP_END_PADDING.max(self.tab_strip.reserved_end)))
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<TabDrag>, _, cx| {
                    let drag = e.drag(cx).clone();
                    if this.drag_sidebar_tab(&drag, transposed(e.event.position)) {
                        cx.notify();
                    }
                }),
            )
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<PaneDrag>, window, cx| {
                    this.spring_strip_tab(e.bounds, e.event.position, window, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<SurfaceDrag>, window, cx| {
                    this.spring_strip_tab(e.bounds, e.event.position, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .occlude()
                    .child(brand)
                    .children(actions),
            )
            .children(tabs)
            .child(new_tab)
            .child(Self::render_strip_release_listener(cx))
            .child(
                div()
                    .id("tab-strip-space")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(below, |space| {
                        space
                            .window_control_area(WindowControlArea::Drag)
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                crate::window_chrome::csd::start_title_bar_move(window);
                            })
                    }),
            )
            .into_any_element()
    }

    fn render_strip_release_listener(cx: &mut Context<Self>) -> AnyElement {
        let app = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = app.update(cx, |app, cx| app.release_sidebar_tab(window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    fn render_strip_actions(
        &self,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::with_capacity(3);
        if self.cached_config.notifications.tab_activity_enabled() {
            actions.push(self.render_strip_activity_button(ui, cx));
        }
        actions.push(self.render_sidebar_command_palette_button(ui, cx));
        actions.push(self.render_strip_workspace_button(ui, window, cx));
        actions
    }

    fn render_strip_activity_button(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self.tab_strip.sidebar_open && self.activity_view_open();
        let group = "tab-strip-activity-group";
        sidebar_header_button("tab-strip-activity", group, shown)
            .role(Role::Button)
            .aria_label(SHOW_ACTIVITY_LABEL)
            .aria_expanded(shown)
            .delayed_tooltip(crate::ui_primitives::text_tooltip(SHOW_ACTIVITY_LABEL))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                if !this.activity_view_open() {
                    this.toggle_activity_view(cx);
                }
                this.toggle_strip_sidebar(cx);
            }))
            .child(sidebar_header_glyph(
                SHOW_ACTIVITY_ICON,
                group,
                if shown {
                    ui.text_color
                } else {
                    sidebar_header_soft_ink(ui)
                },
                ui.text_color,
            ))
            .into_any_element()
    }

    fn onboarding_fills_the_panel(&self, cx: &gpui::App) -> bool {
        self.onboarding_placement(cx) == Some(crate::app::onboarding::Placement::WholePanel)
    }

    fn render_strip_workspace_button(
        &self,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = "tab-strip-workspace-group";
        let open = self.command_palette_open;
        let press = cx.listener(|this, _: &ClickEvent, window, cx| {
            this.open_workspace_switcher(window, cx);
        });
        let onboarding = self.onboarding_fills_the_panel(cx);
        let elsewhere = self
            .remote_hosts
            .shown()
            .and_then(|at| self.remote_hosts.names(&at));
        let (icon, title) = if onboarding {
            (
                "icons/gallery-vertical-end.svg",
                Some(SharedString::from("Onboarding")),
            )
        } else {
            let title = match &elsewhere {
                Some((_, title)) => Some(SharedString::from(title.clone())),
                None => self
                    .active_workspace()
                    .map(|ws| SharedString::from(ws.sidebar_title().to_owned())),
            };
            ("icons/folder-open.svg", title)
        };
        let named = title.filter(|_| self.tab_strip.window_width >= WORKSPACE_BUTTON_FROM_WINDOW);
        let Some(name) = named else {
            return sidebar_palette_button("tab-strip-workspace", group, icon, open, ui)
                .role(Role::Button)
                .aria_label(SWITCH_WORKSPACE_LABEL)
                .delayed_tooltip(crate::ui_primitives::text_tooltip(SWITCH_WORKSPACE_LABEL))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_activate(press)
                .into_any_element();
        };
        let host = (!onboarding)
            .then(|| elsewhere.map_or_else(host_name, |(host, _)| SharedString::from(host)));
        let strength = if window.is_window_active() {
            1.
        } else {
            INACTIVE_WINDOW_TEXT
        };
        let ink = move |alpha: f32| ui.text_color.opacity(alpha * strength);
        let (title_rest, host_rest) = (0.7, 0.5);
        let label = host.as_ref().map_or_else(
            || format!("{SWITCH_WORKSPACE_LABEL} ({name})"),
            |host| format!("{SWITCH_WORKSPACE_LABEL} ({name} on {host})"),
        );
        div()
            .id("tab-strip-workspace")
            .debug_selector(|| "tab-strip-workspace".into())
            .when(!open, |button| button.group(group))
            .relative()
            .flex_none()
            .max_w(px(WORKSPACE_BUTTON_MAX_WIDTH))
            .h_full()
            .px(px(9.))
            .gap(px(6.))
            .flex()
            .items_center()
            .rounded(px(TAB_RADIUS))
            .when(!open, |button| {
                button.hover(move |button| button.bg(ui.surface_hover_color))
            })
            .role(Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(press)
            .child(
                svg()
                    .path(icon)
                    .flex_none()
                    .size(px(NEW_TAB_GLYPH))
                    .text_color(ink(title_rest))
                    .group_hover(group, move |icon| icon.text_color(ink(1.))),
            )
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink(title_rest))
                            .group_hover(group, move |line| line.text_color(ink(1.)))
                            .child(name),
                    )
                    .children(host.map(|host| {
                        div()
                            .truncate()
                            .text_size(px(10.))
                            .line_height(px(13.))
                            .text_color(ink(host_rest))
                            .group_hover(group, move |line| line.text_color(ink(0.7)))
                            .child(host)
                    })),
            )
            .into_any_element()
    }

    fn render_strip_new_tab(
        &self,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strength = if window.is_window_active() {
            1.
        } else {
            INACTIVE_WINDOW_TEXT
        };
        let tooltip = self.shortcut_for_action("new_tab").map_or_else(
            || NEW_TAB_LABEL.to_owned(),
            |key| format!("{NEW_TAB_LABEL}  {key}"),
        );
        let inactive = (!self.remote_hosts.active() && self.shown_workspace_idx().is_none())
            || self.onboarding_fills_the_panel(cx);
        let group = "tab-strip-new-tab-group";
        div()
            .flex_none()
            .w(px(NEW_TAB_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                sidebar_header_button("tab-strip-new-tab", group, false)
                    .occlude()
                    .when(inactive, |button| button.opacity(0.4))
                    .role(Role::Button)
                    .aria_label(NEW_TAB_LABEL)
                    .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if !this.onboarding_fills_the_panel(cx) {
                            this.handle_new_tab(&crate::NewTab, window, cx);
                        }
                    }))
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .flex_none()
                            .size(px(NEW_TAB_GLYPH))
                            .text_color(ui.text_muted_color.opacity(strength))
                            .group_hover(group, move |icon| {
                                icon.text_color(ui.text_color.opacity(strength))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_strip_tabs(
        &mut self,
        ui: crate::theme::ColorPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.onboarding_fills_the_panel(cx) {
            return Some(self.render_strip_onboarding_tab(ui, window, cx));
        }
        let at = self.remote_hosts.shown();
        let (ids, active): (Vec<u64>, usize) = match &at {
            Some(at) => {
                let (_, layout) = self.remote_hosts.layout_at(at)?;
                let ids = layout
                    .tabs
                    .iter()
                    .map(|tab| RemoteTabKey::of(at, tab.id).id(0))
                    .collect();
                (ids, layout.active_tab)
            }
            None => {
                let ws = self.active_workspace()?;
                let ids = ws.tabs().iter().map(|tab| tab.id).collect();
                (ids, ws.active_tab_idx())
            }
        };
        let ws_idx = self.shown_workspace_idx();
        let active_id = ids.get(active).copied();
        if self.tab_strip.revealed != active_id {
            self.tab_strip.revealed = active_id;
            self.tab_strip.scroll.scroll_to_item(active);
        }
        let hovered = self.tab_strip.hovered;
        let quiet = |index: usize| index != active && hovered != ids.get(index).copied();
        let window_active = window.is_window_active();
        let tabs: Vec<AnyElement> = (0..ids.len())
            .filter_map(|index| {
                let neighbors = TabNeighbors {
                    index,
                    last: index + 1 == ids.len(),
                    quiet: quiet(index),
                    quiet_before: index.checked_sub(1).is_some_and(quiet),
                };
                match &at {
                    Some(at) => self.render_remote_strip_tab(at, neighbors, window_active, ui, cx),
                    None => Some(self.render_strip_tab(ws_idx?, neighbors, window_active, ui, cx)),
                }
            })
            .collect();
        Some(
            div()
                .id("tab-strip-tabs")
                .debug_selector(|| "tab-strip-tabs".into())
                .role(Role::TabList)
                .aria_label("Tabs")
                .occlude()
                .flex_initial()
                .min_w_0()
                .h_full()
                .ml(px(TAB_GAP))
                .flex()
                .flex_row()
                .gap(px(TAB_GAP))
                .overflow_x_scroll()
                .track_scroll(&self.tab_strip.scroll)
                .children(tabs)
                .into_any_element(),
        )
    }

    fn strip_tab_shape(&self) -> Shape {
        self.cached_config
            .sidebar_tab_style
            .unwrap_or_else(|| self.cached_config.resolved_interface_style())
            .into()
    }

    fn render_strip_onboarding_tab(
        &self,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = crate::app::onboarding::greeting();
        let tab_shape = self.strip_tab_shape();
        let glass = self.cached_config.glass_panes_enabled();
        let ink = ui.text_color.opacity(if window.is_window_active() {
            1.
        } else {
            INACTIVE_WINDOW_TEXT
        });
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.close_onboarding(cx);
        });
        let tab = div()
            .id("strip-onboarding-tab")
            .debug_selector(|| "strip-onboarding-tab".into())
            .relative()
            .size_full()
            .px(px(TAB_PADDING_X))
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(true)
            .animated_hover_element(move |tab, reveal| {
                let content = div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap(px(TAB_ICON_GAP))
                    .child(crate::pane_group::paneflow_badge(
                        ui.is_light(),
                        gpui::size(px(ICON_CARD_WIDTH), px(ICON_CARD_HEIGHT)),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
                            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .text_color(ink)
                            .child(title),
                    )
                    .child(div().flex_none().w(px(TAB_CLOSE_ROOM * reveal)));
                let button = (reveal > 0.).then(|| {
                    strip_close_button("strip-tab-close-onboarding".into(), reveal, ui, close)
                });
                tab.extend(
                    [
                        interface_style::scoped(tab_shape, || sidebar_tab_surface(ui, glass)),
                        content.into_any_element(),
                    ]
                    .into_iter()
                    .chain(button),
                );
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);
        div()
            .id("tab-strip-tabs")
            .role(Role::TabList)
            .aria_label("Tabs")
            .occlude()
            .flex_initial()
            .w(px(TAB_WIDTH))
            .min_w(px(TAB_MIN_WIDTH))
            .h_full()
            .ml(px(TAB_GAP))
            .child(tab)
            .into_any_element()
    }

    fn render_strip_tab(
        &self,
        ws_idx: usize,
        neighbors: TabNeighbors,
        window_active: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_idx = neighbors.index;
        let ws = &self.workspaces[ws_idx];
        let ws_id = ws.id;
        let tab = &ws.tabs()[tab_idx];
        let tab_id = tab.id;
        let key = TabKey {
            workspace_id: ws_id,
            tab_id,
        };
        let selected = tab_idx == ws.active_tab_idx();
        let renaming = self.renaming_tab == Some(key) && !self.tab_strip.sidebar_open;
        let text = self.tab_text(tab, cx);
        let signals = self.tab_signals(tab, cx);
        let now = Instant::now();
        let (offset, lifted) = if self.tab_strip.sidebar_open {
            (0., false)
        } else {
            self.sidebar_tab_drag
                .row_offset(tab_id, cx.has_active_drag(), now)
        };
        let close = cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if let Some((ws_idx, tab_idx)) = this.sidebar_tab_position(tab_id) {
                this.commit_rename(cx);
                this.close_workspace_tab(ws_idx, tab_idx, window, cx);
            }
        });
        let sprung = self
            .tab_strip
            .spring
            .as_ref()
            .is_some_and(|(spring, _)| spring.tab_id == tab_id && spring.lit(now));
        let face = StripTab {
            name: tab_id.to_string(),
            id: tab_id,
            text,
            signals,
            selected,
            renaming,
            muted: tab.muted,
            offset,
            lifted,
            sprung,
            window_active,
        };
        let card = |shell| {
            if renaming {
                shell
            } else {
                self.with_tab_card(shell, tab_hover_card::CardKey::Strip(key))
            }
        };
        let dress = |shell: Stateful<gpui::Div>| {
            let drag = TabDrag {
                workspace_id: ws_id,
                tab_id,
            };
            drag_row::drags_a_tab(kept_from_the_bar(card(shell)), drag, transposed, cx)
                .on_activate(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    let Some((ws_idx, tab_idx)) = this.sidebar_tab_position(tab_id) else {
                        return;
                    };
                    if matches!(e, ClickEvent::Mouse(m) if m.down.click_count == 2) {
                        this.begin_tab_rename(ws_idx, tab_idx, cx);
                    } else {
                        this.select_workspace_tab(ws_idx, tab_idx, window, cx);
                    }
                    cx.notify();
                }))
                .on_aux_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if e.is_right_click()
                        && let Some(position) = e.mouse_position()
                    {
                        cx.stop_propagation();
                        this.open_strip_tab_menu(key, position, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                    if this.renaming_tab != Some(key) {
                        return;
                    }
                    match e.keystroke.key.as_str() {
                        "enter" => this.commit_rename(cx),
                        "escape" => this.renaming_tab = None,
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
        };
        let body = self.render_strip_tab_face(face, ui, dress, close);

        let measured = !self.tab_strip.sidebar_open;
        strip_slot(&tab_id.to_string(), tab_id, neighbors, ui, cx)
            .child(body)
            .when(cx.has_active_drag(), |slot| {
                let slot = slot.child(self.render_strip_drop_zone(ws_idx, tab_idx, false, ui, cx));
                if neighbors.last {
                    slot.child(self.render_strip_drop_zone(ws_idx, tab_idx + 1, true, ui, cx))
                } else {
                    slot
                }
            })
            .when(measured, |slot| {
                slot.child(measured_strip_tab(tab_id, tab_idx == 0, cx))
            })
            .into_any_element()
    }

    fn render_strip_tab_face(
        &self,
        tab: StripTab,
        ui: crate::theme::ColorPalette,
        dress: impl FnOnce(Stateful<gpui::Div>) -> Stateful<gpui::Div>,
        close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> AnyElement {
        let StripTab {
            name,
            id,
            text,
            signals,
            selected,
            renaming,
            muted,
            offset,
            lifted,
            sprung,
            window_active,
        } = tab;
        let notifications = self.cached_config.notifications;
        let light = ui.background.l > 0.5;
        let (card_width, card_height) = (ICON_CARD_WIDTH, ICON_CARD_HEIGHT);
        let icon = (self.cached_config.sidebar_show.agent_icons_enabled()
            && !signals.fan_panes.is_empty())
        .then(|| {
            pane_fan::render_pane_fan(
                id,
                &signals.fan_panes,
                pane_fan::FanAlert::of(signals.state),
                pane_fan::FanStyle {
                    layout: pane_fan::FanLayout::Row {
                        width: card_width,
                        height: card_height,
                    },
                    light,
                    needs_input: crate::app::constants::status_blocked_color(),
                    errored: ui.danger_color,
                    finished: crate::app::constants::status_done_color(),
                    working: None,
                    dot_ring: if light { gpui::white() } else { ui.background },
                    on_screen: selected,
                    animated: notifications.animate_blocked_tabs_enabled(),
                    flagged: self.cached_config.sidebar_show.status_cards_enabled(),
                    lifted,
                },
            )
        });
        let tab_shape = self.strip_tab_shape();
        let glass = self.cached_config.glass_panes_enabled();
        let group = SharedString::from(format!("strip-tab-group-{name}"));
        let strength = if window_active {
            1.
        } else {
            INACTIVE_WINDOW_TEXT
        };
        let hovered_ink = ui.text_color.opacity(strength);
        let ink = if selected {
            hovered_ink
        } else {
            ui.text_muted_color.opacity(strength)
        };
        let title_name = name.clone();
        let title = if renaming {
            self.inline_rename_field(ui)
        } else {
            div()
                .debug_selector(move || format!("strip-tab-title-{title_name}"))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .text_color(ink)
                .group_hover(group.clone(), move |title| title.text_color(hovered_ink))
                .child(
                    gpui::StyledText::new(text.shown.clone())
                        .with_highlights(tab_row::tab_title_highlights(&text, "")),
                )
        };
        let working = signals.state == crate::pane_state::PaneState::Working;
        let muted_mark = muted && !working;
        let look = loader::LoaderLook::of(&self.cached_config);
        let loader_color = look.color(loader::shared_accent(signals.working_agents), ink);
        if working {
            loader::ask_for_clock(look.style);
        }
        let status_room = if working || muted_mark {
            tab_row::tab_row_status_slot_width()
        } else {
            0.
        };
        let hover_fill = sidebar_row_hover_color();
        let raised = selected && !renaming;
        let raw = SharedString::from(text.raw.clone());

        let shell_name = format!("strip-tab-{name}");
        let close_name = SharedString::from(format!("strip-tab-close-{name}"));
        let shell = div()
            .id(SharedString::from(shell_name.clone()))
            .debug_selector(move || shell_name)
            .group(group)
            .relative()
            .size_full()
            .px(px(TAB_PADDING_X))
            .flex()
            .flex_row()
            .items_center()
            .role(Role::Tab)
            .aria_label(raw)
            .aria_selected(selected)
            .aria_description(SIDEBAR_ROW_MENU_HINT)
            .map(dress)
            .when(sprung, |shell| {
                shell.child(interface_style::scoped(tab_shape, || {
                    sidebar_tab_fill(hover_fill)
                }))
            })
            .animated_hover_element(move |tab, reveal| {
                let room = status_room.max(TAB_CLOSE_ROOM * reveal);
                let status = if working {
                    Some(loader::render_loader(
                        look.style,
                        loader_color.opacity(1. - reveal),
                    ))
                } else {
                    muted_mark.then(|| {
                        svg()
                            .flex_none()
                            .path("icons/volume-x.svg")
                            .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                            .text_color(ink.opacity(1. - reveal))
                            .into_any_element()
                    })
                };
                let content = div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(icon.map(|icon| div().flex_none().mr(px(TAB_ICON_GAP)).child(icon)))
                    .child(title)
                    .when(room > 0., |row| {
                        row.child(
                            div()
                                .flex_none()
                                .ml(px(TAB_CLOSE_GAP))
                                .w(px(room))
                                .flex()
                                .justify_center()
                                .children(status),
                        )
                    });
                let hover = (!raised && !renaming && reveal > 0.).then(|| {
                    interface_style::scoped(tab_shape, || {
                        sidebar_tab_fill(hover_fill.opacity(reveal))
                    })
                });
                let button =
                    (reveal > 0.).then(|| strip_close_button(close_name, reveal, ui, close));
                tab.extend(
                    hover
                        .into_iter()
                        .chain([content.into_any_element()])
                        .chain(button),
                );
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);

        let body = div()
            .relative()
            .left(px(offset))
            .size_full()
            .child(
                div()
                    .id(SharedString::from(format!("strip-tab-raise-{name}")))
                    .absolute()
                    .inset_0()
                    .animated_toggle(raised, move |card, lift| {
                        card.style().opacity(lift);
                        if lift > 0. {
                            card.extend([interface_style::scoped(tab_shape, || {
                                sidebar_tab_surface(ui, glass)
                            })]);
                        }
                    })
                    .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic),
            )
            .child(shell);
        if lifted {
            gpui::deferred(body)
                .with_priority(tab_drag::LIFTED_ROW_LAYER)
                .into_any_element()
        } else {
            body.into_any_element()
        }
    }

    fn render_remote_strip_tab(
        &self,
        at: &RemoteWorkspace,
        neighbors: TabNeighbors,
        window_active: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (item, layout) = self.remote_hosts.layout_at(at)?;
        let tab = layout.tabs.get(neighbors.index)?;
        let tab_id = tab.id;
        let key = RemoteTabKey::of(at, tab_id);
        let name = format!("{}-{}", at.host, tab_id.get());
        let renaming = self.remote_rows.renames_tab(at, tab_id) && !self.tab_strip.sidebar_open;
        let id = key.id(0);
        let measured = !self.tab_strip.sidebar_open;
        let (offset, lifted) = if measured {
            self.sidebar_tab_drag
                .row_offset(id, cx.has_active_drag(), Instant::now())
        } else {
            (0., false)
        };
        let can_move = item.is_live();
        let face = StripTab {
            name: name.clone(),
            id,
            text: remote_rows::remote_tab_text(
                item,
                tab,
                crate::pane_text::prefer_generated_titles(cx),
            ),
            signals: self.remote_signals(item, at, tab, cx),
            selected: neighbors.index == layout.active_tab,
            renaming,
            muted: tab.extras.muted,
            offset,
            lifted,
            sprung: false,
            window_active,
        };
        let closed = at.clone();
        let close = cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.commit_rename(cx);
            this.change_remote(&closed, RemoteChange::CloseTab(tab_id), cx);
        });
        let dress = |shell: Stateful<gpui::Div>| {
            let shell = if renaming {
                shell
            } else {
                self.with_tab_card(shell, tab_hover_card::CardKey::RemoteStrip(key))
            };
            let shell = kept_from_the_bar(shell);
            let shell = if can_move {
                let drag = TabDrag {
                    workspace_id: at.id(),
                    tab_id: id,
                };
                drag_row::drags_a_tab(shell, drag, transposed, cx)
            } else {
                shell
            };
            remote_rows::remote_tab_gestures(shell, at, tab_id, cx)
        };
        let body = self.render_strip_tab_face(face, ui, dress, close);
        Some(
            strip_slot(&name, id, neighbors, ui, cx)
                .child(body)
                .when(measured, |slot| {
                    slot.child(measured_strip_tab(id, neighbors.index == 0, cx))
                })
                .into_any_element(),
        )
    }

    fn render_strip_drop_zone(
        &self,
        ws_idx: usize,
        at: usize,
        trailing: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("strip-drop-{at}"));
        let accent = ui.accent_color;
        let zone = div()
            .id(group.clone())
            .group(group.clone())
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(TAB_GAP + 2. * DROP_EDGE))
            .py(px(DROP_LINE_INSET))
            .flex()
            .justify_center()
            .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
                this.move_pane_to_new_tab(drag.pane_id, ws_idx, at, window, cx);
            }))
            .on_drop(cx.listener(move |this, drag: &SurfaceDrag, window, cx| {
                this.move_surface_to_new_tab(drag, ws_idx, at, window, cx);
            }))
            .child(
                div()
                    .w(px(DROP_LINE_WIDTH))
                    .h_full()
                    .rounded(px(DROP_LINE_WIDTH / 2.))
                    .group_drag_over::<PaneDrag>(group.clone(), move |line| line.bg(accent))
                    .group_drag_over::<SurfaceDrag>(group, move |line| line.bg(accent)),
            );
        let outside = px(-(TAB_GAP / 2. + DROP_EDGE));
        if trailing {
            zone.right(outside).into_any_element()
        } else {
            zone.left(outside).into_any_element()
        }
    }

    fn open_strip_tab_menu(
        &mut self,
        tab: TabKey,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        self.dismiss_transient_surfaces();
        self.tab_menu_open = Some(crate::TabContextMenu { tab, position });
        if let Some((ws_idx, _)) = tab.resolve(&self.workspaces) {
            self.spawn_worktree_listing(ws_idx, cx);
        }
        cx.notify();
    }

    fn spring_strip_tab(
        &mut self,
        strip: gpui::Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over = self
            .active_workspace()
            .filter(|_| strip.contains(&position))
            .and_then(|ws| {
                self.sidebar_tab_drag.tab_under(
                    ws.tabs().iter().map(|tab| tab.id),
                    f32::from(position.x),
                    DROP_EDGE,
                )
            });
        let held = self.tab_strip.spring.as_ref().map(|(held, _)| held.tab_id);
        if held == over {
            return;
        }
        self.tab_strip.spring = over.map(|tab_id| {
            let spring = SpringHover {
                tab_id,
                since: Instant::now(),
            };
            (spring, Self::spring_ticker(tab_id, window, cx))
        });
        cx.notify();
    }

    fn spring_ticker(tab_id: u64, window: &Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let mut held = Duration::ZERO;
            let mut step = SPRING_BLINK_AFTER;
            while held < SPRING_OPEN_AFTER {
                cx.background_executor().timer(step).await;
                held += step;
                step = SPRING_BLINK_STEP.min(SPRING_OPEN_AFTER.saturating_sub(held));
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if cx.has_active_drag()
                    && let Some((ws_idx, tab_idx)) = this.sidebar_tab_position(tab_id)
                    && this.workspaces[ws_idx].active_tab_idx() != tab_idx
                {
                    this.select_workspace_tab(ws_idx, tab_idx, window, cx);
                }
            });
        })
    }
}

fn kept_from_the_bar(tab: Stateful<gpui::Div>) -> Stateful<gpui::Div> {
    tab.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn measured_strip_tab(
    tab: u64,
    first: bool,
    cx: &Context<PaneFlowApp>,
) -> impl IntoElement + use<> {
    let app = cx.weak_entity();
    canvas(
        move |bounds, _, cx| {
            let _ = app.update(cx, |this, _| {
                if first {
                    this.sidebar_tab_drag.drops.clear_groups();
                }
                this.sidebar_tab_drag.record_rect(
                    tab,
                    RowRect {
                        top: f32::from(bounds.origin.x),
                        height: f32::from(bounds.size.width),
                    },
                );
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn strip_slot(
    name: &str,
    id: u64,
    neighbors: TabNeighbors,
    ui: crate::theme::ColorPalette,
    cx: &Context<PaneFlowApp>,
) -> Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("strip-slot-{name}")))
        .relative()
        .flex_initial()
        .w(px(TAB_WIDTH))
        .min_w(px(TAB_MIN_WIDTH))
        .h_full()
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            let strip = &mut this.tab_strip;
            if *hovered {
                strip.hovered = Some(id);
            } else if strip.hovered == Some(id) {
                strip.hovered = None;
            }
            cx.notify();
        }))
        .when(neighbors.divider_before(), |slot| {
            slot.child(strip_divider(ui).left_0())
        })
        .when(neighbors.divider_after(), |slot| {
            slot.child(strip_divider(ui).right_0())
        })
}

fn strip_divider(ui: crate::theme::ColorPalette) -> gpui::Div {
    div()
        .absolute()
        .top(px((TAB_HEIGHT - DIVIDER_HEIGHT) / 2.))
        .w(px(1.))
        .h(px(DIVIDER_HEIGHT))
        .bg(ui.divider_color)
}

fn strip_close_button(
    name: SharedString,
    reveal: f32,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    sidebar_glyph_button(name, "icons/close.svg", "Close tab".into(), ui, on_press)
        .absolute()
        .right(px(TAB_CLOSE_INSET))
        .top(px(TAB_CLOSE_INSET))
        .opacity(reveal)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_divider_stands_only_between_two_quiet_tabs_and_after_the_last_one() {
        let neighbors = |index, last, quiet, quiet_before| TabNeighbors {
            index,
            last,
            quiet,
            quiet_before,
        };
        assert!(!neighbors(0, false, true, false).divider_before());
        assert!(neighbors(1, false, true, true).divider_before());
        assert!(!neighbors(1, false, true, false).divider_before());
        assert!(!neighbors(1, false, false, true).divider_before());
        assert!(!neighbors(1, false, true, true).divider_after());
        assert!(neighbors(2, true, true, true).divider_after());
        assert!(!neighbors(2, true, false, true).divider_after());
    }

    #[test]
    fn a_tab_under_a_dragged_pane_lights_up_then_blinks() {
        let since = Instant::now();
        let spring = SpringHover { tab_id: 1, since };
        let lit = |ms| spring.lit(since + Duration::from_millis(ms));
        assert!(lit(0) && lit(329));
        assert!(lit(340));
        assert!(!lit(420));
        assert!(lit(500));
    }
}
