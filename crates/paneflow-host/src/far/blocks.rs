use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

use paneflow_api::history::CLOSE_EMPTY_WORKSPACE_REVISION;
use paneflow_api::methods::surface_type::{Described, Placement};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ERR_NOT_FOUND, FarBlock, FarError, FarVariant, Machine, lock};
use crate::host::SessionHost;
use crate::protocol::ERR_SURFACE_GONE;

const MAX_RECORD_BYTES: u64 = 8 * 1024;

#[derive(Deserialize, Serialize)]
struct Record {
    host: String,
    machine: String,
    surface: u64,
    workspace: u64,
    variant: String,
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
        let value = machine.call("surface.describe", json!({"surface_id": self.surface}))?;
        let described: Described =
            serde_json::from_value(value).map_err(|_| machine.unexpected("surface.describe"))?;
        let shown = &described.surface;
        if shown.surface_id != self.surface
            || shown.workspace_id != self.workspace
            || shown.variant != self.variant
            || shown.placement != Placement::Detached
            || shown.session.is_some()
        {
            return Err(FarError::invalid(
                "the surface on the other server no longer matches the saved surface",
            ));
        }
        Ok(described)
    }

    fn close_empty_workspace(&self, machine: &Machine) -> Result<(), FarError> {
        if machine.revision < CLOSE_EMPTY_WORKSPACE_REVISION {
            return Ok(());
        }
        let mut held = lock(&machine.workspace);
        let op = json!({"op": "close_empty_workspace", "workspace": self.workspace});
        match machine.call("layout.apply", json!({"ops": [op]})) {
            Ok(_) => Ok(()),
            Err(error)
                if error.code == ERR_NOT_FOUND
                    || error
                        .data
                        .as_ref()
                        .is_some_and(|data| data["reason"] == "not_found") =>
            {
                if *held == Some(self.workspace) {
                    *held = None;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

impl FarBlock {
    pub fn save_binding(&self, local_surface: u64, variant: &str) -> io::Result<()> {
        let host = self
            .host
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| io::Error::other("the local server stopped"))?;
        let machine = self
            .machine
            .host_id
            .clone()
            .ok_or_else(|| io::Error::other("the other server did not give its identity"))?;
        let saved = Record {
            host: self.machine.record.clone(),
            machine,
            surface: self.surface,
            workspace: self.workspace,
            variant: variant.to_owned(),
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
        if machine.host_id.as_deref() != Some(saved.machine.as_str()) {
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
        let saved = read(&path(self.home(), local_surface)).map_err(|error| {
            FarError::invalid(format!("the saved remote surface cannot be read: {error}"))
        })?;
        if saved.closing || saved.host != expected_host || saved.variant != expected_variant {
            return Err(FarError::invalid(
                "the saved remote surface no longer matches the workspace",
            ));
        }
        let machine = self.machine_for_block(&saved)?;
        let described = saved.describe(&machine).map_err(|error| {
            if error.code == ERR_NOT_FOUND {
                FarError::new(
                    ERR_SURFACE_GONE,
                    format!("this surface was closed on {}", machine.label),
                )
            } else {
                error
            }
        })?;
        if !described.surface.live {
            return Err(FarError::unreachable(
                "the other server has not started the saved surface",
            ));
        }
        machine.live_blocks.fetch_add(1, Ordering::AcqRel);
        if let Some(run) = described.run {
            machine.runs.learned(saved.surface, run);
        }
        let block = FarBlock {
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
            if saved.close_empty_workspace(&machine).is_err() {
                pending = true;
                continue;
            }
            pending |= std::fs::remove_file(path).is_err();
        }
        pending
    }
}
