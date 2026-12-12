use gpui::{Hsla, Rgba};

use crate::terminal::element::{
    SELECTION_MIN_APCA_CONTRAST, apca_contrast, ensure_minimum_contrast, mix_in_oklab,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteAppearance {
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq)]
pub struct ColorPalette {
    pub name: &'static str,
    pub appearance: PaletteAppearance,
    pub background: Hsla,
    pub foreground: Hsla,
    pub cursor: Hsla,
    pub cursor_text: Hsla,
    pub terminal_selection_background: Hsla,
    pub terminal_selection_foreground: Hsla,
    pub surface_color: Hsla,
    pub surface_hover_color: Hsla,
    pub divider_color: Hsla,
    pub text_color: Hsla,
    pub text_muted_color: Hsla,
    pub overlay_tint_color: Hsla,
    pub scrollbar_bar_color: Hsla,
    pub scrollbar_active_color: Hsla,
    pub tooltip_background_color: Hsla,
    pub tooltip_border_color: Hsla,
    pub tooltip_text_color: Hsla,
    pub tooltip_alt_text_color: Hsla,
    pub accent_color: Hsla,
    pub danger_color: Hsla,
    pub outline_color: Hsla,
    pub highlight_color: Hsla,
    pub selection_background: Hsla,
    pub selection_foreground: Hsla,
    pub colors: [Hsla; 16],
    pub bright_foreground: Hsla,
    pub dim_foreground: Hsla,
    pub link_color: Hsla,
    pub title_bar_color: Hsla,
    pub title_bar_inactive_color: Hsla,
    pub card_color: Hsla,
    pub chrome_color: Hsla,
    pub added_color: Hsla,
    pub modified_color: Hsla,
    pub deleted_color: Hsla,
    pub conflict_color: Hsla,
    pub added_background_color: Hsla,
    pub deleted_background_color: Hsla,
    pub added_word_color: Hsla,
    pub deleted_word_color: Hsla,
    pub own_diff_washes: bool,
    pub syntax: SyntaxPalette,
}

#[derive(Clone, Copy, PartialEq)]
pub struct SyntaxPalette {
    pub comment: Hsla,
    pub comment_doc: Hsla,
    pub keyword: Hsla,
    pub function: Hsla,
    pub r#type: Hsla,
    pub constructor: Hsla,
    pub string: Hsla,
    pub string_escape: Hsla,
    pub string_special: Hsla,
    pub number: Hsla,
    pub boolean: Hsla,
    pub constant: Hsla,
    pub constant_builtin: Hsla,
    pub property: Hsla,
    pub variable: Hsla,
    pub variable_builtin: Hsla,
    pub operator: Hsla,
    pub punctuation: Hsla,
    pub punctuation_special: Hsla,
    pub attribute: Hsla,
    pub tag: Hsla,
    pub label: Hsla,
    pub namespace: Hsla,
    pub title: Hsla,
    pub text_literal: Hsla,
    pub link_uri: Hsla,
    pub link_text: Hsla,
    pub emphasis: Hsla,
    pub emphasis_strong: Hsla,
}

impl SyntaxPalette {
    pub fn catppuccin_mocha() -> Self {
        Self {
            comment: h(0x989898),
            comment_doc: h(0xa0a0a0),
            keyword: h(0xb070ff),
            function: h(0xa868e8),
            r#type: h(0xf89850),
            constructor: h(0xa868e8),
            string: h(0x40c878),
            string_escape: h(0x70c8f0),
            string_special: h(0xf87878),
            number: h(0xf8c060),
            boolean: h(0xf0b858),
            constant: h(0xf8d878),
            constant_builtin: h(0x70c8f0),
            property: h(0xf0a060),
            variable: h(0xdddddd),
            variable_builtin: h(0xf8a858),
            operator: h(0x70c8f0),
            punctuation: h(0xdddddd),
            punctuation_special: h(0xf87878),
            attribute: h(0x78d0f8),
            tag: h(0xf87070),
            label: h(0xf0c8b8),
            namespace: h(0xdddddd),
            title: h(0xff8080),
            text_literal: h(0x48d080),
            link_uri: h(0x70c8f0),
            link_text: h(0xb070ff),
            emphasis: h(0xf08090),
            emphasis_strong: h(0xf0c8b8),
        }
    }

    pub fn catppuccin_latte() -> Self {
        Self {
            comment: h(0x9ca0b0),
            comment_doc: h(0x8c8fa1),
            keyword: h(0x8839ef),
            function: h(0x1e66f5),
            r#type: h(0x179299),
            constructor: h(0x1e66f5),
            string: h(0x40a02b),
            string_escape: h(0x04a5e5),
            string_special: h(0xea76cb),
            number: h(0xfe640b),
            boolean: h(0xfe640b),
            constant: h(0xdf8e1d),
            constant_builtin: h(0x209fb5),
            property: h(0xd20f39),
            variable: h(0x262626),
            variable_builtin: h(0xfe640b),
            operator: h(0x04a5e5),
            punctuation: h(0x262626),
            punctuation_special: h(0xe64553),
            attribute: h(0x1e66f5),
            tag: h(0xd20f39),
            label: h(0xdc8a78),
            namespace: h(0x262626),
            title: h(0xd20f39),
            text_literal: h(0x40a02b),
            link_uri: h(0x04a5e5),
            link_text: h(0x1e66f5),
            emphasis: h(0xe64553),
            emphasis_strong: h(0xdd7878),
        }
    }

    #[cfg(test)]
    pub(crate) fn all_slots(&self) -> [Hsla; 29] {
        [
            self.comment,
            self.comment_doc,
            self.keyword,
            self.function,
            self.r#type,
            self.constructor,
            self.string,
            self.string_escape,
            self.string_special,
            self.number,
            self.boolean,
            self.constant,
            self.constant_builtin,
            self.property,
            self.variable,
            self.variable_builtin,
            self.operator,
            self.punctuation,
            self.punctuation_special,
            self.attribute,
            self.tag,
            self.label,
            self.namespace,
            self.title,
            self.text_literal,
            self.link_uri,
            self.link_text,
            self.emphasis,
            self.emphasis_strong,
        ]
    }
}

pub(super) fn h(hex: u32) -> Hsla {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    Hsla::from(Rgba { r, g, b, a: 1.0 })
}

pub(super) fn ha(hex: u32, alpha: f32) -> Hsla {
    let mut color = h(hex);
    color.a = alpha;
    color
}

pub(super) fn v4(r: f32, g: f32, b: f32, a: f32) -> Hsla {
    Hsla::from(Rgba { r, g, b, a })
}

pub(super) fn rgba(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    v4(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    )
}

const SELECTION_QUANTIZATION_MARGIN: f32 = 1.0;
const ACCENT_SELECTION_WHITE_MIX: f32 = 0.485;
const SCROLLBAR_TRACK_ALPHA: f32 = 0.10;
const CANONICAL_DARK_ADDED_HEX: u32 = 0x57d992;
const CANONICAL_DARK_DELETED_HEX: u32 = 0xff6f6a;

impl ColorPalette {
    pub fn is_light(&self) -> bool {
        self.appearance == PaletteAppearance::Light
    }

    pub fn scrollbar_track_color(&self) -> Hsla {
        Hsla {
            a: SCROLLBAR_TRACK_ALPHA,
            ..self.scrollbar_bar_color
        }
    }

    pub fn search_highlight_fill(&self) -> Hsla {
        Hsla {
            a: 1.0,
            ..self.highlight_color
        }
    }

    pub(crate) fn recompute_selection_foreground(&mut self) {
        let painted = self.background.blend(self.terminal_selection_background);
        let floor = SELECTION_MIN_APCA_CONTRAST + SELECTION_QUANTIZATION_MARGIN;
        let inverse = Hsla {
            a: 1.0,
            ..self.background
        };
        let ink = if apca_contrast(self.foreground, painted).abs() < floor
            && apca_contrast(inverse, painted).abs() >= floor
        {
            inverse
        } else {
            self.foreground
        };
        self.terminal_selection_foreground = ensure_minimum_contrast(ink, painted, floor, None);
    }

    pub(crate) fn keep_selection_foreground_if_legible(&mut self) {
        let painted = self.background.blend(self.terminal_selection_background);
        let floor = SELECTION_MIN_APCA_CONTRAST + SELECTION_QUANTIZATION_MARGIN;
        if apca_contrast(self.terminal_selection_foreground, painted).abs() < floor {
            self.recompute_selection_foreground();
        }
    }

    pub fn diff_colors(&self) -> DiffColors {
        if self.is_light() || self.own_diff_washes {
            return DiffColors {
                added: self.added_color,
                deleted: self.deleted_color,
                added_background: self.added_background_color,
                deleted_background: self.deleted_background_color,
                added_gutter_background: self.added_background_color,
                deleted_gutter_background: self.deleted_background_color,
            };
        }
        canonical_dark_diff()
    }
}

pub(super) fn canonical_dark_diff() -> DiffColors {
    DiffColors {
        added: h(CANONICAL_DARK_ADDED_HEX),
        deleted: h(CANONICAL_DARK_DELETED_HEX),
        added_background: h(0x1d3a2b),
        deleted_background: h(0x402425),
        added_gutter_background: h(0x16281f),
        deleted_gutter_background: h(0x2c1718),
    }
}

pub(super) fn with_accent_selection(mut palette: ColorPalette, accent: Hsla) -> ColorPalette {
    palette.terminal_selection_background = mix_in_oklab(
        Hsla { a: 1.0, ..accent },
        gpui::white(),
        ACCENT_SELECTION_WHITE_MIX,
    );
    palette.recompute_selection_foreground();
    palette
}

#[derive(Clone, Copy)]
pub struct DiffColors {
    pub added: Hsla,
    pub deleted: Hsla,
    pub added_background: Hsla,
    pub deleted_background: Hsla,
    pub added_gutter_background: Hsla,
    pub deleted_gutter_background: Hsla,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::builtin::{THEMES, default_dark, default_light, theme_by_name};
    use crate::theme::catalog::{alpine_milk, basalt_shore, silver_point_dark, silver_point_light};

    fn every_palette() -> Vec<ColorPalette> {
        THEMES.iter().map(|(_, palette)| palette()).collect()
    }

    fn channels(color: Hsla) -> [i32; 3] {
        let rgba = Rgba::from(color);
        [rgba.r, rgba.g, rgba.b].map(|channel| (channel * 255.0).round() as i32)
    }

    fn assert_hex(color: Hsla, hex: u32, alpha: f32, label: &str) {
        let expected = [(hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff].map(|c| c as i32);
        let measured = channels(color);
        for (channel, wanted) in measured.iter().zip(expected) {
            assert!(
                (channel - wanted).abs() <= 1,
                "{label}: {measured:?} differs from #{hex:06x}"
            );
        }
        assert!(
            (color.a - alpha).abs() < 1e-3,
            "{label}: alpha {} differs from {alpha}",
            color.a
        );
    }

    #[test]
    fn default_light_carries_every_color_of_rex_default_light() {
        let p = default_light();
        assert_eq!(p.name, "Default Light");
        assert_eq!(p.appearance, PaletteAppearance::Light);
        for (label, color, hex, alpha) in [
            ("background", p.background, 0xfafafa, 1.0),
            ("foreground", p.foreground, 0x1f2328, 1.0),
            (
                "terminal_selection_background",
                p.terminal_selection_background,
                0xb6d5fb,
                1.0,
            ),
            ("surface_color", p.surface_color, 0xe6e6e9, 1.0),
            ("surface_hover_color", p.surface_hover_color, 0xd7d7dc, 1.0),
            ("divider_color", p.divider_color, 0x000000, 0.2),
            ("text_color", p.text_color, 0x111318, 1.0),
            ("text_muted_color", p.text_muted_color, 0x464a52, 1.0),
            ("overlay_tint_color", p.overlay_tint_color, 0x000000, 1.0),
            ("scrollbar_bar_color", p.scrollbar_bar_color, 0xa9abb0, 1.0),
            (
                "scrollbar_active_color",
                p.scrollbar_active_color,
                0x6a6d74,
                1.0,
            ),
            (
                "tooltip_background_color",
                p.tooltip_background_color,
                0xffffff,
                1.0,
            ),
            (
                "tooltip_border_color",
                p.tooltip_border_color,
                0xa9abb0,
                1.0,
            ),
            ("tooltip_text_color", p.tooltip_text_color, 0x111318, 1.0),
            (
                "tooltip_alt_text_color",
                p.tooltip_alt_text_color,
                0x50545c,
                1.0,
            ),
            ("accent_color", p.accent_color, 0x0969da, 1.0),
            ("danger_color", p.danger_color, 0xdb262e, 1.0),
            ("outline_color", p.outline_color, 0x2f6feb, 1.0),
            ("highlight_color", p.highlight_color, 0xffd60a, 0.45),
            (
                "selection_background",
                p.selection_background,
                0x1b3fa2,
                1.0,
            ),
            (
                "selection_foreground",
                p.selection_foreground,
                0xffffff,
                1.0,
            ),
        ] {
            assert_hex(color, hex, alpha, label);
        }
        let ansi = [
            0x24292f, 0xcf222e, 0x116329, 0x9d5c00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
            0x57606a, 0xa40e26, 0x1a7f37, 0xa86a00, 0x1f6feb, 0x9a5cf0, 0x2b8a99, 0x8c959f,
        ];
        for (index, hex) in ansi.into_iter().enumerate() {
            assert_hex(p.colors[index], hex, 1.0, &format!("colors[{index}]"));
        }
    }

    #[test]
    fn default_dark_carries_rex_default_dark_with_four_reds_and_a_grey_made_legible() {
        let p = default_dark();
        assert_eq!(p.name, "Default Dark");
        assert_eq!(p.appearance, PaletteAppearance::Dark);
        for (label, color, hex, alpha) in [
            ("background", p.background, 0x14171e, 1.0),
            ("foreground", p.foreground, 0xd8dee9, 1.0),
            (
                "terminal_selection_background",
                p.terminal_selection_background,
                0x3a588c,
                1.0,
            ),
            ("surface_color", p.surface_color, 0x262626, 1.0),
            ("surface_hover_color", p.surface_hover_color, 0x333333, 1.0),
            ("divider_color", p.divider_color, 0x404040, 1.0),
            ("text_color", p.text_color, 0xffffff, 1.0),
            ("text_muted_color", p.text_muted_color, 0xd1d1db, 1.0),
            ("overlay_tint_color", p.overlay_tint_color, 0xffffff, 1.0),
            ("scrollbar_bar_color", p.scrollbar_bar_color, 0x474747, 1.0),
            (
                "scrollbar_active_color",
                p.scrollbar_active_color,
                0xa3a3a3,
                1.0,
            ),
            (
                "tooltip_background_color",
                p.tooltip_background_color,
                0x2b2b2b,
                1.0,
            ),
            (
                "tooltip_border_color",
                p.tooltip_border_color,
                0x454545,
                1.0,
            ),
            ("tooltip_text_color", p.tooltip_text_color, 0xd0d0d0, 1.0),
            (
                "tooltip_alt_text_color",
                p.tooltip_alt_text_color,
                0x8a8a8a,
                1.0,
            ),
            ("accent_color", p.accent_color, 0x5b9cff, 1.0),
            ("danger_color", p.danger_color, 0xff6963, 1.0),
            ("outline_color", p.outline_color, 0x2f6feb, 1.0),
            ("highlight_color", p.highlight_color, 0xffd60a, 0.45),
            (
                "selection_background",
                p.selection_background,
                0x1b3fa2,
                1.0,
            ),
            (
                "selection_foreground",
                p.selection_foreground,
                0xffffff,
                1.0,
            ),
        ] {
            assert_hex(color, hex, alpha, label);
        }
        let ansi = [
            0x1d1f21, 0xe17878, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6,
            0x989898, 0xf46a6c, 0xb9ca4a, 0xe7c547, 0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
        ];
        for (index, hex) in ansi.into_iter().enumerate() {
            assert_hex(p.colors[index], hex, 1.0, &format!("colors[{index}]"));
        }
    }

    #[test]
    fn every_palette_is_named_after_its_entry_and_matches_its_appearance() {
        for (name, palette) in THEMES {
            let palette = palette();
            assert_eq!(palette.name, *name);
            let light = palette.background.l > 0.5;
            assert_eq!(palette.is_light(), light, "{name}: appearance");
            assert_eq!(
                palette.title_bar_color.l > 0.5,
                light,
                "{name}: title bar polarity"
            );
            assert_eq!(
                palette.chrome_color.l > 0.5,
                light,
                "{name}: chrome polarity"
            );
        }
    }

    #[test]
    fn the_theme_list_holds_every_rex_palette_once_with_default_first() {
        let names: Vec<&str> = THEMES.iter().map(|(name, _)| *name).collect();
        assert_eq!(names[..2], ["Default Dark", "Default Light"]);
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        let light = every_palette().iter().filter(|p| p.is_light()).count();
        assert_eq!((names.len(), light), (43, 15));
        let mut rest = names[2..].to_vec();
        rest.sort_unstable();
        assert_eq!(
            rest,
            names[2..],
            "the catalog follows Rex's alphabetical order"
        );
    }

    #[test]
    fn basalt_shore_carries_rex_basalt_shore_with_its_dim_greys_made_legible() {
        let p = basalt_shore();
        assert_eq!(p.appearance, PaletteAppearance::Dark);
        for (label, color, hex) in [
            ("background", p.background, 0x14181a),
            ("foreground", p.foreground, 0xc8d3d3),
            ("cursor", p.cursor, 0x7fd8c4),
            ("cursor_text", p.cursor_text, 0x14181a),
            (
                "terminal_selection_background",
                p.terminal_selection_background,
                0x23393c,
            ),
            (
                "terminal_selection_foreground",
                p.terminal_selection_foreground,
                0xe5eded,
            ),
            ("surface_color", p.surface_color, 0x111516),
            ("surface_hover_color", p.surface_hover_color, 0x191d1f),
            ("divider_color", p.divider_color, 0x42484a),
            ("text_color", p.text_color, 0xc8d3d3),
            ("text_muted_color", p.text_muted_color, 0x949d9e),
            ("scrollbar_active_color", p.scrollbar_active_color, 0x4e5556),
            (
                "tooltip_background_color",
                p.tooltip_background_color,
                0x222628,
            ),
            ("accent_color", p.accent_color, 0x7fd8c4),
        ] {
            assert_hex(color, hex, 1.0, label);
        }
        let ansi = [
            0x1f2527, 0xde7b73, 0x7cbfa0, 0xd2b071, 0x729fc0, 0xa68fc0, 0x66c2b5, 0xa9b7b7,
            0x8d9b9d, 0xea948d, 0x97d5b7, 0xe3c78e, 0x8fb8d4, 0xbcaad4, 0x86d9cc, 0xe5eded,
        ];
        for (index, hex) in ansi.into_iter().enumerate() {
            assert_hex(p.colors[index], hex, 1.0, &format!("colors[{index}]"));
        }
    }

    #[test]
    fn rex_palettes_take_what_they_leave_out_from_the_default_of_their_appearance() {
        for theme in every_palette().into_iter().skip(2) {
            let base = if theme.is_light() {
                default_light()
            } else {
                default_dark()
            };
            let label = theme.name;
            assert_eq!(theme.outline_color, base.outline_color, "{label} outline");
            assert_eq!(
                theme.highlight_color, base.highlight_color,
                "{label} highlight"
            );
            assert_eq!(
                theme.selection_background, base.selection_background,
                "{label} selection"
            );
            assert_eq!(
                theme.title_bar_color, theme.surface_color,
                "{label} title bar"
            );
            assert_eq!(
                theme.card_color, theme.tooltip_background_color,
                "{label} card"
            );
            assert_eq!(theme.link_color, theme.accent_color, "{label} link");
            assert_eq!(theme.bright_foreground, theme.colors[15], "{label} bright");
            assert!(theme.own_diff_washes, "{label} diff wash mode");
        }
    }

    fn assert_selection_invariant(theme: &ColorPalette, label: &str) {
        let painted = theme.background.blend(theme.terminal_selection_background);
        let lc = apca_contrast(theme.terminal_selection_foreground, painted).abs();
        assert!(
            lc >= SELECTION_MIN_APCA_CONTRAST,
            "{label}: APCA Lc({lc}) < {SELECTION_MIN_APCA_CONTRAST} for terminal_selection_foreground vs background.blend(terminal_selection_background)"
        );
    }

    #[test]
    fn bundled_themes_satisfy_selection_contrast_invariant() {
        for theme in every_palette() {
            assert_selection_invariant(&theme, theme.name);
        }
    }

    #[test]
    fn theme_by_name_returns_invariant_satisfying_themes() {
        for (name, _) in THEMES {
            let theme = theme_by_name(name).expect("bundled theme not found");
            assert_selection_invariant(&theme, name);
        }
    }

    #[test]
    fn the_accent_selection_reproduces_the_fill_rex_paints_from_the_same_accent() {
        let theme = with_accent_selection(default_dark(), h(0x5c75a1));
        let painted = channels(theme.background.blend(theme.terminal_selection_background));
        for (channel, expected) in painted.iter().zip([0xa8, 0xb6, 0xcf]) {
            assert!(
                (channel - expected).abs() <= 1,
                "painted selection {painted:?} differs from #a8b6cf"
            );
        }
        assert_eq!(theme.terminal_selection_background.a, 1.0);
    }

    #[test]
    fn a_light_accent_selection_inks_the_selected_text_with_the_background() {
        let theme = with_accent_selection(default_dark(), h(0x5c75a1));
        assert_eq!(
            theme.terminal_selection_foreground,
            Hsla {
                a: 1.0,
                ..theme.background
            }
        );
    }

    #[test]
    fn every_accent_selection_keeps_the_selected_text_legible() {
        let accents = [
            0x5c75a1, 0x0078d4, 0xffb900, 0x107c10, 0xe81123, 0x000000, 0xffffff,
        ];
        for base in [
            default_dark(),
            default_light(),
            basalt_shore(),
            alpine_milk(),
            silver_point_dark(),
            silver_point_light(),
        ] {
            for accent in accents {
                let theme = with_accent_selection(base, h(accent));
                assert_selection_invariant(
                    &theme,
                    &format!("{} with accent {accent:06x}", base.name),
                );
            }
        }
    }

    #[test]
    fn adversarial_selection_close_to_red_text_still_legible() {
        let mut theme = default_dark();
        theme.foreground = h(0xff0000);
        theme.terminal_selection_background = ha(0xff0000, 0.4);
        theme.recompute_selection_foreground();
        assert_selection_invariant(&theme, "adversarial-red-on-red");
    }

    #[test]
    fn adversarial_selection_close_to_white_on_light_theme() {
        let mut theme = default_light();
        theme.foreground = h(0xeeeeee);
        theme.terminal_selection_background = ha(0xf0f0f0, 0.5);
        theme.recompute_selection_foreground();
        assert_selection_invariant(&theme, "adversarial-white-on-light");
    }

    #[test]
    fn vc_diff_slots_distinct_with_subtle_zed_alpha_backgrounds() {
        let dark = default_dark();
        assert_ne!(dark.added_color, dark.deleted_color);
        assert_ne!(dark.added_color, dark.modified_color);
        assert_ne!(dark.deleted_color, dark.modified_color);
        for bg in [dark.added_background_color, dark.deleted_background_color] {
            assert!(
                (bg.a - 0.12).abs() < 1e-6,
                "dark diff background alpha must be 0.12, got {}",
                bg.a
            );
        }
        let light = default_light();
        assert_ne!(light.added_color, dark.added_color);
        for bg in [light.added_background_color, light.deleted_background_color] {
            assert!(
                (bg.a - 0.16).abs() < 1e-6,
                "light diff background alpha must be 0.16, got {}",
                bg.a
            );
        }

        for theme in every_palette() {
            let diff = theme.diff_colors();
            assert_eq!(diff.added, theme.added_color, "{}", theme.name);
            assert_eq!(diff.deleted, theme.deleted_color, "{}", theme.name);
            assert_eq!(
                diff.added_background, theme.added_background_color,
                "{}",
                theme.name
            );
            assert_eq!(
                diff.deleted_background, theme.deleted_background_color,
                "{}",
                theme.name
            );
        }

        let canonical = canonical_dark_diff();
        let mut shared = default_dark();
        shared.own_diff_washes = false;
        let diff = shared.diff_colors();
        assert_eq!(diff.added, canonical.added);
        assert_eq!(diff.deleted, canonical.deleted);
        assert_eq!(diff.added_background, canonical.added_background);
        assert_eq!(diff.deleted_background, canonical.deleted_background);
    }

    #[test]
    fn recompute_is_idempotent() {
        let mut theme = default_dark();
        theme.recompute_selection_foreground();
        let first = theme.terminal_selection_foreground;
        theme.recompute_selection_foreground();
        let second = theme.terminal_selection_foreground;
        assert_eq!(first, second);
    }

    fn distinct_count(colors: &[Hsla]) -> usize {
        let mut seen: Vec<Hsla> = Vec::new();
        for &c in colors {
            if !seen.contains(&c) {
                seen.push(c);
            }
        }
        seen.len()
    }

    #[test]
    fn bundled_themes_keep_core_syntax_roles_distinguishable() {
        for theme in every_palette() {
            let p = theme.syntax;
            let core = [
                p.comment, p.function, p.string, p.r#type, p.number, p.operator,
            ];
            assert_eq!(
                distinct_count(&core),
                core.len(),
                "{}: core syntax roles overlap",
                theme.name
            );
        }
    }

    #[test]
    fn only_deliberately_neutral_syntax_slots_equal_editor_text() {
        let default = Hsla::default();
        for theme in every_palette() {
            let label = theme.name;
            for (i, slot) in theme.syntax.all_slots().iter().enumerate() {
                assert_ne!(*slot, default, "{label}: syntax slot #{i} left at default");
                let text = theme.text_color;
                if matches!(i, 14 | 17 | 22) {
                    assert_eq!(*slot, text, "{label}: neutral syntax slot #{i} is colored");
                } else {
                    assert_ne!(*slot, text, "{label}: syntax slot #{i} equals editor text");
                }
            }
        }
    }

    #[test]
    fn light_theme_comments_are_muted_and_punctuation_uses_editor_text() {
        let theme = default_light();
        let text = theme.text_color;
        let lc = apca_contrast(theme.syntax.comment, text).abs();
        assert!(
            lc > 5.0,
            "Latte: comment too close to editor text (APCA Lc {lc:.1})"
        );
        assert_eq!(theme.syntax.punctuation, text);
    }

    #[test]
    fn latte_core_slots_distinct_and_clear_of_background() {
        let theme = default_light();
        let p = theme.syntax;
        let core = [p.comment, p.string, p.keyword, p.operator];
        assert_eq!(
            distinct_count(&core),
            4,
            "Latte: comment/string/keyword/operator not mutually distinct"
        );
        for c in core {
            assert_ne!(c, theme.foreground, "Latte: core slot equals foreground");
        }
        for (i, slot) in p.all_slots().iter().enumerate() {
            let lc = apca_contrast(*slot, theme.background).abs();
            assert!(
                lc > 5.0,
                "Latte: syntax slot #{i} too close to background (APCA Lc {lc:.1})"
            );
        }
    }

    const UI_TEXT_TIER: f32 = 60.0;
    const UI_SUPPORT_TIER: f32 = 45.0;

    struct RoleRow {
        role: &'static str,
        surface: &'static str,
        foreground: Hsla,
        background: Hsla,
        tier: f32,
    }

    fn role_row(
        role: &'static str,
        surface: &'static str,
        foreground: Hsla,
        background: Hsla,
        tier: f32,
    ) -> RoleRow {
        let background = Hsla {
            a: 1.0,
            ..background
        };
        let foreground = if foreground.a < 1.0 {
            Hsla {
                a: 1.0,
                ..background.blend(foreground)
            }
        } else {
            foreground
        };
        RoleRow {
            role,
            surface,
            foreground,
            background,
            tier,
        }
    }

    fn ui_role_rows(ui: &ColorPalette) -> Vec<RoleRow> {
        let added_wash = ui.surface_color.blend(ui.added_background_color);
        let deleted_wash = ui.surface_color.blend(ui.deleted_background_color);
        vec![
            role_row(
                "text",
                "background",
                ui.text_color,
                ui.background,
                UI_TEXT_TIER,
            ),
            role_row(
                "text",
                "surface",
                ui.text_color,
                ui.surface_color,
                UI_TEXT_TIER,
            ),
            role_row(
                "text",
                "chrome",
                ui.text_color,
                ui.chrome_color,
                UI_TEXT_TIER,
            ),
            role_row(
                "text_muted",
                "background",
                ui.text_muted_color,
                ui.background,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "text_muted",
                "surface",
                ui.text_muted_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "text_muted",
                "chrome",
                ui.text_muted_color,
                ui.chrome_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "accent",
                "background",
                ui.accent_color,
                ui.background,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "accent",
                "surface",
                ui.accent_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "added",
                "surface",
                ui.added_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "modified",
                "surface",
                ui.modified_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "deleted",
                "surface",
                ui.deleted_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "conflict",
                "surface",
                ui.conflict_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "danger",
                "surface",
                ui.danger_color,
                ui.surface_color,
                UI_SUPPORT_TIER,
            ),
            role_row(
                "text",
                "added_word over added_background",
                ui.text_color,
                added_wash.blend(ui.added_word_color),
                UI_SUPPORT_TIER,
            ),
            role_row(
                "text",
                "deleted_word over deleted_background",
                ui.text_color,
                deleted_wash.blend(ui.deleted_word_color),
                UI_SUPPORT_TIER,
            ),
            role_row(
                "selection_foreground",
                "selection_background",
                ui.selection_foreground,
                ui.selection_background,
                UI_TEXT_TIER,
            ),
            role_row(
                "tooltip_text",
                "tooltip_background",
                ui.tooltip_text_color,
                ui.tooltip_background_color,
                UI_TEXT_TIER,
            ),
        ]
    }

    const ANSI_NAMES: [&str; 16] = [
        "black",
        "red",
        "green",
        "yellow",
        "blue",
        "magenta",
        "cyan",
        "white",
        "bright_black",
        "bright_red",
        "bright_green",
        "bright_yellow",
        "bright_blue",
        "bright_magenta",
        "bright_cyan",
        "bright_white",
    ];

    fn ansi_slots(theme: &ColorPalette) -> [(&'static str, Hsla); 16] {
        std::array::from_fn(|index| (ANSI_NAMES[index], theme.colors[index]))
    }

    const ANSI_BACKGROUND_ENDPOINT_LC: f32 = 1.0;

    fn ansi_background_endpoint_slots(theme: &ColorPalette) -> Vec<&'static str> {
        ansi_slots(theme)
            .into_iter()
            .filter(|(_, color)| {
                apca_contrast(*color, theme.background).abs() < ANSI_BACKGROUND_ENDPOINT_LC
            })
            .map(|(slot, _)| slot)
            .collect()
    }

    fn ansi_role_rows(theme: &ColorPalette) -> Vec<RoleRow> {
        let endpoints = ansi_background_endpoint_slots(theme);
        ansi_slots(theme)
            .into_iter()
            .filter(|(slot, _)| !endpoints.contains(slot))
            .map(|(slot, color)| {
                role_row(slot, "background", color, theme.background, UI_SUPPORT_TIER)
            })
            .collect()
    }

    fn bundled_themes() -> Vec<(&'static str, ColorPalette)> {
        THEMES
            .iter()
            .map(|(name, _)| (*name, theme_by_name(name).expect("bundled theme missing")))
            .collect()
    }

    #[test]
    fn every_ui_role_meets_its_apca_tier_on_every_bundled_theme() {
        let mut failures: Vec<String> = Vec::new();
        for (name, theme) in bundled_themes() {
            let rows = ui_role_rows(&theme)
                .into_iter()
                .chain(ansi_role_rows(&theme));
            for row in rows {
                let lc = apca_contrast(row.foreground, row.background).abs();
                if lc + 1e-3 < row.tier {
                    failures.push(format!(
                        "{name}: {} on {} measures APCA Lc {lc:.1}, tier requires {:.0}",
                        row.role, row.surface, row.tier
                    ));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "UI role contrast table failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn the_role_table_covers_every_bundled_theme_and_both_polarities() {
        let variants = bundled_themes();
        assert_eq!(variants.len(), THEMES.len());
        assert_eq!(variants.iter().filter(|(_, t)| t.is_light()).count(), 15);
        for (_, theme) in &variants {
            assert_eq!(ui_role_rows(theme).len(), 17);
            assert_eq!(ansi_slots(theme).len(), 16);
            assert_eq!(
                ansi_role_rows(theme).len() + ansi_background_endpoint_slots(theme).len(),
                16
            );
        }
    }

    #[test]
    fn only_a_palette_background_endpoint_is_exempt_from_the_ansi_rows() {
        let pinned: &[(&str, &[&str])] = &[
            ("Default Dark", &["black"]),
            ("Default Light", &[]),
            ("Abyssal Trench", &["black"]),
            ("Alpine Milk", &["bright_white"]),
            ("Basalt Shore", &["black"]),
            ("Buttercream Diner", &["bright_white"]),
            ("Cathode Amber", &["black"]),
            ("Charcoal Atelier", &["black"]),
            ("Cinder Peak", &["black"]),
            ("Coastal Linen", &["bright_white"]),
            ("Cobalt Foundry", &["black"]),
            ("Ember Hollow", &["black"]),
            ("Glacier Mint", &["bright_white"]),
            ("Heliotrope Haze", &["black"]),
            ("Ink Meridian", &["black"]),
            ("Ivory Gallery", &["bright_white"]),
            ("Juniper Smoke", &["black"]),
            ("Lavender Postcard", &["bright_white"]),
            ("Merino Dark", &["black"]),
            ("Merino Light", &[]),
            ("Midnight Tundra", &["black"]),
            ("Misty Forest", &["black"]),
            ("Moss Cathedral", &["black"]),
            ("Neon Arcade", &["black"]),
            ("Newsprint Fog", &["bright_white"]),
            ("Nocturne Rose", &["black"]),
            ("Orchard Breeze", &["bright_white"]),
            ("Oxblood Library", &["black"]),
            ("Peach Veranda", &["bright_white"]),
            ("Petrol Lagoon", &["black"]),
            ("Phosphor Archive", &["black"]),
            ("Polar Aurora", &["black"]),
            ("Porcelain Morning", &["bright_white"]),
            ("Roasted Umber", &["black"]),
            ("Saffron Nightfall", &["black"]),
            ("Silver Point Dark", &["black"]),
            ("Silver Point Light", &["bright_white"]),
            ("Sonoran Dusk", &["black"]),
            ("Static Noir", &["black"]),
            ("Sunlit Parchment", &["bright_white"]),
            ("Terracotta Noon", &["bright_white"]),
            ("Velvet Dusk", &["black"]),
            ("Whitby Bay", &["black"]),
        ];
        let variants = bundled_themes();
        assert_eq!(pinned.len(), variants.len());
        for (name, theme) in variants {
            let endpoints = ansi_background_endpoint_slots(&theme);
            let (_, expected) = pinned
                .iter()
                .find(|(preset, _)| *preset == name)
                .expect("every bundled theme needs a pinned endpoint list");
            assert_eq!(
                &endpoints[..],
                *expected,
                "{name} exempts the wrong ANSI slots from the role table"
            );
        }
    }
}
