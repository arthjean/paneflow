use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use paneflow_api::history::CLOSE_EMPTY_WORKSPACE_REVISION;
use paneflow_api::methods::surface_type::{Described, Placement};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::records::MAX_RECORD_BYTES;
use super::renewal::OwnWorkspace;
use super::{
    ERR_HOST_UNREACHABLE, ERR_NOT_FOUND, FarBlock, FarError, FarRequest, FarVariant, Machine,
    Opening, lock,
};
use crate::host::SessionHost;
use crate::protocol::ERR_SURFACE_GONE;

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
            || shown.workspace_id != self.workspace.id
            || shown.variant != self.variant
            || shown.placement != Placement::Detached
            || shown.session.is_some()
        {
            return Err(FarError::not_found(
                "the surface on the other server no longer matches the saved surface",
            ));
        }
        Ok(described)
    }

    fn create_again(&mut self, machine: &Machine) -> Result<(), FarError> {
        let refused = |error: FarError| {
            if error.code == ERR_HOST_UNREACHABLE {
                return error;
            }
            FarError::new(
                ERR_SURFACE_GONE,
                format!(
                    "{} no longer has this surface and cannot create it again: {}",
                    machine.label, error.message
                ),
            )
        };
        let request = FarRequest {
            variant: self.variant.clone(),
            options: self.options.clone(),
            label: self.label.clone(),
        };
        machine.prepare_a_renewal(Some(self.workspace.clone()))?;
        let (surface, workspace) = match machine.create_again(&request).map_err(refused)? {
            super::Placement::Block { surface, workspace } => (surface, workspace),
            super::Placement::Terminal(remote) => {
                machine.stop_terminal(&remote, false);
                return Err(refused(machine.unexpected("surface.create")));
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
    pub fn save_binding(
        &self,
        local_surface: u64,
        variant: &str,
        asked: &FarRequest,
    ) -> io::Result<()> {
        let host = self
            .host
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| io::Error::other("the local server stopped"))?;
        let machine = self
            .machine
            .host_id()
            .ok_or_else(|| io::Error::other("the other server did not give its identity"))?;
        let saved = Record {
            host: self.machine.record.clone(),
            machine,
            surface: self.surface,
            workspace: self.workspace.clone(),
            variant: variant.to_owned(),
            options: asked.options.clone(),
            label: asked.label.clone(),
            closing: false,
        };
        write(&path(host.home(), local_surface), &saved)?;
        let _ = self.saved.set(local_surface);
        Ok(())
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
        if !saved.closing {
            saved.closing = true;
            write(&path, &saved)?;
        }
        self.resume_remote_closures();
        Ok(())
    }

    fn machine_for_block(&self, saved: &Record) -> Result<std::sync::Arc<Machine>, FarError> {
        let host = self.control_shared().known_host(self.home(), &saved.host)?;
        let machine = self.machines().reach(&host, self.home())?;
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
    ) -> Result<(FarBlock, FarVariant), FarError> {
        let path = path(self.home(), local_surface);
        let mut saved = read(&path).map_err(|error| {
            FarError::invalid(format!("the saved remote surface cannot be read: {error}"))
        })?;
        if saved.closing || saved.host != expected_host || saved.variant != expected_variant {
            return Err(FarError::invalid(
                "the saved remote surface no longer matches the workspace",
            ));
        }
        let host = self.control_shared().known_host(self.home(), &saved.host)?;
        let machine = self.machines().reach(&host, self.home())?;
        let opening = Opening::on(&machine);
        let found = if machine.host_id().as_deref() == Some(saved.machine.as_str()) {
            saved.describe(&machine)
        } else {
            Err(FarError::not_found("this is another machine"))
        };
        let described = match found {
            Err(error) if error.says_it_is_gone() => {
                saved.create_again(&machine)?;
                let kept = read(&path).and_then(|now| {
                    if now.closing {
                        return Err(io::Error::other("it is already closing"));
                    }
                    write(&path, &saved)
                });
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
        machine.live_blocks.fetch_add(1, Ordering::AcqRel);
        drop(opening);
        if let Some(run) = described.run {
            machine.runs.learned(saved.surface, run);
        }
        let block = FarBlock {
            found_on: AtomicU64::new(machine.link.connections()),
            machine,
            surface: saved.surface,
            workspace: saved.workspace,
            host: OnceLock::from(self.weak_self()),
            saved: OnceLock::from(local_surface),
        };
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
            let Ok(machine) = self.machine_for_block(&saved) else {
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
