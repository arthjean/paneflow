use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{
    Activity, Definition, Installed, Removed, ServiceError, ServiceManager, ServiceState, StartsAt,
};
use crate::bootstrap::{self, AS_SERVICE_FLAG, REDUCED_RIGHTS_FLAG, SERVER_EXECUTABLE_FILE_NAME};

mod account;
mod login;
mod protected;
mod scm;

pub use login::login_arguments;

type Result<T> = std::result::Result<T, ServiceError>;
const DISPATCHER: &str = "--windows-service";
const LOGIN: &str = "--windows-login";
pub(super) struct Windows;

fn name(home: &Path) -> String {
    format!("PaneflowServer-{}", paneflow_home::home_fingerprint(home))
}

fn normalized(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

fn location(home: &Path, mode: StartsAt) -> PathBuf {
    let name = name(home);
    match mode {
        StartsAt::Boot => format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}").into(),
        StartsAt::Login => format!(r"HKCU\{}\{name}", login::RUN).into(),
    }
}

fn server(controller: &Path) -> PathBuf {
    controller.with_file_name(SERVER_EXECUTABLE_FILE_NAME)
}

struct Command {
    program: String,
    arguments: String,
}

impl Command {
    fn new(definition: &Definition) -> Result<Self> {
        let Definition {
            home,
            executable,
            starts_at,
            options,
        } = definition;
        let invalid = || {
            ServiceError::Refused(
                "Use absolute paths and avoid control characters and % in Windows service arguments. Nothing was changed".into(),
            )
        };
        if !home.is_absolute() || !executable.is_absolute() {
            return Err(invalid());
        }
        if executable.file_name() != Some(crate::genuine::WINDOW_EXECUTABLE_FILE_NAME.as_ref()) {
            return Err(ServiceError::Refused(
                "Install the server from paneflow.exe beside paneflow-server.exe. Nothing was changed".into(),
            ));
        }
        let (program, mut args): (PathBuf, Vec<OsString>) = match starts_at {
            StartsAt::Login => {
                let mut args = vec![
                    "server".into(),
                    "start".into(),
                    "--login-home".into(),
                    home.into(),
                ];
                if !options.is_empty() {
                    args.push("--".into());
                }
                (executable.clone(), args)
            }
            StartsAt::Boot => {
                let mut args = bootstrap::service_arguments(home, executable, &[]);
                args.push(DISPATCHER.into());
                args.push(name(home).into());
                (server(executable), args)
            }
        };
        for option in options {
            let flag = option.split('=').next().unwrap_or_default();
            if matches!(
                flag,
                DISPATCHER
                    | LOGIN
                    | AS_SERVICE_FLAG
                    | REDUCED_RIGHTS_FLAG
                    | "--home"
                    | "--elevated"
                    | "--ready-stdout"
                    | "--check-options"
            ) {
                return Err(ServiceError::Refused(format!(
                    "{flag} cannot be set by an installed server option. Nothing was changed"
                )));
            }
            args.push(option.into());
        }
        let program = program
            .into_os_string()
            .into_string()
            .map_err(|_| invalid())?;
        let arguments = args
            .into_iter()
            .map(|arg| {
                String::from_utf16(&bootstrap::quote_windows_argument(&arg)).map_err(|_| invalid())
            })
            .collect::<Result<Vec<_>>>()?
            .join(" ");
        for text in [&program, &arguments] {
            if text.contains('%') || text.chars().any(char::is_control) {
                return Err(invalid());
            }
        }
        if program.contains('"') {
            return Err(invalid());
        }
        let command = Self { program, arguments };
        if *starts_at == StartsAt::Login && command.line().encode_utf16().count() > 260 {
            return Err(ServiceError::Refused("Windows limits a login command to 260 characters. Shorten the path or server options. Nothing was changed".into()));
        }
        Ok(command)
    }

    fn line(&self) -> String {
        format!("\"{}\" {}", self.program, self.arguments)
    }

    fn read(line: &str, home: &Path, mode: StartsAt) -> Result<Definition> {
        let foreign = || ServiceError::Foreign(location(home, mode));
        let words = crate::process::command_line_to_argv(line);
        let (controller, recorded_home, options) = match mode {
            StartsAt::Login => {
                let [controller, _, _, _, recorded, rest @ ..] = &words[..] else {
                    return Err(foreign());
                };
                let options = if rest.is_empty() { rest } else { &rest[1..] };
                (controller, recorded, options)
            }
            StartsAt::Boot => {
                let marker = words
                    .iter()
                    .position(|word| word == AS_SERVICE_FLAG)
                    .ok_or_else(foreign)?;
                (
                    words.get(marker + 1).ok_or_else(foreign)?,
                    words.get(2).ok_or_else(foreign)?,
                    words.get(marker + 4..).ok_or_else(foreign)?,
                )
            }
        };
        let recorded_home = Path::new(recorded_home);
        if normalized(home) != normalized(recorded_home) {
            return Err(foreign());
        }
        let definition = Definition {
            executable: controller.into(),
            home: recorded_home.to_owned(),
            starts_at: mode,
            options: options.to_vec(),
        };
        if Self::new(&definition).map_err(|_| foreign())?.line() != line {
            return Err(foreign());
        }
        Ok(definition)
    }
}

struct Registration {
    definition: Definition,
    enabled: bool,
    activity: Activity,
    restarts: Option<u32>,
}

impl Registration {
    fn missing(&self) -> bool {
        let program = &self.definition.executable;
        [program, &server(program)]
            .iter()
            .any(|path| match path.metadata() {
                Ok(metadata) => !metadata.is_file(),
                Err(error) => matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ),
            })
    }

    fn state(self) -> ServiceState {
        let mode = self.definition.starts_at;
        let home = &self.definition.home;
        ServiceState {
            manager: match mode {
                StartsAt::Boot => "windows_service",
                StartsAt::Login => "run_key",
            },
            name: name(home),
            definition: location(home, mode),
            activity: self.activity,
            starts_at: self.enabled.then_some(mode),
            boot_refused: None,
            restarts: self.restarts,
            program_missing: self.missing(),
            program: Some(self.definition.executable),
            pid: if self.activity == Activity::Running {
                bootstrap::read_instance_record(home)
                    .filter(|identity| {
                        Path::new(&identity.endpoint) == paneflow_home::host_endpoint_path(home)
                    })
                    .map(|identity| identity.pid)
            } else {
                None
            },
        }
    }
}

fn registration(home: &Path) -> Result<Option<Registration>> {
    if let Some(service) = scm::read(home)? {
        return Ok(Some(service));
    }
    login::read(home)
}

fn required(home: &Path) -> Result<Registration> {
    registration(home)?
        .ok_or_else(|| ServiceError::Refused("The server is no longer installed".into()))
}

fn needs_install(current: Option<&Registration>, definition: &Definition) -> Result<bool> {
    let Some(current) = current else {
        return Ok(true);
    };
    if current.definition.starts_at != definition.starts_at {
        return Err(ServiceError::Refused(
            "A different Windows startup mode is already installed. Run paneflow server uninstall before switching modes. Nothing was changed".into(),
        ));
    }
    let moved = normalized(&current.definition.executable) != normalized(&definition.executable);
    if moved && definition.starts_at == StartsAt::Login && current.activity.may_have_programs() {
        return Err(ServiceError::Refused(
            "Run paneflow server stop before moving the login server to another installation. Nothing was changed".into(),
        ));
    }
    Ok(!current.enabled
        || normalized(&current.definition.home) != normalized(&definition.home)
        || moved
        || current.definition.options != definition.options)
}

fn wait_until_stopped(mut activity: impl FnMut() -> Result<Activity>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(150);
    while activity()?.may_have_programs() {
        if Instant::now() >= deadline {
            return Err(ServiceError::Refused(
                "Windows is still stopping the server".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

impl ServiceManager for Windows {
    fn available(&self) -> Result<()> {
        scm::available()
    }

    fn install(&self, definition: &Definition) -> Result<Installed> {
        let command = Command::new(definition)?;
        let home = &definition.home;
        let existing = registration(home)?;
        let changed = needs_install(existing.as_ref(), definition)?;
        if changed {
            match definition.starts_at {
                StartsAt::Login => login::install(home, &command, existing.as_ref())?,
                StartsAt::Boot => scm::install(home, &command, existing.is_some())?,
            }
        }
        let state = match existing.filter(|_| !changed) {
            Some(current) => current.state(),
            None => required(home)?.state(),
        };
        Ok(Installed { changed, state })
    }

    fn refresh(&self, _: &Path, _: &Path, _: &[String]) -> Result<()> {
        Ok(())
    }

    fn repair(&self, executable: &Path, home: &Path) -> Result<bool> {
        let current = required(home)?;
        if !current.missing() {
            return Ok(false);
        }
        self.install(&Definition {
            executable: executable.to_owned(),
            ..current.definition
        })
        .map(|installed| installed.changed)
    }

    fn remove(&self, home: &Path) -> Result<Option<Removed>> {
        let Some(current) = registration(home)? else {
            return Ok(None);
        };
        let mode = current.definition.starts_at;
        match mode {
            StartsAt::Login => login::remove(&current.definition)?,
            StartsAt::Boot => scm::remove(home)?,
        }
        Ok(Some(Removed {
            name: name(home),
            definitions: vec![location(home, mode)],
            kept_setting: None,
        }))
    }

    fn has_definition(&self, home: &Path) -> bool {
        registration(home).is_ok_and(|found| found.is_some())
    }

    fn state(&self, home: &Path) -> Result<Option<ServiceState>> {
        Ok(registration(home)?.map(Registration::state))
    }

    fn start(&self, home: &Path, after_failures: bool) -> Result<()> {
        let current = required(home)?;
        if current.activity == Activity::Failed && !after_failures {
            return Err(ServiceError::Refused(current.state().describe()));
        }
        match current.definition.starts_at {
            StartsAt::Login => login::start_if_needed(
                current.activity,
                after_failures,
                || login::stop(home),
                || login::start(&current.definition),
            ),
            StartsAt::Boot if current.activity.may_have_programs() => Ok(()),
            StartsAt::Boot => scm::start(home),
        }
    }

    fn stop(&self, home: &Path) -> Result<()> {
        match required(home)?.definition.starts_at {
            StartsAt::Login => login::stop(home),
            StartsAt::Boot => scm::stop(home),
        }
    }
}

#[cfg(test)]
mod tests;
