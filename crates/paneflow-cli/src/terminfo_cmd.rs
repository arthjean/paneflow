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
        #[arg(long, conflicts_with = "destination")]
        dry_run: bool,
        #[arg(long, conflicts_with_all = ["destination", "entry_only"])]
        system: bool,
        #[arg(long, conflicts_with = "destination")]
        json: bool,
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
    Remove {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        system: bool,
        #[arg(long)]
        json: bool,
    },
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
    Ls {
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn run(command: TerminfoCommand) -> Result<i32, CliError> {
    use paneflow_host::terminfo::{SOURCE, terminal_name};

    match command {
        TerminfoCommand::Show => print!("{SOURCE}"),
        TerminfoCommand::Status { json } => {
            let term = terminal_name();
            if json {
                crate::print_json(&status(term))?;
            } else {
                println!("{term}");
            }
        }
        change => install_or_manage(change)?,
    }
    Ok(EXIT_OK)
}

#[cfg(unix)]
fn status(term: String) -> serde_json::Value {
    use paneflow_host::terminfo::{NAME, TerminfoHome, requested_term};
    use serde_json::json;

    let overridden = requested_term().is_some();
    #[cfg(target_os = "linux")]
    if !overridden && term == NAME {
        let system = paneflow_host::terminfo::TerminfoSystem::default();
        let account_ready = TerminfoHome::from_environment()
            .is_ok_and(|home| home.entry_present() && home.guard_present());
        if !account_ready {
            return json!({
                "term": term, "reason": "system_ready", "entry": "present", "guard": "active",
                "searched": [system.entry_dir()], "guard_file": system.guard_file()
            });
        }
    }
    let Ok(home) = TerminfoHome::from_environment() else {
        return json!({"term": term, "reason": if overridden { "override" } else { "account_unavailable" }});
    };
    let entry = home.entry_present();
    let guard = home.guard_present();
    let reason = if overridden {
        "override"
    } else if term == NAME {
        "account_ready"
    } else if !entry {
        "entry_missing"
    } else {
        "guard_missing"
    };
    json!({
        "term": term, "reason": reason, "entry": if entry { "present" } else { "missing" },
        "searched": [home.entry_dir()], "guard": if guard { "active" } else { "inactive" },
        "guard_file": home.guard_file(), "hosts_file": home.hosts_file(), "hosts": home.host_labels().ok()
    })
}

#[cfg(not(unix))]
fn status(term: String) -> serde_json::Value {
    let reason = if paneflow_host::terminfo::requested_term().is_some() {
        "override"
    } else {
        "platform"
    };
    serde_json::json!({"term": term, "reason": reason, "entry": "unsupported"})
}

#[cfg(unix)]
fn install_or_manage(command: TerminfoCommand) -> Result<(), CliError> {
    match &command {
        TerminfoCommand::Install {
            system: true,
            dry_run,
            json,
            ..
        } => {
            return change_system(true, *dry_run, *json);
        }
        TerminfoCommand::Remove {
            system: true,
            dry_run,
            json,
        } => {
            return change_system(false, *dry_run, *json);
        }
        _ => {}
    }
    let home = paneflow_host::terminfo::TerminfoHome::from_environment()
        .map_err(|error| CliError::runtime(error.to_string()))?;
    let result = match command {
        TerminfoCommand::Install {
            destination: Some(destination),
            entry_only: false,
            ssh_args,
            ..
        }
        | TerminfoCommand::Host(HostCommand::Install {
            destination,
            ssh_args,
        }) => home.install_on(&destination, &ssh_args),
        TerminfoCommand::Install {
            destination: None,
            entry_only,
            dry_run,
            json,
            ..
        } => return change_local(&home, true, dry_run, json, entry_only),
        TerminfoCommand::Install {
            destination: Some(_),
            entry_only: true,
            ..
        } => {
            return Err(CliError::runtime(
                "--entry-only applies only to local installation",
            ));
        }
        TerminfoCommand::Remove { dry_run, json, .. } => {
            return change_local(&home, false, dry_run, json, false);
        }
        TerminfoCommand::Host(HostCommand::Forget { destination }) => home.forget(&destination),
        TerminfoCommand::Host(HostCommand::Ls { json }) => {
            let hosts = home
                .host_labels()
                .map_err(|error| CliError::runtime(error.to_string()))?;
            if json {
                crate::print_json(&serde_json::json!({"file": home.hosts_file(), "hosts": hosts}))?;
            } else {
                for host in hosts {
                    println!("{host}");
                }
            }
            Ok(())
        }
        TerminfoCommand::Show | TerminfoCommand::Status { .. } => Ok(()),
    };
    result.map_err(|error| CliError::runtime(error.to_string()))
}

#[cfg(target_os = "linux")]
fn change_system(install: bool, dry_run: bool, json: bool) -> Result<(), CliError> {
    let system = paneflow_host::terminfo::TerminfoSystem::default();
    if !dry_run {
        let result = if install {
            system.install()
        } else {
            system.remove()
        };
        result.map_err(|error| CliError::runtime(error.to_string()))?;
    }
    let verb = if install { "install" } else { "remove" };
    if json {
        let state = change_state(install, dry_run);
        let entry_status = if !install && !dry_run && system.entry_present() {
            "preserved"
        } else {
            state
        };
        let guard_path = system.guard_file();
        let guard_status = if !install && !dry_run && guard_path.exists() {
            "preserved"
        } else {
            state
        };
        crate::print_json(&serde_json::json!({
            "dry_run": dry_run, "scope": "system",
            "entry": {"directory": system.entry_dir(), "status": entry_status},
            "system_guard": {"directory": guard_path.parent(), "status": guard_status},
        }))?;
    } else if dry_run {
        println!("Would {verb} the system terminfo entry and SSH guard.");
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn change_system(_: bool, _: bool, _: bool) -> Result<(), CliError> {
    Err(CliError::runtime(
        "system terminfo changes are available on Linux",
    ))
}

#[cfg(unix)]
fn change_state(install: bool, dry_run: bool) -> &'static str {
    match (dry_run, install) {
        (true, true) => "would_install",
        (true, false) => "would_remove",
        (false, true) => "installed",
        (false, false) => "removed",
    }
}

#[cfg(unix)]
fn change_local(
    home: &paneflow_host::terminfo::TerminfoHome,
    install: bool,
    dry_run: bool,
    json: bool,
    entry_only: bool,
) -> Result<(), CliError> {
    if !dry_run {
        let result = if install {
            home.install_local(entry_only)
        } else {
            home.remove()
        };
        result.map_err(|error| CliError::runtime(error.to_string()))?;
    }
    if json {
        let state = change_state(install, dry_run);
        let mut report = serde_json::json!({
            "dry_run": dry_run,
            "scope": "account",
            "entry": {"directory": home.entry_dir(), "status": state},
        });
        if !entry_only {
            report["guard"] = serde_json::json!({"file": home.guard_file(), "status": if !install && !dry_run { "disabled" } else { state }});
        }
        crate::print_json(&report)?;
    } else if dry_run {
        let verb = if install { "install" } else { "remove" };
        if entry_only {
            println!(
                "Would {verb} the entry under {}.",
                home.entry_dir().display()
            );
        } else {
            println!(
                "Would {verb} the entry under {} and update the account SSH configuration.",
                home.entry_dir().display()
            );
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn install_or_manage(_: TerminfoCommand) -> Result<(), CliError> {
    Err(CliError::runtime(
        "terminfo installation is available on Linux and macOS",
    ))
}
