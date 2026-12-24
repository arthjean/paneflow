use clap::Subcommand;
use serde_json::{Value, json};

use super::{CliError, EXIT_OK};

pub(crate) const CLIENT_ENV: &str = "PANEFLOW_CLIENT";
const APP_KIND: &str = "app";

#[derive(Subcommand, Debug)]
pub enum ClientCommand {
    #[command(about = "List the clients of the server, oldest first, lost ones included")]
    List {
        #[arg(
            long,
            value_name = "ID",
            help = "List only the clients attached to this workspace"
        )]
        workspace: Option<u64>,
        #[arg(long, help = "Print the clients as JSON")]
        json: bool,
    },
    #[command(
        about = "Show one client and the actions it declared, as JSON",
        long_about = "Show one client and the actions it declared, as JSON.\n\nName the client with --client or PANEFLOW_CLIENT: its id, the end of its id, or its label. Without a name the only connected app is shown.\n\nExamples:\n  paneflow client inspect\n  paneflow client inspect --client laptop"
    )]
    Inspect {
        #[arg(
            long,
            value_name = "CLIENT",
            help = "The id of a client, the end of its id, or its label; PANEFLOW_CLIENT by default"
        )]
        client: Option<String>,
    },
    #[command(
        about = "Ask one client to run an action and print what it answers, as JSON",
        long_about = "Ask one client to run an action and print what it answers, as JSON.\n\nName the client with --client or PANEFLOW_CLIENT: its id, the end of its id, or its label. Without a name the only connected app runs the action.\n\nExamples:\n  paneflow client perform list_actions\n  paneflow client perform dispatch_action --args '{\"name\": \"toggle_zoom\"}' --client laptop"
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
            help = "The id of a client, the end of its id, or its label; PANEFLOW_CLIENT by default"
        )]
        client: Option<String>,
    },
}

pub fn run(command: ClientCommand) -> Result<i32, CliError> {
    match command {
        ClientCommand::List { workspace, json } => list(workspace, json)?,
        ClientCommand::Inspect { client } => {
            let client_id = chosen(client)?;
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
            let client_id = chosen(client)?;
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

fn list(workspace: Option<u64>, as_json: bool) -> Result<(), CliError> {
    let clients = clients(json!({"workspace_id": workspace}))?;
    if as_json {
        return super::print_json(&json!({"clients": clients}));
    }
    if clients.is_empty() {
        println!("No client.");
    }
    for client in &clients {
        println!("{}", line(client));
    }
    Ok(())
}

fn line(client: &Value) -> String {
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
        .filter(|named| !named.is_empty());
    select(&clients(json!({}))?, named.as_deref()).map_err(CliError::runtime)
}

fn select(clients: &[Value], named: Option<&str>) -> Result<String, String> {
    let connected: Vec<&Value> = clients
        .iter()
        .filter(|client| client["connection_state"] == "connected")
        .collect();
    let id = |client: &Value| client["client_id"].as_str().unwrap_or_default().to_owned();
    let found: Vec<String> = match named {
        None => connected
            .iter()
            .filter(|client| client["info"]["kind"] == APP_KIND)
            .map(|client| id(client))
            .collect(),
        Some(named) => {
            let tests: [&dyn Fn(&Value) -> bool; 3] = [
                &|client| id(client) == named,
                &|client| client["info"]["label"] == named,
                &|client| id(client).ends_with(named),
            ];
            tests
                .iter()
                .map(|test| {
                    connected
                        .iter()
                        .filter(|client| test(client))
                        .map(|client| id(client))
                        .collect::<Vec<_>>()
                })
                .find(|found| !found.is_empty())
                .unwrap_or_default()
        }
    };
    match (found.as_slice(), named) {
        ([client], _) => Ok(client.clone()),
        ([], Some(named)) => Err(format!(
            "no connected client is '{named}'; see `paneflow client list`"
        )),
        ([], None) => Err("no app is connected to the server".to_owned()),
        (several, _) => Err(format!(
            "{} clients match; name one with --client: {}",
            several.len(),
            several.join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(id: &str, kind: &str, label: Option<&str>, state: &str) -> Value {
        json!({"client_id": id, "connection_state": state, "info": {"kind": kind, "label": label}})
    }

    #[test]
    fn a_client_is_named_by_its_id_its_label_or_the_end_of_its_id() {
        let clients = [
            client("client:aa11", "app", Some("desk"), "connected"),
            client("client:bb11", "cli", Some("aa11"), "connected"),
            client("client:cc22", "app", Some("old"), "lost"),
        ];
        let select = |named| select(&clients, named);
        assert_eq!(select(None).as_deref(), Ok("client:aa11"));
        assert_eq!(select(Some("client:bb11")).as_deref(), Ok("client:bb11"));
        assert_eq!(select(Some("desk")).as_deref(), Ok("client:aa11"));
        assert_eq!(select(Some("aa11")).as_deref(), Ok("client:bb11"));
        assert_eq!(select(Some("b11")).as_deref(), Ok("client:bb11"));
        assert!(select(Some("11")).unwrap_err().contains("2 clients match"));
        assert!(select(Some("old")).unwrap_err().contains("no connected"));
    }

    #[test]
    fn without_a_name_exactly_one_connected_app_is_needed() {
        assert!(select(&[], None).is_err());
        let two = [
            client("a", "app", None, "connected"),
            client("b", "app", None, "connected"),
        ];
        assert!(select(&two, None).unwrap_err().contains("a, b"));
    }
}
