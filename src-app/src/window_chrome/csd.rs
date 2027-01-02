use gpui::{
    AnyElement, App, Bounds, ClickEvent, Corners, CursorStyle, Decorations, HitboxBehavior, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, ResizeEdge,
    SharedString, Size, Styled, Tiling, Window, WindowButton, WindowControlArea, WindowControls,
    canvas, div, point, prelude::*, px, size, svg,
};

use crate::app::constants::TITLE_BAR_CONTROL_SPACING;
use crate::ui_primitives::{AccessibleControlExt, AnimatedHoverExt, lerp_color};

const CAPTION_BUTTONS: [WindowButton; 3] = [
    WindowButton::Minimize,
    WindowButton::Maximize,
    WindowButton::Close,
];
const CAPTION_BUTTON_SIZE: Pixels = px(20.);
const CAPTION_GROUP_INSET: Pixels = px(10.);
const WINDOWS_CAPTION_BUTTON_WIDTH: Pixels = px(46.);
const WINDOWS_CAPTION_GLYPH_SIZE: Pixels = px(9.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClientDecorationGeometry {
    free_top: bool,
    free_bottom: bool,
    free_left: bool,
    free_right: bool,
    round_top_left: bool,
    round_top_right: bool,
    round_bottom_left: bool,
    round_bottom_right: bool,
    draw_shadow: bool,
}

impl ClientDecorationGeometry {
    fn from_tiling(tiling: Tiling) -> Self {
        let free_top = !tiling.top;
        let free_bottom = !tiling.bottom;
        let free_left = !tiling.left;
        let free_right = !tiling.right;
        Self {
            free_top,
            free_bottom,
            free_left,
            free_right,
            round_top_left: free_top && free_left,
            round_top_right: free_top && free_right,
            round_bottom_left: free_bottom && free_left,
            round_bottom_right: free_bottom && free_right,
            draw_shadow: !tiling.is_tiled(),
        }
    }

    fn corner_radii(self) -> Corners<Pixels> {
        let radius = |rounded: bool| {
            if rounded {
                crate::app::constants::WINDOW_CORNER_RADIUS
            } else {
                px(0.0)
            }
        };
        Corners {
            top_left: radius(self.round_top_left),
            top_right: radius(self.round_top_right),
            bottom_left: radius(self.round_bottom_left),
            bottom_right: radius(self.round_bottom_right),
        }
    }
}

fn declared_client_inset(decorations: Decorations, fullscreen: bool) -> Pixels {
    if fullscreen {
        crate::RESIZE_BORDER
    } else {
        client_frame(decorations).0
    }
}

pub(crate) fn client_frame_inset(decorations: Decorations) -> Pixels {
    client_frame(decorations).0
}

fn client_frame(decorations: Decorations) -> (Pixels, Corners<Pixels>) {
    match decorations {
        Decorations::Client { tiling } => (
            crate::RESIZE_BORDER,
            ClientDecorationGeometry::from_tiling(tiling).corner_radii(),
        ),
        Decorations::Server => (px(0.0), Corners::default()),
    }
}

pub(crate) fn rounded_window_corners(decorations: Decorations) -> Corners<bool> {
    match decorations {
        Decorations::Client { tiling } => {
            let geometry = ClientDecorationGeometry::from_tiling(tiling);
            Corners {
                top_left: geometry.round_top_left,
                top_right: geometry.round_top_right,
                bottom_right: geometry.round_bottom_right,
                bottom_left: geometry.round_bottom_left,
            }
        }
        Decorations::Server => Corners::default(),
    }
}

pub(crate) fn client_content_frame(decorations: Decorations) -> gpui::Edges<Pixels> {
    match decorations {
        Decorations::Client { tiling } => {
            let geometry = ClientDecorationGeometry::from_tiling(tiling);
            let side = |free: bool| {
                if free {
                    crate::RESIZE_BORDER + crate::app::constants::WINDOW_BORDER_SIZE
                } else {
                    px(0.0)
                }
            };
            gpui::Edges {
                top: side(geometry.free_top),
                right: side(geometry.free_right),
                bottom: side(geometry.free_bottom),
                left: side(geometry.free_left),
            }
        }
        Decorations::Server => gpui::Edges::default(),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WindowOutline {
    pub(crate) border: gpui::Edges<Pixels>,
    pub(crate) radii: Corners<Pixels>,
}

pub(crate) fn window_outline(decorations: Decorations) -> WindowOutline {
    match decorations {
        Decorations::Client { tiling } => {
            let geometry = ClientDecorationGeometry::from_tiling(tiling);
            let side = |free: bool| {
                if free {
                    crate::app::constants::WINDOW_BORDER_SIZE
                } else {
                    px(0.0)
                }
            };
            WindowOutline {
                border: gpui::Edges {
                    top: side(geometry.free_top),
                    right: side(geometry.free_right),
                    bottom: side(geometry.free_bottom),
                    left: side(geometry.free_left),
                },
                radii: geometry.corner_radii(),
            }
        }
        Decorations::Server => WindowOutline::default(),
    }
}

thread_local! {
    static ACTIVE_WINDOW_OUTLINE: std::cell::Cell<WindowOutline> =
        std::cell::Cell::new(WindowOutline::default());
}

pub(crate) fn set_window_outline(outline: WindowOutline) {
    ACTIVE_WINDOW_OUTLINE.set(outline);
}

pub(crate) fn active_window_outline() -> WindowOutline {
    ACTIVE_WINDOW_OUTLINE.get()
}

pub(crate) fn client_side_window_shell(
    content: impl IntoElement,
    window: &mut Window,
    background: Hsla,
    border_color: Hsla,
) -> impl IntoElement {
    let decorations = crate::window_chrome::csd::decorations(window);
    window.set_client_inset(declared_client_inset(decorations, window.is_fullscreen()));
    #[cfg(target_os = "linux")]
    window.set_client_corner_radii(client_frame(decorations).1);

    let mut outer = div()
        .id("window-backdrop")
        .key_context(crate::keybindings::APP_KEY_CONTEXT)
        .relative()
        .size_full();
    let mut surface = div()
        .id("window-surface")
        .size_full()
        .cursor(CursorStyle::Arrow)
        .bg(background)
        .child(content);

    match decorations {
        Decorations::Server => outer.child(surface),
        Decorations::Client { tiling } => {
            let geometry = ClientDecorationGeometry::from_tiling(tiling);
            surface = surface
                .border_color(border_color)
                .when(geometry.round_top_left, |surface| {
                    surface.rounded_tl(crate::app::constants::WINDOW_CORNER_RADIUS)
                })
                .when(geometry.round_top_right, |surface| {
                    surface.rounded_tr(crate::app::constants::WINDOW_CORNER_RADIUS)
                })
                .when(geometry.round_bottom_left, |surface| {
                    surface.rounded_bl(crate::app::constants::WINDOW_CORNER_RADIUS)
                })
                .when(geometry.round_bottom_right, |surface| {
                    surface.rounded_br(crate::app::constants::WINDOW_CORNER_RADIUS)
                })
                .when(geometry.free_top, |surface| {
                    surface.border_t(crate::app::constants::WINDOW_BORDER_SIZE)
                })
                .when(geometry.free_bottom, |surface| {
                    surface.border_b(crate::app::constants::WINDOW_BORDER_SIZE)
                })
                .when(geometry.free_left, |surface| {
                    surface.border_l(crate::app::constants::WINDOW_BORDER_SIZE)
                })
                .when(geometry.free_right, |surface| {
                    surface.border_r(crate::app::constants::WINDOW_BORDER_SIZE)
                })
                .when(geometry.draw_shadow, |surface| {
                    surface.shadow(vec![
                        gpui::BoxShadow::new(px(0.0), px(0.0), gpui::hsla(0.0, 0.0, 0.0, 0.4))
                            .blur_radius(crate::RESIZE_BORDER / 2.0),
                    ])
                });

            outer = outer
                .bg(gpui::transparent_black())
                .when(geometry.free_top, |outer| outer.pt(crate::RESIZE_BORDER))
                .when(geometry.free_bottom, |outer| outer.pb(crate::RESIZE_BORDER))
                .when(geometry.free_left, |outer| outer.pl(crate::RESIZE_BORDER))
                .when(geometry.free_right, |outer| outer.pr(crate::RESIZE_BORDER))
                .on_mouse_move(move |event, window, _| {
                    let window_size = window.window_bounds().get_bounds().size;
                    if resize_edge(
                        event.position,
                        crate::RESIZE_BORDER * 2.0,
                        window_size,
                        tiling,
                    )
                    .is_some()
                    {
                        window.refresh();
                    }
                })
                .on_mouse_down(MouseButton::Left, move |event, window, _| {
                    let window_size = window.window_bounds().get_bounds().size;
                    if let Some(edge) =
                        resize_edge(event.position, crate::RESIZE_BORDER, window_size, tiling)
                    {
                        window.start_window_resize(edge);
                    }
                })
                .child(surface)
                .child(
                    canvas(
                        |_bounds, window, _| {
                            window.insert_hitbox(
                                Bounds::new(
                                    point(px(0.0), px(0.0)),
                                    window.window_bounds().get_bounds().size,
                                ),
                                HitboxBehavior::Normal,
                            )
                        },
                        move |_bounds, hitbox, window, _| {
                            let Some(edge) = resize_edge(
                                window.mouse_position(),
                                crate::RESIZE_BORDER,
                                window.window_bounds().get_bounds().size,
                                tiling,
                            ) else {
                                return;
                            };
                            window.set_cursor_style(
                                match edge {
                                    ResizeEdge::Top | ResizeEdge::Bottom => {
                                        CursorStyle::ResizeUpDown
                                    }
                                    ResizeEdge::Left | ResizeEdge::Right => {
                                        CursorStyle::ResizeLeftRight
                                    }
                                    ResizeEdge::TopLeft | ResizeEdge::BottomRight => {
                                        CursorStyle::ResizeUpLeftDownRight
                                    }
                                    ResizeEdge::TopRight | ResizeEdge::BottomLeft => {
                                        CursorStyle::ResizeUpRightDownLeft
                                    }
                                },
                                &hitbox,
                            );
                        },
                    )
                    .size_full()
                    .absolute(),
                );
            outer
        }
    }
}

pub fn resize_edge(
    pos: Point<Pixels>,
    border: Pixels,
    window_size: Size<Pixels>,
    tiling: gpui::Tiling,
) -> Option<ResizeEdge> {
    let inner = Bounds::new(Point::default(), window_size).inset(border * 1.5);
    if inner.contains(&pos) {
        return None;
    }

    let corner = size(border * 1.5, border * 1.5);

    if !tiling.top && !tiling.left && Bounds::new(point(px(0.), px(0.)), corner).contains(&pos) {
        return Some(ResizeEdge::TopLeft);
    }
    if !tiling.top
        && !tiling.right
        && Bounds::new(point(window_size.width - corner.width, px(0.)), corner).contains(&pos)
    {
        return Some(ResizeEdge::TopRight);
    }
    if !tiling.bottom
        && !tiling.left
        && Bounds::new(point(px(0.), window_size.height - corner.height), corner).contains(&pos)
    {
        return Some(ResizeEdge::BottomLeft);
    }
    if !tiling.bottom
        && !tiling.right
        && Bounds::new(
            point(
                window_size.width - corner.width,
                window_size.height - corner.height,
            ),
            corner,
        )
        .contains(&pos)
    {
        return Some(ResizeEdge::BottomRight);
    }

    if !tiling.top && pos.y <= border {
        Some(ResizeEdge::Top)
    } else if !tiling.bottom && pos.y >= window_size.height - border {
        Some(ResizeEdge::Bottom)
    } else if !tiling.left && pos.x <= border {
        Some(ResizeEdge::Left)
    } else if !tiling.right && pos.x >= window_size.width - border {
        Some(ResizeEdge::Right)
    } else {
        None
    }
}

pub(crate) fn render_button_group(
    side: &'static str,
    is_maximized: bool,
    bar_height: Pixels,
    group_corners: Corners<Pixels>,
    supported: &WindowControls,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Option<AnyElement> {
    let buttons: Vec<WindowButton> = CAPTION_BUTTONS
        .into_iter()
        .filter(|button| match button {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .collect();
    let last = buttons.len().saturating_sub(1);
    let children: Vec<AnyElement> = buttons
        .into_iter()
        .enumerate()
        .map(|(index, button)| {
            let corners = Corners {
                bottom_left: if index == 0 {
                    group_corners.bottom_left
                } else {
                    px(0.)
                },
                top_right: if index == last {
                    group_corners.top_right
                } else {
                    px(0.)
                },
                ..Corners::default()
            };
            render_window_button(
                side,
                button,
                is_maximized,
                bar_height,
                corners,
                on_close.clone(),
            )
            .into_any_element()
        })
        .collect();

    if children.is_empty() {
        return None;
    }

    Some(
        div()
            .flex()
            .flex_row()
            .items_center()
            .when(cfg!(target_os = "windows"), |d| d.h(bar_height))
            .when(!cfg!(target_os = "windows"), |d| {
                d.gap(TITLE_BAR_CONTROL_SPACING).px(CAPTION_GROUP_INSET)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(children)
            .into_any_element(),
    )
}

pub(crate) const NATIVE_CAPTION_ACTIONS: bool = cfg!(target_os = "windows");

pub(crate) fn start_title_bar_move(window: &Window) {
    if !NATIVE_CAPTION_ACTIONS {
        window.start_window_move();
    }
}

pub(crate) fn zoom_from_title_bar(window: &Window) {
    if !NATIVE_CAPTION_ACTIONS {
        window.zoom_window();
    }
}

#[cfg(target_os = "windows")]
fn windows_maximize_command(is_maximized: bool) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_RESTORE};

    if is_maximized {
        SW_RESTORE
    } else {
        SW_MAXIMIZE
    }
}

fn toggle_window_maximize(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::ShowWindowAsync;

        let Ok(window_handle) = HasWindowHandle::window_handle(window) else {
            log::warn!("Could not obtain the Win32 window handle for maximize/restore");
            return;
        };
        let RawWindowHandle::Win32(window_handle) = window_handle.as_raw() else {
            log::warn!("PaneFlow received a non-Win32 window handle on Windows");
            return;
        };
        let hwnd = window_handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        let command = windows_maximize_command(window.is_maximized());

        let _ = unsafe { ShowWindowAsync(hwnd, command) };
    }

    #[cfg(not(target_os = "windows"))]
    window.zoom_window();
}

pub(crate) fn render_window_button(
    side: &'static str,
    button: WindowButton,
    is_maximized: bool,
    bar_height: Pixels,
    corners: Corners<Pixels>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> crate::ui_primitives::AnimatedHover {
    let id = match button {
        WindowButton::Minimize => "wc-minimize",
        WindowButton::Maximize => "wc-maximize",
        WindowButton::Close => "wc-close",
    };

    let icon_path = match (button, is_maximized) {
        (WindowButton::Minimize, _) => "icons/caption/minus-sign.svg",
        (WindowButton::Maximize, true) => "icons/caption/copy-01.svg",
        (WindowButton::Maximize, false) => "icons/caption/square.svg",
        (WindowButton::Close, _) => "icons/caption/cancel-01.svg",
    };
    let windows_glyph = windows_caption_glyph(button, is_maximized);

    let control_area = match button {
        WindowButton::Minimize => WindowControlArea::Min,
        WindowButton::Maximize => WindowControlArea::Max,
        WindowButton::Close => WindowControlArea::Close,
    };

    let element_id = SharedString::from(format!("{id}-{side}"));
    let is_windows = cfg!(target_os = "windows");
    let is_close = matches!(button, WindowButton::Close);
    let (button_width, button_height) = if is_windows {
        (WINDOWS_CAPTION_BUTTON_WIDTH, bar_height)
    } else {
        (CAPTION_BUTTON_SIZE, CAPTION_BUTTON_SIZE)
    };

    let selector = element_id.to_string();
    let btn = div()
        .id(element_id)
        .debug_selector(move || selector)
        .accessible_control(
            gpui::accesskit::Role::Button,
            window_button_label(button, is_maximized),
        )
        .window_control_area(control_area)
        .flex()
        .items_center()
        .justify_center()
        .w(button_width)
        .h(button_height)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            match button {
                WindowButton::Minimize => window.minimize_window(),
                WindowButton::Maximize => toggle_window_maximize(window),
                WindowButton::Close => on_close(window, cx),
            }
        });

    let ui = crate::theme::active_palette();
    let (resting_bg, hover_bg, pressed_bg, hover_text) = if is_windows && is_close {
        let red = Hsla::from(gpui::rgb(0xc42b1c));
        (
            red.opacity(0.0),
            red,
            Hsla::from(gpui::rgb(0xc84c3f)),
            Hsla::from(gpui::rgb(0xffffff)),
        )
    } else if is_windows {
        let hover = crate::app::constants::sidebar_tab_hover_background();
        (
            hover.opacity(0.0),
            hover,
            crate::app::constants::sidebar_tab_active_background(),
            ui.text_color,
        )
    } else {
        (
            ui.text_color.opacity(0.08),
            ui.text_color.opacity(0.16),
            ui.text_color.opacity(0.24),
            ui.text_color,
        )
    };

    btn.when(!is_windows, |btn| btn.rounded_full())
        .when(is_windows, |btn| {
            btn.rounded_tr(corners.top_right)
                .rounded_bl(corners.bottom_left)
        })
        .when(is_windows, |btn| {
            btn.font(windows_caption_font())
                .text_size(WINDOWS_CAPTION_GLYPH_SIZE)
        })
        .text_color(ui.text_color)
        .animated_hover_element(move |button_element, delta| {
            let color = lerp_color(ui.text_color, hover_text, delta);
            button_element
                .style()
                .bg(lerp_color(resting_bg, hover_bg, delta))
                .text_color(color);
            let icon = if is_windows {
                div()
                    .flex_none()
                    .text_color(color)
                    .child(windows_glyph)
                    .into_any_element()
            } else {
                svg()
                    .size(px(crate::app::constants::CHROME_ICON_SIZE))
                    .flex_none()
                    .path(icon_path)
                    .text_color(color)
                    .into_any_element()
            };
            button_element.extend([icon]);
        })
        .active(move |style| style.bg(pressed_bg).text_color(hover_text))
}

fn windows_caption_font() -> gpui::Font {
    gpui::Font {
        fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
            "Segoe MDL2 Assets".into(),
        ])),
        ..gpui::font("Segoe Fluent Icons")
    }
}

fn windows_caption_glyph(button: WindowButton, is_maximized: bool) -> &'static str {
    match (button, is_maximized) {
        (WindowButton::Minimize, _) => "\u{e921}",
        (WindowButton::Maximize, false) => "\u{e922}",
        (WindowButton::Maximize, true) => "\u{e923}",
        (WindowButton::Close, _) => "\u{e8bb}",
    }
}

pub(crate) fn window_button_label(button: WindowButton, is_maximized: bool) -> &'static str {
    match (button, is_maximized) {
        (WindowButton::Minimize, _) => "Minimize",
        (WindowButton::Maximize, true) => "Restore",
        (WindowButton::Maximize, false) => "Maximize",
        (WindowButton::Close, _) => "Close",
    }
}

#[cfg(test)]
thread_local! {
    static DECORATIONS_OVERRIDE: std::cell::Cell<Option<Decorations>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn override_decorations_for_test(decorations: Option<Decorations>) {
    DECORATIONS_OVERRIDE.set(decorations);
}

pub(crate) fn decorations(window: &gpui::Window) -> Decorations {
    #[cfg(test)]
    if let Some(decorations) = DECORATIONS_OVERRIDE.get() {
        return decorations;
    }
    window.window_decorations()
}

#[cfg(test)]
mod tests {
    use super::{
        ClientDecorationGeometry, WindowOutline, client_content_frame, client_frame,
        declared_client_inset, rounded_window_corners, window_outline,
    };
    use gpui::{
        Corners, Decorations, FocusHandle, Hsla, InteractiveElement as _, Styled as _, Tiling, px,
    };

    struct ShellProbe {
        content_focus: FocusHandle,
        new_file_tabs: usize,
    }

    impl gpui::Render for ShellProbe {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let content = gpui::div()
                .size_full()
                .track_focus(&self.content_focus)
                .on_action(cx.listener(|probe, _: &crate::DiffNewFileTab, _, _| {
                    probe.new_file_tabs += 1;
                }));
            super::client_side_window_shell(content, window, Hsla::default(), Hsla::default())
        }
    }

    #[gpui::test]
    fn gpui_does_not_dispatch_dock_chords_locally(cx: &mut gpui::TestAppContext) {
        cx.update(crate::keybindings::register_editing_keys);
        let (probe, mut cx) = cx.add_window_view(|_, cx| ShellProbe {
            content_focus: cx.focus_handle(),
            new_file_tabs: 0,
        });
        let cx = &mut cx;
        cx.update(|window, cx| probe.read(cx).content_focus.clone().focus(window, cx));
        cx.run_until_parked_with_frame();
        cx.simulate_keystrokes("secondary-g");
        cx.run_until_parked_with_frame();
        assert_eq!(cx.update(|_, cx| probe.read(cx).new_file_tabs), 0);
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                if cfg!(target_os = "macos") {
                    "cmd-g"
                } else {
                    "ctrl-g"
                },
                crate::DiffNewFileTab,
                Some("!Terminal && !TextInput && !CodeEditor"),
            )]);
        });
        cx.simulate_keystrokes("secondary-g");
        cx.run_until_parked_with_frame();
        assert_eq!(cx.update(|_, cx| probe.read(cx).new_file_tabs), 1);
    }

    #[test]
    fn a_fullscreen_window_keeps_declaring_the_inset_it_returns_to() {
        assert_eq!(
            declared_client_inset(Decorations::Server, true),
            crate::RESIZE_BORDER
        );
        assert_eq!(
            declared_client_inset(
                Decorations::Client {
                    tiling: Tiling::tiled()
                },
                true
            ),
            crate::RESIZE_BORDER
        );
        assert_eq!(declared_client_inset(Decorations::Server, false), px(0.0));
        assert_eq!(
            declared_client_inset(
                Decorations::Client {
                    tiling: Tiling::default()
                },
                false
            ),
            crate::RESIZE_BORDER
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_maximize_control_selects_restore_command() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_RESTORE};

        assert_eq!(super::windows_maximize_command(false), SW_MAXIMIZE);
        assert_eq!(super::windows_maximize_command(true), SW_RESTORE);
    }

    #[test]
    fn free_window_rounds_and_insets_every_edge() {
        assert_eq!(
            ClientDecorationGeometry::from_tiling(Tiling::default()),
            ClientDecorationGeometry {
                free_top: true,
                free_bottom: true,
                free_left: true,
                free_right: true,
                round_top_left: true,
                round_top_right: true,
                round_bottom_left: true,
                round_bottom_right: true,
                draw_shadow: true,
            }
        );
    }

    #[test]
    fn tiled_top_edge_loses_top_rounding_padding_and_shadow() {
        let geometry = ClientDecorationGeometry::from_tiling(Tiling {
            top: true,
            ..Tiling::default()
        });
        assert!(!geometry.free_top);
        assert!(!geometry.round_top_left);
        assert!(!geometry.round_top_right);
        assert!(geometry.round_bottom_left);
        assert!(geometry.round_bottom_right);
        assert!(!geometry.draw_shadow);
    }

    #[test]
    fn client_decorations_report_the_drawn_corner_radius_next_to_the_inset() {
        let radius = crate::app::constants::WINDOW_CORNER_RADIUS;
        assert_eq!(
            client_frame(Decorations::Client {
                tiling: Tiling::default()
            }),
            (crate::RESIZE_BORDER, Corners::all(radius))
        );
        assert_eq!(
            client_frame(Decorations::Client {
                tiling: Tiling {
                    left: true,
                    ..Tiling::default()
                }
            }),
            (
                crate::RESIZE_BORDER,
                Corners {
                    top_left: px(0.0),
                    top_right: radius,
                    bottom_left: px(0.0),
                    bottom_right: radius,
                }
            )
        );
        assert_eq!(
            client_frame(Decorations::Client {
                tiling: Tiling::tiled()
            }),
            (crate::RESIZE_BORDER, Corners::default())
        );
    }

    #[test]
    fn the_rounded_window_corners_follow_the_drawn_radius() {
        for decorations in [
            Decorations::Server,
            Decorations::Client {
                tiling: Tiling::default(),
            },
            Decorations::Client {
                tiling: Tiling {
                    right: true,
                    ..Tiling::default()
                },
            },
            Decorations::Client {
                tiling: Tiling::tiled(),
            },
        ] {
            let radii = client_frame(decorations).1;
            let rounded = rounded_window_corners(decorations);
            assert_eq!(rounded.top_left, radii.top_left > px(0.0));
            assert_eq!(rounded.top_right, radii.top_right > px(0.0));
            assert_eq!(rounded.bottom_right, radii.bottom_right > px(0.0));
            assert_eq!(rounded.bottom_left, radii.bottom_left > px(0.0));
        }
    }

    #[test]
    fn the_content_sits_inside_the_inset_and_border_of_each_free_side() {
        let frame = crate::RESIZE_BORDER + crate::app::constants::WINDOW_BORDER_SIZE;
        assert_eq!(
            client_content_frame(Decorations::Client {
                tiling: Tiling::default()
            }),
            gpui::Edges::all(frame)
        );
        assert_eq!(
            client_content_frame(Decorations::Client {
                tiling: Tiling {
                    right: true,
                    ..Tiling::default()
                }
            }),
            gpui::Edges {
                top: frame,
                right: px(0.0),
                bottom: frame,
                left: frame,
            }
        );
        assert_eq!(
            client_content_frame(Decorations::Client {
                tiling: Tiling::tiled()
            }),
            gpui::Edges::default()
        );
        assert_eq!(
            client_content_frame(Decorations::Server),
            gpui::Edges::default()
        );
    }

    #[test]
    fn the_window_outline_is_the_drawn_border_and_corners() {
        let border = crate::app::constants::WINDOW_BORDER_SIZE;
        let radius = crate::app::constants::WINDOW_CORNER_RADIUS;
        assert_eq!(
            window_outline(Decorations::Client {
                tiling: Tiling::default()
            }),
            WindowOutline {
                border: gpui::Edges::all(border),
                radii: Corners::all(radius),
            }
        );
        assert_eq!(
            window_outline(Decorations::Client {
                tiling: Tiling {
                    left: true,
                    ..Tiling::default()
                }
            }),
            WindowOutline {
                border: gpui::Edges {
                    top: border,
                    right: border,
                    bottom: border,
                    left: px(0.0),
                },
                radii: Corners {
                    top_left: px(0.0),
                    top_right: radius,
                    bottom_right: radius,
                    bottom_left: px(0.0),
                },
            }
        );
        assert_eq!(
            window_outline(Decorations::Server),
            WindowOutline::default()
        );
    }

    #[test]
    fn server_decorations_report_no_inset_and_square_corners() {
        assert_eq!(
            client_frame(Decorations::Server),
            (px(0.0), Corners::default())
        );
    }
}
