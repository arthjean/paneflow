use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div,
};
use paneflow_api::methods::availability::{Availability, REMOTE_CONNECTION_NEEDS_ANSWER};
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
        DOCUMENT_SURFACE => vec!["document", "terminal"],
        _ => Vec::new(),
    }
}

#[derive(Clone)]
pub(crate) struct DeclaredType(SurfaceDefinition);

#[derive(Clone, Copy)]
pub(crate) enum SurfaceDrop {
    AllFiles,
    FirstFile,
}

impl DeclaredType {
    pub(crate) fn surface_drop(&self) -> Option<SurfaceDrop> {
        match (self.0.type_name(), self.0.variant.as_deref()) {
            (paneflow_api::methods::files::FILES_SURFACE, Some("browser" | "files.browser")) => {
                Some(SurfaceDrop::AllFiles)
            }
            ("viewer", Some("file" | "viewer.file")) => Some(SurfaceDrop::FirstFile),
            _ => None,
        }
    }

    pub(crate) fn of(definition: &SurfaceDefinition) -> Option<Self> {
        let built_in = [TERMINAL_SURFACE, DOCUMENT_SURFACE].contains(&definition.type_name());
        (!built_in).then(|| {
            Self(SurfaceDefinition {
                surface_type: definition.surface_type.clone(),
                variant: definition.variant.clone(),
                ui: definition.ui.clone(),
                options: definition.options.clone(),
                ..SurfaceDefinition::default()
            })
        })
    }

    pub(crate) fn on(&self, shown: SurfaceDefinition) -> SurfaceDefinition {
        let Self(declared) = self.clone();
        SurfaceDefinition {
            surface_type: declared.surface_type,
            variant: declared.variant,
            ui: declared.ui,
            options: declared.options,
            ..shown
        }
    }
}

pub(crate) fn as_declared(
    surface: &PaneSurface,
    shown: SurfaceDefinition,
    cx: &gpui::App,
) -> SurfaceDefinition {
    let declared = match surface {
        PaneSurface::Terminal(view) => view.read(cx).declared_type(),
        PaneSurface::Markdown(view) => view.read(cx).declared_type.as_ref(),
        PaneSurface::Unsupported(_) => None,
    };
    match declared {
        Some(declared) => declared.on(shown),
        None => shown,
    }
}

pub(crate) fn known_ui(definition: &SurfaceDefinition) -> Option<KnownUi> {
    interfaces(definition).into_iter().find_map(|ui| match ui {
        "terminal" => Some(KnownUi::Terminal),
        "document" if definition.host.is_none() => definition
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
        Some(KnownUi::Terminal) if definition.is_terminal() || definition.session.is_some() => None,
        Some(KnownUi::Document(path)) => Some(PaneSurface::Markdown(cx.new(|cx| {
            let mut view = MarkdownView::open(path, cx);
            view.declared_type = DeclaredType::of(definition);
            view
        }))),
        Some(KnownUi::Terminal) | None => {
            let definition = definition.clone();
            Some(PaneSurface::Unsupported(cx.new(|cx| UnsupportedView {
                definition,
                focus_handle: cx.focus_handle(),
            })))
        }
    }
}

pub(crate) fn hides_the_view(surface: &PaneSurface, availability: &Availability) -> bool {
    match surface {
        PaneSurface::Terminal(_) => matches!(
            availability.reason.as_str(),
            "remote_connection_lost" | REMOTE_CONNECTION_NEEDS_ANSWER
        ),
        PaneSurface::Markdown(_) => !availability.is_starting(),
        PaneSurface::Unsupported(_) => true,
    }
}

fn next_try(availability: &Availability) -> Option<String> {
    let at: jiff::Timestamp = availability.retry_at.as_ref()?.parse().ok()?;
    let local = jiff::tz::TimeZone::system().to_datetime(at);
    Some(local.strftime("%H:%M:%S").to_string())
}

pub(crate) fn availability_text(availability: &Availability) -> (SharedString, SharedString) {
    let explanation = availability.explanation();
    if availability.is_starting() {
        return ("Starting".into(), explanation.to_string().into());
    }
    let mut text = explanation.to_string();
    if explanation != availability.reason {
        text = format!("{text} Reason: {}.", availability.reason);
    }
    if let Some(at) = next_try(availability) {
        text = format!("{text} Next try at {at}.");
    }
    ("Unavailable".into(), text.into())
}

pub(crate) fn availability_notice(availability: &Availability) -> gpui::Div {
    let (title, text) = availability_text(availability);
    let icon = if availability.is_starting() {
        "icons/clock.svg"
    } else {
        "icons/triangle-alert.svg"
    };
    crate::ui_primitives::panel_empty_state(
        crate::theme::active_palette(),
        Some(icon),
        Some(title),
        text,
        false,
    )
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
        if known_ui(&self.definition).is_some() {
            return format!("The server draws the type {name}, and it has not started this pane.")
                .into();
        }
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
    fn a_pane_gives_the_reason_and_the_local_time_of_the_next_try() {
        let mut availability = Availability::unavailable("crashed", "It stopped.");
        assert_eq!(
            availability_text(&availability).1,
            "It stopped. Reason: crashed."
        );
        availability.retry_at = Some("2026-12-24T15:04:05Z".into());
        let at = jiff::Timestamp::from_second(1_798_124_645).expect("a time");
        let local = jiff::tz::TimeZone::system().to_datetime(at);
        assert_eq!(
            availability_text(&availability).1,
            format!(
                "It stopped. Reason: crashed. Next try at {:02}:{:02}:{:02}.",
                local.hour(),
                local.minute(),
                local.second()
            )
        );
        availability.message = None;
        availability.retry_at = Some("soon".into());
        assert_eq!(availability_text(&availability).1, "crashed");
        assert_eq!(availability_text(&Availability::starting()).0, "Starting");
    }

    #[test]
    fn a_window_uses_the_first_interface_it_knows() {
        let document = Some(KnownUi::Document(PathBuf::from("a.md")));
        let mut remote = definition("document", &["document", "terminal"], Some("a.md"));
        remote.host = Some("remote".into());
        for (shown, expected) in [
            (definition("terminal", &[], None), Some(KnownUi::Terminal)),
            (definition("document", &[], Some("a.md")), document.clone()),
            (
                definition("report", &["canvas", "document"], Some("a.md")),
                document,
            ),
            (definition("report", &["canvas"], Some("a.md")), None),
            (
                definition("report", &["terminal"], None),
                Some(KnownUi::Terminal),
            ),
            (definition("document", &[], None), Some(KnownUi::Terminal)),
            (remote, Some(KnownUi::Terminal)),
            (definition("report", &[], None), None),
        ] {
            assert_eq!(known_ui(&shown), expected, "{shown:?}");
        }
    }
}
