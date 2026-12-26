use std::io::{BufReader, BufWriter, Write as _};
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use paneflow_api::methods::terminal_files::{DROP, Dropped, ItemToSend, MOST_ITEMS_DROPPED};
use paneflow_files::{Destination, Parked, Plan, Problem, Staged, Totals};
use paneflow_wire::bytes::{ByteStream, EndCode};
use serde_json::Value;

use super::{ServeError, Service, refused};
use crate::surface_types::files::{REF_LASTS, Transfer, Waiting};

struct DropBatch {
    pending: usize,
    staged: Vec<Parked>,
}

pub(in crate::surface_types::files) struct IncomingDrop {
    batch: Arc<Mutex<Option<DropBatch>>>,
    destination: Destination,
    announced: Totals,
    folder: bool,
}

fn place_all(staged: impl IntoIterator<Item = Parked>) -> Result<(), Problem> {
    for (count, item) in staged.into_iter().enumerate() {
        if let Err(mut problem) = item.place_under_a_free_name() {
            if count > 0 {
                let copied = if count == 1 {
                    "1 entry was".to_owned()
                } else {
                    format!("{count} entries were")
                };
                problem.message = format!("{copied} already copied. {}", problem.message);
            }
            return Err(problem);
        }
    }
    Ok(())
}

impl Service {
    pub(in crate::surface_types::files) fn receive_drop(
        &self,
        stream: &ByteStream,
        drop: IncomingDrop,
    ) -> EndCode {
        let received = (|| {
            let share = Arc::new(self.budget.share().map_err(|error| error.to_string())?);
            let staged = Staged::beside(drop.destination, Some(&self.journal), share)
                .map_err(|error| error.to_string())?;
            let received = staged
                .receive(stream, drop.announced, self.left_free)
                .map_err(|error| error.to_string())?;
            if received.is_a_folder() != drop.folder {
                return Err("The copy has a different kind than the item".to_owned());
            }
            if let Some(problem) = received.first_failure() {
                return Err(problem.to_string());
            }
            Ok(received.park())
        })();
        let ended = stream.ended();
        let placed = {
            let mut slot = super::lock(&drop.batch);
            if ended.is_some() || received.is_err() {
                *slot = None;
            }
            match (slot.as_mut(), received) {
                (_, Err(error)) => Err(error),
                (Some(batch), Ok(staged)) => {
                    batch.pending -= 1;
                    batch.staged.push(staged);
                    if batch.pending == 0 {
                        let staged = std::mem::take(&mut batch.staged);
                        *slot = None;
                        place_all(staged).map_err(|error| error.to_string())
                    } else {
                        Ok(())
                    }
                }
                (None, Ok(_)) => Err("The rest of the files were given up".into()),
            }
        };
        if ended.is_some() || placed.is_err() {
            self.transfers.table().waiting.retain(|_, waiting| {
                !matches!(&waiting.transfer, Transfer::Drop(item) if Arc::ptr_eq(&drop.batch, &item.batch))
            });
        }
        ended.unwrap_or_else(|| match placed {
            Ok(()) => EndCode::Ok,
            Err(error) => {
                let _ = stream.write_all(error.as_bytes());
                EndCode::Policy
            }
        })
    }

    pub(super) fn take_drop(&self, items: &[Value], folder: &Path) -> Result<Dropped, ServeError> {
        let _local = paneflow_git::shares::refuse_indirect_shares(folder)
            .map_err(ServeError::invalid_params)?;
        let destination = Destination::find(folder, true, 1).map_err(refused)?;
        if items.len() > MOST_ITEMS_DROPPED {
            return Err(ServeError::invalid_params(format!(
                "Drop at most {MOST_ITEMS_DROPPED} items at a time."
            )));
        }
        let mut local = Vec::new();
        let mut remote = Vec::new();
        let mut size_total = 0u64;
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
            size_total = size_total
                .checked_add(size)
                .ok_or_else(|| ServeError::invalid_params("The drop is too large."))?;
            remote.push((
                index,
                destination.named(name).map_err(refused)?,
                size,
                kind == "directory",
            ));
        }
        if local.is_empty() && remote.is_empty() {
            return Err(ServeError::invalid_params(
                "the browser takes only files and folders",
            ));
        }
        destination
            .check(size_total, self.left_free, false)
            .map_err(refused)?;
        let mut staged = Vec::with_capacity(local.len() + remote.len());
        for path in local {
            staged.extend(self.stage_local(&path, folder)?);
        }
        if remote.is_empty() {
            place_all(staged).map_err(refused)?;
            return Ok(Dropped { send: Vec::new() });
        }
        let batch = Arc::new(Mutex::new(Some(DropBatch {
            pending: remote.len(),
            staged,
        })));
        let mut table = self.transfers.table();
        let now = Instant::now();
        table.waiting.retain(|_, waiting| waiting.until > now);
        if table.stopped
            || table
                .waiting
                .values()
                .filter(|waiting| matches!(waiting.transfer, Transfer::Drop(_)))
                .count()
                + remote.len()
                > MOST_ITEMS_DROPPED
        {
            return Err(ServeError::internal(
                "The browser cannot receive another drop now.",
            ));
        }
        let mut send = Vec::with_capacity(remote.len());
        for (index, destination, size, folder) in remote {
            let reference = format!("{DROP}{}", uuid::Uuid::new_v4());
            let item = u32::try_from(index)
                .map_err(|error| ServeError::invalid_params(error.to_string()))?;
            let transfer = Transfer::Drop(IncomingDrop {
                batch: Arc::clone(&batch),
                destination,
                announced: Totals {
                    roots: 1,
                    entries: paneflow_files::MOST_ENTRIES,
                    size,
                },
                folder,
            });
            table.waiting.insert(
                reference.clone(),
                Waiting {
                    until: now + REF_LASTS,
                    transfer,
                },
            );
            send.push(ItemToSend { item, reference });
        }
        self.transfers.start_expiry(&mut table);
        Ok(Dropped { send })
    }

    fn stage_local(&self, source: &Path, folder: &Path) -> Result<Option<Parked>, ServeError> {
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
            return Ok(None);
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
        if let Some(problem) = received.first_failure() {
            return Err(refused(problem.clone()));
        }
        Ok(Some(received.park()))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use paneflow_files::Budget;

    use super::*;

    fn stage(paths: &[PathBuf], destination: &Path) -> Parked {
        let budget = Arc::<Budget>::default();
        let plan = Plan::new(paths, true, budget.share().unwrap(), &|| true).unwrap();
        let mut archive = Vec::new();
        plan.pack(&mut archive).unwrap();
        let target = Destination::find(destination, true, plan.totals().roots).unwrap();
        Staged::beside(target, None, Arc::new(budget.share().unwrap()))
            .unwrap()
            .receive(archive.as_slice(), plan.totals(), 0)
            .unwrap()
            .park()
    }

    #[test]
    fn an_editor_save_survives_a_later_placement_error() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let input = |name| {
            let path = source.path().join(name);
            fs::write(&path, "original copy").unwrap();
            path
        };
        let first = stage(&[input("draft.txt")], destination.path());
        let second = stage(&[input("a.txt"), input("b.txt")], destination.path());
        let draft = destination.path().join("draft.txt");
        let save = || {
            assert_eq!(fs::read_to_string(&draft).unwrap(), "original copy");
            let replacement = destination.path().join("editor-save.tmp");
            fs::write(&replacement, "editor's new content").unwrap();
            fs::rename(replacement, &draft).unwrap();
            second
        };
        let error =
            place_all(std::iter::once(first).chain(std::iter::once_with(save))).unwrap_err();
        assert_eq!(fs::read_to_string(&draft).unwrap(), "editor's new content");
        assert!(
            error.message.contains("1 entry was already copied"),
            "{error}"
        );
        assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 1);
    }
}
