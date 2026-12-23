use clap::Subcommand;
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
    #[command(about = "Remove a saved server by label")]
    Rm { label: String },
    #[command(about = "Check each saved server and report connection failures")]
    Check,
}

pub(super) fn run(command: HostsCommand, client: &server::Server) -> Result<i32, CliError> {
    match command {
        HostsCommand::Ls => print_json(&client.call("hosts.list", json!({}))?)?,
        HostsCommand::Add { label, addresses } => print_json(&client.call(
            "hosts.put",
            json!({"host": {"label": label, "endpoints": addresses}}),
        )?)?,
        HostsCommand::Rm { label } => {
            let host = server::find_host(client.hosts()?, &label)?;
            print_json(&client.call("hosts.remove", json!({"id": host.id}))?)?;
        }
        HostsCommand::Check => {
            for host in client.hosts()?.hosts {
                println!("{}", server::check(client, &host));
            }
        }
    }
    Ok(EXIT_OK)
}
