use gpui::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement, KeyDownEvent, ParentElement,
    Role, SharedString, Styled, Window, div, prelude::*, px,
};
use paneflow_api::methods::surface::SplitDirection;
use paneflow_api::methods::surface_type::{CreateParams, SurfaceVariant};
use serde_json::{Map, Value};

use crate::PaneFlowApp;
use crate::app::layout_bridge::surface_entity;
use crate::pane_group::PaneGroup;
use crate::settings::components::{
    confirmation_warning, input_frame, modal_backdrop, modal_card, modal_footer, modal_header,
    secondary_button, solid_button, switch_blue,
};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::widgets::text_input::TextInput;

pub(super) fn catalog_tile(path: &'static str) -> Option<AnyElement> {
    path.starts_with("icons/tiles/")
        .then(|| crate::device_svg::stretched_device_svg(path, gpui::size(1., 1.)))
}

#[derive(Debug, Clone)]
pub(crate) struct SurfaceChoice {
    pub(crate) title: String,
    pub(crate) variant: SurfaceVariant,
    pub(crate) unavailable: Option<String>,
}

impl SurfaceChoice {
    pub(crate) fn icon(&self) -> &'static str {
        match self.variant.variant.split('.').next() {
            Some("terminal" | "process") => "icons/tiles/shell.svg",
            Some("files" | "viewer") => "icons/tiles/files.svg",
            Some("tunnel") => "icons/palette/link-square-02.svg",
            Some("document") => "icons/file-text.svg",
            _ => "icons/package.svg",
        }
    }

    fn needs_options(&self) -> bool {
        self.variant.variant != "terminal.shell"
            && self.variant.options_schema.as_ref().is_some_and(|schema| {
                schema["properties"]
                    .as_object()
                    .is_none_or(|properties| !properties.is_empty())
                    || schema["additionalProperties"] != Value::Bool(false)
            })
    }
}

struct OptionField {
    name: String,
    label: String,
    description: Option<String>,
    required: bool,
    string: bool,
    input: Entity<TextInput>,
}

enum Options {
    Fields(Vec<OptionField>),
    Json(Entity<TextInput>),
}

pub(crate) struct SurfaceCreator {
    choice: SurfaceChoice,
    params: CreateParams,
    options: Options,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    needs_focus: bool,
    pending: bool,
    created: bool,
    error: Option<String>,
}

impl Options {
    fn new(schema: &Value, cx: &mut Context<PaneFlowApp>) -> Self {
        if let Some(properties) = schema["properties"].as_object()
            && schema["additionalProperties"] == Value::Bool(false)
        {
            let required = schema["required"].as_array();
            return Self::Fields(
                properties
                    .iter()
                    .map(|(name, spec)| {
                        let label = spec["title"]
                            .as_str()
                            .map_or_else(|| name.replace('_', " "), str::to_owned);
                        let types = &spec["type"];
                        let string = types == "string"
                            || types.as_array().is_some_and(|types| {
                                types.iter().any(|kind| kind == "string")
                                    && types.iter().all(|kind| kind == "string" || kind == "null")
                            });
                        let description = spec["description"].as_str().map(str::to_owned);
                        let required = required.is_some_and(|required| {
                            required.iter().any(|field| field.as_str() == Some(name))
                        });
                        let placeholder = match spec.get("default") {
                            Some(value) => value
                                .as_str()
                                .map_or_else(|| value.to_string(), str::to_owned),
                            None if spec["type"] == "boolean" => "true or false".into(),
                            None if spec["type"] == "integer" || spec["type"] == "number" => {
                                "Number".into()
                            }
                            None if !string => "JSON value".into(),
                            None => String::new(),
                        };
                        let input = cx.new(|cx| {
                            TextInput::new("", placeholder.as_str(), cx)
                                .with_accessible_name(label.clone())
                        });
                        OptionField {
                            name: name.clone(),
                            label,
                            description,
                            required,
                            string,
                            input,
                        }
                    })
                    .collect(),
            );
        }
        Self::Json(
            cx.new(|cx| TextInput::new("{}", "JSON object", cx).with_accessible_name("Options")),
        )
    }

    fn inputs(&self) -> Vec<&Entity<TextInput>> {
        match self {
            Self::Fields(fields) => fields.iter().map(|field| &field.input).collect(),
            Self::Json(input) => vec![input],
        }
    }

    fn collect(&self, cx: &gpui::App) -> Result<Map<String, Value>, String> {
        match self {
            Self::Fields(fields) => {
                let mut options = Map::new();
                for field in fields {
                    let value = field.input.read(cx).value();
                    if value.is_empty() {
                        if field.required {
                            return Err(format!("Enter {}.", field.label));
                        }
                        continue;
                    }
                    let value = if field.string {
                        Value::String(value)
                    } else {
                        serde_json::from_str(&value)
                            .map_err(|error| format!("{}: {error}", field.label))?
                    };
                    options.insert(field.name.clone(), value);
                }
                Ok(options)
            }
            Self::Json(input) => serde_json::from_str(&input.read(cx).value())
                .map_err(|error| format!("Enter a JSON object for options: {error}")),
        }
    }
}

#[cfg(test)]
impl SurfaceCreator {
    pub(crate) fn option_input(&self, name: &str) -> Option<Entity<TextInput>> {
        match &self.options {
            Options::Fields(fields) => fields
                .iter()
                .find(|field| field.name == name)
                .map(|field| field.input.clone()),
            Options::Json(input) => Some(input.clone()),
        }
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl PaneFlowApp {
    pub(crate) fn surface_choices(&self) -> impl Iterator<Item = SurfaceChoice> + '_ {
        self.surface_catalog.iter().flat_map(|surface| {
            surface
                .variants
                .iter()
                .filter(|variant| !variant.ui.is_empty())
                .map(|variant| SurfaceChoice {
                    title: if variant.title.trim().is_empty()
                        || variant.title.eq_ignore_ascii_case(&variant.name)
                    {
                        if surface.variants.len() == 1 {
                            surface.title.clone()
                        } else {
                            format!("{} · {}", surface.title, variant.name)
                        }
                    } else {
                        variant.title.clone()
                    },
                    variant: variant.clone(),
                    unavailable: surface
                        .availability
                        .as_ref()
                        .map(|status| status.message.as_ref().unwrap_or(&status.reason).clone()),
                })
        })
    }

    pub(crate) fn pick_surface(
        &mut self,
        variant: &str,
        group: Option<&Entity<PaneGroup>>,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self
            .surface_choices()
            .find(|choice| choice.variant.variant == variant)
        else {
            self.show_toast("This surface type is no longer available.", cx);
            return;
        };
        if let Some(reason) = choice.unavailable.clone() {
            self.show_toast(reason, cx);
            return;
        }
        let anchor = group.cloned().or_else(|| self.focused_layout_pane());
        let surface_id = anchor
            .as_ref()
            .and_then(|group| {
                self.layout
                    .surface_id_of(surface_entity(group.read(cx).surface()))
            })
            .map(|surface| surface.0);
        if anchor.is_some() && surface_id.is_none() {
            self.show_toast("That pane no longer exists.", cx);
            return;
        }
        let params = CreateParams {
            variant: variant.to_owned(),
            surface_id,
            direction: group.is_none().then_some(SplitDirection::Vertical),
            ..CreateParams::default()
        };
        if !choice.needs_options() {
            self.create_catalog_surface(params, false, cx);
            return;
        }
        let options = Options::new(
            choice
                .variant
                .options_schema
                .as_ref()
                .unwrap_or(&Value::Null),
            cx,
        );
        let focus = cx.focus_handle();
        self.surface_creator = Some(SurfaceCreator {
            choice,
            options,
            params,
            focus,
            restore: None,
            needs_focus: true,
            pending: false,
            created: false,
            error: None,
        });
        cx.notify();
    }

    fn submit_surface_creator(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.surface_creator.as_mut().filter(|draft| !draft.pending) else {
            return;
        };
        let options = match draft.options.collect(cx) {
            Ok(options) => options,
            Err(message) => {
                draft.error = Some(message);
                cx.notify();
                return;
            }
        };
        let mut params = draft.params.clone();
        params.options = Some(options);
        draft.pending = true;
        draft.error = None;
        self.create_catalog_surface(params, true, cx);
    }

    fn create_catalog_surface(
        &mut self,
        params: CreateParams,
        editing: bool,
        cx: &mut Context<Self>,
    ) {
        let endpoint = crate::control_link::current_endpoint();
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let result = smol::unblock(move || {
                let endpoint =
                    endpoint.ok_or_else(|| "The Paneflow server is not connected.".to_string())?;
                crate::control_link::request(
                    &endpoint,
                    "surface.create",
                    serde_json::to_value(params).map_err(|error| error.to_string())?,
                    std::time::Duration::from_secs(90),
                )
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(_) if editing => {
                        if let Some(draft) = app.surface_creator.as_mut() {
                            draft.pending = false;
                            draft.created = true;
                        }
                    }
                    Err(message) if editing => {
                        if let Some(draft) = app.surface_creator.as_mut() {
                            draft.pending = false;
                            draft.error = Some(message);
                        }
                    }
                    Err(message) => app.show_toast(message, cx),
                    Ok(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_surface_creator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .surface_creator
            .as_ref()
            .is_some_and(|draft| draft.pending)
        {
            return;
        }
        if let Some(draft) = self.surface_creator.take() {
            if let Some(restore) = draft.restore {
                window.focus(&restore, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn render_surface_creator(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let draft = self.surface_creator.as_mut()?;
        if draft.created {
            self.close_surface_creator(window, cx);
            return None;
        }
        if draft.needs_focus {
            draft.restore = window.focused(cx);
            let target = draft
                .options
                .inputs()
                .first()
                .map(|input| input.read(cx).focus_handle.clone())
                .unwrap_or_else(|| draft.focus.clone());
            window.focus(&target, cx);
            draft.needs_focus = false;
        }
        let draft = self.surface_creator.as_ref()?;
        let ui = crate::theme::active_palette();
        let title = format!("New {}", draft.choice.title);
        let field =
            |key: usize, label: String, description: Option<String>, input: Entity<TextInput>| {
                div()
                    .id(("surface-option", key))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(crate::ui_primitives::BODY)
                            .text_color(ui.text_color)
                            .child(label),
                    )
                    .child(
                        input_frame(
                            div().h(px(28.)).flex().items_center().px(px(10.)),
                            &input,
                            false,
                            ui,
                        )
                        .child(input),
                    )
                    .children(description.map(|text| {
                        div()
                            .text_size(crate::ui_primitives::BODY)
                            .text_color(ui.text_muted_color)
                            .child(text)
                    }))
            };
        let mut fields = div()
            .id("surface-options")
            .max_h(px(320.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(18.))
            .py(px(8.));
        match &draft.options {
            Options::Fields(options) => {
                fields = fields.children(options.iter().enumerate().map(|(idx, option)| {
                    let label = if option.required {
                        format!("{} (required)", option.label)
                    } else {
                        option.label.clone()
                    };
                    field(idx, label, option.description.clone(), option.input.clone())
                }));
            }
            Options::Json(input) => {
                fields = fields.child(field(0, "Options".into(), None, input.clone()))
            }
        }
        let footer = modal_footer()
            .child(secondary_button(
                "surface-create-cancel",
                "Cancel",
                ui,
                cx.listener(|app, _, window, cx| {
                    app.close_surface_creator(window, cx);
                }),
            ))
            .child(
                solid_button(
                    "surface-create-confirm",
                    if draft.pending {
                        "Creating…"
                    } else {
                        "Create"
                    },
                    switch_blue(),
                )
                .debug_selector(|| "surface-create-confirm".into())
                .on_activate(cx.listener(|app, _, _, cx| app.submit_surface_creator(cx))),
            );
        let content = div()
            .child(modal_header(
                ui,
                title.clone(),
                draft.choice.variant.description.clone(),
            ))
            .child(fields)
            .children(
                draft
                    .error
                    .clone()
                    .map(|error| confirmation_warning(ui, SharedString::from(error))),
            )
            .child(footer);
        let card = modal_card(
            "surface-creator",
            px(430.),
            crate::app::constants::SETTINGS_CARD_RADIUS,
            ui,
            content,
        )
        .debug_selector(|| "surface-creator".into())
        .track_focus(&draft.focus)
        .role(Role::Dialog)
        .aria_label(title)
        .capture_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "escape" => app.close_surface_creator(window, cx),
                "enter" => app.submit_surface_creator(cx),
                "tab" => {
                    let Some(draft) = app.surface_creator.as_ref() else {
                        return;
                    };
                    let handles: Vec<_> = draft
                        .options
                        .inputs()
                        .iter()
                        .map(|input| input.read(cx).focus_handle.clone())
                        .collect();
                    let current = handles.iter().position(|handle| handle.is_focused(window));
                    let next = if event.keystroke.modifiers.shift {
                        current
                            .filter(|idx| *idx > 0)
                            .map_or(handles.len().saturating_sub(1), |idx| idx - 1)
                    } else {
                        current
                            .filter(|idx| idx + 1 < handles.len())
                            .map_or(0, |idx| idx + 1)
                    };
                    if let Some(handle) = handles.get(next) {
                        window.focus(handle, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        }));
        Some(modal_backdrop(
            "surface-creator-backdrop",
            card,
            cx.listener(|app, _, window, cx| {
                app.close_surface_creator(window, cx);
            }),
        ))
    }
}
