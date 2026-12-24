use clap::Subcommand;
use paneflow_ipc_client::IpcTransport;
use serde_json::{Value, json};

use super::selector::resolve_target;
use super::{CliError, EXIT_OK, SplitDir};

#[derive(Subcommand, Debug)]
pub(super) enum SurfaceCommand {
    #[command(about = "List the types of surface the server can create")]
    Types {
        #[arg(
            long,
            help = "Print every schema as JSON instead of one line per variant"
        )]
        json: bool,
    },
    #[command(
        about = "Create a surface of any type in a new pane and print its ids as JSON",
        long_about = "Create a surface of any type in a new pane and print its ids as JSON.\n\nExample:\n  paneflow surface create document.markdown --options '{\"path\":\"/home/me/notes.md\"}' --split v"
    )]
    Create {
        #[arg(help = "Full name of the variant, such as terminal.shell")]
        variant: String,
        #[arg(
            long,
            value_name = "JSON",
            help = "The options of the variant as a JSON object, or @path to read them from a file"
        )]
        options: Option<String>,
        #[arg(long, help = "Name of the surface")]
        label: Option<String>,
        #[arg(
            long,
            help = "Create it beside this surface. Target: surface id, name, `cmdline:<substr>`, or `cwd:<path>`"
        )]
        target: Option<String>,
        #[arg(
            long,
            value_name = "DIRECTION",
            help = "Split the pane instead of adding a pane to its group"
        )]
        split: Option<SplitDir>,
    },
    #[command(about = "Print where a surface is, its type, and its methods and events as JSON")]
    Describe {
        #[arg(help = "Surface id, or the name of a terminal")]
        target: String,
    },
    #[command(about = "Print what can be done in a surface now, and the keys that do it, as JSON")]
    Actions {
        #[arg(help = "Surface id, or the name of a terminal")]
        target: String,
    },
    #[command(about = "Call a method of a surface and print its answer as JSON")]
    Call {
        #[arg(help = "Surface id, or the name of a terminal")]
        target: String,
        #[arg(help = "Name of the method, such as send_keystroke")]
        method: String,
        #[arg(
            long,
            value_name = "JSON",
            help = "The arguments as a JSON object, or @path to read them from a file"
        )]
        args: Option<String>,
    },
}

fn surface_id(client: &impl IpcTransport, target: &str) -> Result<u64, CliError> {
    match target.parse() {
        Ok(id) => Ok(id),
        Err(_) => resolve_target(client, target),
    }
}

fn variant_lines(listed: &Value) -> String {
    listed["types"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|known| known["variants"].as_array().into_iter().flatten())
        .map(|variant| {
            format!(
                "{:<24}  {}\n",
                variant["variant"].as_str().unwrap_or_default(),
                variant["description"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

pub(super) fn run(client: &impl IpcTransport, command: SurfaceCommand) -> Result<i32, CliError> {
    let object = |given: Option<String>, flag: &str| {
        given
            .map(|raw| super::api_cmd::read_object(&raw, flag))
            .transpose()
    };
    let (method, params) = match command {
        SurfaceCommand::Types { json } => {
            let listed = client
                .call("surface_type.list", json!({}))
                .map_err(CliError::runtime)?;
            if !json {
                print!("{}", variant_lines(&listed));
                return Ok(EXIT_OK);
            }
            super::print_json(&listed)?;
            return Ok(EXIT_OK);
        }
        SurfaceCommand::Create {
            variant,
            options,
            label,
            target,
            split,
        } => {
            let mut params = json!({"variant": variant});
            if let Some(options) = object(options, "--options")? {
                params["options"] = options.into();
            }
            if let Some(label) = label {
                params["label"] = label.into();
            }
            if let Some(target) = target {
                params["surface_id"] = surface_id(client, &target)?.into();
            }
            if let Some(split) = split {
                params["direction"] = split.as_ipc().into();
            }
            ("surface.create", params)
        }
        SurfaceCommand::Describe { target } => (
            "surface.describe",
            json!({"surface_id": surface_id(client, &target)?}),
        ),
        SurfaceCommand::Actions { target } => (
            "surface.actions",
            json!({"surface_id": surface_id(client, &target)?}),
        ),
        SurfaceCommand::Call {
            target,
            method,
            args,
        } => {
            let mut params = json!({"surface_id": surface_id(client, &target)?, "method": method});
            if let Some(args) = object(args, "--args")? {
                params["args"] = args.into();
            }
            ("surface.call", params)
        }
    };
    let answer = client.call(method, params).map_err(CliError::runtime)?;
    super::print_json(&answer)?;
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Recorded(RefCell<Vec<(String, Value)>>);

    impl IpcTransport for Recorded {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.0.borrow_mut().push((method.to_string(), params));
            Ok(json!({}))
        }
    }

    #[test]
    fn a_surface_command_sends_what_was_asked_and_no_more() {
        let client = Recorded::default();
        for command in [
            SurfaceCommand::Create {
                variant: "document.markdown".into(),
                options: Some(r#"{"path":"/a.md"}"#.into()),
                label: Some("notes".into()),
                target: Some("7".into()),
                split: Some(SplitDir::Vertical),
            },
            SurfaceCommand::Create {
                variant: "terminal".into(),
                options: None,
                label: None,
                target: None,
                split: None,
            },
            SurfaceCommand::Call {
                target: "7".into(),
                method: "clear".into(),
                args: None,
            },
        ] {
            assert_eq!(run(&client, command).unwrap(), EXIT_OK);
        }
        assert_eq!(
            *client.0.borrow(),
            [
                (
                    "surface.create".to_string(),
                    json!({"variant": "document.markdown", "options": {"path": "/a.md"},
                        "label": "notes", "surface_id": 7, "direction": "vertical"})
                ),
                ("surface.create".to_string(), json!({"variant": "terminal"})),
                (
                    "surface.call".to_string(),
                    json!({"surface_id": 7, "method": "clear"})
                ),
            ]
        );
        let refused = SurfaceCommand::Call {
            target: "7".into(),
            method: "clear".into(),
            args: Some("[1]".into()),
        };
        assert!(run(&client, refused).is_err());
        assert_eq!(client.0.borrow().len(), 3);
    }

    #[test]
    fn the_types_are_listed_one_variant_per_line() {
        let listed = json!({"types": [{"variants": [
            {"variant": "terminal.shell", "description": "A shell."},
            {"variant": "terminal.log", "description": "A log."}
        ]}]});
        assert_eq!(
            variant_lines(&listed),
            "terminal.shell            A shell.\nterminal.log              A log.\n"
        );
    }
}
