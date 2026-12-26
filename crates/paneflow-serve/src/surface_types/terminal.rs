use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use paneflow_api::methods::surface_type::{
    SurfaceAction, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_config::schema::{SurfaceDefinition, TERMINAL_SURFACE};
use paneflow_host::host::InheritedSandbox;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::SurfaceDriver;
use crate::registry::ServeError;
use crate::structural::{cwd_or_sandbox_folder, inherit_sandbox, terminal_definition};

pub(super) struct Terminal;

const ROUTES: &[(&str, &str)] = &[
    ("read", "surface.read"),
    ("search", "surface.search"),
    ("status", "surface.status"),
    ("ports", "surface.ports"),
    ("announcements", "surface.announcements"),
    ("send_text", "surface.send_text"),
    ("send_keystroke", "surface.send_keystroke"),
    ("input", "terminal.input"),
    ("clear", "session.clear_history"),
    ("reset", "session.reset"),
    ("format", "terminal.format"),
    ("blob_read", "terminal.blob_read"),
    ("modes", "terminal.modes"),
    ("input_mode", "terminal.input_mode"),
    ("size", "terminal.size"),
    ("title", "terminal.title"),
    ("cwd", "terminal.cwd"),
    ("process", "terminal.process"),
    ("list_dir", "terminal.list_dir"),
    ("clipboard_read", "terminal.clipboard_read"),
    ("upload_begin", "terminal.upload_begin"),
    ("download_begin", "terminal.download_begin"),
    ("drop", "terminal.drop"),
];

const TARGETS: &[&str] = &[
    "surface_id",
    "workspace_id",
    "scope",
    "scope_session",
    "session",
    "generation",
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalOptions {
    shell: Option<String>,
    command: Option<TerminalCommand>,
    prompt: Option<String>,
    cwd: Option<String>,
    env: Option<HashMap<String, Value>>,
    theme: Option<Map<String, Value>>,
    login: Option<bool>,
    interactive: Option<bool>,
    path_prepend: Option<Vec<String>>,
    initial_input: Option<String>,
    exit: Option<paneflow_config::schema::TerminalExitPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TerminalCommand {
    Text(String),
    Arguments(Vec<String>),
}

fn options_schema() -> Value {
    let text = |description: &str| json!({"type": "string", "description": description});
    json!({
        "type": "object",
        "properties": {
            "shell": text("Configured shell identifier or absolute executable; use none to start a command directly"),
            "command": {
                "anyOf": [
                    text("Command typed into the shell once it is ready"),
                    {"type": "array", "minItems": 1, "items": {"type": "string"}}
                ],
                "description": "A command line to type, or a program followed by its separate arguments"
            },
            "prompt": text("Text typed after the command"),
            "cwd": text("Start in this folder, or the account home if this folder is invalid; omit to use the workspace folder"),
            "login": {"type": "boolean", "description": "Start the shell as a login shell"},
            "interactive": {"type": "boolean", "description": "Read the interactive startup files before running the command"},
            "path_prepend": {"type": "array", "items": {"type": "string", "minLength": 1}, "description": "Directories to put before the configured PATH"},
            "initial_input": text("Input sent verbatim after the program starts"),
            "exit": {
                "type": "object",
                "properties": {
                    "on_completion": {"type": "boolean"},
                    "quick_exit_threshold_ms": {"type": "integer", "minimum": 0}
                },
                "additionalProperties": false
            },
            "env": {
                "type": "object",
                "description": "Set variables with strings or numbers; remove them with null or false",
                "additionalProperties": {"anyOf": [{"type": "string"}, {"type": "number"}, {"type": "null"}, {"const": false}]}
            },
            "theme": {
                "type": "object",
                "properties": {
                    "foreground": text("Default foreground as RRGGBB or #RRGGBB"),
                    "background": text("Default background as RRGGBB or #RRGGBB"),
                    "cursor": text("Default cursor color as RRGGBB or #RRGGBB"),
                    "palette": {"type": "array", "items": {"type": "string"}},
                    "scheme": {"enum": ["light", "dark"]}
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    })
}

fn names_a_target(method: &str, field: &str) -> bool {
    TARGETS.contains(&field) || (field == "name" && method.starts_with("surface."))
}

fn without_targets(method: &str, mut schema: Value) -> Value {
    if let Some(fields) = schema["properties"].as_object_mut() {
        fields.retain(|name, _| !names_a_target(method, name));
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|name| !names_a_target(method, name.as_str().unwrap_or_default()));
    }
    schema["additionalProperties"] = json!(false);
    schema
}

fn actions(method: &str) -> Vec<SurfaceAction> {
    let (title, description, keywords) = match method {
        "clear" => (
            "Clear Scrollback",
            "Drop every line above the one the cursor is on.",
            "clear screen scrollback history erase",
        ),
        "reset" => (
            "Reset Terminal",
            "Return the terminal to its starting state.",
            "reset clear scrollback emulator can ris",
        ),
        _ => return Vec::new(),
    };
    vec![SurfaceAction {
        name: method.into(),
        title: title.into(),
        description: Some(description.into()),
        category: Some("Pane".into()),
        keywords: Some(keywords.into()),
        args: None,
        repeats: false,
    }]
}

fn methods() -> BTreeMap<String, SurfaceMethod> {
    let Ok(catalog) = paneflow_api::host_catalog() else {
        return BTreeMap::new();
    };
    ROUTES
        .iter()
        .filter_map(|(name, method)| {
            let descriptor = catalog.get(method)?;
            let answer = SurfaceMethod {
                description: descriptor.spec.summary.into(),
                input_schema: without_targets(method, descriptor.params_schema()),
                output_schema: descriptor.result_schema(),
                actions: actions(name),
            };
            Some(((*name).to_string(), answer))
        })
        .collect()
}

fn events() -> BTreeMap<String, Value> {
    paneflow_api::methods::events::logged_descriptions()
        .into_iter()
        .chain(paneflow_api::methods::events::private_descriptions())
        .filter_map(|event| {
            let name = event["name"].as_str()?.to_string();
            name.starts_with("terminal.")
                .then(|| (name, event["payload"].clone()))
        })
        .collect()
}

impl SurfaceDriver for Terminal {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: TERMINAL_SURFACE.into(),
            title: "Terminal".into(),
            description: "Runs a program in a terminal.".into(),
            process: true,
            sandbox: true,
            features: Vec::new(),
            variants: vec![SurfaceVariant {
                name: "shell".into(),
                variant: format!("{TERMINAL_SURFACE}.shell"),
                title: "Shell".into(),
                description: "A terminal that runs a shell, and a command in it if you give one."
                    .into(),
                options_schema: Some(options_schema()),
                ui: vec!["terminal".into()],
                drag: Vec::new(),
                drop: vec!["file".into(), "directory".into()],
                open: Vec::new(),
            }],
            api: SurfaceApi {
                methods: methods(),
                events: events(),
            },
            ..SurfaceType::default()
        }
    }

    fn define(
        &self,
        _: &SurfaceVariant,
        options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let parsed: TerminalOptions = serde_json::from_value(Value::Object(options))
            .map_err(|error| ServeError::invalid_params(format!("options: {error}")))?;
        let direct = parsed.shell.as_deref() == Some("none");
        if parsed.interactive == Some(true) && parsed.command.is_none() {
            return Err(ServeError::invalid_params(
                "interactive requires a command run through a shell",
            ));
        }
        let (command, argv) = match parsed.command {
            Some(TerminalCommand::Arguments(argv))
                if argv
                    .first()
                    .is_some_and(|program| !program.trim().is_empty())
                    && argv.iter().all(|arg| !arg.contains('\0')) =>
            {
                (None, Some(json!(argv)))
            }
            Some(TerminalCommand::Arguments(_)) => {
                return Err(ServeError::invalid_params(
                    "command requires a program and arguments without NUL bytes",
                ));
            }
            Some(TerminalCommand::Text(text)) => (Some(text), None),
            None => (None, None),
        };
        if direct
            && (argv.is_none() || parsed.login == Some(true) || parsed.interactive == Some(true))
        {
            return Err(ServeError::invalid_params(
                "shell none needs a command list and cannot read shell startup files",
            ));
        }
        if argv.is_some() && parsed.prompt.is_some() {
            return Err(ServeError::invalid_params(
                "prompt needs a command line; use initial_input with a command list",
            ));
        }
        let mut env = HashMap::new();
        let mut unset = Vec::new();
        for (key, value) in parsed.env.into_iter().flatten() {
            if !paneflow_host::env::is_valid_env_name(&key) {
                return Err(ServeError::invalid_params(
                    "invalid environment variable name",
                ));
            }
            let value = match value {
                Value::String(value) if !value.contains('\0') => value,
                Value::Number(number) => number.to_string(),
                Value::Null | Value::Bool(false) => {
                    unset.push(key);
                    continue;
                }
                _ => {
                    return Err(ServeError::invalid_params(
                        "invalid environment variable value",
                    ));
                }
            };
            env.insert(key, value);
        }
        unset.sort_unstable();
        let extras = Map::from_iter(
            [
                ("argv", argv),
                ("unset_env", (!unset.is_empty()).then(|| json!(unset))),
                ("theme", parsed.theme.map(Value::Object)),
                ("login", parsed.login.map(|value| json!(value))),
                ("interactive", parsed.interactive.map(|value| json!(value))),
                (
                    "path_prepend",
                    parsed.path_prepend.map(|value| json!(value)),
                ),
                (
                    "initial_input",
                    parsed.initial_input.map(|value| json!(value)),
                ),
                ("exit", parsed.exit.map(|value| json!(value))),
            ]
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_owned(), value?))),
        );
        Ok(SurfaceDefinition {
            shell: parsed.shell,
            options: (!extras.is_empty()).then_some(extras),
            ..terminal_definition(
                parsed.cwd.map(PathBuf::from).as_deref(),
                Some(env),
                command,
                parsed.prompt,
                None,
            )
        })
    }

    fn confine(
        &self,
        sandbox: &InheritedSandbox,
        definition: SurfaceDefinition,
    ) -> Option<SurfaceDefinition> {
        Some(SurfaceDefinition {
            env: inherit_sandbox(Some(sandbox), definition.env.clone()),
            cwd: cwd_or_sandbox_folder(Some(sandbox), definition.cwd.clone()),
            ..definition
        })
    }

    fn api_method(&self, method: &str) -> Option<&'static str> {
        ROUTES
            .iter()
            .find(|(name, _)| *name == method)
            .map(|(_, routed)| *routed)
    }

    fn key_action(&self, method: &str) -> Option<&'static str> {
        match method {
            "clear" => Some("clear_scroll_history"),
            "reset" => Some("reset_terminal"),
            _ => None,
        }
    }
}
