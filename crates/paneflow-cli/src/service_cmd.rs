use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::Command;

use paneflow_host::bootstrap::{HostStart, resolve_server_executable, service_arguments};
use paneflow_host::service::{
    self, Activity, Definition, Installed, ServiceError, ServiceState, StartsAt,
};
use serde_json::{Value, json};

use super::remote_install::{self, Asked};
use super::server::{
    announcing_a_wait, ask_first, confirm, home_named, only_the_local_server, stop_idle,
};
use super::{CLIENT_NAME, CliError, EXIT_OK, EXIT_RUNTIME};

#[derive(clap::Args, Debug)]
pub struct InstallArgs {
    #[arg(
        value_name = "ADDRESS",
        help = "Install on this Linux machine instead, such as ssh://user@machine"
    )]
    pub(super) address: Option<String>,
    #[arg(
        long,
        help = "Start the server when you log in instead of with the machine, and stop it when you log out"
    )]
    user: bool,
    #[cfg(windows)]
    #[arg(
        long,
        conflicts_with_all = ["user", "address"],
        help = "Start with Windows as a service of your account. Requires an administrator and permission to log on as a service"
    )]
    boot: bool,
    #[command(flatten)]
    remote: RemoteArgs,
    #[arg(long, help = "Print what the command did as JSON")]
    json: bool,
    #[arg(
        last = true,
        value_name = "SERVE OPTIONS",
        help = "Options for the server, as `paneflow-server serve --help` lists them. Without any, the options of an earlier install are dropped"
    )]
    serve: Vec<String>,
}

#[derive(clap::Args, Debug)]
#[command(next_help_heading = "Options for another machine")]
struct RemoteArgs {
    #[arg(
        long,
        requires = "address",
        help = "Install the deb or rpm package with sudo, for every account there"
    )]
    package: bool,
    #[arg(
        long,
        requires = "address",
        value_name = "NAME",
        help = "Save the machine under this name instead of its host name"
    )]
    label: Option<String>,
    #[arg(
        long,
        requires = "address",
        help = "Take every step without asking. Running programs are never ended"
    )]
    yes: bool,
    #[arg(
        long,
        requires = "address",
        value_name = "X.Y.Z",
        help = "Install this version instead of the latest one"
    )]
    version: Option<String>,
    #[arg(
        long,
        requires = "address",
        value_name = "URL",
        help = "Download from a copy of the releases page"
    )]
    base_url: Option<String>,
    #[arg(
        long = "public-key",
        requires = "address",
        value_name = "KEY",
        help = "Trust this minisign public key instead of Paneflow's (repeatable)"
    )]
    public_keys: Vec<String>,
}

#[derive(clap::Args, Debug)]
pub struct UninstallArgs {
    #[arg(
        long,
        help = "Undo `paneflow server install --user`; without it, the command does the same"
    )]
    user: bool,
    #[arg(long, help = "Print what the command did as JSON")]
    json: bool,
    #[arg(long, help = "End all running programs without prompting")]
    yes: bool,
}

#[derive(clap::Args, Debug)]
pub struct RunArgs {
    #[arg(last = true)]
    serve: Vec<String>,
}

fn failed(error: ServiceError) -> CliError {
    CliError::runtime(error.to_string())
}

#[cfg(windows)]
pub(super) fn start_at_login(home: &Path) -> Result<(), ServiceError> {
    if !home.is_absolute() {
        return Err(ServiceError::Refused(
            "The login profile must be an absolute path".into(),
        ));
    }
    let manager = service::manager()?;
    let Some(state) = manager.state(home)? else {
        return Err(ServiceError::Refused(
            "No server is installed for this profile".into(),
        ));
    };
    if state.starts_at != Some(StartsAt::Login) {
        return Err(ServiceError::Refused(
            "The server is not set to start at login".into(),
        ));
    }
    manager.start(home, true)
}

fn located(error: io::Error) -> CliError {
    CliError::runtime(format!("cannot locate the paneflow executable: {error}"))
}

fn refuse_unusable_options(
    server: &Path,
    home: &Path,
    controller: &Path,
    options: &[String],
) -> Result<(), CliError> {
    let checked = Command::new(server)
        .args(service_arguments(home, controller, options))
        .arg("--check-options")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| CliError::runtime(format!("cannot run {}: {error}", server.display())))?;
    if checked.status.success() {
        return Ok(());
    }
    Err(CliError::runtime(format!(
        "{}\nNothing was changed.",
        String::from_utf8_lossy(&checked.stderr).trim()
    )))
}

enum Outcome {
    Running,
    Started,
    Kept(String),
}

fn hand_over(home: &Path, installed: &Installed) -> Result<Outcome, CliError> {
    if installed.state.activity == Activity::Running {
        return Ok(if installed.changed {
            Outcome::Kept(
                "The service was already running, so its new definition applies from its next start"
                    .into(),
            )
        } else {
            Outcome::Running
        });
    }
    if matches!(
        installed.state.activity,
        Activity::Stopped | Activity::Failed | Activity::Unknown
    ) && !paneflow_host::bootstrap::no_server_runs(home)
        && let Err(error) = stop_idle(home, &paneflow_home::host_endpoint_path(home))
    {
        return Ok(Outcome::Kept(format!(
            "A server started without the service is still running, so the service was not started: {}",
            error.message
        )));
    }
    let controller = std::env::current_exe().map_err(located)?;
    let start = HostStart {
        after_failures: true,
        ..HostStart::default()
    };
    announcing_a_wait(home, || {
        paneflow_bootstrap::host::start(home, &controller, CLIENT_NAME, &start)
    })
    .map_err(|error| {
        CliError::runtime(format!(
            "the service is installed, but the server did not start: {error}"
        ))
    })?;
    Ok(Outcome::Started)
}

pub fn install(asked: InstallArgs) -> Result<i32, CliError> {
    if let Some(address) = asked.address {
        if asked.user || !asked.serve.is_empty() {
            return Err(CliError::runtime(
                "--user and options after -- are for the server of this machine. To use them on another one, run `paneflow server install` there. Nothing was changed.",
            ));
        }
        let remote = asked.remote;
        return remote_install::install(&Asked {
            address,
            package: remote.package,
            label: remote.label,
            yes: remote.yes,
            version: remote.version,
            base_url: remote.base_url,
            public_keys: remote.public_keys,
            json: asked.json,
        });
    }
    let (home, _) = only_the_local_server()?;
    #[cfg(windows)]
    let at_login = !asked.boot;
    #[cfg(not(windows))]
    let at_login = asked.user;
    let manager = service::manager().map_err(failed)?;
    manager.available().map_err(failed)?;
    let controller = std::env::current_exe().map_err(located)?;
    let server = resolve_server_executable(&controller)
        .map_err(|error| CliError::runtime(error.to_string()))?;
    refuse_unusable_options(&server, &home, &controller, &asked.serve)?;
    let mut installed = manager
        .install(&Definition {
            executable: service::executable_to_install().map_err(located)?,
            home: home.clone(),
            options: asked.serve,
            starts_at: if at_login {
                StartsAt::Login
            } else {
                StartsAt::Boot
            },
        })
        .map_err(failed)?;
    #[cfg(windows)]
    crate::launch::prepare_home(&[]).map_err(|error| CliError::runtime(error.to_string()))?;
    let outcome = hand_over(&home, &installed);
    if let Ok(Some(mut state)) = manager.state(&home) {
        if state.boot_refused.is_some() {
            state.boot_refused = installed.state.boot_refused.take();
        }
        installed.state = state;
    }
    if asked.json {
        super::print_json(&install_report(&installed, &outcome))?;
    } else {
        println!("{}", install_text(&installed, &outcome, at_login));
    }
    if let Some(refusal) = &installed.state.boot_refused {
        eprintln!(
            "paneflow: the server will not start with the machine yet. It starts when you log in and stops when you log out, because lingering could not be turned on for your account ({}). An administrator can turn it on with: {}",
            refusal.reason, refusal.command
        );
    }
    outcome.map(|_| EXIT_OK)
}

fn install_report(installed: &Installed, outcome: &Result<Outcome, CliError>) -> Value {
    let (server, reason) = match outcome {
        Ok(Outcome::Running) => ("running", None),
        Ok(Outcome::Started) => ("started", None),
        Ok(Outcome::Kept(reason)) => ("kept", Some(reason.as_str())),
        Err(error) => ("failed", Some(error.message.as_str())),
    };
    json!({
        "changed": installed.changed,
        "service": state_report(&installed.state),
        "server": server,
        "server_reason": reason,
    })
}

fn install_text(
    installed: &Installed,
    outcome: &Result<Outcome, CliError>,
    at_login: bool,
) -> String {
    let state = &installed.state;
    let mut lines = vec![if installed.changed {
        format!(
            "Installed {} in {}.",
            state.name,
            state.definition.display()
        )
    } else {
        format!("{} was already installed. Nothing changed.", state.name)
    }];
    match outcome {
        Ok(Outcome::Running) => lines.push("The server is running.".into()),
        Ok(Outcome::Started) => lines.push(match state.pid {
            Some(pid) => format!("Started the server (pid {pid})."),
            None => "Started the server.".into(),
        }),
        Ok(Outcome::Kept(reason)) => lines.push(format!(
            "{reason}. To switch now, run `paneflow server restart`, which ends the running programs."
        )),
        Err(_) => {}
    }
    match state.starts_at {
        #[cfg(target_os = "linux")]
        Some(StartsAt::Boot) if at_login => lines.push(
            "It still starts with the machine, because lingering is on for your account. Turn it off with: loginctl disable-linger"
                .into(),
        ),
        Some(StartsAt::Boot) => {
            lines.push("It starts with the machine, even when nobody is logged in.".into());
        }
        Some(StartsAt::Login) if at_login => {
            lines.push("It starts when you log in and stops when you log out.".into());
        }
        _ => {}
    }
    lines.join("\n")
}

pub fn uninstall(asked: UninstallArgs) -> Result<i32, CliError> {
    let _ = asked.user;
    let (home, _) = only_the_local_server()?;
    let manager = service::manager().map_err(failed)?;
    let may_end_programs = match manager.state(&home) {
        Ok(state) => state.is_some_and(|state| state.activity.may_have_programs()),
        Err(error @ ServiceError::Foreign(_)) => return Err(failed(error)),
        Err(_) => true,
    };
    if !asked.yes && may_end_programs {
        ask_first(|| confirm("Uninstalling", io::stdin().lock(), io::stderr().lock()))?;
    }
    let removed = announcing_a_wait(&home, || manager.remove(&home)).map_err(failed)?;
    if asked.json {
        super::print_json(&json!({
            "removed": removed.is_some(),
            "name": removed.as_ref().map(|removed| &removed.name),
            "definitions": removed.as_ref().map(|removed| &removed.definitions),
            "kept_setting": removed.as_ref().and_then(|removed| removed.kept_setting.as_ref()),
            "data": home.display().to_string(),
        }))?;
        return Ok(EXIT_OK);
    }
    match removed {
        None => println!("No service was installed for this server. Nothing changed."),
        Some(removed) => {
            println!(
                "Stopped and removed {}. Your workspaces and settings stay in {}.",
                removed.name,
                home.display()
            );
            if let Some(kept) = removed.kept_setting {
                println!("{kept}");
            }
        }
    }
    Ok(EXIT_OK)
}

fn state_report(state: &ServiceState) -> Value {
    let mut report = serde_json::to_value(state).unwrap_or(Value::Null);
    report["summary"] = state.describe().into();
    report
}

pub fn name_another_program(home: &Path) {
    let program = service::state_of(home).and_then(|state| state.program);
    if let (Some(program), Ok(this)) = (program, service::executable_to_install())
        && program != this
    {
        eprintln!(
            "paneflow: the service runs {}, not this Paneflow. To make it run this one, run `paneflow server install` from this one.",
            program.display()
        );
    }
}

pub fn status_of_this_home() -> Option<Value> {
    let home = home_named(None).ok()?;
    service::state_of(&home).as_ref().map(state_report)
}

pub fn status_without_a_server(error: CliError, human: bool) -> Result<i32, CliError> {
    if only_the_local_server().is_err() {
        return Err(error);
    }
    let Some(service) = status_of_this_home() else {
        return Err(error);
    };
    eprintln!("paneflow: {}", error.message);
    if human {
        println!(
            "service: {}",
            service["summary"].as_str().unwrap_or_default()
        );
    } else {
        super::print_json(&json!({ "service": service }))?;
    }
    Ok(EXIT_RUNTIME)
}

pub fn run_server(asked: RunArgs) -> Result<i32, CliError> {
    let home = home_named(None)?;
    if !io::stderr().is_terminal() {
        log_to_the_server_log(&home)
            .map_err(|error| CliError::runtime(format!("cannot open the server log: {error}")))?;
    }
    let controller = std::env::current_exe().map_err(located)?;
    if let Err(error) = service::manager().and_then(|manager| {
        let executable = service::executable_to_install()
            .map_err(|error| ServiceError::Refused(error.to_string()))?;
        manager.refresh(&executable, &home, &asked.serve)
    }) {
        log::warn!("paneflow: the service definition was not updated: {error}");
    }
    let server = paneflow_bootstrap::host::prepare(&controller, &home)
        .map_err(|error| CliError::runtime(error.to_string()))?;
    let mut command = Command::new(&server);
    command.args(service_arguments(&home, &controller, &asked.serve));
    #[cfg(unix)]
    if !io::stdin().is_terminal() {
        match paneflow_process::login_path() {
            Ok(path) => {
                command.env("PATH", path);
            }
            Err(error) => log::warn!("paneflow: {error}; keeping the PATH of the service"),
        }
    }
    replace_with(command)
        .map_err(|error| CliError::runtime(format!("cannot run {}: {error}", server.display())))
}

#[cfg(unix)]
fn replace_with(mut command: Command) -> io::Result<i32> {
    use std::os::unix::process::CommandExt as _;
    Err(command.exec())
}

#[cfg(not(unix))]
fn replace_with(mut command: Command) -> io::Result<i32> {
    Ok(command.status()?.code().unwrap_or(EXIT_RUNTIME))
}

#[cfg(unix)]
fn log_to_the_server_log(home: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;
    let path = paneflow_host::bootstrap::log_path_in(home);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let log = paneflow_host::bootstrap::detached_log_file(&path)?;
    if unsafe { libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
fn log_to_the_server_log(_home: &Path) -> io::Result<()> {
    Ok(())
}
