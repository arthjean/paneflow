use gpui::{
    AnyElement, App, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    Window, div,
};
use paneflow_config::schema::PaneFlowConfig;

use crate::PaneFlowApp;
use crate::app::diff_dock::code::controls::EditorDisplay;
use crate::app::diff_dock::code::language_server;
use crate::settings::kit::{self, Ink, Size, Text, Tone};
use crate::settings::search::{self, Block, SearchCard};
use crate::ui_primitives::AccessibleControlExt as _;

impl PaneFlowApp {
    pub(crate) fn render_editor_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.cached_config.editor.semantic_tokens_enabled();
        editor_section(
            Ink::of(crate::theme::active_palette()),
            enabled,
            cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.persist_semantic_tokens(!enabled, cx);
            }),
            cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.forget_language_server_permissions(cx);
            }),
        )
    }

    pub(crate) fn persist_semantic_tokens(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let value = semantic_tokens_value(&self.cached_config, enabled);
        self.persist_setting_or_revert(false, "editor", value, cx);
    }

    pub(crate) fn forget_language_server_permissions(&mut self, cx: &mut Context<Self>) {
        let hub = language_server::hub(cx);
        hub.forget_accepted();
        let trust_path = hub.trust_path();
        cx.spawn(async move |this, cx| {
            let outcome = smol::unblock(move || {
                language_server::forget_consents_blocking(trust_path.as_deref())
            })
            .await;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(()) => this.show_toast("Language server permissions forgotten", cx),
                Err(error) => {
                    log::warn!("language servers: could not forget the permissions: {error}");
                    this.show_toast("Could not forget language server permissions", cx);
                }
            });
        })
        .detach();
    }
}

pub(crate) const SEMANTIC_TOKENS_SWITCH: &str = "editor-semantic-tokens";
pub(crate) const SEMANTIC_TOKENS_ON: &str = "editor-semantic-tokens:on";
pub(crate) const SEMANTIC_TOKENS_OFF: &str = "editor-semantic-tokens:off";
pub(crate) const FORGET_PERMISSIONS_BUTTON: &str = "editor-forget-language-server-permissions";

pub(crate) fn semantic_tokens_value(config: &PaneFlowConfig, enabled: bool) -> serde_json::Value {
    EditorDisplay {
        semantic_tokens: enabled,
        ..EditorDisplay::from_config(&config.editor)
    }
    .to_config_value()
}

pub(crate) fn editor_section(
    ink: Ink,
    enabled: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_forget: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut first = true;
    let state = if enabled {
        SEMANTIC_TOKENS_ON
    } else {
        SEMANTIC_TOKENS_OFF
    };
    let card = SearchCard::new()
        .row(
            &search::SEMANTIC_HIGHLIGHTING,
            kit::row(
                ink,
                None,
                Text::new(search::SEMANTIC_HIGHLIGHTING.title),
                Some(
                    kit::switch(
                        SEMANTIC_TOKENS_SWITCH,
                        search::SEMANTIC_HIGHLIGHTING.title,
                        enabled,
                        ink,
                    )
                    .debug_selector(move || state.into())
                    .on_activate(on_toggle)
                    .into_any_element(),
                ),
            ),
        )
        .row(
            &search::LANGUAGE_SERVER_PERMISSIONS,
            kit::row(
                ink,
                None,
                Text::new(search::LANGUAGE_SERVER_PERMISSIONS.title),
                Some(
                    kit::button(
                        FORGET_PERMISSIONS_BUTTON,
                        "Forget language server permissions",
                        Tone::Secondary,
                        Size::Small,
                        ink,
                    )
                    .debug_selector(|| FORGET_PERMISSIONS_BUTTON.into())
                    .on_activate(on_forget)
                    .into_any_element(),
                ),
            ),
        );
    let (matched, rows) = card.into_rows();
    div()
        .flex()
        .flex_col()
        .child(
            Block::new("Language servers")
                .top_gap(kit::section_gap(&mut first))
                .found(matched)
                .child(kit::section(
                    ink,
                    "Language servers",
                    None,
                    kit::search_group(ink, rows),
                ))
                .finish(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window, px, size};

    use super::*;

    struct EditorTab {
        enabled: bool,
    }

    impl Render for EditorTab {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(editor_section(
                Ink::of(crate::theme::active_palette()),
                self.enabled,
                |_, _, _| {},
                |_, _, _| {},
            ))
        }
    }

    #[gpui::test]
    fn the_switch_shows_the_stored_semantic_tokens_setting(cx: &mut TestAppContext) {
        for (enabled, shown, hidden) in [
            (false, SEMANTIC_TOKENS_OFF, SEMANTIC_TOKENS_ON),
            (true, SEMANTIC_TOKENS_ON, SEMANTIC_TOKENS_OFF),
        ] {
            let (_view, mut cx) = cx.add_window_view(move |_window, _cx| EditorTab { enabled });
            let cx = &mut cx;
            cx.simulate_resize(size(px(900.), px(600.)));
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| window.draw(cx));
            assert!(cx.debug_bounds(shown).is_some(), "{shown}");
            assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
            assert!(cx.debug_bounds(FORGET_PERMISSIONS_BUTTON).is_some());
        }
    }
}
