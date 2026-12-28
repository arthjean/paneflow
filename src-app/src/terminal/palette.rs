use gpui::Hsla;
use paneflow_terminal_ghostty as ghostty;

use crate::theme::{ColorPalette, ansi_slots, palette_is_harmonious};

pub const PALETTE_LEN: usize = ghostty::PALETTE_LEN;

pub(crate) fn ghostty_rgb(color: Hsla) -> ghostty::Rgb {
    let rgba = gpui::Rgba::from(color);
    ghostty::Rgb {
        r: (rgba.r.clamp(0.0, 1.0) * 255.0) as u8,
        g: (rgba.g.clamp(0.0, 1.0) * 255.0) as u8,
        b: (rgba.b.clamp(0.0, 1.0) * 255.0) as u8,
    }
}

pub(crate) fn hsla_from_ghostty(color: ghostty::Rgb) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: 1.0,
    })
}

pub(crate) struct TerminalColors {
    pub theme: ColorPalette,
    pub foreground: ghostty::Rgb,
    pub entries: [ghostty::Rgb; PALETTE_LEN],
}

fn rounded_rgb(color: Hsla) -> ghostty::Rgb {
    let rgb = gpui::Rgba::from(color);
    let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| (v * 255.).round() as u8);
    ghostty::Rgb { r, g, b }
}

pub(crate) fn terminal_colors(source: &ColorPalette, adaptive: bool) -> TerminalColors {
    let mut theme = *source;
    let mut base = ghostty::default_palette();
    for (slot, color) in base.iter_mut().zip(ansi_slots(source)) {
        *slot = if adaptive {
            rounded_rgb(color)
        } else {
            ghostty_rgb(color)
        };
    }
    if adaptive {
        for (color, slot) in theme.colors.iter_mut().zip(base.iter()) {
            *color = hsla_from_ghostty(*slot);
        }
        crate::terminal::element::adapt_colors(&mut theme);
    }
    let foreground = if adaptive {
        rounded_rgb(theme.foreground)
    } else {
        ghostty_rgb(theme.foreground)
    };
    let mut entries = ghostty::generate_palette(
        Some(&base),
        &ghostty::PaletteMask::default(),
        ghostty_rgb(theme.background),
        foreground,
        palette_is_harmonious(&theme),
    );
    if adaptive {
        theme.foreground = hsla_from_ghostty(foreground);
        for (slot, color) in entries.iter_mut().zip(&mut theme.colors) {
            *slot = rounded_rgb(*color);
            *color = hsla_from_ghostty(*slot);
        }
    }
    TerminalColors {
        theme,
        foreground,
        entries,
    }
}

#[cfg(test)]
pub fn generated_palette(theme: &ColorPalette) -> [Hsla; PALETTE_LEN] {
    terminal_colors(theme, false).entries.map(hsla_from_ghostty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_palette_uses_distinct_thresholds_and_keeps_background_slots() {
        for (ground, expected, exceptions) in [(0, 91, &[0][..]), (255, 145, &[7, 15][..])] {
            let mut source = crate::theme::default_dark();
            let color = ghostty::Rgb {
                r: ground,
                g: ground,
                b: ground,
            };
            source.background = hsla_from_ghostty(color);
            source.foreground = source.background;
            source.colors.fill(source.background);
            let result = terminal_colors(&source, true);
            assert_eq!(
                result.foreground,
                ghostty::Rgb {
                    r: 116,
                    g: 116,
                    b: 116
                }
            );
            for (index, slot) in result.entries[..16].iter().enumerate() {
                let channel = if exceptions.contains(&index) {
                    ground
                } else {
                    expected
                };
                assert_eq!(
                    *slot,
                    ghostty::Rgb {
                        r: channel,
                        g: channel,
                        b: channel
                    }
                );
                assert_eq!(result.theme.colors[index], hsla_from_ghostty(*slot));
            }
            let original = terminal_colors(&source, false);
            assert_eq!(original.foreground, color);
            assert_eq!(original.entries[..16], [color; 16]);
        }
    }

    #[test]
    fn adaptive_palette_corrects_dark_red_and_preserves_readable_red() {
        let mut source = crate::theme::default_dark();
        source.background = gpui::black();
        source.colors[1] = gpui::rgb(0x400000).into();
        source.colors[9] = gpui::rgb(0xff0000).into();
        let result = terminal_colors(&source, true);
        assert_eq!(
            result.entries[1],
            ghostty::Rgb {
                r: 132,
                g: 74,
                b: 66
            }
        );
        assert_eq!(result.entries[9], ghostty::Rgb { r: 255, g: 0, b: 0 });
    }

    #[test]
    fn adaptive_palette_rebuilds_without_changing_the_ui_theme() {
        crate::theme::set_active_theme(Some("Tidepool"));
        let source = crate::theme::active_palette();
        crate::theme::set_adaptive_palette(false);
        let before = crate::theme::active_ansi_table();
        crate::theme::set_adaptive_palette(true);
        let after = crate::theme::active_ansi_table();
        assert_ne!(before.generation(), after.generation());
        assert!(source == crate::theme::active_palette());
        assert_eq!(
            after.terminal.entries,
            terminal_colors(&source, true).entries
        );
        crate::theme::set_adaptive_palette(false);
        assert_eq!(
            crate::theme::active_ansi_table().terminal.entries,
            before.terminal.entries
        );
    }
}
