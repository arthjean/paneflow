use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use paneflow_api::history::CLOSE_EMPTY_WORKSPACE_REVISION;
use paneflow_api::methods::hosts::Host;
use paneflow_api::methods::surface_type::Described;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::records::{MAX_RECORD_BYTES, leave};
use super::renewal::OwnWorkspace;
use super::settle::SavedPlace;
use super::{
    BlockPlace, ERR_NOT_FOUND, FarBlock, FarError, FarRequest, FarVariant, Machine, Opening, lock,
};
use crate::host::SessionHost;
use crate::protocol::ERR_SURFACE_GONE;
use crate::worker_lane::LostRemote;

#[derive(Deserialize, Serialize)]
struct Record {
    host: String,
    machine: String,
    surface: u64,
    workspace: OwnWorkspace,
    variant: String,
    #[serde(default)]
    options: Map<String, Value>,
    #[serde(default)]
    label: Option<String>,
    closing: bool,
    #[serde(default)]
    left_there: bool,
}

fn directory(home: &Path) -> PathBuf {
    paneflow_home::host_dir_in(home).join("remote-surfaces")
}

fn path(home: &Path, surface: u64) -> PathBuf {
    directory(home).join(format!("{surface}.json"))
}

fn read(path: &Path) -> io::Result<Record> {
    let data = paneflow_home::read_regular_capped(path, MAX_RECORD_BYTES)?;
    serde_json::from_slice(&data).map_err(io::Error::other)
}

fn write(path: &Path, record: &Record) -> io::Result<()> {
    let data = serde_json::to_vec(record).map_err(io::Error::other)?;
    if data.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::Error::other("the saved remote surface is too large"));
    }
    paneflow_home::write_atomically(path, &data)
}

fn records(home: &Path) -> impl Iterator<Item = (u64, PathBuf, Record)> {
    std::fs::read_dir(directory(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()?.to_str()? != "json" {
                return None;
            }
            let surface = path.file_stem()?.to_str()?.parse().ok()?;
            let record = read(&path).ok()?;
            Some((surface, path, record))
        })
}

pub(super) fn places(home: &Path, places: &mut Vec<SavedPlace>) -> io::Result<()> {
    for path in super::records::saved_in(&directory(home))? {
        let Some(record) = super::records::unless_removed(read(&path))? else {
            continue;
        };
        if record.left_there {
            continue;
        }
        places.push(SavedPlace {
            host: record.host,
            workspace: record.workspace,
            surface: record.surface,
            closing: record.closing,
        });
    }
    Ok(())
}

impl Record {
    fn describe(&self, machine: &Machine) -> Result<Described, FarError> {
        if !machine.still_has(&self.workspace)? {
            return Err(FarError::not_found(
                "the other server no longer has the saved surface",
            ));
        }
        let value = machine.call("surface.describe", json!({"surface_id": self.surface}))?;
        let described: Described =
            serde_json::from_value(value).map_err(|_| machine.unexpected("surface.describe"))?;
        let shown = &described.surface;
        if shown.surface_id != self.surface
            || shown.variant != self.variant
            || shown.session.is_some()
        {
            return Err(FarError::not_found(
                "the surface on the other server no longer matches the saved surface",
            ));
        }
        Ok(described)
    }

    fn create_again(&mut self, machine: &Machine) -> Result<(), FarError> {
        let request = FarRequest {
            variant: self.variant.clone(),
            options: self.options.clone(),
            label: self.label.clone(),
        };
        let (surface, workspace) =
            match machine.create_again(&request, Some(self.workspace.clone()))? {
                super::Placement::Block { surface, workspace } => (surface, workspace),
                super::Placement::Terminal(remote) => {
                    machine.stop_terminal(&remote, false);
                    return Err(FarError::new(
                        ERR_SURFACE_GONE,
                        machine.unexpected("surface.create").message,
                    ));
                }
            };
        log::info!(
            "paneflow-host: {} no longer has the surface {}, and has a new one in its place",
            machine.label,
            self.surface
        );
        (self.surface, self.workspace) = (surface, workspace);
        self.machine = machine.host_id().unwrap_or_default();
        Ok(())
    }
}

impl Machine {
    pub(super) fn close_empty_workspace(&self, own: &OwnWorkspace) -> Result<(), FarError> {
        if self.revision < CLOSE_EMPTY_WORKSPACE_REVISION {
            return Ok(());
        }
        let mut held = lock(&self.workspace);
        if !self.still_has(own)? {
            held.take_if(|known| known == own);
            return Ok(());
        }
        let op = json!({"op": "close_empty_workspace", "workspace": own.id});
        match self.call("layout.apply", json!({"ops": [op]})) {
            Ok(_) => Ok(()),
            Err(error)
                if error.code == ERR_NOT_FOUND
                    || error
                        .data
                        .as_ref()
                        .is_some_and(|data| data["reason"] == "not_found") =>
            {
                held.take_if(|known| known == own);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

impl FarBlock {
    pub(super) fn show(
        machine: &Arc<Machine>,
        request: FarRequest,
        (surface, workspace): (u64, OwnWorkspace),
        saved: OnceLock<u64>,
    ) -> Arc<Self> {
        machine.live_blocks.fetch_add(1, Ordering::AcqRel);
        let block = Arc::new(Self {
            machine: Arc::clone(machine),
            request,
            place: Mutex::new(BlockPlace {
                surface,
                workspace,
                lost: false,
            }),
            saved,
        });
        lock(&machine.blocks).push(Arc::downgrade(&block));
        block
    }

    pub(super) fn surface(&self) -> u64 {
        lock(&self.place).surface
    }

    pub(super) fn place(&self) -> Option<(u64, OwnWorkspace)> {
        let place = lock(&self.place);
        (!place.lost).then(|| (place.surface, place.workspace.clone()))
    }

    pub(super) fn lose(&self) {
        if std::mem::replace(&mut lock(&self.place).lost, true) {
            return;
        }
        if let Some(local) = self.saved.get() {
            self.machine.tell_it_is_lost(LostRemote::Surface(*local));
        }
    }

    pub(super) fn moves_to(&self, surface: u64, workspace: OwnWorkspace) {
        let lost = {
            let mut place = lock(&self.place);
            place.workspace = workspace.clone();
            std::mem::replace(&mut place.surface, surface)
        };
        self.machine.runs.forget(lost);
        self.machine.learn_run(surface);
        log::info!(
            "paneflow-host: {} no longer has the surface {lost}, and has a new one in its place",
            self.machine.label
        );
        if !self.keeps_its_record() {
            self.machine.close_block(surface, &workspace, None);
        }
    }

    fn keeps_its_record(&self) -> bool {
        let Some(host) = self.machine.host.upgrade() else {
            return true;
        };
        let _records = lock(&host.machines().block_records);
        let Some(local) = self.saved.get() else {
            return true;
        };
        let is_closing = match read(&path(host.home(), *local)) {
            Ok(saved) => saved.closing || saved.left_there,
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if is_closing {
            return false;
        }
        if let Err(error) = self.write_binding(host.home(), *local) {
            log::warn!("paneflow-host: cannot record the new remote surface {local}: {error}");
        }
        true
    }

    pub fn save_binding(&self, local_surface: u64) -> io::Result<()> {
        let host = self
            .machine
            .host
            .upgrade()
            .ok_or_else(|| io::Error::other("the local server stopped"))?;
        let _records = lock(&host.machines().block_records);
        self.write_binding(host.home(), local_surface)?;
        let _ = self.saved.set(local_surface);
        Ok(())
    }

    fn write_binding(&self, home: &Path, local_surface: u64) -> io::Result<()> {
        let machine = self
            .machine
            .host_id()
            .ok_or_else(|| io::Error::other("the other server did not give its identity"))?;
        let place = lock(&self.place);
        let saved = Record {
            host: self.machine.record.clone(),
            machine,
            surface: place.surface,
            workspace: place.workspace.clone(),
            variant: self.request.variant.clone(),
            options: self.request.options.clone(),
            label: self.request.label.clone(),
            closing: false,
            left_there: false,
        };
        drop(place);
        write(&path(home, local_surface), &saved)
    }
}

impl SessionHost {
    pub fn saved_remote_surfaces(&self) -> Vec<(u64, String, String)> {
        records(self.home())
            .filter(|(_, _, saved)| !saved.closing)
            .map(|(surface, _, saved)| (surface, saved.host, saved.variant))
            .collect()
    }

    pub fn queue_saved_block_close(&self, surface: u64, expected_host: &str) -> io::Result<()> {
        let path = path(self.home(), surface);
        let records = lock(&self.machines().block_records);
        let mut saved = match read(&path) {
            Ok(saved) if saved.host == expected_host => saved,
            Ok(_) => {
                return Err(io::Error::other(
                    "the saved surface belongs to a different host",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if saved.left_there {
            return std::fs::remove_file(&path);
        }
        if !saved.closing {
            saved.closing = true;
            write(&path, &saved)?;
        }
        drop(records);
        self.resume_remote_closures();
        Ok(())
    }

    pub(super) fn leave_blocks_on(&self, server: &str) -> io::Result<()> {
        let _records = lock(&self.machines().block_records);
        let mut left = Ok(());
        for path in super::records::saved_in(&directory(self.home()))? {
            left = left.and(leave(&path, read(&path), write, |record| {
                let is_left = record.host == server;
                record.left_there |= is_left;
                is_left.then_some(record.closing)
            }));
        }
        left
    }

    fn machine_for_block(&self, host: &Host, saved: &Record) -> Result<Arc<Machine>, FarError> {
        let machine = self.machines().reach(host, self.home())?;
        if machine.host_id().as_deref() != Some(saved.machine.as_str()) {
            return Err(FarError::invalid(
                "the saved name now points to a different machine",
            ));
        }
        Ok(machine)
    }

    pub fn restore_remote_surface(
        &self,
        local_surface: u64,
        expected_host: &str,
        expected_variant: &str,
    ) -> Result<(Arc<FarBlock>, FarVariant), FarError> {
        let path = path(self.home(), local_surface);
        let mut saved = read(&path).map_err(|error| {
            FarError::invalid(format!("the saved remote surface cannot be read: {error}"))
        })?;
        if saved.closing || saved.host != expected_host || saved.variant != expected_variant {
            return Err(FarError::invalid(
                "the saved remote surface no longer matches the workspace",
            ));
        }
        if saved.left_there {
            return Err(FarError::not_found("its server was taken off the list"));
        }
        let host = self.listed_server(&saved.host)?;
        let machine = self.machines().reach(&host, self.home())?;
        machine.settle()?;
        let opening = Opening::on(&machine);
        let found = if machine.host_id().as_deref() == Some(saved.machine.as_str()) {
            saved.describe(&machine)
        } else {
            Err(FarError::not_found("this is another machine"))
        };
        let described = match found {
            Err(error) if error.says_it_is_gone() => {
                saved.create_again(&machine)?;
                let records = lock(&self.machines().block_records);
                let kept = read(&path).and_then(|now| {
                    if now.closing || now.left_there {
                        return Err(io::Error::other("it is already closing"));
                    }
                    write(&path, &saved)
                });
                drop(records);
                if let Err(error) = kept {
                    machine.close_block(saved.surface, &saved.workspace, None);
                    return Err(FarError::invalid(format!(
                        "the new remote surface cannot be saved: {error}"
                    )));
                }
                saved.describe(&machine)?
            }
            found => found?,
        };
        if !described.surface.live {
            return Err(FarError::unreachable(
                "the other server has not started the saved surface",
            ));
        }
        if let Some(run) = described.run {
            machine.runs.learned(saved.surface, run);
        }
        let request = FarRequest {
            variant: saved.variant.clone(),
            options: saved.options,
            label: saved.label,
        };
        let block = FarBlock::show(
            &machine,
            request,
            (saved.surface, saved.workspace),
            OnceLock::from(local_surface),
        );
        drop(opening);
        let variant = FarVariant {
            variant: saved.variant,
            ui: described.surface.ui,
            drag: described.surface.drag,
            drop: described.surface.drop,
            api: described.api,
        };
        Ok((block, variant))
    }

    pub(super) fn close_saved_remote_blocks(&self) -> bool {
        let mut pending = false;
        for (_, path, saved) in records(self.home()).filter(|(_, _, saved)| saved.closing) {
            if self.is_shutting_down() {
                break;
            }
            let host = match self.known_server(&saved.host) {
                Err(error) if error.code == paneflow_wire::ErrorCode::NotFound => {
                    pending |= std::fs::remove_file(path).is_err();
                    continue;
                }
                host => host,
            };
            let Some(machine) = host
                .ok()
                .and_then(|host| self.machine_for_block(&host, &saved).ok())
            else {
                pending = true;
                continue;
            };
            let closed = saved
                .describe(&machine)
                .and_then(|_| machine.call("surface.close", json!({"surface_id": saved.surface})));
            if matches!(closed, Err(error) if !matches!(error.code, ERR_NOT_FOUND | ERR_SURFACE_GONE))
            {
                pending = true;
                continue;
            }
            if machine.close_empty_workspace(&saved.workspace).is_err() {
                pending = true;
                continue;
            }
            pending |= std::fs::remove_file(path).is_err();
        }
        pending
    }
}
