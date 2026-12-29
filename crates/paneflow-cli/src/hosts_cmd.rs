use clap::{Args, Subcommand};
use paneflow_api::methods::hosts::{HostInput, PatchParams, PutParams};
use serde_json::json;

use super::{CliError, EXIT_OK, print_json, server};

#[derive(Args, Debug)]
pub(super) struct HostsArgs {
    #[arg(long, help = "Print saved servers as JSON")]
    json: bool,
    #[command(subcommand)]
    command: Option<HostsCommand>,
}

#[derive(Subcommand, Debug)]
enum HostsCommand {
    #[command(about = "List saved servers and their addresses in connection order")]
    List {
        #[arg(long, help = "Print saved servers as JSON")]
        json: bool,
    },
    #[command(about = "List saved servers as JSON")]
    Ls,
    #[command(about = "Save a server with one or more addresses in connection order")]
    Add {
        #[arg(help = "Name to give the server; no other saved server may have it")]
        label: String,
        #[arg(
            required = true,
            value_name = "ADDRESS",
            help = "Addresses to try in turn, in the forms --server takes, such as ssh://dev@studio"
        )]
        addresses: Vec<String>,
        #[arg(long, value_name = "NAME", help = "Set the saved server's icon")]
        icon: Option<String>,
    },
    #[command(about = "Edit a saved server by label")]
    Edit {
        #[arg(help = "Label of the saved server to edit")]
        label: String,
        #[command(flatten)]
        changes: EditOptions,
    },
    #[command(visible_alias = "rm", about = "Remove a saved server by label")]
    Remove {
        #[arg(help = "Label of the saved server to remove")]
        label: String,
    },
    #[command(about = "Check each saved server and report connection failures")]
    Check {
        #[arg(
            value_name = "LABEL",
            help = "Labels of the saved servers to check, every one by default"
        )]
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

pub(super) fn run(args: HostsArgs, client: &server::Server) -> Result<i32, CliError> {
    match args.command.unwrap_or(HostsCommand::List { json: false }) {
        HostsCommand::Ls => list(client, true)?,
        HostsCommand::List { json } => list(client, args.json || json)?,
        HostsCommand::Add {
            label,
            addresses,
            icon,
        } => {
            let params = PutParams {
                host: HostInput {
                    id: None,
                    label,
                    endpoints: addresses,
                    icon,
                    added_from: None,
                },
            };
            print_json(&client.call("hosts.put", json!(params))?)?;
        }
        HostsCommand::Edit { label, changes } => {
            let host = server::find_host(client.hosts()?, &label)?;
            let params = PatchParams {
                id: host.id,
                label: changes.new_label,
                endpoints: (!changes.addresses.is_empty()).then_some(changes.addresses),
                icon: changes.icon,
            };
            print_json(&client.call("hosts.patch", json!(params))?)?;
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

fn list(client: &server::Server, json_output: bool) -> Result<(), CliError> {
    if json_output {
        return print_json(&client.call("hosts.list", json!({}))?);
    }
    let list = client.hosts()?;
    for host in list.hosts {
        println!("{}  {}", host.label, host.endpoints.join(", "));
    }
    Ok(())
}
