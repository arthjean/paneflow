use gpui::{Hsla, Pixels, WindowBackgroundAppearance, px};

pub(crate) const SIDEBAR_WIDTH: f32 = 240.;
pub(crate) const SIDEBAR_TITLE_ACTIONS_INSET: f32 = 9.;
pub(crate) const SIDEBAR_TITLE_LEADING_EXTENT: f32 = 64.;
pub(crate) const TITLE_BAR_EDGE_INSET: Pixels = px(8.);
pub(crate) const TITLE_BAR_CONTROL_SPACING: Pixels = px(12.);
pub(crate) const TITLE_BAR_CONTROL_SIZE: Pixels = px(20.);
pub(crate) const TITLE_BAR_APP_ICON_SIZE: Pixels = px(16.);
pub(crate) const HEADER_BUTTON_WIDTH: f32 = 26.;
pub(crate) const HEADER_BUTTON_HEIGHT: f32 = 24.;
pub(crate) const PANE_ACTION_ICON_SIZE: f32 = 13.;
pub(crate) const TITLE_BAR_MIN_HEIGHT: Pixels = px(40.);
pub(crate) const PANEL_INSET: f32 = 4.;
pub(crate) const PANE_OUTER_GUTTER: f32 = 2.;
pub(crate) const PANEL_CORNER_RADIUS: Pixels = WINDOW_CORNER_RADIUS;
pub(crate) const PANE_CARD_RADIUS: Pixels = px(24.);
pub(crate) const PANE_RADIUS: Pixels = px(8.);
pub(crate) const ROUNDED_PANE_HEADER_HEIGHT: f32 = 28.;
pub(crate) const CHROME_ICON_SIZE: f32 = 12.;
pub(crate) const SIDEBAR_HEADER_ICON_SIZE: f32 = 14.;
pub(crate) const CLASSIC_PANE_HEADER_HEIGHT: f32 = 44.;
pub(crate) const ROUNDED_PANE_TOP: f32 = PANEL_INSET + PANE_OUTER_GUTTER;
pub(crate) const WINDOW_CONTROLS_CARD_RADIUS: Pixels = px(6.);
pub(crate) const WINDOW_CONTROLS_CARD_BORDER: Pixels = px(1.);

pub(crate) fn pane_header_height() -> f32 {
    crate::ui_primitives::interface_style::pick(
        ROUNDED_PANE_HEADER_HEIGHT,
        CLASSIC_PANE_HEADER_HEIGHT,
    )
}

pub(crate) const ROUNDED_TITLE_ROW_HEIGHT: f32 = 2. * ROUNDED_PANE_TOP + ROUNDED_PANE_HEADER_HEIGHT;

pub(crate) fn title_bar_height(rem_size: Pixels) -> Pixels {
    let classic = (1.75 * rem_size).max(TITLE_BAR_MIN_HEIGHT);
    crate::ui_primitives::interface_style::pick(classic.max(px(ROUNDED_TITLE_ROW_HEIGHT)), classic)
}

pub(crate) fn title_bar_content_top(rem_size: Pixels) -> Pixels {
    let height = title_bar_height(rem_size);
    crate::ui_primitives::interface_style::pick(height - px(ROUNDED_PANE_TOP), height)
}
pub(crate) const SETTINGS_CARD_RADIUS: Pixels = px(20.);
pub(crate) const TOAST_RADIUS: Pixels = px(20.);
pub(crate) const DIFF_DOCK_CONTENT_INSET: Pixels = px(8.);
pub(crate) const PANE_CONTENT_INSET_X: f32 = 10.;
pub(crate) const PANE_CONTENT_INSET_Y: f32 = 6.;
const SIDEBAR_TAB_ACTIVE_OPACITY: f32 = 0.16;
const SIDEBAR_TAB_HOVER_OPACITY: f32 = 0.10;

pub(crate) const SIDEBAR_TAB_CORNER_RADIUS: Pixels = px(8.);
pub(crate) const RAIL_ROW_RADIUS: Pixels = px(9.);

pub(crate) fn rail_row_radius() -> Pixels {
    crate::ui_primitives::interface_style::pick(
        RAIL_ROW_RADIUS,
        crate::ui_primitives::interface_style::CLASSIC_CONTROL,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn initial_window_background(
    _config: &paneflow_config::schema::PaneFlowConfig,
) -> WindowBackgroundAppearance {
    WindowBackgroundAppearance::Opaque
}

#[cfg(target_os = "windows")]
pub(crate) fn initial_window_background(
    _config: &paneflow_config::schema::PaneFlowConfig,
) -> WindowBackgroundAppearance {
    if windows_supports_system_backdrop() {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn initial_window_background(
    config: &paneflow_config::schema::PaneFlowConfig,
) -> WindowBackgroundAppearance {
    crate::window_chrome::system_blur::appearance(crate::window_chrome::veil::Backdrop::new(
        config.resolved_background_style(),
        true,
        crate::window_chrome::veil::BlurSupport::Full,
    ))
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_supports_system_backdrop() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(windows_build_has_system_backdrop)
}

#[cfg(target_os = "windows")]
fn windows_build_has_system_backdrop() -> bool {
    #[repr(C)]
    struct RtlOsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(version: *mut RtlOsVersionInfo) -> i32;
    }

    let mut version = RtlOsVersionInfo {
        size: std::mem::size_of::<RtlOsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        service_pack: [0; 128],
    };

    unsafe { RtlGetVersion(&mut version) >= 0 && version.build >= 22_621 }
}

pub(crate) fn cockpit_chrome_background(_shell: Hsla, _blended: bool) -> Hsla {
    crate::window_chrome::veil::chrome_over_shell()
}

pub(crate) fn cockpit_backdrop_background(
    background: Hsla,
    backdrop: crate::window_chrome::veil::Backdrop,
) -> Hsla {
    backdrop.over_shell(background)
}

pub(crate) fn cockpit_shell_background(
    background: Hsla,
    backdrop: crate::window_chrome::veil::Backdrop,
) -> Hsla {
    backdrop.shell(background)
}

pub(crate) fn sidebar_tab_active_background() -> Hsla {
    sidebar_tab_background(SIDEBAR_TAB_ACTIVE_OPACITY)
}

pub(crate) fn sidebar_menu_background(
    style: paneflow_config::schema::BackgroundStyle,
    ui: crate::theme::ColorPalette,
) -> Hsla {
    if style != paneflow_config::schema::BackgroundStyle::Themed {
        sidebar_tab_fill(
            SIDEBAR_TAB_ACTIVE_OPACITY,
            crate::window_chrome::veil::Backdrop::THEMED,
        )
    } else {
        crate::settings::components::select_menu_surface(ui)
    }
}

pub(crate) fn sidebar_filter_icon_color() -> Hsla {
    gpui::rgb(if crate::theme::active_palette().background.l > 0.5 {
        0x000000
    } else {
        0xffffff
    })
    .into()
}

pub(crate) const STATUS_DONE_RGBA: gpui::Rgba = gpui::Rgba {
    r: 0.25,
    g: 0.56,
    b: 1.0,
    a: 1.0,
};

pub(crate) const STATUS_BLOCKED_RGBA: gpui::Rgba = gpui::Rgba {
    r: 0.95,
    g: 0.48,
    b: 0.16,
    a: 1.0,
};

pub(crate) const STATUS_WORKING_RGBA: gpui::Rgba = gpui::Rgba {
    r: 0.95,
    g: 0.79,
    b: 0.3,
    a: 1.0,
};

pub(crate) fn status_working_color() -> Hsla {
    STATUS_WORKING_RGBA.into()
}

pub(crate) fn status_done_color() -> Hsla {
    STATUS_DONE_RGBA.into()
}

pub(crate) fn status_blocked_color() -> Hsla {
    STATUS_BLOCKED_RGBA.into()
}

pub(crate) fn sidebar_needs_input_color() -> Hsla {
    gpui::rgb(if crate::theme::active_palette().background.l > 0.5 {
        0x92400e
    } else {
        0xfbbf24
    })
    .into()
}

pub(crate) fn sidebar_finished_color() -> Hsla {
    gpui::rgb(if crate::theme::active_palette().background.l > 0.5 {
        0x0369a1
    } else {
        0x83c3ff
    })
    .into()
}

pub(crate) fn filter_match_color() -> Hsla {
    gpui::rgb(if crate::theme::active_palette().background.l > 0.5 {
        0x0550ae
    } else {
        0x5aa6ff
    })
    .into()
}

const STAR_BANNER_BLUE: u32 = 0x1a6ff6;

pub(crate) fn star_banner_wash() -> gpui::Background {
    let (lead, tail) = if crate::theme::active_palette().background.l > 0.5 {
        (0.16, 0.04)
    } else {
        (0.30, 0.07)
    };
    let blue: Hsla = gpui::rgb(STAR_BANNER_BLUE).into();
    gpui::linear_gradient(
        90.,
        gpui::linear_color_stop(blue.opacity(lead), 0.),
        gpui::linear_color_stop(blue.opacity(tail), 1.),
    )
    .color_space(gpui::ColorSpace::Oklab)
}

pub(crate) fn star_banner_glyph_color() -> Hsla {
    gpui::rgb(if crate::theme::active_palette().background.l > 0.5 {
        STAR_BANNER_BLUE
    } else {
        0x8fb8ff
    })
    .into()
}

pub(crate) fn icon_button_background() -> Hsla {
    sidebar_tab_background(crate::ui_primitives::ICON_BUTTON_FILL_OPACITY)
}

pub(crate) fn sidebar_tab_hover_background() -> Hsla {
    sidebar_tab_background(SIDEBAR_TAB_HOVER_OPACITY)
}

fn sidebar_tab_background(opacity: f32) -> Hsla {
    sidebar_tab_fill(opacity, crate::window_chrome::veil::frame_backdrop())
}

fn sidebar_tab_fill(opacity: f32, backdrop: crate::window_chrome::veil::Backdrop) -> Hsla {
    let theme = crate::theme::active_palette();
    let tint = theme.overlay_tint_color.opacity(opacity);
    backdrop.tint_over_shell(tint, theme.title_bar_color)
}

pub(crate) const TOAST_ENTER_MS: u64 = 180;
pub(crate) const TOAST_HOLD_MS: u64 = 1440;
pub(crate) const TOAST_EXIT_MS: u64 = 180;
pub(crate) const RELEASE_TOAST_DELAY_MS: u64 = 1500;
pub(crate) const UPDATE_CHECK_PILL_HOLD_MS: u64 = 3000;

pub(crate) const CLOSED_SESSION_GRACE_MS: u64 = paneflow_layout::CLOSED_SESSION_GRACE_MS;
pub(crate) const CLOSED_TAB_TOAST_MS: u64 = 5_000;

pub(crate) const RESIZE_BORDER: Pixels = px(10.0);
pub(crate) const WINDOW_CORNER_RADIUS: Pixels = px(10.0);
pub(crate) const WINDOW_BORDER_SIZE: Pixels = px(1.0);

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn linux_window_starts_opaque_until_the_display_backend_is_known() {
        for json in [
            serde_json::json!({}),
            serde_json::json!({ "background_style": "blended" }),
            serde_json::json!({ "background_style": "themed" }),
            serde_json::Value::Object(crate::config_writer::legacy_blended_config()),
        ] {
            let config: paneflow_config::schema::PaneFlowConfig =
                serde_json::from_value(json).expect("the config deserializes");
            assert_eq!(
                initial_window_background(&config),
                WindowBackgroundAppearance::Opaque
            );
        }
    }
}

#[cfg(test)]
mod material_tests {
    use super::*;

    #[test]
    fn a_sidebar_menu_over_a_translucent_window_hides_the_rows_beneath_it() {
        let ui = crate::theme::active_palette();
        let fill = sidebar_menu_background(paneflow_config::schema::BackgroundStyle::Blended, ui);

        assert_eq!(
            fill.a, 1.0,
            "a sidebar menu at alpha {} lets the sidebar rows show through, \
             since the compositor blur only reaches the desktop behind the window",
            fill.a
        );
    }

    use crate::window_chrome::veil::{Backdrop, BlurSupport};
    use paneflow_config::schema::BackgroundStyle;

    fn blended(blur: BlurSupport) -> Backdrop {
        Backdrop::new(BackgroundStyle::Blended, true, blur)
    }

    fn opaque(color: Hsla) -> Hsla {
        Hsla { a: 1.0, ..color }
    }

    #[test]
    fn a_veiled_shell_carries_one_veil_and_clears_the_corner_masks() {
        let dark = Hsla::from(gpui::rgb(0x141414));
        let light = Hsla::from(gpui::rgb(0xf5f7fd));
        let full = blended(BlurSupport::Full);

        assert_eq!(
            cockpit_shell_background(dark, full),
            full.shell(dark),
            "the shell veil comes from the veil module"
        );
        assert!((cockpit_shell_background(dark, full).a - 0.72).abs() < 1e-6);
        assert!((cockpit_shell_background(light, full).a - 0.80).abs() < 1e-6);
        assert_eq!(
            cockpit_backdrop_background(dark, full),
            gpui::transparent_black()
        );
        assert_eq!(
            cockpit_chrome_background(dark, true),
            gpui::transparent_black()
        );
    }

    #[test]
    fn a_shell_without_blur_thickens_its_veil() {
        let dark = Hsla::from(gpui::rgb(0x141414));
        let light = Hsla::from(gpui::rgb(0xf5f7fd));
        let none = blended(BlurSupport::None);

        assert!((cockpit_shell_background(dark, none).a - 0.93).abs() < 1e-6);
        assert!((cockpit_shell_background(light, none).a - 0.95).abs() < 1e-6);
        assert_eq!(
            cockpit_backdrop_background(dark, none),
            gpui::transparent_black()
        );
    }

    #[test]
    fn themed_fills_are_the_opaque_theme_colors() {
        let dark = gpui::hsla(0.71, 0.62, 0.32, 0.42);
        let light = gpui::hsla(0.09, 0.54, 0.78, 0.58);
        let solid = Hsla::from(gpui::rgb(0x141414));

        for background in [dark, light, solid] {
            for blur in [BlurSupport::Full, BlurSupport::None] {
                let themed = Backdrop::new(BackgroundStyle::Themed, true, blur);
                assert_eq!(
                    cockpit_shell_background(background, themed),
                    opaque(background)
                );
                assert_eq!(
                    cockpit_backdrop_background(background, themed),
                    opaque(background)
                );
            }
            assert_eq!(
                cockpit_chrome_background(background, false),
                gpui::transparent_black(),
                "themed chrome shows the shell, which carries the inactive window color"
            );
        }
        assert_eq!(cockpit_shell_background(solid, Backdrop::THEMED), solid);
    }

    #[test]
    fn an_invalid_background_style_renders_every_fill_themed() {
        let mut json = crate::config_writer::legacy_blended_config();
        json.insert("background_style".into(), serde_json::json!("mica"));
        let config: paneflow_config::schema::PaneFlowConfig =
            serde_json::from_value(serde_json::Value::Object(json))
                .expect("an invalid background_style still loads");
        let solid = Hsla::from(gpui::rgb(0x141414));

        for blur in [BlurSupport::Full, BlurSupport::None] {
            let backdrop = Backdrop::new(config.resolved_background_style(), true, blur);
            assert!(!backdrop.is_blended());
            assert_eq!(cockpit_shell_background(solid, backdrop), solid);
            assert_eq!(cockpit_backdrop_background(solid, backdrop), solid);
            assert_eq!(backdrop.terminal_card(solid), solid);
        }
    }

    #[test]
    fn a_blur_support_change_reaches_the_next_frame_veil() {
        let dark = Hsla::from(gpui::rgb(0x141414));
        let before = blended(BlurSupport::None);
        let after = blended(BlurSupport::Full);

        crate::window_chrome::veil::note_frame_backdrop(before);
        assert_eq!(crate::window_chrome::veil::frame_backdrop(), before);
        assert!((cockpit_shell_background(dark, before).a - 0.93).abs() < 1e-6);
        crate::window_chrome::veil::note_frame_backdrop(after);
        assert_eq!(crate::window_chrome::veil::frame_backdrop(), after);
        assert!((cockpit_shell_background(dark, after).a - 0.72).abs() < 1e-6);
        crate::window_chrome::veil::note_frame_backdrop(Backdrop::THEMED);
    }

    #[test]
    fn sidebar_tabs_preblend_their_tint_only_over_an_opaque_shell() {
        let theme = crate::theme::active_palette();
        let tint = theme.overlay_tint_color.opacity(SIDEBAR_TAB_ACTIVE_OPACITY);

        assert_eq!(
            sidebar_tab_fill(SIDEBAR_TAB_ACTIVE_OPACITY, blended(BlurSupport::Full)),
            tint
        );
        assert_eq!(
            sidebar_tab_fill(SIDEBAR_TAB_ACTIVE_OPACITY, Backdrop::THEMED),
            opaque(theme.title_bar_color).blend(tint)
        );
    }
}
