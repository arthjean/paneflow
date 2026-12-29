use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::settle::SavedPlace;
use super::{Far, FarError, FarRequest, FarTerminal, Machine, Machines, Remote, lock};
use paneflow_api::methods::hosts::Host;
use paneflow_config::schema::SessionId;

pub(super) const MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct Record {
    host: String,
    machine: Option<String>,
    terminal: Remote,
    #[serde(default = "a_shell")]
    request: FarRequest,
    #[serde(default)]
    closing: bool,
    #[serde(default)]
    left_there: bool,
}

fn a_shell() -> FarRequest {
    FarRequest {
        variant: "terminal.shell".into(),
        ..FarRequest::default()
    }
}

impl Record {
    fn of(machine: &Machine, terminal: Remote, request: FarRequest) -> Self {
        Self {
            host: machine.record.clone(),
            machine: machine.host_id(),
            terminal,
            request,
            closing: false,
            left_there: false,
        }
    }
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

pub(super) fn saved_in(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    entries
        .map(|entry| entry.map(|entry| entry.path()))
        .filter(|path| {
            path.as_ref().map_or(true, |path| {
                path.extension().is_some_and(|part| part == "json")
            })
        })
        .collect()
}

pub(super) fn unless_removed<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        read => read.map(Some),
    }
}

pub(super) fn places(home: &Path, places: &mut Vec<SavedPlace>) -> io::Result<()> {
    for path in saved_in(&directory(home))? {
        let Some(record) = unless_removed(read(&path))? else {
            continue;
        };
        if record.left_there {
            continue;
        }
        if let Some((surface, workspace)) = record.terminal.surface.zip(record.terminal.workspace) {
            places.push(SavedPlace {
                host: record.host,
                workspace,
                surface,
                closing: record.closing,
            });
        }
    }
    Ok(())
}

fn leave_terminals_on(home: &Path, server: &str) -> io::Result<()> {
    let mut left = Ok(());
    for path in saved_in(&directory(home))? {
        left = left.and(leave(&path, read(&path), write, |record| {
            let is_left = record.host == server;
            record.left_there |= is_left;
            is_left.then_some(record.closing)
        }));
    }
    left
}

pub(super) fn leave<T>(
    path: &Path,
    read: io::Result<T>,
    write: impl FnOnce(&Path, &T) -> io::Result<()>,
    mark: impl FnOnce(&mut T) -> Option<bool>,
) -> io::Result<()> {
    let Some(mut record) = unless_removed(read)? else {
        return Ok(());
    };
    match mark(&mut record) {
        Some(true) => unless_removed(std::fs::remove_file(path)).map(drop),
        Some(false) => write(path, &record),
        None => Ok(()),
    }
}

const LED_ELSEWHERE_CEILING: Duration = Duration::from_secs(5 * 60);

#[derive(Debug)]
pub(super) struct LedElsewhere {
    endpoints: Vec<String>,
    wait: Duration,
    until: Instant,
}

impl LedElsewhere {
    fn again(previous: Option<&Self>, endpoints: &[String], now: Instant) -> Self {
        let wait = previous
            .filter(|previous| previous.endpoints == endpoints)
            .map_or(super::RECONNECT_FIRST, |previous| {
                previous.wait.saturating_mul(2).min(LED_ELSEWHERE_CEILING)
            });
        Self {
            endpoints: endpoints.to_vec(),
            wait,
            until: now + wait,
        }
    }

    fn holds(&self, endpoints: &[String], now: Instant) -> bool {
        self.endpoints == endpoints && now < self.until
    }
}

impl Machines {
    pub(super) fn reach_owner(
        &self,
        server: &Host,
        home: &Path,
        owner: &str,
    ) -> Option<Arc<Machine>> {
        let connected = self.is_connected_to(&server.id);
        if !connected
            && self.host_id_of(&server.id).as_deref() != Some(owner)
            && lock(&self.led_elsewhere)
                .get(&server.id)
                .is_some_and(|led| led.holds(&server.endpoints, Instant::now()))
        {
            return None;
        }
        let machine = self.reach(server, home).ok()?;
        let answers = machine.host_id()?;
        let mut led_elsewhere = lock(&self.led_elsewhere);
        if answers == owner {
            led_elsewhere.remove(&server.id);
            return Some(machine);
        }
        if !connected {
            let previous = led_elsewhere.get(&server.id);
            let led = LedElsewhere::again(previous, &server.endpoints, Instant::now());
            led_elsewhere.insert(server.id.clone(), led);
        }
        None
    }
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
        if saved.left_there {
            std::fs::remove_file(&path)?;
            return Ok(true);
        }
        if !saved.closing {
            saved.closing = true;
            write(&path, &saved)?;
        }
        self.resume_remote_closures();
        Ok(true)
    }

    pub(crate) fn listed_server(&self, id: &str) -> Result<Host, FarError> {
        self.known_server(id).map_err(|error| {
            if error.code == paneflow_wire::ErrorCode::NotFound
                && !self.machines().is_connected_to(id)
            {
                self.leave_everything_on(id);
            }
            error.into()
        })
    }

    pub(super) fn leave_everything_on(&self, server: &str) {
        let left = leave_terminals_on(self.home(), server).and(self.leave_blocks_on(server));
        if let Err(error) = left {
            log::warn!(
                "paneflow-host: the surfaces of a server that left the list are not all marked: {error}"
            );
        }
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
            let machine = match (self.known_server(&saved.host), &saved.machine) {
                (Ok(host), Some(owner)) => self.machines().reach_owner(&host, self.home(), owner),
                (Err(error), _) if error.code == paneflow_wire::ErrorCode::NotFound => {
                    pending |= std::fs::remove_file(path).is_err();
                    continue;
                }
                _ => None,
            };
            if let Some(machine) = machine
                && machine.stop_terminal(&saved.terminal, false)
                && saved
                    .terminal
                    .workspace
                    .as_ref()
                    .is_none_or(|own| machine.close_empty_workspace(own).is_ok())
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
        let mut record = Record::of(&self.machine(), self.remote(), self.request.clone());
        record.machine = self.owner().or(record.machine);
        record.closing = closing;
        write(&path(home, session), &record)
    }

    pub(super) fn record_closing(&self) {
        if self.machine().has_left_the_list() {
            self.clear_record();
            return;
        }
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
        let path = path(home, session);
        let record = read(&path).map_err(|error| {
            FarError::invalid(format!("the saved remote terminal cannot be read: {error}"))
        })?;
        if record.closing {
            return Err(FarError::invalid(
                "the saved remote terminal is already closing",
            ));
        }
        if record.left_there {
            return Err(FarError::not_found("its server was taken off the list"));
        }
        if record.host != host.id {
            return Err(FarError::invalid(
                "the saved terminal belongs to a different host",
            ));
        }
        let machine = machines.reach(host, home)?;
        machine.settle()?;
        let _opening = super::Opening::on(&machine);
        let request = record.request;
        let found = Self::attach(&machine, record.terminal.clone(), request.clone(), false);
        match found {
            Err(error) if error.says_it_is_gone() => {}
            found => return found.map_err(FarError::may_pass),
        }
        if let Some(end) = machine
            .end_shown_there(
                &record.terminal,
                machine.exit_policy(&request, Some(session)),
            )
            .map_err(FarError::may_pass)?
        {
            return Self::ended_there(&machine, record.terminal, request, end);
        }
        let renewed = machine.create_in_place_of(&record.terminal, &request)?;
        let saved = Record::of(&machine, renewed.clone(), request.clone());
        let kept = read(&path).and_then(|now| {
            if now.closing || now.left_there {
                return Err(io::Error::other("it is already closing"));
            }
            write(&path, &saved)
        });
        if let Err(error) = kept {
            machine.stop_terminal(&renewed, false);
            return Err(FarError::invalid(format!(
                "the new remote terminal cannot be saved: {error}"
            )));
        }
        machine.retire(&record.terminal);
        Self::attach(&machine, renewed, request, false).map_err(FarError::may_pass)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_leads_elsewhere_is_asked_less_and_less_until_its_address_changes() {
        let endpoints = ["ws://lab".to_owned()];
        let start = Instant::now();
        let mut led = LedElsewhere::again(None, &endpoints, start);
        let mut asked = Vec::new();
        for second in 0..3_600 {
            let now = start + Duration::from_secs(second);
            if !led.holds(&endpoints, now) {
                asked.push(second);
                led = LedElsewhere::again(Some(&led), &endpoints, now);
            }
        }
        assert_eq!(asked[..5], [1, 3, 7, 15, 31]);
        assert!(asked.len() < 20, "{asked:?}");
        let last: Vec<_> = asked.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert_eq!(last.last(), Some(&300));
        let moved = ["ws://elsewhere".to_owned()];
        let now = start + Duration::from_secs(3_600);
        assert!(!led.holds(&moved, now));
        let led = LedElsewhere::again(Some(&led), &moved, now);
        assert_eq!(led.wait, super::super::RECONNECT_FIRST);
    }
}
