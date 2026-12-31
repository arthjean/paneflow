use super::Step;
use gpui::{AnyElement, Div, IntoElement, ParentElement, Styled, div, img, px, svg};

pub(super) const WELCOME_HERO: f32 = 192.;
pub(super) const HERO: f32 = 72.;
const INSTALLED_MARK: f32 = 18.;
const INSTALLED_ON_LIGHT: u32 = 0x1A7F4B;
const INSTALLED_ON_DARK: u32 = 0x2B9D68;
const STYLING_BACK: &str = "icons/settings/nav/themes.svg";
const STYLING_FRONT: &str = "icons/settings/nav/interface.svg";
const CHECK: &str = "icons/settings/tick-02.svg";

fn settings_tile(path: &'static str, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .child(crate::device_svg::stretched_device_svg(
            path,
            gpui::size(1., 1.),
        ))
}

pub(super) fn hero(step: Step) -> Option<AnyElement> {
    let hero = match step {
        Step::Welcome => img(crate::window_chrome::title_bar::APP_ICON_LARGE)
            .flex_none()
            .size(px(WELCOME_HERO))
            .into_any_element(),
        Step::Styling => {
            let back = HERO * 0.9;
            div()
                .relative()
                .flex_none()
                .size(px(HERO))
                .child(
                    settings_tile(STYLING_BACK, back)
                        .absolute()
                        .left(px((HERO - back) / 2. + 21.))
                        .top(px((HERO - back) / 2. + 4.)),
                )
                .child(
                    settings_tile(STYLING_FRONT, HERO)
                        .absolute()
                        .left(px(-21.))
                        .top_0(),
                )
                .into_any_element()
        }
        Step::Integrations | Step::Migrate | Step::Devices | Step::Finish => return None,
    };
    Some(hero)
}

pub(super) fn installed_mark(light: bool) -> Div {
    div()
        .flex_none()
        .size(px(INSTALLED_MARK))
        .rounded_full()
        .bg(gpui::rgb(if light {
            INSTALLED_ON_LIGHT
        } else {
            INSTALLED_ON_DARK
        }))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .flex_none()
                .size(px(14.))
                .path(CHECK)
                .text_color(gpui::white()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_svg::stretched_device_raster;
    use gpui::{Bounds, point, size};

    #[test]
    fn the_styling_hero_has_one_texel_per_device_pixel_at_every_display_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            for path in [STYLING_BACK, STYLING_FRONT] {
                let area = Bounds::new(point(px(0.), px(0.)), size(px(HERO), px(HERO)));
                let (_, image) =
                    stretched_device_raster(path, area, size(1., 1.), scale).expect(path);
                let side = (HERO * scale).round() as i32;
                assert_eq!(
                    (image.size(0).width.0, image.size(0).height.0),
                    (side, side)
                );
            }
        }
    }
}
