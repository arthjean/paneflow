use clap::{Args, Subcommand};
use paneflow_api::methods::hosts::{HostInput, PutParams};
use serde_json::json;

use super::{CliError, EXIT_OK, print_json, server};

#[derive(Subcommand, Debug)]
pub(super) enum HostsCommand {
    #[command(about = "List saved servers and their addresses in connection order")]
    Ls,
    #[command(about = "Save a server with one or more addresses in connection order")]
    Add {
        label: String,
        #[arg(required = true, value_name = "ADDRESS")]
        addresses: Vec<String>,
    },
    #[command(about = "Edit a saved server by label")]
    Edit {
        label: String,
        #[command(flatten)]
        changes: EditOptions,
    },
    #[command(visible_alias = "rm", about = "Remove a saved server by label")]
    Remove { label: String },
    #[command(about = "Check each saved server and report connection failures")]
    Check {
        #[arg(value_name = "LABEL")]
        labels: Vec<String>,
        #[arg(long, help = "Print the connection results as JSON")]
        json: bool,
    },
}

#[derive(Args, Debug)]
#[group(required = true, multiple = true)]
pub(super) struct EditOptions {
    #[arg(long = "label", value_name = "NEW", help = "Rename the server")]
    new_label: Option<String>,
    #[arg(
        long = "endpoint",
        value_name = "ADDRESS",
        help = "Replace the saved addresses in this order; repeat for more addresses"
    )]
    addresses: Vec<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Set the icon; an empty name removes it"
    )]
    icon: Option<String>,
}

pub(super) fn run(command: HostsCommand, client: &server::Server) -> Result<i32, CliError> {
    match command {
        HostsCommand::Ls => print_json(&client.call("hosts.list", json!({}))?)?,
        HostsCommand::Add { label, addresses } => print_json(&client.call(
            "hosts.put",
            json!({"host": {"label": label, "endpoints": addresses}}),
        )?)?,
        HostsCommand::Edit { label, changes } => {
            let host = server::find_host(client.hosts()?, &label)?;
            let params = PutParams {
                host: HostInput {
                    id: Some(host.id),
                    label: changes.new_label.unwrap_or(host.label),
                    endpoints: if changes.addresses.is_empty() {
                        host.endpoints
                    } else {
                        changes.addresses
                    },
                    icon: changes.icon,
                    added_from: None,
                },
            };
            print_json(&client.call("hosts.put", json!(params))?)?;
        }
        HostsCommand::Remove { label } => {
            let host = server::find_host(client.hosts()?, &label)?;
            print_json(&client.call("hosts.remove", json!({"id": host.id}))?)?;
        }
        HostsCommand::Check { labels, json } => {
            let list = client.hosts()?;
            let hosts = if labels.is_empty() {
                list.hosts.iter().collect()
            } else {
                labels
                    .iter()
                    .map(|label| server::named_host(&list, label))
                    .collect::<Result<Vec<_>, _>>()?
            };
            if json {
                let checks: Vec<_> = hosts
                    .iter()
                    .map(|host| server::check(client, host))
                    .collect();
                print_json(&json!({"hosts": checks}))?;
            } else {
                for host in hosts {
                    println!("{}", server::check(client, host));
                }
            }
        }
    }
    Ok(EXIT_OK)
}
