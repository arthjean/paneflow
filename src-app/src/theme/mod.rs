mod builtin;
mod catalog;
mod model;
mod palette;
mod signal;
mod system_accent;
mod watcher;

pub use builtin::{
    DEFAULT_DARK_THEME, DEFAULT_LIGHT_THEME, DEFAULT_THEME, THEMES, ThemeEntry,
    canonical_theme_name, chosen_theme, default_dark, default_light, default_theme_for, palettes,
    palettes_with_appearance, theme_appearance, theme_by_name, theme_name_is_light,
};
pub use model::{ColorPalette, DiffColors, PaletteAppearance, SyntaxPalette};
pub(crate) use palette::ansi_slots;
pub use palette::{PALETTE_LEN, ThemePalette, active_ansi_table, palette_is_harmonious};
pub use signal::{
    ThemeSignal, ThemeSignalGlobal, install_theme_signal, publish_theme_generation, theme_signal,
};
#[cfg(test)]
pub use watcher::invalidate_theme_cache;
pub(crate) use watcher::set_adaptive_palette;
pub use watcher::{active_palette, set_active_theme, theme_generation};

pub fn on_selection_muted(palette: &ColorPalette) -> gpui::Hsla {
    gpui::Hsla {
        a: 0.72,
        ..palette.selection_foreground
    }
}
