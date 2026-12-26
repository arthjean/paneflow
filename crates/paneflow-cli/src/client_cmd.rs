use clap::Subcommand;
use paneflow_api::methods::target::TargetKind;
use paneflow_ipc_client::IpcTransport;
use serde_json::{Value, json};

use super::{CliError, EXIT_OK};

pub(crate) const CLIENT_ENV: &str = "PANEFLOW_CLIENT";

#[derive(Subcommand, Debug)]
pub enum ClientCommand {
    #[command(about = "List the clients of the server, oldest first, lost ones included")]
    List {
        #[arg(
            long,
            value_name = "WORKSPACE",
            help = "List only the clients attached to this workspace, given by its id, its name or `position:<n>`"
        )]
        workspace: Option<String>,
        #[arg(long, help = "Print the clients as JSON")]
        json: bool,
    },
    #[command(name = "ls", about = "List connected app clients")]
    Ls {
        #[command(flatten)]
        scope: super::session_cmd::WindowScope,
        #[arg(long, help = "Include command-line and other clients")]
        all: bool,
        #[command(flatten)]
        output: super::session_cmd::ListOutput,
    },
    #[command(
        about = "Show one client and the actions it declared, as JSON",
        long_about = "Show one client and the actions it declared, as JSON.\n\nName the client with --client or PANEFLOW_CLIENT: its id, its label, or the last 4 to 32 hexadecimal digits of its id. Without a name the only connected app is shown.\n\nExamples:\n  paneflow client inspect\n  paneflow client inspect --client laptop"
    )]
    Inspect {
        #[arg(value_name = "CLIENT", conflicts_with = "client")]
        target: Option<String>,
        #[arg(
            long,
            value_name = "CLIENT",
            help = "The id of a client, its label, or the last 4 to 32 hexadecimal digits of its id; PANEFLOW_CLIENT by default"
        )]
        client: Option<String>,
        #[arg(long, help = "Print JSON, the default")]
        json: bool,
    },
    #[command(
        about = "Ask one client to run an action and print what it answers, as JSON",
        long_about = "Ask one client to run an action and print what it answers, as JSON.\n\nName the client with --client or PANEFLOW_CLIENT: its id, its label, or the last 4 to 32 hexadecimal digits of its id. Without a name the only connected app runs the action.\n\nExamples:\n  paneflow client perform list_actions\n  paneflow client perform dispatch_action --args '{\"name\": \"toggle_zoom\"}' --client laptop"
    )]
    Perform {
        #[arg(help = "An action the client performs, such as list_actions")]
        action: String,
        #[arg(
            long,
            value_name = "JSON",
            help = "The arguments, as a JSON object or @file.json"
        )]
        args: Option<String>,
        #[arg(
            long,
            value_name = "CLIENT",
            help = "The id of a client, its label, or the last 4 to 32 hexadecimal digits of its id; PANEFLOW_CLIENT by default"
        )]
        client: Option<String>,
    },
}

pub fn run(command: ClientCommand, default_client: Option<String>) -> Result<i32, CliError> {
    match command {
        ClientCommand::List { workspace, json } => list(
            workspace.as_deref(),
            true,
            super::session_cmd::ListOutput {
                json,
                quiet: false,
                short: None,
            },
        )?,
        ClientCommand::Ls { scope, all, output } => list(scope.session.as_deref(), all, output)?,
        ClientCommand::Inspect {
            target,
            client,
            json: _,
        } => {
            let client_id = chosen(target.or(client).or(default_client))?;
            let inspected = super::server::call("client.inspect", json!({"client_id": client_id}))?;
            super::print_json(&inspected)?;
        }
        ClientCommand::Perform {
            action,
            args,
            client,
        } => {
            let args = args
                .map(|args| super::api_cmd::read_object(&args, "--args"))
                .transpose()?;
            let client_id = chosen(client.or(default_client))?;
            let performed = super::server::call(
                "client.perform",
                json!({
                    "client_id": client_id,
                    "action": action,
                    "args": args.unwrap_or_default(),
                    "origin": "cli",
                }),
            )?;
            super::print_json(&performed)?;
        }
    }
    Ok(EXIT_OK)
}

fn clients(params: Value) -> Result<Vec<Value>, CliError> {
    let mut listed = super::server::call("client.list", params)?;
    match listed["clients"].take() {
        Value::Array(clients) => Ok(clients),
        _ => Ok(Vec::new()),
    }
}

fn list(
    workspace: Option<&str>,
    all: bool,
    output: super::session_cmd::ListOutput,
) -> Result<(), CliError> {
    let workspace = workspace
        .map(|named| {
            super::selector::check(named)?;
            super::resolve_cmd::one(super::server::server()?, TargetKind::Workspace, named)
        })
        .transpose()?
        .and_then(|found| found.workspace_id);
    let catalog = clients(json!({"workspace_id": workspace}))?;
    let listed: Vec<_> = catalog
        .iter()
        .filter(|client| {
            all || (client["info"]["kind"] == "app" && client["connection_state"] == "connected")
        })
        .collect();
    if output.json {
        return super::print_json(&json!({"clients": listed}));
    }
    if listed.is_empty() && !output.quiet {
        println!("No client.");
    }
    let entire_catalog = if output.short() && workspace.is_some() && !listed.is_empty() {
        Some(clients(json!({}))?)
    } else {
        None
    };
    let known = entire_catalog.as_deref().unwrap_or(&catalog);
    for client in listed {
        if output.quiet {
            println!("{}", client_id(client, known, output.short()));
        } else if output.short() {
            let mut display = client.clone();
            display["client_id"] = json!(client_id(client, known, true));
            println!("{}", line(&display));
        } else {
            println!("{}", line(client));
        }
    }
    Ok(())
}

fn client_id<'a>(client: &'a Value, clients: &[Value], short: bool) -> &'a str {
    let id = client["client_id"].as_str().unwrap_or_default();
    let Some(suffix) = short
        .then(|| id.get(id.len().saturating_sub(8)..))
        .flatten()
    else {
        return id;
    };
    if suffix.len() >= 4
        && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        && clients
            .iter()
            .filter(|client| {
                client["client_id"]
                    .as_str()
                    .is_some_and(|id| id.ends_with(suffix))
                    || client["info"]["label"]
                        .as_str()
                        .is_some_and(|label| label.eq_ignore_ascii_case(suffix))
            })
            .count()
            == 1
    {
        suffix
    } else {
        id
    }
}

pub(super) fn line(client: &Value) -> String {
    let text = |value: &Value| {
        paneflow_program_resume::escape_for_display(value.as_str().unwrap_or_default())
    };
    let info = &client["info"];
    let name = [&info["label"], &info["name"]]
        .into_iter()
        .find(|name| name.is_string())
        .map(text)
        .unwrap_or_default();
    [
        text(&client["client_id"]),
        text(&info["kind"]),
        text(&client["connection_state"]),
        name,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("  ")
}

fn chosen(named: Option<String>) -> Result<String, CliError> {
    let named = named
        .or_else(|| std::env::var(CLIENT_ENV).ok())
        .unwrap_or_default();
    find(super::server::server()?, &named)
}

pub(super) fn find(server: &impl IpcTransport, named: &str) -> Result<String, CliError> {
    super::resolve_cmd::one(server, TargetKind::Client, named)
        .map_err(|error| {
            if named.trim().is_empty() {
                CliError::target(format!("{}; name one with --client", error.message))
            } else {
                error
            }
        })?
        .client_id
        .ok_or_else(|| CliError::runtime("the server gave a client without an id"))
}

#[cfg(test)]
mod tests {
    use paneflow_api::targets::{ClientFacts, Directory, LayoutPlaces};

    use super::*;

    struct Clients(Vec<ClientFacts>);

    impl IpcTransport for Clients {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            assert_eq!(method, "target.resolve");
            let asked = serde_json::from_value(params).map_err(|error| error.to_string())?;
            let directory = Directory::new(LayoutPlaces::default(), Vec::new(), self.0.clone());
            directory
                .resolve(&asked, &directory.caller_at(&Default::default()))
                .map(|result| json!(result))
        }
    }

    fn client(id: &str, is_app: bool, label: &str) -> ClientFacts {
        ClientFacts {
            id: id.to_owned(),
            label: label.to_owned(),
            is_app,
            ..ClientFacts::default()
        }
    }

    #[test]
    fn a_client_is_named_by_its_id_its_label_or_the_end_of_its_id() {
        let clients = Clients(vec![
            client("client:aa11", true, "desk"),
            client("client:bb11", false, "aa11"),
        ]);
        let select = |named| find(&clients, named).map_err(|error| error.message);
        assert_eq!(select("").as_deref(), Ok("client:aa11"));
        assert_eq!(select("client:bb11").as_deref(), Ok("client:bb11"));
        assert_eq!(select("desk").as_deref(), Ok("client:aa11"));
        assert_eq!(select("aa11").as_deref(), Ok("client:bb11"));
        assert_eq!(select("bb11").as_deref(), Ok("client:bb11"));
        let missed = find(&clients, "old").unwrap_err();
        assert_eq!(missed.code, super::super::EXIT_TARGET);
        assert!(missed.message.contains("no client"), "{}", missed.message);
    }

    #[test]
    fn a_client_id_suffix_can_consist_entirely_of_digits() {
        let id = "client:7d1f1f3e-5b1c-4a53-9a55-09ab81801267";
        let clients = Clients(vec![client(id, true, "desk")]);
        assert_eq!(find(&clients, "81801267").unwrap(), id);

        let other = "client:7d1f1f3e-5b1c-4a53-9a55-00000000aa11";
        let clients = Clients(vec![
            client(id, true, "desk"),
            client(other, true, "81801267"),
        ]);
        assert_eq!(find(&clients, "81801267").unwrap(), other);
    }

    #[test]
    fn without_a_name_exactly_one_connected_app_is_needed() {
        assert!(find(&Clients(Vec::new()), "").is_err());
        let two = Clients(vec![
            client("client:a", true, ""),
            client("client:b", true, ""),
        ]);
        let several = find(&two, "").unwrap_err().message;
        assert!(several.contains("client:a(?), client:b(?)"), "{several}");
        assert!(several.contains("2 clients match"), "{several}");
    }
}
