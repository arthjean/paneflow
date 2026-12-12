use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use super::builtin::{default_dark, theme_by_name};
use super::model::{ColorPalette, with_accent_selection};

static ACTIVE_THEME: Mutex<Option<ColorPalette>> = Mutex::new(None);
static THEME_GENERATION: AtomicU64 = AtomicU64::new(0);

fn resolve_theme_name(name: Option<&str>) -> ColorPalette {
    let theme = match name.map(|name| (name, theme_by_name(name))) {
        Some((_, Some(theme))) => theme,
        Some((name, None)) => {
            log::warn!("Unknown theme '{}', using default", name);
            default_dark()
        }
        None => default_dark(),
    };
    match super::system_accent::accent() {
        Some(accent) => with_accent_selection(theme, accent),
        None => theme,
    }
}

fn install_theme(active: &mut Option<ColorPalette>, theme: ColorPalette) -> ColorPalette {
    let changed = active.is_some_and(|current| current != theme);
    *active = Some(theme);
    let generation = if changed {
        THEME_GENERATION.fetch_add(1, Ordering::AcqRel) + 1
    } else {
        theme_generation()
    };
    super::palette::install_palette(&theme, generation);
    theme
}

pub fn set_active_theme(name: Option<&str>) {
    install_theme(&mut ACTIVE_THEME.lock(), resolve_theme_name(name));
}

#[cfg(test)]
pub fn invalidate_theme_cache() {
    *ACTIVE_THEME.lock() = None;
    THEME_GENERATION.fetch_add(1, Ordering::AcqRel);
}

pub fn theme_generation() -> u64 {
    THEME_GENERATION.load(Ordering::Acquire)
}

pub fn active_palette() -> ColorPalette {
    let mut active = ACTIVE_THEME.lock();
    match *active {
        Some(theme) => theme,
        None => install_theme(
            &mut active,
            resolve_theme_name(paneflow_config::loader::load_config().theme.as_deref()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SERIAL_TEST_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn installing_the_same_theme_twice_bumps_the_generation_once() {
        let _g = SERIAL_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        set_active_theme(Some("Basalt Shore"));
        let before = theme_generation();
        set_active_theme(Some("Basalt Shore"));
        assert_eq!(theme_generation(), before);
        set_active_theme(Some("Abyssal Trench"));
        assert_eq!(theme_generation(), before + 1);
    }

    #[test]
    fn an_invalid_config_on_disk_never_changes_the_active_theme() {
        let _g = SERIAL_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        set_active_theme(Some("Abyssal Trench"));
        let before = theme_generation();
        let dir = tempfile::tempdir().expect("config dir");
        let path = dir.path().join("paneflow.json");
        std::fs::write(&path, "{ \"theme\": ").expect("invalid config");
        let loaded = paneflow_config::loader::load_config_from_path(&path);
        assert_eq!(loaded.theme, None, "an invalid file loads as defaults");
        assert!(active_palette() == resolve_theme_name(Some("Abyssal Trench")));
        assert_eq!(theme_generation(), before);
    }

    #[test]
    fn retired_names_resolve_to_the_default_palette_of_their_appearance_case_insensitively() {
        assert!(resolve_theme_name(Some("PaneFlow Light")) == crate::theme::default_light());
        assert!(resolve_theme_name(Some("paneflow dark")) == default_dark());
        assert!(resolve_theme_name(Some("No Such Theme")) == default_dark());
        assert!(resolve_theme_name(Some("Vercel Light")) == crate::theme::default_light());
        assert!(resolve_theme_name(Some("Tailwind Dark")) == default_dark());
    }
}
