use std::sync::Arc;

use gpui::Hsla;
use parking_lot::Mutex;

use super::model::ColorPalette;
use super::watcher::{active_palette, theme_generation};

pub use crate::terminal::palette::PALETTE_LEN;

const ANSI_SLOTS: usize = 16;

pub(crate) fn ansi_slots(theme: &ColorPalette) -> [Hsla; ANSI_SLOTS] {
    theme.colors
}

#[must_use]
pub fn palette_is_harmonious(theme: &ColorPalette) -> bool {
    theme.is_light()
}

pub struct ThemePalette {
    pub(crate) terminal: crate::terminal::palette::TerminalColors,
    generation: u64,
    entries: [Hsla; PALETTE_LEN],
}

impl ThemePalette {
    #[cfg(test)]
    #[must_use]
    pub fn with_generation(theme: &ColorPalette, generation: u64) -> Self {
        Self::build(theme, generation, false)
    }

    fn build(theme: &ColorPalette, generation: u64, adaptive: bool) -> Self {
        let terminal = crate::terminal::palette::terminal_colors(theme, adaptive);
        let mut entries = terminal
            .entries
            .map(crate::terminal::palette::hsla_from_ghostty);
        for (entry, color) in entries.iter_mut().zip(ansi_slots(theme)) {
            *entry = color;
        }
        Self {
            terminal,
            generation,
            entries,
        }
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn color(&self, index: u8) -> Hsla {
        self.entries[usize::from(index)]
    }
}

struct CachedPalette {
    theme: ColorPalette,
    palette: Arc<ThemePalette>,
}

static PALETTE_CACHE: Mutex<Option<CachedPalette>> = Mutex::new(None);

fn install_into(
    cache: &mut Option<CachedPalette>,
    theme: &ColorPalette,
    generation: u64,
) -> Arc<ThemePalette> {
    if let Some(cached) = cache.as_ref()
        && cached.palette.generation == generation
        && cached.theme == *theme
    {
        return Arc::clone(&cached.palette);
    }
    let palette = Arc::new(ThemePalette::build(
        theme,
        generation,
        super::watcher::adaptive_palette_enabled(),
    ));
    *cache = Some(CachedPalette {
        theme: *theme,
        palette: Arc::clone(&palette),
    });
    palette
}

pub(super) fn install_palette(theme: &ColorPalette, generation: u64) -> Arc<ThemePalette> {
    install_into(&mut PALETTE_CACHE.lock(), theme, generation)
}

#[must_use]
pub fn active_ansi_table() -> Arc<ThemePalette> {
    let generation = theme_generation();
    {
        let cache = PALETTE_CACHE.lock();
        if let Some(cached) = cache.as_ref()
            && cached.palette.generation == generation
        {
            return Arc::clone(&cached.palette);
        }
    }
    let theme = active_palette();
    install_palette(&theme, theme_generation())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{PaletteAppearance, palettes_with_appearance, theme_by_name};

    fn quantized(color: Hsla) -> (u8, u8, u8) {
        let rgba = gpui::Rgba::from(color);
        let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0) as u8;
        (channel(rgba.r), channel(rgba.g), channel(rgba.b))
    }

    fn preset_theme(name: &str) -> ColorPalette {
        theme_by_name(name).unwrap_or_else(|| panic!("preset {name} must exist"))
    }

    fn cube_anchors(theme: &ColorPalette) -> [(u8, &'static str, Hsla); 8] {
        [
            (16, "ansi_background", theme.background),
            (21, "blue", theme.colors[4]),
            (46, "green", theme.colors[2]),
            (51, "cyan", theme.colors[6]),
            (196, "red", theme.colors[1]),
            (201, "magenta", theme.colors[5]),
            (226, "yellow", theme.colors[3]),
            (231, "foreground", theme.foreground),
        ]
    }

    #[test]
    fn the_sixteen_ansi_slots_are_carried_verbatim() {
        for (name, _) in crate::theme::THEMES {
            let theme = preset_theme(name);
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            for (index, slot) in ansi_slots(&theme).into_iter().enumerate() {
                let index = u8::try_from(index).expect("ansi slot fits a u8");
                assert_eq!(
                    palette.color(index),
                    slot,
                    "{name}: palette slot {index} must equal the theme ANSI color"
                );
            }
        }
    }

    #[test]
    fn the_cube_corners_follow_the_generated_palette() {
        for (name, _) in crate::theme::THEMES {
            let theme = preset_theme(name);
            let generated = crate::terminal::palette::generated_palette(&theme);
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            for (index, source) in generated.iter().enumerate().skip(ANSI_SLOTS) {
                let slot = u8::try_from(index).expect("palette index fits a u8");
                let stored = quantized(palette.color(slot));
                let source = quantized(*source);
                let drift = [
                    i16::from(stored.0) - i16::from(source.0),
                    i16::from(stored.1) - i16::from(source.1),
                    i16::from(stored.2) - i16::from(source.2),
                ];
                assert!(
                    drift.iter().all(|delta| delta.abs() <= 1),
                    "{name}: palette slot {index} must come from generate_palette, stored {stored:?} against {source:?}"
                );
            }
        }
    }

    #[test]
    fn every_cube_anchor_carries_its_theme_seed() {
        for (name, _) in crate::theme::THEMES {
            let theme = preset_theme(name);
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            for (index, slot, seed) in cube_anchors(&theme) {
                let stored = quantized(palette.color(index));
                let expected = quantized(seed);
                let drift = [
                    i16::from(stored.0) - i16::from(expected.0),
                    i16::from(stored.1) - i16::from(expected.1),
                    i16::from(stored.2) - i16::from(expected.2),
                ];
                assert!(
                    drift.iter().all(|delta| delta.abs() <= 1),
                    "{name}: cube anchor {index} must carry the theme {slot}, stored {stored:?} against {expected:?}"
                );
            }
        }
    }

    #[test]
    fn the_grey_ramp_runs_monotonically_from_background_to_foreground() {
        for (name, _) in crate::theme::THEMES {
            let theme = preset_theme(name);
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            let descending = theme.foreground.l < theme.background.l;
            for index in 232u8..255 {
                let current = palette.color(index).l;
                let next = palette.color(index + 1).l;
                let against = if descending {
                    next > current
                } else {
                    next < current
                };
                assert!(
                    !against,
                    "{name}: grey ramp {index} to {} must move toward the foreground, {current} then {next}",
                    index + 1
                );
            }
            let span = (palette.color(255).l - palette.color(232).l).abs();
            assert!(
                span > 0.05,
                "{name}: the grey ramp must span a visible lightness range, got {span}"
            );
        }
    }

    #[test]
    fn light_presets_run_the_cube_from_background_to_foreground() {
        for theme in palettes_with_appearance(PaletteAppearance::Light).copied() {
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            assert_eq!(
                quantized(palette.color(16)),
                quantized(theme.background),
                "{}: cube origin must be the theme background",
                theme.name
            );
            assert_eq!(
                quantized(palette.color(231)),
                quantized(theme.foreground),
                "{}: cube opposite corner must be the theme foreground",
                theme.name
            );
            assert!(
                palette.color(232).l > palette.color(255).l,
                "{}: the grey ramp must run from the light background to the dark foreground",
                theme.name
            );
        }
    }

    #[test]
    fn dark_presets_keep_the_dark_to_light_cube_orientation() {
        for theme in palettes_with_appearance(PaletteAppearance::Dark).copied() {
            let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
            assert!(
                palette.color(16).l < palette.color(231).l,
                "{}: cube origin must stay darker than its opposite corner",
                theme.name
            );
            assert!(
                palette.color(232).l < palette.color(255).l,
                "{}: the grey ramp must run dark to light",
                theme.name
            );
        }
    }

    #[test]
    fn a_degenerate_theme_builds_a_constant_grey_ramp() {
        let mut theme = preset_theme("Default Dark");
        theme.foreground = theme.background;
        let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
        let first = quantized(palette.color(232));
        for index in 232u8..=255 {
            assert_eq!(
                quantized(palette.color(index)),
                first,
                "a theme whose foreground equals its background must ramp to a constant"
            );
        }
        assert_eq!(quantized(palette.color(16)), quantized(palette.color(231)));
    }

    #[test]
    fn a_generation_is_built_once_and_a_new_one_rebuilds() {
        let light = preset_theme("Default Light");
        let dark = preset_theme("Default Dark");
        let mut cache = None;

        let first = install_into(&mut cache, &light, 7);
        let second = install_into(&mut cache, &light, 7);
        assert!(
            Arc::ptr_eq(&first, &second),
            "the same generation must be served from the cache"
        );
        assert_eq!(second.generation(), 7);

        let next = install_into(&mut cache, &light, 8);
        assert!(
            !Arc::ptr_eq(&second, &next),
            "a new generation must rebuild the palette"
        );

        let swapped = install_into(&mut cache, &dark, 8);
        assert!(
            !Arc::ptr_eq(&next, &swapped),
            "a different theme at the same generation must rebuild the palette"
        );
    }

    #[test]
    fn the_active_palette_is_installed_for_the_active_theme() {
        let palette = active_ansi_table();
        let theme = active_palette();
        if palette.generation() == theme_generation() {
            for (index, slot) in ansi_slots(&theme).into_iter().enumerate() {
                let index = u8::try_from(index).expect("ansi slot fits a u8");
                assert_eq!(palette.color(index), slot);
            }
        }
        assert_ne!(
            quantized(palette.color(16)),
            quantized(palette.color(231)),
            "a bundled theme must not generate a degenerate cube"
        );
    }
}
