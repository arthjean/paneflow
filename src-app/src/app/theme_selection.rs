use gpui::Context;

use crate::theme::PaletteAppearance;
use crate::{PaneFlowApp, ThemeMode, config_writer};

impl PaneFlowApp {
    pub(crate) fn current_theme_name(&self) -> String {
        self.cached_config
            .theme
            .as_deref()
            .and_then(crate::theme::canonical_theme_name)
            .unwrap_or(crate::theme::DEFAULT_THEME)
            .to_string()
    }

    pub(crate) fn chosen_theme(&self, appearance: PaletteAppearance) -> &'static str {
        let chosen = match appearance {
            PaletteAppearance::Light => self.cached_config.light_theme.as_deref(),
            PaletteAppearance::Dark => self.cached_config.dark_theme.as_deref(),
        };
        crate::theme::chosen_theme(appearance, chosen, self.cached_config.theme.as_deref())
    }

    pub(crate) fn active_appearance(
        &self,
        window_appearance: gpui::WindowAppearance,
    ) -> PaletteAppearance {
        self.theme_mode.palette_appearance(window_appearance)
    }

    pub(crate) fn apply_theme_mode(
        &mut self,
        mode: ThemeMode,
        window_appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let light = self.chosen_theme(PaletteAppearance::Light);
        let dark = self.chosen_theme(PaletteAppearance::Dark);
        self.persist_theme_selection(mode, light, dark, window_appearance, cx);
    }

    pub(crate) fn apply_chosen_theme(
        &mut self,
        name: &'static str,
        window_appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let Some(appearance) = crate::theme::theme_appearance(name) else {
            return;
        };
        let (light, dark) = match appearance {
            PaletteAppearance::Light => (name, self.chosen_theme(PaletteAppearance::Dark)),
            PaletteAppearance::Dark => (self.chosen_theme(PaletteAppearance::Light), name),
        };
        let mode = self.theme_mode;
        self.persist_theme_selection(mode, light, dark, window_appearance, cx);
    }

    pub(crate) fn show_theme(
        &mut self,
        name: &'static str,
        window_appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let Some(appearance) = crate::theme::theme_appearance(name) else {
            return;
        };
        if self.active_appearance(window_appearance) != appearance {
            self.theme_mode = match appearance {
                PaletteAppearance::Light => ThemeMode::Light,
                PaletteAppearance::Dark => ThemeMode::Dark,
            };
        }
        self.apply_chosen_theme(name, window_appearance, cx);
    }

    pub(crate) fn sync_active_theme(
        &mut self,
        window_appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let name = self.chosen_theme(self.active_appearance(window_appearance));
        if self.cached_config.theme.as_deref() == Some(name) {
            return;
        }
        let mode = self.theme_mode;
        self.apply_theme_mode(mode, window_appearance, cx);
    }

    pub(crate) fn sync_active_theme_from_window(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_active_theme(window.appearance(), cx);
    }

    fn persist_theme_selection(
        &mut self,
        mode: ThemeMode,
        light: &'static str,
        dark: &'static str,
        window_appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let name = match mode.palette_appearance(window_appearance) {
            PaletteAppearance::Light => light,
            PaletteAppearance::Dark => dark,
        };
        self.theme_mode = mode;
        self.cached_config.theme_mode = Some(mode.as_config_str().to_string());
        self.cached_config.light_theme = Some(light.to_string());
        self.cached_config.dark_theme = Some(dark.to_string());
        self.cached_config.theme = Some(name.to_string());
        crate::config_snapshot::publish(&self.cached_config, cx);
        crate::theme::set_active_theme(Some(name));
        crate::theme::publish_theme_generation(cx);
        cx.notify();
        let values = [
            ("theme_mode", mode.as_config_str()),
            ("light_theme", light),
            ("dark_theme", dark),
            ("theme", name),
        ]
        .map(|(key, value)| (key, serde_json::Value::String(value.to_string())));
        cx.spawn(async move |this, cx| {
            let ok = smol::unblock(move || config_writer::save_config_values_checked(values)).await;
            if !ok {
                log::warn!("theme: failed to persist the selection; it is in-memory only");
                let _ = this.update(cx, |this, cx| {
                    this.show_toast("Could not save theme", cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn reset_theme_selection(&mut self, cx: &mut Context<Self>) {
        self.theme_mode = ThemeMode::Dark;
        self.cached_config.theme_mode = None;
        self.cached_config.light_theme = None;
        self.cached_config.dark_theme = None;
        self.cached_config.theme = None;
        crate::config_snapshot::publish(&self.cached_config, cx);
        crate::theme::set_active_theme(None);
        crate::theme::publish_theme_generation(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ok = smol::unblock(|| {
                config_writer::save_config_values_checked(
                    ["theme_mode", "light_theme", "dark_theme", "theme"]
                        .map(|key| (key, serde_json::Value::Null)),
                )
            })
            .await;
            if !ok {
                log::warn!("theme: failed to persist the reset; it is in-memory only");
                let _ = this.update(cx, |this, cx| {
                    this.show_toast("Could not reset theme", cx);
                });
            }
        })
        .detach();
    }
}
