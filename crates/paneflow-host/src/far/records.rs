use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Far, FarError, FarTerminal, Machines, Remote, lock};
use paneflow_api::methods::hosts::Host;
use paneflow_config::schema::SessionId;

const MAX_RECORD_BYTES: u64 = 8 * 1024;

#[derive(Deserialize, Serialize)]
struct Record {
    host: String,
    machine: Option<String>,
    terminal: Remote,
    #[serde(default)]
    closing: bool,
}

fn path(home: &Path, session: &SessionId) -> PathBuf {
    directory(home).join(format!("{session}.json"))
}

fn directory(home: &Path) -> PathBuf {
    paneflow_home::host_dir_in(home).join("remote-terminals")
}

fn read(path: &Path) -> io::Result<Record> {
    let data = paneflow_home::read_regular_capped(path, MAX_RECORD_BYTES)?;
    serde_json::from_slice(&data).map_err(io::Error::other)
}

fn write(path: &Path, record: &Record) -> io::Result<()> {
    let data = serde_json::to_vec(record).map_err(io::Error::other)?;
    paneflow_home::write_atomically(path, &data)
}

impl crate::host::SessionHost {
    pub fn resume_remote_closures(&self) {
        let thread = self.machines().saved_closures.get_or_init(|| {
            let host = self.weak_self();
            let spawn = std::thread::Builder::new()
                .name("paneflow-remote-close".to_owned())
                .spawn(move || {
                    let mut delay = super::RECONNECT_FIRST;
                    loop {
                        let Some(owner) = host.upgrade() else {
                            return;
                        };
                        if owner.is_shutting_down() {
                            return;
                        }
                        let terminals = owner.close_saved_remote_terminals();
                        let blocks = owner.close_saved_remote_blocks();
                        drop(owner);
                        if terminals || blocks {
                            std::thread::park_timeout(delay);
                            delay = delay.saturating_mul(2).min(super::RECONNECT_CEILING);
                        } else {
                            std::thread::park_timeout(super::RECONNECT_CEILING);
                            delay = super::RECONNECT_FIRST;
                        }
                    }
                });
            match spawn {
                Ok(thread) => Some(thread.thread().clone()),
                Err(error) => {
                    log::warn!("paneflow-host: cannot resume remote terminal closures: {error}");
                    None
                }
            }
        });
        if let Some(thread) = thread {
            thread.unpark();
        }
    }

    pub(crate) fn saved_remote_host(&self, session: &SessionId) -> Option<String> {
        read(&path(self.home(), session))
            .ok()
            .filter(|record| !record.closing)
            .map(|record| record.host)
    }

    pub(crate) fn queue_saved_remote_close(
        &self,
        session: &SessionId,
        expected_host: &str,
    ) -> io::Result<bool> {
        let path = path(self.home(), session);
        let mut saved = match read(&path) {
            Ok(saved) if saved.host == expected_host => saved,
            Ok(_) => {
                return Err(io::Error::other(
                    "the saved terminal belongs to a different host",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if !saved.closing {
            saved.closing = true;
            write(&path, &saved)?;
        }
        self.resume_remote_closures();
        Ok(true)
    }

    fn close_saved_remote_terminals(&self) -> bool {
        let Ok(entries) = std::fs::read_dir(directory(self.home())) else {
            return false;
        };
        let mut pending = false;
        for entry in entries.flatten() {
            if self.is_shutting_down() {
                break;
            }
            let path = entry.path();
            let Some(session) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| SessionId::parse(stem).ok())
            else {
                continue;
            };
            if path.extension().and_then(|part| part.to_str()) != Some("json")
                || self.far_terminal(&session).is_some()
            {
                continue;
            }
            let Ok(saved) = read(&path) else {
                continue;
            };
            if !saved.closing {
                continue;
            }
            let machine = self
                .control_shared()
                .known_host(self.home(), &saved.host)
                .ok()
                .and_then(|host| self.machines().reach(&host, self.home()).ok());
            if let Some(machine) = machine
                && saved.machine.is_some()
                && machine.host_id == saved.machine
                && machine.stop_terminal(&saved.terminal, false)
            {
                pending |= std::fs::remove_file(path).is_err();
            } else {
                pending = true;
            }
        }
        pending
    }
}

impl Far {
    pub(crate) fn save_record(&self, home: &Path, session: &SessionId) -> io::Result<()> {
        self.write_record(home, session, false)
    }

    fn write_record(&self, home: &Path, session: &SessionId, closing: bool) -> io::Result<()> {
        let record = Record {
            host: self.machine.record.clone(),
            machine: self.machine.host_id.clone(),
            terminal: self.remote.clone(),
            closing,
        };
        write(&path(home, session), &record)
    }

    pub(super) fn record_closing(&self) {
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
            && let Err(error) = self.write_record(host.home(), session, true)
        {
            log::warn!("paneflow-host: cannot record remote terminal {session} closing: {error}");
        }
    }

    pub(super) fn clear_record(&self) {
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
            && let Err(error) = std::fs::remove_file(path(host.home(), session))
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!(
                "paneflow-host: cannot retire the remote terminal record {session}: {error}"
            );
        }
    }

    pub(crate) fn restore(
        machines: &Machines,
        host: &Host,
        home: &Path,
        session: &SessionId,
    ) -> Result<FarTerminal, FarError> {
        let record = read(&path(home, session)).map_err(|error| {
            FarError::invalid(format!("the saved remote terminal cannot be read: {error}"))
        })?;
        if record.closing {
            return Err(FarError::invalid(
                "the saved remote terminal is already closing",
            ));
        }
        if record.host != host.id {
            return Err(FarError::invalid(
                "the saved terminal belongs to a different host",
            ));
        }
        let machine = machines.reach(host, home)?;
        if record.machine.is_some() && machine.host_id != record.machine {
            return Err(FarError::invalid(
                "the saved name now points to a different machine",
            ));
        }
        let opening = super::Opening::on(&machine);
        let workspace = record.terminal.workspace;
        let attached = Self::attach(&machine, record.terminal, false)?;
        drop(opening);
        let mut current = lock(&machine.workspace);
        if current.is_none() {
            *current = workspace;
        }
        Ok(attached)
    }
}
