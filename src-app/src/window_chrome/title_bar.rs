use crate::ui_primitives::AccessibleControlExt;
use crate::ui_primitives::TooltipDelayExt as _;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Decorations, EventEmitter, IntoElement, MouseButton, Render, Styled,
    Window, WindowControlArea, div, prelude::*, px, svg,
};

use crate::{
    app::constants::{SIDEBAR_WIDTH, TITLE_BAR_CONTROL_SIZE, TITLE_BAR_EDGE_INSET},
    ui_primitives::{
        BODY, BODY_EMPHASIS, ROW_RADIUS, brand_gradient::brand_gradient_fill, comet_spinner,
        squircle_skin,
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BrandHome {
    #[default]
    TitleBar,
    RightSidebar,
    TabStrip,
}

pub struct TitleBar {
    should_move: bool,
    pub(crate) brand_home: BrandHome,
    pub(crate) menu_anchor_y: Option<gpui::Pixels>,
    pub workspace_name: Option<String>,
    pub app_icon_share: f32,
    pub sidebar_hidden_share: f32,
    pub panes_beside_menu: bool,
    pub diff_dock_open: Option<bool>,
    pub left_rail_width: f32,
    pub compact_rail_width: Option<f32>,
    pub main_menu_open: bool,
    pub update_pill: Option<UpdatePill>,
    pub cockpit: bool,
    pub cockpit_material_active: bool,
    pub detached: bool,
    pub brand_extent: Rc<Cell<f32>>,
    pub trailing_origin: Rc<Cell<f32>>,
    main_menu_trigger_center: Rc<Cell<f32>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemPackageKind {
    RpmOstree,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdatePill {
    Checking,
    UpToDate,
    CheckFailed,
    Available(String),
    Downloading,
    Installing,
    ReadyToRestart,
    Restarting,
    InstallFailed,
    SystemManaged(SystemPackageKind),
}

const UPDATE_PILL_GLYPH: gpui::Pixels = px(12.);
const UPDATE_PILL_GAP: gpui::Pixels = px(5.);

impl TitleBar {
    fn render_update_pill(
        &self,
        ui: crate::theme::ColorPalette,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let pill = self.update_pill.clone()?;
        let white = gpui::white();
        let (label, fill, ink): (String, Option<gpui::Hsla>, gpui::Hsla) = match &pill {
            UpdatePill::Checking => (
                "Checking for updates…".to_string(),
                Some(ui.surface_hover_color),
                ui.text_color,
            ),
            UpdatePill::UpToDate => (
                "Paneflow is up to date".to_string(),
                Some(ui.added_color.opacity(0.12)),
                ui.added_color,
            ),
            UpdatePill::CheckFailed => (
                "Retry update check".to_string(),
                Some(ui.deleted_color.opacity(0.12)),
                ui.deleted_color,
            ),
            UpdatePill::Available(version) => (format!("v{version} available"), None, white),
            UpdatePill::Downloading => (
                "Downloading update…".to_string(),
                Some(ui.surface_hover_color),
                ui.text_color,
            ),
            UpdatePill::Installing => (
                "Installing update…".to_string(),
                Some(ui.surface_hover_color),
                ui.text_color,
            ),
            UpdatePill::ReadyToRestart | UpdatePill::Restarting => {
                ("Restart to update".to_string(), None, white)
            }
            UpdatePill::InstallFailed => (
                "Retry update".to_string(),
                Some(ui.deleted_color.opacity(0.12)),
                ui.deleted_color,
            ),
            UpdatePill::SystemManaged(SystemPackageKind::RpmOstree) => (
                "Update via rpm-ostree".to_string(),
                Some(ui.surface_hover_color),
                ui.text_color,
            ),
            UpdatePill::SystemManaged(SystemPackageKind::Other) => (
                "Update via package manager".to_string(),
                Some(ui.surface_hover_color),
                ui.text_color,
            ),
        };

        let interactive = matches!(
            &pill,
            UpdatePill::Available(_)
                | UpdatePill::ReadyToRestart
                | UpdatePill::CheckFailed
                | UpdatePill::InstallFailed
                | UpdatePill::SystemManaged(_)
        );
        let shell = div()
            .id("update-pill")
            .ml_auto()
            .mr_2()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(UPDATE_PILL_GAP)
            .text_color(ink)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        #[cfg(test)]
        let shell = shell.debug_selector(|| "update-pill".into());
        let label = gpui::SharedString::from(label);
        let text = gpui::StyledText::new(label.clone());
        let element = match fill {
            Some(fill) => squircle_skin(
                shell
                    .px(px(10.))
                    .h(px(24.))
                    .text_size(BODY)
                    .font_weight(gpui::FontWeight::MEDIUM),
                "update-pill-group",
                ROW_RADIUS,
                Some(fill),
                None,
            ),
            None => shell
                .relative()
                .when(interactive, |button| {
                    button.active(|style| style.opacity(0.75))
                })
                .px(px(24.))
                .h(px(28.))
                .text_size(BODY_EMPHASIS)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(brand_gradient_fill(ROW_RADIUS))
                .child(crate::app::star_prompt::stars(
                    "update-pill-stars-start",
                    text.layout().clone(),
                    UPDATE_PILL_GLYPH + UPDATE_PILL_GAP,
                    window,
                    cx,
                )),
        }
        .when(interactive, |button| {
            button.child(crate::ui_primitives::button_hover_on_fill())
        });

        let icon = |path: &'static str, color: gpui::Hsla| {
            svg()
                .size(UPDATE_PILL_GLYPH)
                .flex_none()
                .path(path)
                .text_color(color)
                .into_any_element()
        };
        let glyph = match &pill {
            UpdatePill::Checking
            | UpdatePill::Downloading
            | UpdatePill::Installing
            | UpdatePill::Restarting => Some(comet_spinner(UPDATE_PILL_GLYPH, ink)),
            UpdatePill::Available(_) => Some(icon("icons/download.svg", ink)),
            UpdatePill::ReadyToRestart => Some(icon("icons/refresh.svg", ink)),
            UpdatePill::SystemManaged(_) => Some(icon("icons/tool.svg", ui.text_muted_color)),
            UpdatePill::CheckFailed | UpdatePill::InstallFailed => {
                Some(icon("icons/triangle-alert.svg", ink))
            }
            UpdatePill::UpToDate => None,
        };
        let element = element.children(glyph).child(text);

        let element = match pill {
            UpdatePill::Available(_)
            | UpdatePill::ReadyToRestart
            | UpdatePill::InstallFailed
            | UpdatePill::SystemManaged(_) => element
                .role(gpui::accesskit::Role::Button)
                .aria_label(label)
                .on_activate(move |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(crate::StartSelfUpdate), cx);
                })
                .into_any_element(),
            UpdatePill::CheckFailed => element
                .role(gpui::accesskit::Role::Button)
                .aria_label(label)
                .on_activate(move |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(crate::CheckForUpdates), cx);
                })
                .into_any_element(),
            UpdatePill::Checking | UpdatePill::Downloading | UpdatePill::Installing => {
                element.opacity(0.7).into_any_element()
            }
            UpdatePill::UpToDate | UpdatePill::Restarting => element.into_any_element(),
        };
        Some(element)
    }

    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            should_move: false,
            brand_home: BrandHome::default(),
            menu_anchor_y: None,
            workspace_name: None,
            app_icon_share: 1.,
            sidebar_hidden_share: 0.,
            panes_beside_menu: false,
            diff_dock_open: None,
            left_rail_width: SIDEBAR_WIDTH,
            compact_rail_width: None,
            main_menu_open: false,
            update_pill: None,
            cockpit: false,
            cockpit_material_active: !cfg!(target_os = "windows"),
            detached: false,
            brand_extent: Rc::default(),
            trailing_origin: Rc::default(),
            main_menu_trigger_center: Rc::default(),
        }
    }

    fn render_main_menu_trigger(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> crate::ui_primitives::AnimatedHover {
        let toggle_main_menu_handle = cx.entity().downgrade();
        let was_open = self.main_menu_open;
        title_bar_menu_trigger(
            "title-bar-main-menu-trigger",
            MAIN_MENU_LABEL,
            was_open,
            self.main_menu_trigger_center.clone(),
            self.menu_anchor_y
                .unwrap_or_else(|| crate::app::constants::title_bar_height(window.rem_size())),
            move |anchor, cx| {
                if let Some(entity) = toggle_main_menu_handle.upgrade() {
                    entity.update(cx, |_this, cx| {
                        cx.emit(TitleBarEvent::ToggleMainMenu { anchor, was_open });
                    });
                }
            },
        )
    }

    pub(crate) fn render_brand(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(rail_width) = self.compact_rail_width {
            return div()
                .flex_none()
                .pl(px(compact_menu_left(rail_width, window)))
                .child(self.render_main_menu_trigger(window, cx))
                .into_any_element();
        }
        let (app_icon_share, hidden_share) = match self.brand_home {
            BrandHome::TitleBar => (
                self.app_icon_share.clamp(0., 1.),
                self.sidebar_hidden_share.clamp(0., 1.),
            ),
            BrandHome::RightSidebar => (1., 0.),
            BrandHome::TabStrip => (1., 1.),
        };
        let ruled = self.panes_beside_menu || self.brand_home == BrandHome::TabStrip;
        let brand_pl = match self.brand_home {
            BrandHome::TitleBar => traffic_lights_extent(window).unwrap_or_else(|| {
                (TITLE_BAR_EDGE_INSET
                    + (LONE_MENU_EDGE_INSET - TITLE_BAR_EDGE_INSET) * hidden_share)
                    .round()
            }),
            BrandHome::RightSidebar => TITLE_BAR_EDGE_INSET,
            BrandHome::TabStrip if self.menu_anchor_y.is_none() => {
                traffic_lights_extent(window).unwrap_or(TITLE_BAR_EDGE_INSET)
            }
            BrandHome::TabStrip => TITLE_BAR_EDGE_INSET,
        };
        let tab_gap = (MENU_TAB_GAP + (RULED_MENU_TAB_GAP - MENU_TAB_GAP) * hidden_share).round();
        let brand = div()
            .map(|brand| {
                if self.detached {
                    brand.flex_none()
                } else {
                    brand.flex_1().min_w_0().overflow_x_hidden()
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .pl(brand_pl)
            .when(app_icon_share > 0., |brand| {
                brand.child(
                    div()
                        .flex_none()
                        .w((APP_ICON_SLOT_WIDTH * app_icon_share).round())
                        .overflow_x_hidden()
                        .opacity(app_icon_share)
                        .child(Self::render_app_icon(cx)),
                )
            })
            .child(self.render_main_menu_trigger(window, cx))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(tab_gap)
                    .h(MENU_RULE_HEIGHT)
                    .when(ruled && hidden_share > 0., |gap| {
                        gap.child(
                            div()
                                .debug_selector(|| "title-bar-menu-rule".into())
                                .absolute()
                                .top_0()
                                .left(MENU_RULE_GAP)
                                .w(px(1.))
                                .h_full()
                                .bg(crate::theme::active_palette().divider_color)
                                .opacity(hidden_share),
                        )
                    }),
            );
        brand
            .child(position_probe(self.brand_extent.clone()))
            .into_any_element()
    }

    fn render_app_icon(cx: &gpui::App) -> impl IntoElement {
        let icon = crate::config_snapshot::current(cx).resolved_app_icon();
        let glyph = if icon == paneflow_config::schema::AppIcon::Default {
            crate::device_svg::stretched_device_svg(APP_ICON, gpui::size(1., 1.)).into_any_element()
        } else {
            gpui::img(crate::app_icon::preview_asset(icon, 64.))
                .size_full()
                .into_any_element()
        };
        div()
            .id("title-bar-app-icon")
            .flex_none()
            .size(TITLE_BAR_CONTROL_SIZE)
            .debug_selector(|| "title-bar-app-icon".into())
            .child(crate::ui_primitives::button_hover())
            .accessible_control(gpui::accesskit::Role::Button, ABOUT_LABEL)
            .on_pointer_press(|_, window, cx| {
                window.dispatch_action(Box::new(crate::About), cx);
            })
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex_none()
                    .size(crate::app::constants::TITLE_BAR_APP_ICON_SIZE)
                    .debug_selector(|| "title-bar-app-icon-glyph".into())
                    .child(glyph),
            )
    }

    pub(crate) fn render_trailing(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let height = crate::app::constants::title_bar_height(window.rem_size());
        self.render_trailing_sized(height, None, window, cx)
    }

    pub(crate) fn has_trailing(&self, window: &Window) -> bool {
        self.update_pill.is_some()
            || self.diff_dock_open.is_some()
            || Self::renders_window_controls(window)
    }

    fn renders_window_controls(window: &Window) -> bool {
        let is_csd = matches!(
            crate::window_chrome::csd::decorations(window),
            Decorations::Client { .. }
        );
        !window.is_fullscreen() && (is_csd || cfg!(target_os = "windows"))
    }

    pub(crate) fn render_trailing_sized(
        &self,
        height: gpui::Pixels,
        card: Option<ControlsCard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::app::constants::{WINDOW_CONTROLS_CARD_BORDER, WINDOW_CONTROLS_CARD_RADIUS};
        let in_card = card.is_some();
        let (height, caption_corners) = match card {
            Some(card) => (
                height - WINDOW_CONTROLS_CARD_BORDER,
                gpui::Corners {
                    top_right: card.top_right_radius,
                    bottom_left: WINDOW_CONTROLS_CARD_RADIUS - WINDOW_CONTROLS_CARD_BORDER,
                    ..gpui::Corners::default()
                },
            ),
            None => (height, gpui::Corners::default()),
        };
        let ui = crate::theme::active_palette();
        let is_maximized = window.is_maximized();
        let supported = window.window_controls();

        let close_handle = cx.entity().downgrade();
        let on_close = move |_window: &mut Window, cx: &mut gpui::App| {
            if let Some(entity) = close_handle.upgrade() {
                entity.update(cx, |_this, cx| cx.emit(TitleBarEvent::CloseRequested));
            }
        };

        let render_controls = Self::renders_window_controls(window);

        let right_controls = if render_controls {
            super::csd::render_button_group(
                "r",
                is_maximized,
                height,
                caption_corners,
                &supported,
                on_close,
            )
        } else {
            None
        };
        let right_controls_present = right_controls.is_some();

        let update_pill = self.render_update_pill(ui, window, cx);

        let diff_dock_toggle = self.diff_dock_open.map(|open| {
            let toggle_diff_dock_handle = cx.entity().downgrade();
            let tooltip: gpui::SharedString = if open {
                "Hide Changes dock"
            } else {
                "Show Changes dock"
            }
            .into();
            let toggle = title_bar_toggle(
                "toggle-diff-dock",
                tooltip,
                (
                    "icons/layout-sidebar-right.svg",
                    crate::app::constants::PANE_ACTION_ICON_SIZE,
                ),
                header_button_size(),
                open,
                ui.text_muted_color,
                move |cx| {
                    if let Some(entity) = toggle_diff_dock_handle.upgrade() {
                        entity.update(cx, |_this, cx| {
                            cx.emit(TitleBarEvent::ToggleDiffDock);
                        });
                    }
                },
            );
            #[cfg(test)]
            let toggle = toggle.debug_selector(|| "toggle-diff-dock".into());
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(TITLE_BAR_EDGE_INSET)
                .child(toggle)
                .when(!in_card && cfg!(target_os = "windows"), |trailing| {
                    if right_controls_present {
                        trailing.child(div().flex_none().w(px(1.)).h(px(16.)).bg(ui.divider_color))
                    } else {
                        trailing.mr(TITLE_BAR_EDGE_INSET)
                    }
                })
        });

        if let Some(card) = card {
            return div()
                .flex_none()
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(TITLE_BAR_EDGE_INSET)
                .child(position_probe(self.trailing_origin.clone()))
                .child(
                    div()
                        .flex_none()
                        .h_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(TITLE_BAR_EDGE_INSET)
                        .children(update_pill)
                        .children(diff_dock_toggle),
                )
                .children(right_controls.map(|controls| {
                    div()
                        .id("window-controls-card")
                        .debug_selector(|| "window-controls-card".into())
                        .flex_none()
                        .h_full()
                        .flex()
                        .flex_row()
                        .when(cfg!(target_os = "windows"), |card| card.items_start())
                        .when(!cfg!(target_os = "windows"), |card| {
                            card.items_center().pt(WINDOW_CONTROLS_CARD_BORDER)
                        })
                        .bg(card.background)
                        .border_l(WINDOW_CONTROLS_CARD_BORDER)
                        .border_b(WINDOW_CONTROLS_CARD_BORDER)
                        .border_color(card.border)
                        .rounded_bl(WINDOW_CONTROLS_CARD_RADIUS)
                        .rounded_tr(card.top_right_radius)
                        .child(controls)
                }))
                .into_any_element();
        }
        div()
            .flex_none()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .when(
                !cfg!(target_os = "windows") && !right_controls_present,
                |trailing| trailing.pr(TITLE_BAR_EDGE_INSET),
            )
            .child(position_probe(self.trailing_origin.clone()))
            .children(update_pill)
            .children(diff_dock_toggle)
            .children(right_controls)
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ControlsCard {
    pub(crate) background: gpui::Hsla,
    pub(crate) border: gpui::Hsla,
    pub(crate) top_right_radius: gpui::Pixels,
}

fn position_probe(position: Rc<Cell<f32>>) -> impl IntoElement {
    gpui::canvas(
        move |bounds, window, _| {
            let x = f32::from(bounds.origin.x);
            if position.replace(x) != x {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .flex_none()
    .w(px(0.))
    .h(px(0.))
}

pub enum TitleBarEvent {
    CloseRequested,
    ToggleDiffDock,
    ToggleMainMenu {
        anchor: gpui::Point<gpui::Pixels>,
        was_open: bool,
    },
}

impl EventEmitter<TitleBarEvent> for TitleBar {}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = crate::app::constants::title_bar_height(window.rem_size());
        let theme = crate::theme::active_palette();
        let is_window_active = window.is_window_active();
        let bg_color = if is_window_active {
            theme.title_bar_color
        } else {
            theme.title_bar_inactive_color
        };
        let chrome_bg = crate::app::constants::cockpit_chrome_background(
            bg_color,
            self.cockpit_material_active,
        );

        let ui = crate::theme::active_palette();
        let left_rail = div()
            .flex_none()
            .w(px(self.left_rail_width))
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .overflow_x_hidden()
            .children((!self.detached).then(|| self.render_brand(window, cx)));

        let mut content = div()
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .px(px(12.))
            .min_w_0();
        if !self.cockpit
            && let Some(name) = self.workspace_name.as_ref()
        {
            content = content.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(ui.text_muted_color)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ui.text_muted_color)
                            .truncate()
                            .child(name.clone()),
                    ),
            );
        }

        let bar = div()
            .id("title-bar")
            .window_control_area(WindowControlArea::Drag)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(height)
            .bg(chrome_bg);
        let supported = window.window_controls();
        let trailing = (!self.detached).then(|| self.render_trailing(window, cx));

        bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                this.should_move = true;
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                this.should_move = false;
            }),
        )
        .on_mouse_down_out(cx.listener(|this, _, _, _| {
            this.should_move = false;
        }))
        .on_mouse_move(cx.listener(|this, _, window, _| {
            if this.should_move {
                this.should_move = false;
                window.start_window_move();
            }
        }))
        .on_click(|event, window, _| {
            if event.click_count() == 2 {
                window.zoom_window();
            }
        })
        .when(supported.window_menu, |bar| {
            bar.on_mouse_down(MouseButton::Right, |ev, window, _| {
                window.show_window_menu(ev.position);
            })
        })
        .child(left_rail)
        .child(content)
        .children(trailing)
        .when(!self.cockpit, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(ui.divider_color),
            )
        })
    }
}

pub(crate) const MAIN_MENU_LABEL: &str = "Menu";
const MAIN_MENU_BAR_LENGTH: gpui::Pixels = px(12.);
const MAIN_MENU_BAR_THICKNESS: gpui::Pixels = px(2.);
pub(crate) const APP_ICON: &str = "icons/paneflow-app-icon.svg";
pub(crate) const APP_ICON_LARGE: &str = "icons/paneflow-app-icon-large.svg";
const ABOUT_LABEL: &str = "About Paneflow";
const APP_ICON_SLOT_WIDTH: gpui::Pixels = px(24.);
const LONE_MENU_EDGE_INSET: gpui::Pixels = px(16.);
const MENU_TAB_GAP: gpui::Pixels = px(12.);
const RULED_MENU_TAB_GAP: gpui::Pixels = px(13.);
const MENU_RULE_GAP: gpui::Pixels = px(7.);
const MENU_RULE_HEIGHT: gpui::Pixels = px(16.);

const TRAFFIC_LIGHTS_EXTENT: gpui::Pixels = px(80.);

pub(crate) fn traffic_lights_extent(window: &Window) -> Option<gpui::Pixels> {
    (cfg!(target_os = "macos") && !window.is_fullscreen()).then_some(TRAFFIC_LIGHTS_EXTENT)
}

fn compact_menu_left(rail_width: f32, window: &Window) -> f32 {
    let centered = ((rail_width - crate::app::constants::HEADER_BUTTON_WIDTH) / 2.).round();
    centered.max(traffic_lights_extent(window).map_or(0., f32::from))
}

pub(crate) fn compact_menu_extent(rail_width: f32, window: &Window) -> f32 {
    compact_menu_left(rail_width, window)
        + crate::app::constants::HEADER_BUTTON_WIDTH
        + f32::from(MENU_TAB_GAP)
}

fn title_bar_menu_trigger(
    id: &'static str,
    label: &'static str,
    open: bool,
    center_x: Rc<Cell<f32>>,
    anchor_y: gpui::Pixels,
    on_toggle: impl Fn(gpui::Point<gpui::Pixels>, &mut gpui::App) + 'static,
) -> crate::ui_primitives::AnimatedHover {
    let ui = crate::theme::active_palette();
    let on_toggle = Rc::new(on_toggle);
    let pointer = on_toggle.clone();
    let probe = center_x.clone();
    let frame = crate::ui_primitives::icon_button_frame(
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .relative(),
        header_button_size(),
        open,
    )
    .role(gpui::accesskit::Role::Button)
    .aria_label(label)
    .aria_expanded(open)
    .delayed_tooltip(crate::ui_primitives::text_tooltip(label));
    crate::ui_primitives::AnimatedHover::popup_trigger(frame, gpui::accesskit::HasPopup::Menu)
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            cx.stop_propagation();
            pointer(gpui::point(event.position.x, anchor_y), cx);
        })
        .on_a11y_action(gpui::accesskit::Action::Click, move |_, _, cx| {
            on_toggle(gpui::point(px(center_x.get()), anchor_y), cx);
        })
        .child(center_probe(probe))
        .child(main_menu_glyph(ui.text_muted_color))
}

fn main_menu_glyph(ink: gpui::Hsla) -> impl IntoElement {
    div()
        .debug_selector(|| "title-bar-main-menu-glyph".into())
        .flex_none()
        .flex()
        .flex_col()
        .gap(MAIN_MENU_BAR_THICKNESS)
        .children((0..3).map(|_| {
            div()
                .flex_none()
                .w(MAIN_MENU_BAR_LENGTH)
                .h(MAIN_MENU_BAR_THICKNESS)
                .bg(ink)
        }))
}

fn center_probe(center: Rc<Cell<f32>>) -> impl IntoElement {
    gpui::canvas(
        move |bounds, _, _| center.set(f32::from(bounds.center().x)),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

fn header_button_size() -> gpui::Size<gpui::Pixels> {
    gpui::size(
        px(crate::app::constants::HEADER_BUTTON_WIDTH),
        px(crate::app::constants::HEADER_BUTTON_HEIGHT),
    )
}

fn title_bar_toggle(
    id: &'static str,
    label: gpui::SharedString,
    (icon, icon_size): (&'static str, f32),
    frame: gpui::Size<gpui::Pixels>,
    lit: bool,
    icon_color: gpui::Hsla,
    on_press: impl Fn(&mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    crate::ui_primitives::icon_button_frame(
        div().id(id).debug_selector(move || id.to_string()),
        frame,
        lit,
    )
    .accessible_control(gpui::accesskit::Role::Button, label)
    .on_pointer_press(move |_, _, cx| on_press(cx))
    .child(
        gpui::svg()
            .path(icon)
            .size(px(icon_size))
            .flex_none()
            .text_color(icon_color),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AvailableSpace, point, size};

    #[test]
    fn the_changes_dock_toggle_answers_an_accessibility_press() {
        let label = "Show Changes dock";
        let ui = crate::theme::active_palette();
        let toggle = title_bar_toggle(
            "toggle-diff-dock",
            label.into(),
            (
                "icons/layout-sidebar-right.svg",
                crate::app::constants::PANE_ACTION_ICON_SIZE,
            ),
            header_button_size(),
            false,
            ui.text_muted_color,
            |_| {},
        );
        let role = gpui::Element::a11y_role(&toggle);
        assert_eq!(role, Some(gpui::accesskit::Role::Button));
        let mut node = gpui::accesskit::Node::new(gpui::accesskit::Role::Button);
        gpui::Element::write_a11y_info(&toggle, &mut node);
        assert_eq!(node.label(), Some(label));
        assert!(
            node.supports_action(gpui::accesskit::Action::Click),
            "the toggle must advertise an accessibility press"
        );
    }

    #[gpui::test]
    fn the_update_pill_paints_in_the_cockpit_shell(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let bar = cx.new(|cx| {
            let mut bar = TitleBar::new(cx);
            bar.cockpit = true;
            bar.update_pill = Some(UpdatePill::Available("9.0.0".into()));
            bar
        });
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(1400.)),
                AvailableSpace::Definite(px(40.)),
            ),
            move |_, _| div().size_full().child(bar.clone()),
        );
        assert!(cx.debug_bounds("update-pill").is_some());
    }

    struct TrailingHost {
        bar: gpui::Entity<TitleBar>,
    }

    impl Render for TrailingHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let trailing = self
                .bar
                .update(cx, |bar, cx| bar.render_trailing(window, cx));
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(div().w(px(300.)).h_full())
                .child(trailing)
        }
    }

    fn draw_bar(cx: &mut gpui::VisualTestContext, diff_dock_open: Option<bool>) {
        let bar = cx.new(|cx| {
            let mut bar = TitleBar::new(cx);
            bar.cockpit = true;
            bar.diff_dock_open = diff_dock_open;
            bar
        });
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(1400.)),
                AvailableSpace::Definite(px(40.)),
            ),
            move |_, _| div().size_full().child(bar.clone()),
        );
    }

    #[gpui::test]
    fn the_diff_dock_toggle_sits_at_the_right_of_the_bar(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        draw_bar(cx, Some(false));
        let toggle = cx
            .debug_bounds("toggle-diff-dock")
            .expect("the toggle paints while a workspace is shown");
        assert_eq!(toggle.size, size(px(26.), px(24.)));
        assert!(toggle.origin.x > px(700.), "{toggle:?}");
    }

    #[gpui::test]
    fn the_diff_dock_toggle_is_absent_without_a_workspace_view(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        draw_bar(cx, None);
        assert!(cx.debug_bounds("toggle-diff-dock").is_none());
    }

    #[gpui::test]
    fn detached_trailing_controls_paint_where_the_host_places_them(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let bar = cx.new(|cx| {
            let mut bar = TitleBar::new(cx);
            bar.cockpit = true;
            bar.diff_dock_open = Some(true);
            bar.detached = true;
            bar
        });
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(1400.)),
                AvailableSpace::Definite(px(40.)),
            ),
            {
                let bar = bar.clone();
                move |_, _| div().size_full().child(bar.clone())
            },
        );
        assert!(
            cx.debug_bounds("toggle-diff-dock").is_none(),
            "the bar leaves its trailing controls to the host"
        );

        let host_bar = bar.clone();
        let host = cx.new(|_| TrailingHost { bar });
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(1400.)),
                AvailableSpace::Definite(px(40.)),
            ),
            move |_, _| div().size_full().child(host.clone()),
        );
        let toggle = cx
            .debug_bounds("toggle-diff-dock")
            .expect("the host paints the trailing controls");
        assert_eq!(toggle.origin.x, px(300.));
        assert_eq!(toggle.size, size(px(26.), px(24.)));
        assert_eq!(
            cx.read(|cx| host_bar.read(cx).trailing_origin.get()),
            300.,
            "the bar reports where its trailing controls start"
        );
    }

    #[test]
    fn the_main_menu_trigger_is_a_menu_button_that_reports_its_menu() {
        use gpui::accesskit::{Action, HasPopup, Node, Role};
        for label in [MAIN_MENU_LABEL] {
            for open in [false, true] {
                let trigger = title_bar_menu_trigger(
                    "trigger",
                    label,
                    open,
                    Rc::default(),
                    px(28.),
                    |_, _| {},
                );
                let role = gpui::Element::a11y_role(&trigger);
                assert_eq!(role, Some(Role::Button), "{label}");
                let mut node = Node::new(Role::Button);
                gpui::Element::write_a11y_info(&trigger, &mut node);
                assert_eq!(node.label(), Some(label));
                assert_eq!(node.is_expanded(), Some(open), "{label}");
                assert_eq!(node.has_popup(), Some(HasPopup::Menu), "{label}");
                assert!(
                    node.supports_action(Action::Click),
                    "{label} must advertise an accessibility press"
                );
            }
        }
    }

    struct MenuHost {
        bar: gpui::Entity<TitleBar>,
        files_center: Rc<Cell<f32>>,
        presses: Rc<std::cell::RefCell<Vec<gpui::Point<gpui::Pixels>>>>,
    }

    impl Render for MenuHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let brand = self.bar.update(cx, |bar, cx| bar.render_brand(window, cx));
            let presses = self.presses.clone();
            div()
                .size_full()
                .flex()
                .flex_row()
                .items_start()
                .child(brand)
                .child(
                    div()
                        .debug_selector(|| "files-probe".into())
                        .child(title_bar_menu_trigger(
                            "title-bar-main-menu-probe",
                            MAIN_MENU_LABEL,
                            false,
                            self.files_center.clone(),
                            px(28.),
                            move |anchor, _| presses.borrow_mut().push(anchor),
                        )),
                )
        }
    }

    #[gpui::test]
    fn a_menu_trigger_knows_where_it_is_drawn_so_a_press_anchors_its_menu_there(
        cx: &mut gpui::TestAppContext,
    ) {
        let files_center = Rc::new(Cell::new(0.));
        let (host, cx) = cx.add_window_view({
            let files_center = files_center.clone();
            move |_, cx| MenuHost {
                bar: cx.new(TitleBar::new),
                files_center,
                presses: Rc::default(),
            }
        });
        cx.simulate_resize(size(px(1400.), px(40.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bar = cx.read(|cx| host.read(cx).bar.clone());
        let drawn = cx
            .debug_bounds("files-probe")
            .expect("the probe trigger paints");
        assert!(drawn.size.width > px(0.));
        assert_eq!(files_center.get(), f32::from(drawn.center().x));
        cx.simulate_mouse_down(
            drawn.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert_eq!(
            cx.read(|cx| host.read(cx).presses.borrow().clone()),
            [point(drawn.center().x, px(28.))],
            "a pointer press still anchors the menu under the pointer"
        );
        let main = cx.read(|cx| bar.read(cx).main_menu_trigger_center.get());
        assert!(
            main > 0.,
            "the brand records where its menu trigger is drawn: {main}"
        );
    }
}
