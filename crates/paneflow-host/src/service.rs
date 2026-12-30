use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "linux", test))]
pub mod systemd;
#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartsAt {
    Boot,
    Login,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub executable: PathBuf,
    pub home: PathBuf,
    pub options: Vec<String>,
    pub starts_at: StartsAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Running,
    Starting,
    Restarting,
    Stopping,
    Stopped,
    Failed,
    Unknown,
}

impl Activity {
    pub const fn may_have_programs(self) -> bool {
        !matches!(self, Self::Stopped | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootRefusal {
    pub reason: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceState {
    pub manager: &'static str,
    pub name: String,
    pub definition: PathBuf,
    pub activity: Activity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<StartsAt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boot_refused: Option<BootRefusal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarts: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<PathBuf>,
    pub program_missing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub changed: bool,
    pub state: ServiceState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub name: String,
    pub definitions: Vec<PathBuf>,
    pub kept_setting: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0} was not written by Paneflow, so it was left alone and nothing was changed")]
    Foreign(PathBuf),
    #[error("{0}")]
    Refused(String),
    #[error("cannot change {0}: {1}")]
    File(PathBuf, io::Error),
}

pub trait ServiceManager {
    fn available(&self) -> Result<(), ServiceError>;
    fn install(&self, definition: &Definition) -> Result<Installed, ServiceError>;
    fn refresh(
        &self,
        executable: &Path,
        home: &Path,
        options: &[String],
    ) -> Result<(), ServiceError>;
    fn repair(&self, executable: &Path, home: &Path) -> Result<bool, ServiceError>;
    fn remove(&self, home: &Path) -> Result<Option<Removed>, ServiceError>;
    fn has_definition(&self, home: &Path) -> bool;
    fn state(&self, home: &Path) -> Result<Option<ServiceState>, ServiceError>;
    fn start(&self, home: &Path, after_failures: bool) -> Result<(), ServiceError>;
    fn stop(&self, home: &Path) -> Result<(), ServiceError>;
}

pub fn manager() -> Result<Box<dyn ServiceManager>, ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::Systemd::of_this_account()
            .map(|manager| Box::new(manager) as Box<dyn ServiceManager>)
    }
    #[cfg(windows)]
    {
        if std::env::var_os("PANEFLOW_DISABLE_SERVICE_MANAGER").is_some_and(|value| value == "1") {
            return Err(ServiceError::Unavailable(
                "The Windows service manager is disabled. Nothing was changed".into(),
            ));
        }
        Ok(Box::new(windows::Windows))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Err(ServiceError::Unavailable(
            "Paneflow can install its server on Windows or Linux with systemd. Nothing was changed"
                .into(),
        ))
    }
}

pub fn of(home: &Path) -> Option<Box<dyn ServiceManager>> {
    let manager = manager()
        .ok()
        .filter(|manager| manager.has_definition(home))?;
    match manager.available() {
        Ok(()) => Some(manager),
        Err(error) => {
            log::warn!(
                "paneflow-host: the installed service cannot be used, so the server starts without it: {error}"
            );
            None
        }
    }
}

pub fn state_of(home: &Path) -> Option<ServiceState> {
    of(home)?.state(home).ok().flatten()
}

impl ServiceState {
    pub fn describe(&self) -> String {
        let mut text = match self.activity {
            Activity::Running => format!("{} is running", self.name),
            Activity::Starting => format!("{} is starting", self.name),
            Activity::Restarting => match self.restarts {
                Some(count) => format!(
                    "{} stopped unexpectedly and is being restarted ({})",
                    self.name,
                    restarts(count)
                ),
                None => format!("{} is restarting", self.name),
            },
            Activity::Stopping => format!("{} is stopping", self.name),
            Activity::Stopped => format!("{} is stopped", self.name),
            Activity::Unknown => format!("{} is in a state Paneflow does not know", self.name),
            Activity::Failed => match self.restarts {
                Some(count) => format!(
                    "{} failed and is no longer restarted ({}). Read `paneflow server logs`, then run `paneflow server restart`",
                    self.name,
                    restarts(count)
                ),
                None => format!(
                    "{} stopped unexpectedly. Windows may retry. Read `paneflow server logs` for details",
                    self.name
                ),
            },
        };
        text.push_str(match self.starts_at {
            Some(StartsAt::Boot) => ". It starts with the machine",
            Some(StartsAt::Login) => ". It starts when you log in and stops when you log out",
            None => ". It is disabled, so it does not start on its own",
        });
        if let Some(program) = self.program.as_ref().filter(|_| self.program_missing) {
            text.push_str(&format!(
                ". Its program {} is gone: the next paneflow command that starts the server points it to its own program",
                program.display()
            ));
        }
        if let Some(refusal) = &self.boot_refused {
            text.push_str(&format!(
                ". To start it with the machine, run: {}",
                refusal.command
            ));
        }
        text
    }
}

fn restarts(count: u32) -> String {
    match count {
        1 => "1 restart".into(),
        count => format!("{count} restarts"),
    }
}

pub fn executable_to_install() -> io::Result<PathBuf> {
    let running = std::env::current_exe()?;
    Ok(lasting_executable(
        running,
        std::env::var_os("APPDIR").map(PathBuf::from),
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    ))
}

fn lasting_executable(
    running: PathBuf,
    mounted_at: Option<PathBuf>,
    image: Option<PathBuf>,
) -> PathBuf {
    match (mounted_at, image) {
        (Some(mounted_at), Some(image)) if running.starts_with(&mounted_at) => image,
        _ => running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appimage_is_named_by_its_file_and_not_by_its_passing_mount() {
        let mount = PathBuf::from("/tmp/.mount_Pane1");
        let running = mount.join("usr/bin/paneflow");
        let image = PathBuf::from("/home/u/Paneflow.AppImage");
        assert_eq!(
            lasting_executable(running.clone(), Some(mount.clone()), Some(image.clone())),
            image
        );
        let installed = PathBuf::from("/usr/bin/paneflow");
        assert_eq!(
            lasting_executable(installed.clone(), Some(mount), Some(image)),
            installed
        );
        assert_eq!(lasting_executable(running.clone(), None, None), running);
    }
}
