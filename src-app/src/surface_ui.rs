use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div,
};
use paneflow_config::schema::{DOCUMENT_SURFACE, SurfaceDefinition, TERMINAL_SURFACE};

use crate::markdown::MarkdownView;
use crate::pane::PaneSurface;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KnownUi {
    Terminal,
    Document(PathBuf),
}

fn interfaces(definition: &SurfaceDefinition) -> Vec<&str> {
    if !definition.ui.is_empty() {
        return definition.ui.iter().map(String::as_str).collect();
    }
    match definition.type_name() {
        TERMINAL_SURFACE => vec!["terminal"],
        DOCUMENT_SURFACE => vec!["document"],
        _ => Vec::new(),
    }
}

pub(crate) fn known_ui(definition: &SurfaceDefinition) -> Option<KnownUi> {
    interfaces(definition).into_iter().find_map(|ui| match ui {
        "terminal" if definition.is_terminal() => Some(KnownUi::Terminal),
        "document" => definition
            .path
            .as_ref()
            .map(|path| KnownUi::Document(PathBuf::from(path))),
        _ => None,
    })
}

pub(crate) fn view_without_terminal<T: 'static>(
    definition: &SurfaceDefinition,
    cx: &mut Context<T>,
) -> Option<PaneSurface> {
    match known_ui(definition) {
        Some(KnownUi::Terminal) => None,
        Some(KnownUi::Document(path)) => Some(PaneSurface::Markdown(
            cx.new(|cx| MarkdownView::open(path, cx)),
        )),
        None => {
            let definition = definition.clone();
            Some(PaneSurface::Unsupported(cx.new(|cx| UnsupportedView {
                definition,
                focus_handle: cx.focus_handle(),
            })))
        }
    }
}

pub struct UnsupportedView {
    pub(crate) definition: SurfaceDefinition,
    focus_handle: FocusHandle,
}

pub(crate) type UnsupportedSurface = Entity<UnsupportedView>;

impl UnsupportedView {
    pub(crate) fn title(&self) -> SharedString {
        let definition = &self.definition;
        [
            &definition.custom_name,
            &definition.name,
            &definition.variant,
        ]
        .into_iter()
        .flatten()
        .find(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| definition.type_name().to_string())
        .into()
    }

    pub(crate) fn explanation(&self) -> SharedString {
        let name = self.definition.type_name();
        let interfaces = interfaces(&self.definition);
        if interfaces.is_empty() {
            return format!("This window has no view for the type {name}.").into();
        }
        format!(
            "This window has no view for the type {name}. It needs one of these: {}.",
            interfaces.join(", ")
        )
        .into()
    }
}

impl Focusable for UnsupportedView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for UnsupportedView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "unsupported-surface".into())
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .child(crate::ui_primitives::panel_empty_state(
                crate::theme::active_palette(),
                Some("icons/package.svg"),
                Some("Cannot show this pane".into()),
                self.explanation(),
                false,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(surface_type: &str, ui: &[&str], path: Option<&str>) -> SurfaceDefinition {
        SurfaceDefinition {
            surface_type: Some(surface_type.into()),
            ui: ui.iter().map(ToString::to_string).collect(),
            path: path.map(str::to_owned),
            ..SurfaceDefinition::default()
        }
    }

    #[test]
    fn a_window_uses_the_first_interface_it_knows() {
        let document = Some(KnownUi::Document(PathBuf::from("a.md")));
        for (shown, expected) in [
            (definition("terminal", &[], None), Some(KnownUi::Terminal)),
            (definition("document", &[], Some("a.md")), document.clone()),
            (
                definition("report", &["canvas", "document"], Some("a.md")),
                document,
            ),
            (definition("report", &["canvas"], Some("a.md")), None),
            (definition("report", &["terminal"], None), None),
            (definition("document", &[], None), None),
            (definition("report", &[], None), None),
        ] {
            assert_eq!(known_ui(&shown), expected, "{shown:?}");
        }
    }
}
