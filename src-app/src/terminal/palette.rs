use gpui::Hsla;
use paneflow_terminal_ghostty as ghostty;

use crate::theme::{TerminalTheme, ansi_slots, palette_is_harmonious};

pub const PALETTE_LEN: usize = ghostty::PALETTE_LEN;

pub(crate) fn ghostty_rgb(color: Hsla) -> ghostty::Rgb {
    let rgba = gpui::Rgba::from(color);
    ghostty::Rgb {
        r: (rgba.r.clamp(0.0, 1.0) * 255.0) as u8,
        g: (rgba.g.clamp(0.0, 1.0) * 255.0) as u8,
        b: (rgba.b.clamp(0.0, 1.0) * 255.0) as u8,
    }
}

fn hsla_from_ghostty(color: ghostty::Rgb) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: 1.0,
    })
}

pub(crate) fn engine_palette(theme: &TerminalTheme) -> [ghostty::Rgb; PALETTE_LEN] {
    let mut base = ghostty::default_palette();
    for (slot, color) in ansi_slots(theme).into_iter().enumerate() {
        base[slot] = ghostty_rgb(color);
    }
    ghostty::generate_palette(
        Some(&base),
        &ghostty::PaletteMask::default(),
        ghostty_rgb(theme.ansi_background),
        ghostty_rgb(theme.foreground),
        palette_is_harmonious(theme),
    )
}

#[must_use]
pub fn generated_palette(theme: &TerminalTheme) -> [Hsla; PALETTE_LEN] {
    engine_palette(theme).map(hsla_from_ghostty)
}
