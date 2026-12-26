use clap::Subcommand;

use crate::{CliError, EXIT_OK};

#[derive(Debug, Subcommand)]
pub(crate) enum TerminfoCommand {
    #[command(
        visible_alias = "setup",
        about = "Install the local entry or install it over SSH"
    )]
    Install {
        destination: Option<String>,
        #[arg(
            long,
            help = "Install only the local entry, without changing SSH configuration"
        )]
        entry_only: bool,
        #[arg(last = true, requires = "destination")]
        ssh_args: Vec<String>,
    },
    #[command(about = "Show the terminal name chosen for new local sessions")]
    Status {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Print the terminfo source")]
    Show,
    #[command(about = "Remove the local entry and its managed SSH Include")]
    Remove,
    #[command(subcommand, about = "Manage SSH hosts where the entry is installed")]
    Host(HostCommand),
}

#[derive(Debug, Subcommand)]
pub(crate) enum HostCommand {
    #[command(about = "Install the entry on an SSH host")]
    Install {
        destination: String,
        #[arg(last = true)]
        ssh_args: Vec<String>,
    },
    #[command(about = "Use the fallback again for an SSH host")]
    Forget { destination: String },
    #[command(about = "List SSH hosts where the entry is installed")]
    Ls,
}

pub(crate) fn run(command: TerminfoCommand) -> Result<i32, CliError> {
    use paneflow_host::terminfo::{SOURCE, terminal_name};

    match command {
        TerminfoCommand::Show => print!("{SOURCE}"),
        TerminfoCommand::Status { json } => {
            let term = terminal_name();
            if json {
                crate::print_json(&serde_json::json!({"term": term}))?;
            } else {
                println!("{term}");
            }
        }
        change => install_or_manage(change)?,
    }
    Ok(EXIT_OK)
}

#[cfg(unix)]
fn install_or_manage(command: TerminfoCommand) -> Result<(), CliError> {
    let home = paneflow_host::terminfo::TerminfoHome::from_environment()
        .map_err(|error| CliError::runtime(error.to_string()))?;
    let result = match command {
        TerminfoCommand::Install {
            destination: Some(destination),
            entry_only: false,
            ssh_args,
        }
        | TerminfoCommand::Host(HostCommand::Install {
            destination,
            ssh_args,
        }) => home.install_on(&destination, &ssh_args),
        TerminfoCommand::Install {
            destination: None,
            entry_only,
            ..
        } => home.install_local(entry_only),
        TerminfoCommand::Install {
            destination: Some(_),
            entry_only: true,
            ..
        } => {
            return Err(CliError::runtime(
                "--entry-only applies only to local installation",
            ));
        }
        TerminfoCommand::Remove => home.remove(),
        TerminfoCommand::Host(HostCommand::Forget { destination }) => home.forget(&destination),
        TerminfoCommand::Host(HostCommand::Ls) => home.host_labels().map(|hosts| {
            for host in hosts {
                println!("{host}");
            }
        }),
        TerminfoCommand::Show | TerminfoCommand::Status { .. } => Ok(()),
    };
    result.map_err(|error| CliError::runtime(error.to_string()))
}

#[cfg(not(unix))]
fn install_or_manage(_: TerminfoCommand) -> Result<(), CliError> {
    Err(CliError::runtime(
        "terminfo installation is available on Linux and macOS",
    ))
}
