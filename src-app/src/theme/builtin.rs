use std::sync::LazyLock;

use super::catalog::{
    abyssal_trench, alpine_milk, basalt_shore, buttercream_diner, cathode_amber, charcoal_atelier,
    cinder_peak, coastal_linen, cobalt_foundry, ember_hollow, glacier_mint, heliotrope_haze,
    ink_meridian, ivory_gallery, juniper_smoke, lavender_postcard, merino_dark, merino_light,
    midnight_tundra, misty_forest, moss_cathedral, neon_arcade, newsprint_fog, nocturne_rose,
    orchard_breeze, oxblood_library, peach_veranda, petrol_lagoon, phosphor_archive, polar_aurora,
    porcelain_morning, roasted_umber, saffron_nightfall, silver_point_dark, silver_point_light,
    sonoran_dusk, static_noir, sunlit_parchment, terracotta_noon, velvet_dusk, whitby_bay,
};
use super::model::{ColorPalette, PaletteAppearance, SyntaxPalette, h, ha, rgba, v4};

pub type ThemeEntry = (&'static str, fn() -> ColorPalette);

pub static THEMES: &[ThemeEntry] = &[
    ("Default Dark", default_dark),
    ("Default Light", default_light),
    ("Abyssal Trench", abyssal_trench),
    ("Alpine Milk", alpine_milk),
    ("Basalt Shore", basalt_shore),
    ("Buttercream Diner", buttercream_diner),
    ("Cathode Amber", cathode_amber),
    ("Charcoal Atelier", charcoal_atelier),
    ("Cinder Peak", cinder_peak),
    ("Coastal Linen", coastal_linen),
    ("Cobalt Foundry", cobalt_foundry),
    ("Ember Hollow", ember_hollow),
    ("Glacier Mint", glacier_mint),
    ("Heliotrope Haze", heliotrope_haze),
    ("Ink Meridian", ink_meridian),
    ("Ivory Gallery", ivory_gallery),
    ("Juniper Smoke", juniper_smoke),
    ("Lavender Postcard", lavender_postcard),
    ("Merino Dark", merino_dark),
    ("Merino Light", merino_light),
    ("Midnight Tundra", midnight_tundra),
    ("Misty Forest", misty_forest),
    ("Moss Cathedral", moss_cathedral),
    ("Neon Arcade", neon_arcade),
    ("Newsprint Fog", newsprint_fog),
    ("Nocturne Rose", nocturne_rose),
    ("Orchard Breeze", orchard_breeze),
    ("Oxblood Library", oxblood_library),
    ("Peach Veranda", peach_veranda),
    ("Petrol Lagoon", petrol_lagoon),
    ("Phosphor Archive", phosphor_archive),
    ("Polar Aurora", polar_aurora),
    ("Porcelain Morning", porcelain_morning),
    ("Roasted Umber", roasted_umber),
    ("Saffron Nightfall", saffron_nightfall),
    ("Silver Point Dark", silver_point_dark),
    ("Silver Point Light", silver_point_light),
    ("Sonoran Dusk", sonoran_dusk),
    ("Static Noir", static_noir),
    ("Sunlit Parchment", sunlit_parchment),
    ("Terracotta Noon", terracotta_noon),
    ("Velvet Dusk", velvet_dusk),
    ("Whitby Bay", whitby_bay),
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
        background: h(0x14171e),
        foreground: h(0xd8dee9),
        cursor: h(0xd8dee9),
        cursor_text: h(0x14171e),
        terminal_selection_background: h(0x3a588c),
        terminal_selection_foreground: gpui::Hsla::default(),
        surface_color: v4(0.15, 0.15, 0.15, 1.0),
        surface_hover_color: v4(0.2, 0.2, 0.2, 1.0),
        divider_color: v4(0.25, 0.25, 0.25, 1.0),
        text_color: gpui::white(),
        text_muted_color: v4(0.82, 0.82, 0.86, 1.0),
        overlay_tint_color: gpui::white(),
        scrollbar_bar_color: h(0x474747),
        scrollbar_active_color: h(0xa3a3a3),
        tooltip_background_color: h(0x2b2b2b),
        tooltip_border_color: h(0x454545),
        tooltip_text_color: h(0xd0d0d0),
        tooltip_alt_text_color: h(0x8a8a8a),
        accent_color: h(0x5b9cff),
        danger_color: h(0xff6963),
        outline_color: h(0x2f6feb),
        highlight_color: rgba(255, 214, 10, 0.45),
        selection_background: h(0x1b3fa2),
        selection_foreground: gpui::white(),
        colors: [
            h(0x1d1f21),
            h(0xe17878),
            h(0xb5bd68),
            h(0xf0c674),
            h(0x81a2be),
            h(0xb294bb),
            h(0x8abeb7),
            h(0xc5c8c6),
            h(0x989898),
            h(0xf46a6c),
            h(0xb9ca4a),
            h(0xe7c547),
            h(0x7aa6da),
            h(0xc397d8),
            h(0x70c0b1),
            h(0xeaeaea),
        ],
        bright_foreground: gpui::white(),
        dim_foreground: h(0x969896),
        link_color: h(0x5b9cff),
        title_bar_color: v4(0.15, 0.15, 0.15, 1.0),
        title_bar_inactive_color: v4(0.15, 0.15, 0.15, 1.0),
        card_color: h(0x2b2b2b),
        chrome_color: v4(0.15, 0.15, 0.15, 1.0),
        added_color: h(0xb5bd68),
        modified_color: h(0xf0c674),
        deleted_color: h(0xff7b72),
        conflict_color: h(0xde935f),
        added_background_color: ha(0xb5bd68, 0.12),
        deleted_background_color: ha(0xff7b72, 0.12),
        added_word_color: ha(0xb5bd68, 0.4),
        deleted_word_color: ha(0xff7b72, 0.4),
        own_diff_washes: true,
        syntax: neutral_syntax(SyntaxPalette::catppuccin_mocha(), gpui::white()),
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
