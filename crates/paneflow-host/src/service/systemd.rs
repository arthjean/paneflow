use std::io;
use std::path::{Path, PathBuf};

use super::{
    Activity, BootRefusal, Definition, Installed, Removed, ServiceError, ServiceManager,
    ServiceState, StartsAt,
};

const MANAGER: &str = "systemd";
const UNIT_STEM: &str = "paneflow-server";
const SECTION: &str = "[X-Paneflow]";
const HOME_KEY: &str = "Home=";
const STARTS_AT_KEY: &str = "StartsAt=";
const PROGRAM_KEY: &str = "Program=";
const OPTIONS_KEY: &str = "Options=";

#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub succeeded: bool,
    pub output: String,
    pub error: String,
}

pub trait Programs {
    fn run(&self, program: &str, arguments: &[&str]) -> io::Result<Answer>;
}

pub struct RealPrograms;

impl Programs for RealPrograms {
    fn run(&self, program: &str, arguments: &[&str]) -> io::Result<Answer> {
        let mut command = std::process::Command::new(program);
        command
            .args(arguments)
            .env("LC_ALL", "C")
            .env("SYSTEMD_PAGER", "")
            .env("SYSTEMD_COLORS", "0")
            .stdin(std::process::Stdio::null());
        #[cfg(target_os = "linux")]
        if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            let runtime = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
            if runtime.is_dir() {
                command.env("XDG_RUNTIME_DIR", runtime);
            }
        }
        paneflow_process::vet(&mut command)?;
        let output = command.output()?;
        Ok(Answer {
            succeeded: output.status.success(),
            output: String::from_utf8_lossy(&output.stdout).trim().to_string(),
            error: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

pub struct Systemd<P = RealPrograms> {
    programs: P,
    user_home: PathBuf,
    config_home: Option<PathBuf>,
    runs_as_the_service: bool,
}

struct Unit {
    path: PathBuf,
    text: String,
    starts_at: StartsAt,
    program: Option<PathBuf>,
    options: Option<Vec<String>>,
}

#[cfg(target_os = "linux")]
impl Systemd {
    pub fn of_this_account() -> Result<Self, ServiceError> {
        let user_home = std::env::home_dir()
            .filter(|home| home.is_absolute())
            .ok_or_else(|| {
                ServiceError::Unavailable("cannot find your home directory; set HOME".into())
            })?;
        Ok(Self {
            programs: RealPrograms,
            user_home,
            config_home: std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|folder| folder.is_absolute()),
            runs_as_the_service: std::env::var("SYSTEMD_EXEC_PID")
                .is_ok_and(|pid| pid == std::process::id().to_string()),
        })
    }
}

fn quoted(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

fn systemd_reads(character: char) -> bool {
    let code = u32::from(character);
    !character.is_control() && code & 0xfffe != 0xfffe && !(0xfdd0..=0xfdef).contains(&code)
}

fn command_of(executable: &str) -> String {
    if executable.contains(['\'', '"', '\\']) {
        format!(
            ":/bin/sh -c {} {}",
            quoted("exec \"$0\" \"$@\""),
            quoted(executable)
        )
    } else {
        format!(":{}", quoted(executable))
    }
}

fn plain<'a>(what: &str, text: Option<&'a str>) -> Result<&'a str, ServiceError> {
    text.filter(|text| text.chars().all(systemd_reads))
        .ok_or_else(|| {
            ServiceError::Refused(format!(
                "{what} holds characters that a systemd unit cannot hold. Nothing was changed"
            ))
        })
}

fn unit_text(definition: &Definition) -> Result<String, ServiceError> {
    let executable = plain("the path of paneflow", definition.executable.to_str())?;
    let home = plain("the path of the state home", definition.home.to_str())?;
    let mut command = format!("{} server run", command_of(executable));
    if !definition.options.is_empty() {
        command.push_str(" --");
        for option in &definition.options {
            command.push(' ');
            command.push_str(&quoted(plain("a server option", Some(option))?));
        }
    }
    let options = serde_json::Value::from(definition.options.clone());
    let variable = quoted(&format!("{}={home}", paneflow_home::HOME_ENV));
    let starts_at = match definition.starts_at {
        StartsAt::Boot => "boot",
        StartsAt::Login => "login",
    };
    Ok(format!(
        "[Unit]
Description=Paneflow server
Documentation=https://paneflow.dev/docs
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
Type=notify
Environment={variable}
ExecStart={command}
Restart=on-failure
RestartSec=2
RestartForceExitStatus=143 SIGTERM
RestartPreventExitStatus=2 3
SuccessExitStatus=143
KillMode=mixed
OOMPolicy=continue
TimeoutStartSec=240
TimeoutStopSec=150

[Install]
WantedBy=default.target

{SECTION}
{HOME_KEY}{home}
{STARTS_AT_KEY}{starts_at}
{PROGRAM_KEY}{executable}
{OPTIONS_KEY}{options}
"
    ))
}

fn recorded<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .skip_while(|line| *line != SECTION)
        .find_map(|line| line.strip_prefix(key))
}

impl<P: Programs> Systemd<P> {
    fn unit_name(&self, home: &Path) -> String {
        if home == self.user_home.join(".paneflow") {
            format!("{UNIT_STEM}.service")
        } else {
            format!(
                "{UNIT_STEM}-{}.service",
                paneflow_home::home_fingerprint(home)
            )
        }
    }

    fn folders(&self) -> Vec<PathBuf> {
        let usual = self.user_home.join(".config");
        let mut folders: Vec<PathBuf> = self
            .config_home
            .iter()
            .chain(std::iter::once(&usual))
            .map(|config| config.join("systemd").join("user"))
            .collect();
        folders.dedup();
        folders
    }

    fn units(&self, home: &Path) -> Result<Vec<Unit>, ServiceError> {
        let name = self.unit_name(home);
        let mut units = Vec::new();
        for folder in self.folders() {
            let path = folder.join(&name);
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(ServiceError::File(path, error)),
            };
            if recorded(&text, HOME_KEY).map(Path::new) != Some(home) {
                return Err(ServiceError::Foreign(path));
            }
            let starts_at = match recorded(&text, STARTS_AT_KEY) {
                Some("login") => StartsAt::Login,
                _ => StartsAt::Boot,
            };
            units.push(Unit {
                program: recorded(&text, PROGRAM_KEY).map(PathBuf::from),
                options: recorded(&text, OPTIONS_KEY)
                    .and_then(|options| serde_json::from_str(options).ok()),
                path,
                text,
                starts_at,
            });
        }
        Ok(units)
    }

    fn systemctl(&self, arguments: &[&str]) -> Result<String, ServiceError> {
        let mut all = vec!["--user"];
        all.extend(arguments);
        let answer = self
            .programs
            .run("systemctl", &all)
            .map_err(|error| ServiceError::Refused(format!("cannot run systemctl: {error}")))?;
        if answer.succeeded {
            Ok(answer.output)
        } else {
            Err(ServiceError::Refused(format!(
                "`systemctl {}` failed: {}",
                all.join(" "),
                answer.error
            )))
        }
    }

    fn unit_path(&self) -> Result<String, ServiceError> {
        let answer = self
            .programs
            .run(
                "systemctl",
                &["--user", "show", "--property=UnitPath", "--value"],
            )
            .map_err(|error| {
                ServiceError::Unavailable(if error.kind() == io::ErrorKind::NotFound {
                    "This system has no systemd, so Paneflow cannot keep a server running here. `paneflow host start` starts one that runs until the machine stops. Nothing was changed".into()
                } else {
                    format!("cannot run systemctl: {error}. Nothing was changed")
                })
            })?;
        if answer.succeeded {
            return Ok(answer.output);
        }
        Err(ServiceError::Unavailable(
            if answer.error.contains("not been booted with systemd") {
                "This system does not run systemd, so Paneflow cannot keep a server running here. `paneflow host start` starts one that runs until the machine stops. Nothing was changed".into()
            } else {
                format!(
                    "systemd does not answer for your account: {}. Log in to this account directly or over ssh, not through su or sudo, then try again. Nothing was changed",
                    answer.error
                )
            },
        ))
    }

    fn account(&self) -> String {
        self.programs
            .run("id", &["-un"])
            .ok()
            .filter(|answer| answer.succeeded && !answer.output.is_empty())
            .map_or_else(|| "$USER".into(), |answer| answer.output)
    }

    fn lingers(&self, account: &str) -> bool {
        self.programs
            .run(
                "loginctl",
                &["show-user", account, "--property=Linger", "--value"],
            )
            .is_ok_and(|answer| answer.succeeded && answer.output == "yes")
    }

    fn turn_lingering_on(&self) -> Option<BootRefusal> {
        let account = self.account();
        if self.lingers(&account) {
            return None;
        }
        let reason = match self
            .programs
            .run("loginctl", &["--no-ask-password", "enable-linger"])
        {
            Ok(answer) if answer.succeeded && self.lingers(&account) => return None,
            Ok(answer) if answer.error.is_empty() => {
                "this system did not turn lingering on for your account".into()
            }
            Ok(answer) => answer.error.trim_end_matches('.').to_string(),
            Err(error) => format!("cannot run loginctl: {error}"),
        };
        Some(BootRefusal {
            reason,
            command: lingering_command(&account),
        })
    }

    fn write_unit(
        &self,
        name: &str,
        path: &Path,
        text: &str,
        previous: Option<&str>,
    ) -> Result<(), ServiceError> {
        let write = |text: &str| {
            paneflow_home::write_atomically(path, text.as_bytes())
                .map_err(|error| ServiceError::File(path.to_path_buf(), error))
        };
        write(text)?;
        let loaded = self
            .systemctl(&["daemon-reload"])
            .and_then(|_| self.systemctl(&["show", name, "--property=LoadState", "--value"]));
        let reason = match loaded {
            Ok(state) if state == "loaded" => return Ok(()),
            Ok(state) => format!("it reports {state}"),
            Err(error) => error.to_string(),
        };
        match previous {
            Some(previous) => write(previous)?,
            None => std::fs::remove_file(path)
                .map_err(|error| ServiceError::File(path.to_path_buf(), error))?,
        }
        let _ = self.systemctl(&["daemon-reload"]);
        Err(ServiceError::Refused(format!(
            "systemd does not accept the service: {reason}. The service definition was put back as it was"
        )))
    }

    fn state_of_unit(&self, home: &Path, unit: &Unit) -> Result<ServiceState, ServiceError> {
        let name = self.unit_name(home);
        let shown = self.systemctl(&[
            "show",
            &name,
            "--property=ActiveState,SubState,NRestarts,MainPID,UnitFileState",
        ])?;
        let property = |key: &str| {
            shown
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_default()
        };
        let account = self.account();
        let lingers = self.lingers(&account);
        let enabled = property("UnitFileState") == "enabled";
        Ok(ServiceState {
            manager: MANAGER,
            activity: match (property("ActiveState"), property("SubState")) {
                ("active" | "reloading" | "refreshing", _) => Activity::Running,
                ("activating", "auto-restart" | "auto-restart-queued") => Activity::Restarting,
                ("activating", _) => Activity::Starting,
                ("deactivating", _) => Activity::Stopping,
                ("failed", _) => Activity::Failed,
                ("inactive", _) => Activity::Stopped,
                _ => Activity::Unknown,
            },
            starts_at: enabled.then_some(if lingers {
                StartsAt::Boot
            } else {
                StartsAt::Login
            }),
            boot_refused: (enabled && !lingers && unit.starts_at == StartsAt::Boot).then(|| {
                BootRefusal {
                    reason: "lingering is off for your account".into(),
                    command: lingering_command(&account),
                }
            }),
            restarts: property("NRestarts").parse().unwrap_or_default(),
            pid: property("MainPID").parse().ok().filter(|pid| *pid != 0),
            program: unit.program.clone(),
            program_missing: unit.program.as_deref().is_some_and(is_gone),
            definition: unit.path.clone(),
            name,
        })
    }
}

fn is_gone(program: &Path) -> bool {
    match std::fs::metadata(program) {
        Ok(found) => !found.is_file(),
        Err(error) => matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
    }
}

fn lingering_command(account: &str) -> String {
    format!("sudo loginctl enable-linger {account}")
}

impl<P: Programs> ServiceManager for Systemd<P> {
    fn available(&self) -> Result<(), ServiceError> {
        self.unit_path().map(|_| ())
    }

    fn install(&self, definition: &Definition) -> Result<Installed, ServiceError> {
        let searched = self.unit_path()?;
        let text = unit_text(definition)?;
        let name = self.unit_name(&definition.home);
        let existing = self.units(&definition.home)?;
        let folder = self
            .folders()
            .into_iter()
            .find(|folder| {
                searched
                    .split_whitespace()
                    .any(|one| Path::new(one) == folder)
            })
            .unwrap_or_else(|| self.user_home.join(".config/systemd/user"));
        let path = folder.join(&name);
        let mut changed = false;
        let current = existing.iter().find(|unit| unit.path == path);
        if current.is_none_or(|unit| unit.text != text) {
            self.write_unit(&name, &path, &text, current.map(|unit| unit.text.as_str()))?;
            changed = true;
        }
        let mut elsewhere = false;
        for unit in existing.iter().filter(|unit| unit.path != path) {
            std::fs::remove_file(&unit.path)
                .map_err(|error| ServiceError::File(unit.path.clone(), error))?;
            elsewhere = true;
        }
        if elsewhere {
            self.systemctl(&["daemon-reload"])?;
            changed = true;
        }
        let unit = Unit {
            path,
            text,
            starts_at: definition.starts_at,
            program: Some(definition.executable.clone()),
            options: Some(definition.options.clone()),
        };
        let enabled = self
            .state_of_unit(&definition.home, &unit)?
            .starts_at
            .is_some();
        if !enabled {
            self.systemctl(&["enable", &name])?;
            changed = true;
        }
        let refusal = match definition.starts_at {
            StartsAt::Boot => self.turn_lingering_on(),
            StartsAt::Login => None,
        };
        let mut state = self.state_of_unit(&definition.home, &unit)?;
        if refusal.is_some() {
            state.boot_refused = refusal;
        }
        Ok(Installed { changed, state })
    }

    fn refresh(
        &self,
        executable: &Path,
        home: &Path,
        options: &[String],
    ) -> Result<(), ServiceError> {
        if !self.runs_as_the_service {
            return Ok(());
        }
        let Some(unit) = self.units(home)?.into_iter().next() else {
            return Ok(());
        };
        let text = unit_text(&Definition {
            executable: executable.to_path_buf(),
            home: home.to_path_buf(),
            options: options.to_vec(),
            starts_at: unit.starts_at,
        })?;
        if text == unit.text {
            return Ok(());
        }
        self.write_unit(
            &self.unit_name(home),
            &unit.path,
            &text,
            Some(unit.text.as_str()),
        )
    }

    fn repair(&self, executable: &Path, home: &Path) -> Result<bool, ServiceError> {
        let Some(unit) = self.units(home)?.into_iter().next() else {
            return Ok(false);
        };
        let (Some(program), Some(options)) = (&unit.program, &unit.options) else {
            return Ok(false);
        };
        if !is_gone(program) {
            return Ok(false);
        }
        let text = unit_text(&Definition {
            executable: executable.to_path_buf(),
            home: home.to_path_buf(),
            options: options.clone(),
            starts_at: unit.starts_at,
        })?;
        self.write_unit(
            &self.unit_name(home),
            &unit.path,
            &text,
            Some(unit.text.as_str()),
        )?;
        log::info!(
            "paneflow-host: {} was gone, so the service now runs {}",
            program.display(),
            executable.display()
        );
        Ok(true)
    }

    fn remove(&self, home: &Path) -> Result<Option<Removed>, ServiceError> {
        let units = self.units(home)?;
        if units.is_empty() {
            return Ok(None);
        }
        self.available()?;
        let name = self.unit_name(home);
        let ended = self.systemctl(&["disable", "--now", &name]);
        if ended.is_err() {
            let _ = self.systemctl(&["stop", &name]);
            let _ = self.systemctl(&["disable", &name]);
        }
        let left_running = self
            .state_of_unit(home, &units[0])
            .is_ok_and(|state| state.activity.may_have_programs());
        let mut definitions = Vec::new();
        for unit in units {
            std::fs::remove_file(&unit.path)
                .map_err(|error| ServiceError::File(unit.path.clone(), error))?;
            definitions.push(unit.path);
        }
        self.systemctl(&["daemon-reload"])?;
        let _ = self.systemctl(&["reset-failed", &name]);
        if let Err(error) = ended
            && left_running
        {
            return Err(ServiceError::Refused(format!(
                "{name} was removed, but its server may still run: {error}. Stop it with `paneflow server stop`"
            )));
        }
        Ok(Some(Removed {
            name,
            definitions,
            kept_setting: self.lingers(&self.account()).then(|| {
                "Lingering stays on for your account, because other services may need it. Turn it off with: loginctl disable-linger".into()
            }),
        }))
    }

    fn has_definition(&self, home: &Path) -> bool {
        self.units(home).is_ok_and(|units| !units.is_empty())
    }

    fn state(&self, home: &Path) -> Result<Option<ServiceState>, ServiceError> {
        self.units(home)?
            .first()
            .map(|unit| self.state_of_unit(home, unit))
            .transpose()
    }

    fn start(&self, home: &Path, after_failures: bool) -> Result<(), ServiceError> {
        let name = self.unit_name(home);
        let stopped_in_order =
            || matches!(self.state(home), Ok(Some(state)) if state.activity == Activity::Stopped);
        if after_failures || stopped_in_order() {
            let _ = self.systemctl(&["reset-failed", &name]);
        }
        self.systemctl(&["start", &name]).map(|_| ())
    }

    fn stop(&self, home: &Path) -> Result<(), ServiceError> {
        self.systemctl(&["stop", &self.unit_name(home)]).map(|_| ())
    }
}

#[cfg(test)]
mod tests;
