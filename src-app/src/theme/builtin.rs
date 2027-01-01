use std::sync::LazyLock;

use super::catalog::{
    amethyst, borealis, broadsheet, cacao, caldera, celadon, dahlia, dune, easel, fathom, fennel,
    fern, floe, gesso, hearth, holo, jet, keel, lantern, lapis, mesa, orchid, pewter_dark,
    pewter_light, radar, reef, sage, squall, tidepool, vellum, wisteria,
};
use super::model::{ColorPalette, PaletteAppearance, SyntaxPalette, h, ha, rgba, v4};

pub type ThemeEntry = (&'static str, fn() -> ColorPalette);

pub static THEMES: &[ThemeEntry] = &[
    (DEFAULT_DARK_THEME, default_dark),
    (DEFAULT_LIGHT_THEME, default_light),
    ("Amethyst", amethyst),
    ("Borealis", borealis),
    ("Broadsheet", broadsheet),
    ("Cacao", cacao),
    ("Caldera", caldera),
    ("Celadon", celadon),
    ("Dahlia", dahlia),
    ("Dune", dune),
    ("Easel", easel),
    ("Fathom", fathom),
    ("Fennel", fennel),
    ("Fern", fern),
    ("Floe", floe),
    ("Gesso", gesso),
    ("Hearth", hearth),
    ("Holo", holo),
    ("Jet", jet),
    ("Keel", keel),
    ("Lantern", lantern),
    ("Lapis", lapis),
    ("Mesa", mesa),
    ("Orchid", orchid),
    ("Pewter Dark", pewter_dark),
    ("Pewter Light", pewter_light),
    ("Radar", radar),
    ("Reef", reef),
    ("Sage", sage),
    ("Squall", squall),
    ("Tidepool", tidepool),
    ("Vellum", vellum),
    ("Wisteria", wisteria),
];

pub const DEFAULT_DARK_THEME: &str = "Default Dark";
pub const DEFAULT_LIGHT_THEME: &str = "Default Light";
pub const DEFAULT_THEME: &str = DEFAULT_DARK_THEME;

static LEGACY_THEME_ALIASES: &[(&str, &str)] = &[
    ("Paneflow Dark", DEFAULT_DARK_THEME),
    ("Paneflow Light", DEFAULT_LIGHT_THEME),
    ("One Dark", DEFAULT_DARK_THEME),
    ("Vercel", DEFAULT_DARK_THEME),
    ("Claude", DEFAULT_DARK_THEME),
    ("Cursor", DEFAULT_DARK_THEME),
    ("Vercel Dark", DEFAULT_DARK_THEME),
    ("Claude Dark", DEFAULT_DARK_THEME),
    ("Cursor Dark", DEFAULT_DARK_THEME),
    ("Tailwind Dark", DEFAULT_DARK_THEME),
    ("Vercel Light", DEFAULT_LIGHT_THEME),
    ("Claude Light", DEFAULT_LIGHT_THEME),
    ("Cursor Light", DEFAULT_LIGHT_THEME),
    ("Tailwind Light", DEFAULT_LIGHT_THEME),
];

static PALETTES: LazyLock<Vec<ColorPalette>> =
    LazyLock::new(|| THEMES.iter().map(|(_, build)| build()).collect());

pub fn palettes() -> &'static [ColorPalette] {
    &PALETTES
}

pub fn palettes_with_appearance(
    appearance: PaletteAppearance,
) -> impl Iterator<Item = &'static ColorPalette> {
    palettes()
        .iter()
        .filter(move |palette| palette.appearance == appearance)
}

pub fn default_theme_for(appearance: PaletteAppearance) -> &'static str {
    match appearance {
        PaletteAppearance::Light => DEFAULT_LIGHT_THEME,
        PaletteAppearance::Dark => DEFAULT_DARK_THEME,
    }
}

pub fn canonical_theme_name(name: &str) -> Option<&'static str> {
    let name = name.trim();
    THEMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(n, _)| *n)
        .or_else(|| {
            LEGACY_THEME_ALIASES
                .iter()
                .find(|(legacy, _)| legacy.eq_ignore_ascii_case(name))
                .map(|(_, canonical)| *canonical)
        })
}

pub fn theme_by_name(name: &str) -> Option<ColorPalette> {
    let canonical = canonical_theme_name(name)?;
    palettes()
        .iter()
        .find(|palette| palette.name == canonical)
        .copied()
}

pub fn theme_appearance(name: &str) -> Option<PaletteAppearance> {
    theme_by_name(name).map(|palette| palette.appearance)
}

pub fn theme_name_is_light(name: &str) -> bool {
    theme_appearance(name) == Some(PaletteAppearance::Light)
}

pub fn chosen_theme(
    appearance: PaletteAppearance,
    chosen: Option<&str>,
    legacy: Option<&str>,
) -> &'static str {
    [chosen, legacy]
        .into_iter()
        .flatten()
        .filter_map(canonical_theme_name)
        .find(|name| theme_appearance(name) == Some(appearance))
        .unwrap_or(default_theme_for(appearance))
}

fn neutral_syntax(base: SyntaxPalette, text: gpui::Hsla) -> SyntaxPalette {
    SyntaxPalette {
        variable: text,
        punctuation: text,
        namespace: text,
        ..base
    }
}

pub fn default_dark() -> ColorPalette {
    let mut palette = ColorPalette {
        name: "Default Dark",
        appearance: PaletteAppearance::Dark,
        background: h(0x17181b),
        foreground: h(0xdfe2e7),
        cursor: h(0xdfe2e7),
        cursor_text: h(0x17181b),
        terminal_selection_background: h(0x234a7d),
        terminal_selection_foreground: gpui::Hsla::default(),
        surface_color: h(0x0e0f11),
        surface_hover_color: h(0x28292c),
        divider_color: h(0x303135),
        text_color: h(0xeeeff2),
        text_muted_color: h(0xa9adb6),
        overlay_tint_color: gpui::white(),
        scrollbar_bar_color: h(0x484b51),
        scrollbar_active_color: h(0x7f838b),
        tooltip_background_color: h(0x1d1e21),
        tooltip_border_color: h(0x36373b),
        tooltip_text_color: h(0xeeeff2),
        tooltip_alt_text_color: h(0xa1a5ae),
        accent_color: h(0x58a6ff),
        accent_fill_color: h(0x0969da),
        danger_color: h(0xff6963),
        outline_color: h(0x2f6feb),
        highlight_color: rgba(255, 214, 10, 0.45),
        selection_background: h(0x1b3fa2),
        selection_foreground: gpui::white(),
        colors: [
            h(0x26282c),
            h(0xff7b72),
            h(0x3fb950),
            h(0xd29922),
            h(0x58a6ff),
            h(0xbc8cff),
            h(0x39c5cf),
            h(0xb1bac4),
            h(0x969ca5),
            h(0xffa198),
            h(0x56d364),
            h(0xe3b341),
            h(0x79c0ff),
            h(0xd2a8ff),
            h(0x56d4dd),
            h(0xf0f3f6),
        ],
        bright_foreground: h(0xf0f3f6),
        dim_foreground: h(0x969ca5),
        link_color: h(0x58a6ff),
        title_bar_color: h(0x0e0f11),
        title_bar_inactive_color: h(0x0e0f11),
        card_color: h(0x1d1e21),
        chrome_color: h(0x1d1e21),
        added_color: h(0x3fb950),
        modified_color: h(0xd29922),
        deleted_color: h(0xff7b72),
        conflict_color: h(0xf0883e),
        added_background_color: ha(0x3fb950, 0.12),
        deleted_background_color: ha(0xff7b72, 0.12),
        added_word_color: ha(0x3fb950, 0.4),
        deleted_word_color: ha(0xff7b72, 0.4),
        own_diff_washes: true,
        syntax: neutral_syntax(SyntaxPalette::catppuccin_mocha(), h(0xeeeff2)),
    };
    palette.recompute_selection_foreground();
    palette
}

pub fn default_light() -> ColorPalette {
    let mut palette = ColorPalette {
        name: "Default Light",
        appearance: PaletteAppearance::Light,
        background: h(0xfafafa),
        foreground: h(0x1f2328),
        cursor: h(0x1f2328),
        cursor_text: h(0xfafafa),
        terminal_selection_background: h(0xb6d5fb),
        terminal_selection_foreground: gpui::Hsla::default(),
        surface_color: h(0xe6e6e9),
        surface_hover_color: h(0xd7d7dc),
        divider_color: rgba(0, 0, 0, 0.2),
        text_color: h(0x111318),
        text_muted_color: h(0x464a52),
        overlay_tint_color: gpui::black(),
        scrollbar_bar_color: h(0xa9abb0),
        scrollbar_active_color: h(0x6a6d74),
        tooltip_background_color: gpui::white(),
        tooltip_border_color: h(0xa9abb0),
        tooltip_text_color: h(0x111318),
        tooltip_alt_text_color: h(0x50545c),
        accent_color: h(0x0969da),
        accent_fill_color: h(0x0969da),
        danger_color: v4(0.86, 0.15, 0.18, 1.0),
        outline_color: h(0x2f6feb),
        highlight_color: rgba(255, 214, 10, 0.45),
        selection_background: h(0x1b3fa2),
        selection_foreground: gpui::white(),
        colors: [
            h(0x24292f),
            h(0xcf222e),
            h(0x116329),
            h(0x9d5c00),
            h(0x0969da),
            h(0x8250df),
            h(0x1b7c83),
            h(0x6e7781),
            h(0x57606a),
            h(0xa40e26),
            h(0x1a7f37),
            h(0xa86a00),
            h(0x1f6feb),
            h(0x9a5cf0),
            h(0x2b8a99),
            h(0x8c959f),
        ],
        bright_foreground: h(0x1f2328),
        dim_foreground: h(0x6e7781),
        link_color: h(0x0969da),
        title_bar_color: h(0xe6e6e9),
        title_bar_inactive_color: h(0xe6e6e9),
        card_color: gpui::white(),
        chrome_color: gpui::white(),
        added_color: h(0x1a7f37),
        modified_color: h(0x9d5c00),
        deleted_color: h(0xcf222e),
        conflict_color: h(0xbc4c00),
        added_background_color: ha(0x2da44e, 0.16),
        deleted_background_color: ha(0xcf222e, 0.16),
        added_word_color: ha(0x2da44e, 0.4),
        deleted_word_color: ha(0xcf222e, 0.4),
        own_diff_washes: true,
        syntax: neutral_syntax(SyntaxPalette::catppuccin_latte(), h(0x111318)),
    };
    palette.recompute_selection_foreground();
    palette
}
