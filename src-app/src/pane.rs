use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, StyleRefinement, Styled, Subscription, div,
};
use paneflow_api::methods::availability::{Availability, REMOTE_CONNECTION_NEEDS_ANSWER};

use crate::markdown::MarkdownView;
use crate::pane_group::PaneGroup;
use crate::pane_text::PaneText;
use crate::terminal::{SurfaceFileDrag, TerminalEvent, TerminalView};

const MAX_SURFACE_TITLE_LEN: usize = 24;

#[derive(Clone)]
pub enum PaneSurface {
    Terminal(Entity<TerminalView>),
    Markdown(Entity<MarkdownView>),
    Unsupported(crate::surface_ui::UnsupportedSurface),
}

impl PaneSurface {
    pub(crate) fn entity_id(&self) -> u64 {
        match self {
            Self::Terminal(view) => view.entity_id().as_u64(),
            Self::Markdown(view) => view.entity_id().as_u64(),
            Self::Unsupported(view) => view.entity_id().as_u64(),
        }
    }

    pub fn as_terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            PaneSurface::Terminal(t) => Some(t),
            PaneSurface::Markdown(_) | PaneSurface::Unsupported(_) => None,
        }
    }

    pub(crate) fn kind_icon(&self) -> &'static str {
        match self {
            PaneSurface::Terminal(_) => "icons/terminal.svg",
            PaneSurface::Markdown(_) => "icons/file-text.svg",
            PaneSurface::Unsupported(_) => "icons/package.svg",
        }
    }
}

pub struct Pane {
    surface: PaneSurface,
    availability: Option<Availability>,
    pub(crate) host_label: Option<gpui::SharedString>,
    _redraw: Option<Subscription>,
}

impl Pane {
    pub(crate) fn new(
        surface: PaneSurface,
        config: &paneflow_config::schema::PaneFlowConfig,
        cx: &mut Context<PaneGroup>,
    ) -> Self {
        let redraw = surface
            .as_terminal()
            .map(|terminal| redraw_group_on_change(terminal, cx));
        let pane = Self {
            surface,
            availability: None,
            host_label: None,
            _redraw: redraw,
        };
        pane.apply_config(config, cx);
        pane
    }

    pub fn surface(&self) -> &PaneSurface {
        &self.surface
    }

    #[cfg(test)]
    pub(crate) fn availability(&self) -> Option<&Availability> {
        self.availability.as_ref()
    }

    pub(crate) fn set_availability(&mut self, availability: Option<Availability>) -> bool {
        let changed = self.availability != availability;
        self.availability = availability;
        changed
    }

    pub(crate) fn apply_config(
        &self,
        config: &paneflow_config::schema::PaneFlowConfig,
        cx: &mut App,
    ) {
        if let Some(terminal) = self.surface.as_terminal() {
            apply_terminal_render_config(terminal, config, cx);
        }
    }

    pub(crate) fn text(&self, cx: &App) -> PaneText {
        match &self.surface {
            PaneSurface::Terminal(terminal) => Self::terminal_pane_text(terminal, cx),
            PaneSurface::Markdown(view) => PaneText::plain(&view.read(cx).title()),
            PaneSurface::Unsupported(view) => PaneText::plain(&view.read(cx).title()),
        }
    }

    pub(crate) fn terminal_pane_text(terminal: &Entity<TerminalView>, cx: &App) -> PaneText {
        crate::pane_text::of_terminal(
            &terminal.read(cx).terminal,
            crate::pane_text::prefer_generated_titles(cx),
        )
    }

    pub(crate) fn terminal_surface_title(terminal: &Entity<TerminalView>, cx: &App) -> String {
        Self::terminal_pane_text(terminal, cx).text
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.surface {
            PaneSurface::Terminal(view) => view.read(cx).focus_handle(cx),
            PaneSurface::Markdown(view) => view.read(cx).focus_handle(cx),
            PaneSurface::Unsupported(view) => view.read(cx).focus_handle(cx),
        }
    }

    pub(crate) fn render_content(&self, cx: &App) -> AnyElement {
        if let Some(availability) = &self.availability {
            let mut notice = crate::surface_ui::availability_notice(availability);
            if availability.reason == REMOTE_CONNECTION_NEEDS_ANSWER
                && let Some(view) = self.surface.as_terminal()
            {
                let session = view.read(cx).terminal.session_id.clone();
                notice = notice.child(
                    crate::settings::components::secondary_button(
                        format!("reconnect-terminal-{session}"),
                        "Reconnect",
                        crate::theme::active_palette(),
                        move |_, _, cx| {
                            let session = session.clone();
                            cx.background_spawn(async move {
                                let Some(endpoint) = crate::control_link::current_endpoint() else {
                                    return;
                                };
                                if let Err(error) = crate::control_link::request(
                                    &endpoint,
                                    "session.reconnect",
                                    serde_json::json!({"session": session}),
                                    std::time::Duration::from_secs(5),
                                ) {
                                    log::warn!(
                                        "paneflow: reconnect could not be requested: {error}"
                                    );
                                }
                            })
                            .detach();
                        },
                    )
                    .debug_selector(|| "remote-terminal-reconnect".into()),
                );
            }
            return div()
                .debug_selector(|| "unavailable-surface".into())
                .track_focus(&self.focus_handle(cx))
                .size_full()
                .flex()
                .drag_over::<SurfaceFileDrag>(|style, drag, _, _| drag.refused(style))
                .child(notice)
                .into_any_element();
        }
        match &self.surface {
            PaneSurface::Terminal(view) => crate::ui_primitives::view_cache::cached_view(
                view.clone(),
                StyleRefinement::default().size_full(),
            )
            .into_any_element(),
            PaneSurface::Markdown(view) => reject_file_drop(view.clone()),
            PaneSurface::Unsupported(view) => reject_file_drop(view.clone()),
        }
    }
}

fn reject_file_drop(content: impl IntoElement) -> AnyElement {
    div()
        .size_full()
        .drag_over::<SurfaceFileDrag>(|style, drag, _, _| drag.refused(style))
        .child(content)
        .into_any_element()
}

fn redraw_group_on_change(
    terminal: &Entity<TerminalView>,
    cx: &mut Context<PaneGroup>,
) -> Subscription {
    cx.subscribe(terminal, |_, _, event: &TerminalEvent, cx| match event {
        TerminalEvent::ChildExited
        | TerminalEvent::TitleChanged
        | TerminalEvent::RemoteSessionMissing
        | TerminalEvent::HostLinkResolved => {
            cx.notify();
        }
        TerminalEvent::CwdChanged(_)
        | TerminalEvent::ServiceDetected(_)
        | TerminalEvent::SelectionCopied
        | TerminalEvent::Notice(_)
        | TerminalEvent::NoticeOver(_)
        | TerminalEvent::OpenMarkdownPath(_)
        | TerminalEvent::OpenForwardedPage(_)
        | TerminalEvent::OpenRemoteFile(_)
        | TerminalEvent::QuickLook { .. }
        | TerminalEvent::OpenWorkspaceLink(_)
        | TerminalEvent::OpenCodePath { .. }
        | TerminalEvent::PickCodePath { .. }
        | TerminalEvent::TreeFileDropped { .. }
        | TerminalEvent::FontZoomChanged
        | TerminalEvent::FleetSearchRequested { .. }
        | TerminalEvent::ProgramNotification { .. }
        | TerminalEvent::BellRang
        | TerminalEvent::ProgressStarted
        | TerminalEvent::AgentSessionChanged
        | TerminalEvent::ShellPromptReady => {}
    })
}

fn apply_terminal_render_config(
    terminal: &Entity<TerminalView>,
    config: &paneflow_config::schema::PaneFlowConfig,
    cx: &mut App,
) {
    let integrated_glyphs_enabled = config
        .terminal
        .as_ref()
        .is_none_or(|terminal| terminal.resolved_integrated_glyphs());
    let color_emoji_enabled = config
        .terminal
        .as_ref()
        .is_none_or(|terminal| terminal.resolved_color_emoji());
    let minimum_contrast = config.terminal.as_ref().map_or_else(
        || paneflow_config::schema::TerminalConfig::default().resolved_minimum_contrast(),
        paneflow_config::schema::TerminalConfig::resolved_minimum_contrast,
    );
    let cursor_color_override = config
        .terminal
        .as_ref()
        .and_then(|terminal| terminal.cursor_color.as_deref())
        .and_then(crate::terminal::view::hsla_from_hex_color);
    let option_as_meta = config
        .option_as_meta
        .unwrap_or_else(crate::keys::default_option_as_meta);
    terminal.update(cx, |terminal, cx| {
        terminal.set_option_as_meta(option_as_meta);
        terminal.set_integrated_glyphs_enabled(integrated_glyphs_enabled, cx);
        terminal.set_color_emoji_enabled(color_emoji_enabled, cx);
        terminal.set_minimum_contrast(minimum_contrast, cx);
        terminal.smooth_cursor_movement = config
            .terminal
            .as_ref()
            .is_some_and(paneflow_config::schema::TerminalConfig::resolved_smooth_cursor_movement);
        terminal.cursor_rounded = config
            .terminal
            .as_ref()
            .is_some_and(paneflow_config::schema::TerminalConfig::resolved_cursor_rounded);
        terminal.cursor_shader = config
            .terminal
            .as_ref()
            .map(paneflow_config::schema::TerminalConfig::resolved_cursor_shader)
            .unwrap_or_default();
        terminal.set_cursor_color_override(cursor_color_override, cx);
        cx.notify();
    });
}

pub(crate) fn truncate_surface_title(raw: &str) -> String {
    if raw.chars().count() <= MAX_SURFACE_TITLE_LEN {
        return raw.to_string();
    }
    let head: String = raw.chars().take(MAX_SURFACE_TITLE_LEN - 1).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_titles_pass_through_unchanged() {
        assert_eq!(truncate_surface_title("README.md"), "README.md");
        assert_eq!(truncate_surface_title("Terminal"), "Terminal");
    }

    #[test]
    fn exactly_max_chars_is_not_truncated() {
        let s: String = "x".repeat(MAX_SURFACE_TITLE_LEN);
        assert_eq!(truncate_surface_title(&s), s);
    }

    #[test]
    fn over_max_gets_ellipsis() {
        let input = "prd-opencode-sessions.mdX";
        let out = truncate_surface_title(input);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn multibyte_utf8_does_not_panic() {
        let input = "événement-très-très-long-fichier.md";
        let out = truncate_surface_title(input);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
        assert!(out.ends_with('…'));
        let cjk = "プロジェクト・パネフロー・テスト・ドキュメント.md";
        let out = truncate_surface_title(cjk);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
    }
}
