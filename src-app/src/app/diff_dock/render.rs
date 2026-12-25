use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, SharedString, StatefulInteractiveElement,
    Styled, Window, div, img, prelude::FluentBuilder, px, svg,
};

use super::model::{DiffChrome, DiffDockTab};
use super::new_tab_menu::render_diff_new_tab_menu;
use super::options_menu::render_diff_options_button;
use crate::PaneFlowApp;
use crate::app::menu_icons as icon;
use crate::diff::{ComparisonPolicy, DiffOptions};
use crate::layout::CardFrame;
use crate::pane_group::CardShape;
use crate::settings::components::with_alpha;
use crate::ui_primitives::TooltipDelayExt;
use crate::ui_primitives::{AccessibleControlExt, AnimatedHoverExt, ROW_RADIUS, squircle_skin};

pub(super) fn dock_card_background(
    theme: &crate::theme::ColorPalette,
    ui: crate::theme::ColorPalette,
    backdrop: crate::window_chrome::veil::Backdrop,
) -> Hsla {
    if backdrop.is_blended() {
        crate::pane_group::pane_card_background(theme, backdrop, true)
    } else {
        ui.background
    }
}

pub(super) fn dock_card_fill(
    frame: CardFrame,
    background: Hsla,
    border: Option<Hsla>,
) -> AnyElement {
    CardShape::from(frame).background(background, border)
}

pub(super) fn dock_card_border(
    frame: CardFrame,
    background: Hsla,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    CardShape::from(frame).border(background, ui.divider_color, true)
}

pub(super) fn render_diff_resize_handle(
    width: f32,
    max_width: f32,
    frame: CardFrame,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let overlaps_the_grid = !matches!(frame, CardFrame::Card);
    div()
        .id("diff-dock-resize")
        .absolute()
        .left(px(-3.))
        .top_0()
        .bottom_0()
        .w(px(7.))
        .cursor(CursorStyle::ResizeLeftRight)
        .animated_hover_bg(
            with_alpha(ui.overlay_tint_color, 0.0),
            with_alpha(ui.overlay_tint_color, 0.06),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _w, cx| {
                this.diff_dock.resize = Some((f32::from(event.position.x), width, max_width));
                if overlaps_the_grid {
                    cx.stop_propagation();
                }
                cx.notify();
            }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_diff_tab_strip(
    app: &PaneFlowApp,
    tabs: &[DiffDockTab],
    active: usize,
    close_armed: Option<usize>,
    new_tab_menu_open: bool,
    can_reopen: bool,
    maximized: bool,
    in_title_bar: bool,
    trailing_reserve: f32,
    frame: CardFrame,
    card_background: Hsla,
    scroll: &gpui::ScrollHandle,
    strip_width: &std::rc::Rc<std::cell::Cell<f32>>,
    bar_edges: &std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let chip_radius = CardShape::from(frame).tab_chip_radius();
    let mut chips = crate::pane_group::tab_list(div().id("diff-dock-tab-chips"), DOCK_TABS_LABEL)
        .flex()
        .flex_row()
        .items_center()
        .h_full()
        .gap(px(3.))
        .overflow_x_scroll()
        .track_scroll(scroll);

    for (index, tab) in tabs.iter().enumerate() {
        chips = chips.child(render_diff_tab(
            tab,
            crate::pane_group::TabPlace {
                index,
                count: tabs.len(),
                selected: index == active,
            },
            close_armed == Some(index),
            chip_radius,
            ui,
            cx,
        ));
    }

    let open = new_tab_menu_open;

    div()
        .debug_selector(|| "diff-dock-tab-bar".into())
        .map(|strip| {
            if in_title_bar {
                strip.h_full()
            } else {
                strip.h(px(crate::app::constants::pane_header_height()))
            }
        })
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(DOCK_ACTION_GAP))
        .pl(px(crate::pane_group::unified_tab_bar_inset()))
        .pr(px(if trailing_reserve > 0. {
            trailing_reserve
        } else {
            6.
        }))
        .child(edges_probe(bar_edges.clone()))
        .child(
            div()
                .id("diff-dock-tab-strip")
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .on_aux_click(cx.listener(|this, event: &ClickEvent, _w, cx| {
                    if event.is_right_click()
                        && let Some(position) = event.mouse_position()
                    {
                        this.open_diff_tab_menu(None, position, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(chips)
                .child(crate::pane_group::tab_strip_fades(
                    scroll.clone(),
                    card_background,
                ))
                .child(crate::pane_group::keep_active_tab_in_view(
                    scroll.clone(),
                    active,
                    strip_width.clone(),
                )),
        )
        .child(
            new_tab_trigger(open)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.toggle_diff_new_tab_menu(!open, cx);
                }))
                .child(
                    gpui::svg()
                        .path("icons/dock/add-01.svg")
                        .size(px(14.))
                        .flex_none()
                        .text_color(ui.text_muted_color),
                )
                .when(open, |trigger| {
                    trigger.child(render_diff_new_tab_menu(app, ui, can_reopen, cx))
                }),
        )
        .child(render_diff_header_icon_button(
            "diff-dock-agent-sessions",
            "Agent sessions",
            "icons/dock/ai-chat-02.svg",
            cx.listener(|this, _: &ClickEvent, window, cx| {
                if let Some(pane) = this.focused_or_first_pane(window, cx) {
                    pane.update(cx, |_, cx| {
                        cx.emit(crate::pane_group::PaneEvent::ToggleAgentSessions)
                    });
                }
            }),
            ui.text_muted_color,
        ))
        .child(render_diff_header_icon_button(
            "diff-dock-maximize",
            if maximized {
                "Restore panel"
            } else {
                "Maximize panel"
            },
            if maximized {
                "icons/dock/arrow-shrink.svg"
            } else {
                "icons/dock/arrow-expand.svg"
            },
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_diff_dock_maximize(window, cx);
            }),
            ui.text_muted_color,
        ))
        .into_any_element()
}

pub(super) const NEW_TAB_LABEL: &str = "New dock tab";

fn new_tab_trigger(open: bool) -> gpui::Stateful<gpui::Div> {
    crate::ui_primitives::icon_button_frame(
        div()
            .id("diff-dock-tab-new")
            .debug_selector(|| "diff-dock-tab-new".into())
            .cursor(CursorStyle::PointingHand),
        gpui::size(px(DOCK_ACTION_SIZE), px(DOCK_ACTION_SIZE)),
        crate::app::constants::icon_button_background(),
        open,
    )
    .role(gpui::accesskit::Role::Button)
    .aria_label(NEW_TAB_LABEL)
    .aria_expanded(open)
}

pub(super) const DOCK_TABS_LABEL: &str = "Dock tabs";

pub(super) const UNSAVED_TAB_DESCRIPTION: &str = "Unsaved changes";

fn dock_tab_chip(
    title: &str,
    place: crate::pane_group::TabPlace,
    dirty: bool,
    group: SharedString,
    chip_radius: Option<Pixels>,
) -> gpui::Stateful<gpui::Div> {
    crate::pane_group::expose_tab(
        crate::pane_group::unified_tab_chip(
            SharedString::from(format!("diff-dock-tab-{}", place.index)),
            group,
            place.selected,
            true,
            chip_radius,
        ),
        title.to_string(),
        place,
    )
    .when(dirty, |chip| chip.aria_description(UNSAVED_TAB_DESCRIPTION))
}

fn render_diff_tab(
    tab: &DiffDockTab,
    place: crate::pane_group::TabPlace,
    close_armed: bool,
    chip_radius: Option<Pixels>,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let file = match tab {
        DiffDockTab::File(view) => {
            let view = view.read(cx);
            let name = view
                .path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_string());
            Some((
                crate::file_icons::file_icon_path(&name),
                truncate_tab_label(&name),
                view.path().display().to_string(),
                view.is_dirty(),
                name,
            ))
        }
        _ => None,
    };
    let (icon, label, tooltip) = match (tab, &file) {
        (DiffDockTab::Changes, _) => ("icons/dock/git-compare.svg", "Changes".to_string(), None),
        (DiffDockTab::Terminal(_), _) => (
            "icons/dock/computer-terminal-01.svg",
            "Terminal".to_string(),
            None,
        ),
        (DiffDockTab::PendingFile, _) => ("icons/dock/folder-tree.svg", "Files".to_string(), None),
        (_, Some((icon, label, path, _, _))) => (*icon, label.clone(), Some(path.clone())),
        _ => ("icons/dock/file-code.svg", "File".to_string(), None),
    };
    let title = match &file {
        Some((_, _, _, _, name)) => name.clone(),
        None => label.clone(),
    };
    let tooltip = tooltip.unwrap_or_else(|| label.clone());
    let closes_on_middle_click = matches!(tab, DiffDockTab::File(_) | DiffDockTab::PendingFile);
    let dirty = file.as_ref().is_some_and(|(_, _, _, dirty, _)| *dirty);
    let index = place.index;
    let active = place.selected;
    let text = if active {
        ui.text_color
    } else {
        ui.text_muted_color
    };
    let group = SharedString::from(format!("diff-dock-tab-{index}-group"));
    let icon_element = match tab {
        DiffDockTab::Changes => {
            crate::pane_group::tile_tab_badge(CHANGES_BADGE, CHANGES_BADGE_DARK)
        }
        DiffDockTab::PendingFile => {
            crate::pane_group::tile_tab_badge(FILES_BADGE, FILES_BADGE_DARK)
        }
        DiffDockTab::Terminal(terminal) => {
            crate::pane_group::tab_badge(terminal.read(cx).terminal.detected_agent)
        }
        _ if icon_is_colored(icon) => file_icon_element(icon, px(16.), ui.text_muted_color),
        _ => crate::pane_group::unified_tab_icon(icon, ui.text_muted_color),
    };

    let glyph = px(crate::pane_group::UNIFIED_TAB_CLOSE_GLYPH_SIZE);
    let mark: AnyElement = if dirty && !close_armed {
        div()
            .relative()
            .flex_none()
            .size(glyph)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .bg(ui.modified_color)
                    .group_hover(group.clone(), |style| style.invisible()),
            )
            .child(
                svg()
                    .absolute()
                    .inset_0()
                    .size(glyph)
                    .invisible()
                    .group_hover(group.clone(), |style| style.visible())
                    .path("icons/dock/cancel-01.svg")
                    .text_color(ui.text_muted_color),
            )
            .into_any_element()
    } else {
        svg()
            .size(glyph)
            .flex_none()
            .path("icons/dock/cancel-01.svg")
            .text_color(if close_armed {
                ui.deleted_color
            } else {
                ui.text_muted_color
            })
            .into_any_element()
    };

    dock_tab_chip(&title, place, dirty, group.clone(), chip_radius)
        .debug_selector(move || format!("diff-dock-tab-{index}"))
        .min_w(px(64.))
        .max_w(px(208.))
        .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.select_diff_tab(index, cx);
            this.focus_diff_tab(index, window, cx);
        }))
        .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if event.is_right_click() {
                if let Some(position) = event.mouse_position() {
                    this.open_diff_tab_menu(Some(index), position, cx);
                }
                cx.stop_propagation();
            } else if event.is_middle_click() && closes_on_middle_click {
                this.request_close_diff_tab(index, window, cx);
                cx.stop_propagation();
            }
        }))
        .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
        .child(
            div()
                .flex_none()
                .debug_selector(move || format!("diff-dock-tab-icon-{index}"))
                .child(icon_element),
        )
        .child(
            crate::pane_group::unified_tab_label(text)
                .debug_selector(move || format!("diff-dock-tab-label-{index}"))
                .when(!active, |label| {
                    label.group_hover(group.clone(), |style| style.text_color(ui.text_color))
                })
                .child(label),
        )
        .child(
            crate::pane_group::tab_close_button(
                SharedString::from(format!("diff-dock-tab-close-{index}")),
                chip_radius.is_none(),
                &title,
            )
            .when(!dirty && !close_armed && !active, |button| {
                crate::pane_group::hide_until_hover(button, &group)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.request_close_diff_tab(index, window, cx);
                cx.stop_propagation();
            }))
            .child(mark),
        )
        .into_any_element()
}

fn icon_is_colored(icon: &str) -> bool {
    crate::file_icons::is_file_icon_path(icon)
}

pub(super) fn file_icon_element(icon: &'static str, size: Pixels, color: Hsla) -> AnyElement {
    if icon_is_colored(icon) {
        img(icon).size(size).flex_none().into_any_element()
    } else {
        svg()
            .size(size)
            .flex_none()
            .path(icon)
            .text_color(color)
            .into_any_element()
    }
}

const CHANGES_BADGE: &str = "icons/tiles/git-changes.svg";
const CHANGES_BADGE_DARK: &str = "icons/tiles/git-changes-dark.svg";
const FILES_BADGE: &str = "icons/tiles/files.svg";
const FILES_BADGE_DARK: &str = "icons/tiles/files-dark.svg";
pub(crate) const DOCK_ACTION_SIZE: f32 = 28.;
pub(crate) const DOCK_ACTION_GAP: f32 = 3.;

fn edges_probe(edges: std::rc::Rc<std::cell::Cell<(f32, f32)>>) -> impl IntoElement {
    gpui::canvas(
        move |bounds, window, _| {
            let measured = (f32::from(bounds.right()), f32::from(bounds.bottom()));
            if edges.replace(measured) != measured {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}
const TAB_LABEL_MAX_CHARS: usize = 22;

fn truncate_tab_label(name: &str) -> String {
    if name.chars().count() <= TAB_LABEL_MAX_CHARS {
        return name.to_string();
    }
    let kept: String = name
        .chars()
        .skip(name.chars().count() - (TAB_LABEL_MAX_CHARS - 1))
        .collect();
    format!("…{kept}")
}

pub(super) fn render_diff_file_header(
    crumbs: AnyElement,
    position: Option<(usize, usize)>,
    controls: Option<AnyElement>,
    tree_toggle: Option<AnyElement>,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    div()
        .debug_selector(|| "diff-dock-file-header".into())
        .flex_none()
        .h(px(40.))
        .w_full()
        .flex()
        .items_center()
        .gap(px(6.))
        .pr(px(8.))
        .border_b_1()
        .border_color(ui.divider_color)
        .child(crumbs)
        .children(position.map(|(line, column)| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(crate::ui_primitives::BODY)
                .text_color(ui.text_muted_color)
                .child(format!("Ln {line}, Col {column}"))
        }))
        .children(controls)
        .children(tree_toggle)
        .into_any_element()
}

pub(crate) fn render_diff_header_icon_button(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    color: Hsla,
) -> gpui::Stateful<gpui::Div> {
    crate::ui_primitives::icon_button_frame(
        div().id(id).debug_selector(move || id.to_string()),
        gpui::size(px(DOCK_ACTION_SIZE), px(DOCK_ACTION_SIZE)),
        crate::app::constants::icon_button_background(),
        false,
    )
    .accessible_control(gpui::accesskit::Role::Button, label)
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_activate(on_click)
    .child(
        gpui::svg()
            .path(icon)
            .size(px(14.))
            .flex_none()
            .text_color(color),
    )
}

const TOOLBAR_HEIGHT: f32 = 28.0;
const TOOLBAR_GAP_BELOW: f32 = 8.0;
const TOOLBAR_CONTROL: f32 = 24.0;
const TOOLBAR_SEGMENT_HEIGHT: f32 = 20.0;
const TOOLBAR_ICON: f32 = 14.0;
const TOOLBAR_STAT_MIN_WIDTH: f32 = 460.0;
const LAYOUT_UNIFIED_ICON: &str = "icons/palette/layout-two-row.svg";
const LAYOUT_SPLIT_ICON: &str = icon::LAYOUT;
const CHANGES_TREE_ICON: &str = "icons/dock/folder-tree.svg";

fn toolbar_toggle(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    height: f32,
    pressed: bool,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    toolbar_control(
        gpui::accesskit::Role::Button,
        id,
        label,
        icon,
        height,
        pressed,
        ui,
        on_click,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "the toolbar_toggle arguments plus the accessibility role"
)]
fn toolbar_control(
    role: gpui::accesskit::Role,
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    height: f32,
    pressed: bool,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let button = if role == gpui::accesskit::Role::RadioButton {
        let hover = crate::app::constants::sidebar_tab_hover_background();
        squircle_skin(
            div()
                .id(id)
                .flex_none()
                .w(px(TOOLBAR_CONTROL))
                .h(px(height))
                .flex()
                .items_center()
                .justify_center(),
            SharedString::from(format!("{id}-group")),
            ROW_RADIUS,
            pressed.then_some(hover),
            Some(hover),
        )
    } else {
        crate::ui_primitives::icon_button_frame(
            div().id(id),
            gpui::size(px(TOOLBAR_CONTROL), px(height)),
            crate::app::constants::icon_button_background(),
            pressed,
        )
    };
    button
        .accessible_control(role, label)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(on_click)
        .child(
            gpui::svg()
                .path(icon)
                .size(px(TOOLBAR_ICON))
                .flex_none()
                .text_color(if pressed {
                    ui.text_color
                } else {
                    ui.text_muted_color
                }),
        )
}

fn render_layout_segments(
    split: bool,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<PaneFlowApp>,
) -> gpui::Stateful<gpui::Div> {
    let unified = layout_segment(
        LayoutSegment::Unified,
        !split,
        ui,
        cx.listener(|this, _: &ClickEvent, _w, cx| this.set_diff_dock_split(false, cx)),
    );
    let side_by_side = layout_segment(
        LayoutSegment::Split,
        split,
        ui,
        cx.listener(|this, _: &ClickEvent, _w, cx| this.set_diff_dock_split(true, cx)),
    );
    layout_segment_group(ui).child(unified).child(side_by_side)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutSegment {
    Unified,
    Split,
}

impl LayoutSegment {
    fn id(self) -> &'static str {
        match self {
            Self::Unified => "diff-dock-layout-unified",
            Self::Split => "diff-dock-layout-split",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified diff view",
            Self::Split => "Split diff view",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Unified => LAYOUT_UNIFIED_ICON,
            Self::Split => LAYOUT_SPLIT_ICON,
        }
    }
}

fn layout_segment(
    segment: LayoutSegment,
    selected: bool,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    toolbar_control(
        gpui::accesskit::Role::RadioButton,
        segment.id(),
        segment.label(),
        segment.icon(),
        TOOLBAR_SEGMENT_HEIGHT,
        selected,
        ui,
        on_click,
    )
    .aria_toggled(if selected {
        gpui::accesskit::Toggled::True
    } else {
        gpui::accesskit::Toggled::False
    })
}

fn layout_segment_group(ui: crate::theme::ColorPalette) -> gpui::Stateful<gpui::Div> {
    squircle_skin(
        div()
            .id("diff-dock-layout")
            .flex_none()
            .h(px(TOOLBAR_CONTROL))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(2.)),
        "diff-dock-layout-group",
        ROW_RADIUS,
        Some(with_alpha(ui.text_color, 0.05)),
        None,
    )
    .role(gpui::accesskit::Role::RadioGroup)
    .aria_label("Diff view")
}

pub(super) fn render_diff_files_toolbar(
    chrome: &DiffChrome<'_>,
    branch_chip: Option<AnyElement>,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let loaded = chrome.data.as_ref().filter(|d| d.has_rows());
    let files = loaded.filter(|d| d.file_count > 0);
    let diff = ui.diff_colors();

    let left = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(crate::ui_primitives::BODY)
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(ui.text_color)
                .child("Uncommitted"),
        )
        .children(branch_chip);

    let mut right = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.));

    if let Some(data) = loaded.filter(|_| chrome.width >= TOOLBAR_STAT_MIN_WIDTH) {
        right = right.child(
            div()
                .flex_none()
                .mr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .whitespace_nowrap()
                .text_size(crate::ui_primitives::LABEL_SM)
                .child(
                    div()
                        .text_color(diff.added)
                        .child(format!("+{}", data.added)),
                )
                .child(
                    div()
                        .text_color(diff.deleted)
                        .child(format!("-{}", data.removed)),
                ),
        );
    }

    let cwd = chrome.cwd.clone();
    right = right.child(toolbar_toggle(
        "diff-dock-refresh",
        "Refresh changes",
        icon::REFRESH,
        TOOLBAR_CONTROL,
        false,
        ui,
        cx.listener(move |this, _: &ClickEvent, _w, cx| {
            this.refresh_diff_dock(cwd.clone(), cx);
        }),
    ));

    if let Some(data) = files {
        let all_collapsed = data.all_collapsed(chrome.collapsed);
        let paths = data.paths();
        right = right.child(toolbar_toggle(
            "diff-dock-collapse-all",
            if all_collapsed {
                "Expand all files"
            } else {
                "Collapse all files"
            },
            if all_collapsed {
                icon::EXPAND_ALL
            } else {
                icon::COLLAPSE_ALL
            },
            TOOLBAR_CONTROL,
            false,
            ui,
            cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.set_all_diff_collapsed(&paths, !all_collapsed, cx);
            }),
        ));
    }

    right = right.child(render_layout_segments(chrome.split, ui, cx));

    let options = chrome.options;
    let hides_whitespace = options.whitespace == ComparisonPolicy::IgnoreWhitespaces;
    right = right.child(toolbar_toggle(
        "diff-dock-whitespace",
        if hides_whitespace {
            "Show whitespace changes"
        } else {
            "Hide whitespace changes"
        },
        icon::WHITESPACE,
        TOOLBAR_CONTROL,
        hides_whitespace,
        ui,
        cx.listener(move |this, _: &ClickEvent, _w, cx| {
            let whitespace = if hides_whitespace {
                ComparisonPolicy::Default
            } else {
                ComparisonPolicy::IgnoreWhitespaces
            };
            this.set_diff_dock_options(
                DiffOptions {
                    whitespace,
                    ..options
                },
                cx,
            );
        }),
    ));

    if files.is_some() {
        let tree_open = chrome.tree_open;
        right = right.child(toolbar_toggle(
            "diff-dock-changes-tree",
            if tree_open {
                "Hide file tree"
            } else {
                "Show file tree"
            },
            CHANGES_TREE_ICON,
            TOOLBAR_CONTROL,
            tree_open,
            ui,
            cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.set_diff_changes_tree_open(!tree_open, cx);
            }),
        ));
    }

    div()
        .flex_none()
        .h(px(TOOLBAR_HEIGHT))
        .mb(px(TOOLBAR_GAP_BELOW))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .child(left)
        .child(right.child(render_diff_options_button(chrome, ui, cx)))
        .into_any_element()
}

pub(super) fn render_diff_error_banner(error: &str, ui: crate::theme::ColorPalette) -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .min_h(px(28.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(4.))
        .border_b_1()
        .border_color(ui.divider_color)
        .bg(with_alpha(ui.deleted_color, 0.08))
        .child(
            svg()
                .size(px(14.))
                .flex_none()
                .path("icons/dock/alert-02.svg")
                .text_color(ui.deleted_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(ui.text_color)
                .child(SharedString::from(error.to_string())),
        )
        .into_any_element()
}

pub(super) fn diff_panel_centered(
    icon: &'static str,
    label: impl Into<String>,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    crate::ui_primitives::panel_empty_state(
        ui,
        Some(icon),
        None,
        label.into(),
        icon == "icons/dock/loader-circle.svg",
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::accesskit::{Action, Node, Role, Toggled};

    fn exposed<E: gpui::Element>(element: &E) -> (Role, Node) {
        let role = element
            .a11y_role()
            .expect("the element exposes an accessibility role");
        let mut node = Node::new(role);
        element.write_a11y_info(&mut node);
        (role, node)
    }

    #[test]
    fn the_unified_and_split_buttons_are_a_radio_pair_that_checks_the_active_view() {
        let ui = crate::theme::active_palette();
        let (role, node) = exposed(&layout_segment_group(ui));
        assert_eq!(role, Role::RadioGroup);
        assert_eq!(node.label(), Some("Diff view"));
        for split in [false, true] {
            for (segment, selected) in [
                (LayoutSegment::Unified, !split),
                (LayoutSegment::Split, split),
            ] {
                let (role, node) = exposed(&layout_segment(segment, selected, ui, |_, _, _| {}));
                assert_eq!(role, Role::RadioButton, "{segment:?}");
                assert_eq!(node.label(), Some(segment.label()));
                assert_eq!(
                    node.toggled(),
                    Some(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    }),
                    "{segment:?} with split {split}"
                );
                assert!(node.supports_action(Action::Click), "{segment:?}");
            }
        }
    }

    #[test]
    fn the_dock_card_takes_the_terminal_card_color_under_a_material() {
        for theme in [crate::theme::default_dark(), crate::theme::default_light()] {
            use crate::window_chrome::veil::{Backdrop, BlurSupport};
            let ui = theme;
            assert_eq!(
                dock_card_background(&theme, ui, Backdrop::THEMED),
                ui.background
            );
            for blur in [BlurSupport::Full, BlurSupport::None] {
                let blended = Backdrop::new(
                    paneflow_config::schema::BackgroundStyle::Blended,
                    true,
                    blur,
                );
                assert_eq!(
                    dock_card_background(&theme, ui, blended),
                    crate::pane_group::pane_card_background(&theme, blended, true)
                );
            }
        }
    }

    #[test]
    fn the_dock_plus_is_a_named_button_that_reports_its_menu() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        for open in [false, true] {
            let button = new_tab_trigger(open).on_activate(|_, _, _| {});
            let role = gpui::Element::a11y_role(&button).expect("a role");
            let mut node = Node::new(role);
            gpui::Element::write_a11y_info(&button, &mut node);
            assert_eq!(role, Role::Button);
            assert_eq!(node.label(), Some(NEW_TAB_LABEL));
            assert_eq!(node.is_expanded(), Some(open));
            assert!(node.supports_action(Action::Click));
        }
    }

    #[test]
    fn colored_language_icons_are_not_painted_as_masks() {
        for name in [
            "main.rs",
            "view.tsx",
            "Cargo.toml",
            "Dockerfile",
            "Makefile",
            "app.py",
            "logo.png",
            "LICENSE",
        ] {
            let icon = crate::file_icons::file_icon_path(name);
            assert!(
                icon_is_colored(icon),
                "{name} resolves to {icon}, which would be tinted flat"
            );
        }
        assert!(!icon_is_colored("icons/dock/cancel-01.svg"));
    }

    #[test]
    fn a_long_tab_label_is_truncated_from_the_left() {
        let short = "main.rs";
        assert_eq!(truncate_tab_label(short), short);

        let long = "a_very_long_generated_module_name.rs";
        let cut = truncate_tab_label(long);
        assert_eq!(cut.chars().count(), TAB_LABEL_MAX_CHARS);
        assert!(cut.starts_with('…'));
        assert!(cut.ends_with(".rs"), "the tail must survive, got {cut}");

        let accented = "élément_très_long_généré_par_le_compilateur.rs";
        let cut = truncate_tab_label(accented);
        assert_eq!(cut.chars().count(), TAB_LABEL_MAX_CHARS);
        assert!(cut.ends_with(".rs"));
    }

    #[test]
    fn the_dock_tabs_are_a_tab_list_whose_tabs_select_and_close_by_name() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        fn exposed<E: gpui::Element>(element: &E) -> (Role, Node) {
            let role = gpui::Element::a11y_role(element).expect("a role");
            let mut node = Node::new(role);
            gpui::Element::write_a11y_info(element, &mut node);
            (role, node)
        }
        let (role, node) = exposed(&crate::pane_group::tab_list(
            div().id("diff-dock-tab-chips"),
            DOCK_TABS_LABEL,
        ));
        assert_eq!(role, Role::TabList);
        assert_eq!(node.label(), Some(DOCK_TABS_LABEL));
        let tabs = [
            ("Changes", false),
            ("a_very_long_module_name_here.rs", true),
        ];
        for (index, (title, dirty)) in tabs.into_iter().enumerate() {
            let selected = index == 1;
            let place = crate::pane_group::TabPlace {
                index,
                count: tabs.len(),
                selected,
            };
            let chip =
                dock_tab_chip(title, place, dirty, "group".into(), None).on_activate(|_, _, _| {});
            let (role, node) = exposed(&chip);
            assert_eq!(role, Role::Tab, "{title}");
            assert_eq!(node.label(), Some(title));
            assert_eq!(node.is_selected(), Some(selected), "{title}");
            assert_eq!(node.position_in_set(), Some(index + 1), "{title}");
            assert_eq!(node.size_of_set(), Some(tabs.len()), "{title}");
            assert_eq!(
                node.description(),
                dirty.then_some(UNSAVED_TAB_DESCRIPTION),
                "{title}"
            );
            assert!(node.supports_action(Action::Click), "{title}");
            let close = crate::pane_group::tab_close_button("close".into(), true, title)
                .on_activate(|_, _, _| {});
            let (role, node) = exposed(&close);
            assert_eq!(role, Role::Button, "{title}");
            assert_eq!(node.label(), Some(format!("Close {title}").as_str()));
            assert!(node.supports_action(Action::Click), "{title}");
        }
    }
}
