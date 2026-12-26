use std::io::{BufReader, BufWriter, Write as _};
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use paneflow_api::methods::terminal_files::{DROP, Dropped, ItemToSend};
use paneflow_files::{Destination, Plan, Problem, Share, Staged, Totals};
use paneflow_wire::bytes::{ByteStream, EndCode};
use serde_json::Value;

use super::{ServeError, Service, refused};
use crate::surface_types::files::Transfer;

impl Service {
    pub(crate) fn receive_drop(
        &self,
        stream: &ByteStream,
        share: Share,
        destination: Destination,
        announced: Totals,
        folder: bool,
    ) -> EndCode {
        let received = Staged::beside(destination, Some(&self.journal), Arc::new(share))
            .map_err(|error| error.to_string())
            .and_then(|staged| {
                staged
                    .receive(stream, announced, self.left_free)
                    .map_err(|error| error.to_string())
            });
        if let Some(ended) = stream.ended() {
            return ended;
        }
        let placed = received.and_then(|received| {
            if received.is_a_folder() != folder {
                return Err("The copy has a different kind than the item".into());
            }
            received
                .park()
                .place_under_a_free_name()
                .map_err(|error| error.to_string())
        });
        match placed {
            Ok(_) => EndCode::Ok,
            Err(error) => {
                let _ = stream.write_all(error.as_bytes());
                EndCode::Policy
            }
        }
    }

    pub(super) fn take_drop(&self, items: &[Value], folder: &Path) -> Result<Dropped, ServeError> {
        let _local = paneflow_git::shares::refuse_indirect_shares(folder)
            .map_err(ServeError::invalid_params)?;
        let destination = Destination::find(folder, true, 1).map_err(refused)?;
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let Some(kind @ ("directory" | "file")) = item["kind"].as_str() else {
                continue;
            };
            if let Some(path) = item["path"].as_str().map(PathBuf::from) {
                if !path.is_absolute() {
                    return Err(ServeError::invalid_params(
                        "the item needs a full local path",
                    ));
                }
                local.push(path);
                continue;
            }
            let name = item["name"]
                .as_str()
                .ok_or_else(|| ServeError::invalid_params("the item needs a name"))?;
            paneflow_files::check_name(name).map_err(refused)?;
            let size = item["size"]
                .as_u64()
                .ok_or_else(|| ServeError::invalid_params("the item needs a size"))?;
            destination
                .check(size, self.left_free, false)
                .map_err(refused)?;
            let share = self
                .budget
                .share()
                .map_err(|failure| refused(failure.into()))?;
            remote.push((
                u32::try_from(index)
                    .map_err(|error| ServeError::invalid_params(error.to_string()))?,
                Transfer::Drop {
                    share,
                    destination: destination.named(name).map_err(refused)?,
                    announced: Totals {
                        roots: 1,
                        entries: paneflow_files::MOST_ENTRIES,
                        size,
                    },
                    folder: kind == "directory",
                },
            ));
        }
        if local.is_empty() && remote.is_empty() {
            return Err(ServeError::invalid_params(
                "the browser takes only files and folders",
            ));
        }
        for path in local {
            self.copy_into(&path, folder)?;
        }
        let mut send = Vec::new();
        for (item, transfer) in remote {
            let reference = format!("{DROP}{}", uuid::Uuid::new_v4());
            if let Err(failure) = self.transfers.wait(reference.clone(), DROP, transfer) {
                let mut table = self.transfers.table();
                for ItemToSend { reference, .. } in &send {
                    table.waiting.remove(reference);
                }
                return Err(failure);
            }
            send.push(ItemToSend { item, reference });
        }
        Ok(Dropped { send })
    }

    pub(super) fn copy_into(&self, source: &Path, folder: &Path) -> Result<(), ServeError> {
        let _local = paneflow_git::shares::refuse_indirect_shares(folder)
            .map_err(ServeError::invalid_params)?;
        let _source_local = paneflow_git::shares::refuse_indirect_shares(source)
            .map_err(ServeError::invalid_params)?;
        let bad = |error: std::io::Error, path: &str| refused(Problem::of(&error, path));
        let folder = folder
            .canonicalize()
            .map_err(|error| bad(error, &paneflow_files::shown(folder)))?;
        let source_folder = source
            .parent()
            .ok_or_else(|| ServeError::invalid_params("cannot drop a drive root"))?;
        let source_folder = source_folder
            .canonicalize()
            .map_err(|error| bad(error, &paneflow_files::shown(source_folder)))?;
        if source_folder == folder {
            return Ok(());
        }
        let resolved = source
            .canonicalize()
            .map_err(|error| bad(error, &paneflow_files::shown(source)))?;
        if folder.starts_with(&resolved) {
            return Err(ServeError::invalid_params(
                "cannot copy a folder into itself",
            ));
        }
        let deadline = Instant::now() + self.counts_for;
        let goes_on = || Instant::now() < deadline && !self.transfers.table().stopped;
        let share = self
            .budget
            .share()
            .map_err(|failure| refused(failure.into()))?;
        let plan = Plan::new(&[source.to_owned()], true, share, &goes_on).map_err(refused)?;
        let announced = plan.totals();
        let destination = Destination::find(&folder, true, 1).map_err(refused)?;
        destination
            .check(announced.size, self.left_free, false)
            .map_err(refused)?;
        let share = self
            .budget
            .share()
            .map_err(|failure| refused(failure.into()))?;
        let staged =
            Staged::beside(destination, Some(&self.journal), Arc::new(share)).map_err(refused)?;
        let (reader, writer) =
            std::io::pipe().map_err(|error| ServeError::internal(error.to_string()))?;
        let guarded = paneflow_git::shares::refused_on_another_thread();
        let received = std::thread::scope(|scope| {
            let packing = scope.spawn(move || {
                let _guard = guarded()?;
                let mut out = BufWriter::new(writer);
                plan.pack(&mut out)?;
                out.flush()
            });
            let received = staged
                .receive(BufReader::new(reader), announced, self.left_free)
                .map_err(|error| ServeError::invalid_params(error.to_string()));
            packing
                .join()
                .map_err(|_| ServeError::internal("file packer stopped"))?
                .map_err(|error| ServeError::internal(error.to_string()))?;
            received
        })?;
        received.park().place_under_a_free_name().map_err(refused)?;
        Ok(())
    }
}
