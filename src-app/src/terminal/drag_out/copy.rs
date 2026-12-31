use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use paneflow_files::{Budget, Destination, MOST_ENTRIES, ROOM_LEFT_FREE, Staged, Totals};
use paneflow_wire::bytes::EndCode;

use super::offer::{Announced, NO_CACHE, Offer, Offered};
use crate::terminal::file_drop::open_stream;

const KEPT_COPIES: Duration = Duration::from_secs(24 * 60 * 60);
const CONNECTION_LOST: &str = "The connection to the computer the drag came from was lost.";

impl Offer {
    pub(in crate::terminal) fn deliver(&self) -> Result<PathBuf, String> {
        let offered = self.offered().as_ref().map_err(Clone::clone)?;
        match self.announced() {
            Announced::Item {
                path,
                is_here: true,
                ..
            } => Ok(path),
            Announced::Item { path, .. } => self
                .copied
                .get_or_init(|| self.copy(offered, &path).map(|()| path))
                .clone(),
            Announced::Refused(reason) => Err(reason),
            Announced::Nothing | Announced::NotYet => Err("There is nothing to copy.".to_owned()),
        }
    }

    fn copy(&self, offered: &Offered, to: &Path) -> Result<(), String> {
        let item = offered.items.first().ok_or(CONNECTION_LOST)?;
        let name = item.name.as_deref().unwrap_or_default();
        let reference = item.reference.as_deref().ok_or_else(|| {
            format!("The pane the drag came from didn't offer “{name}” for copying.")
        })?;
        let folder = to.parent().ok_or(NO_CACHE)?;
        if let Some(copies) = folder.parent() {
            delete_old_copies(copies);
        }
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        let size = item.size.unwrap_or_default();
        let destination = Destination::find(folder, true, 1)
            .and_then(|place| place.named(name))
            .map_err(|problem| problem.message)?;
        destination
            .check(size, ROOM_LEFT_FREE, false)
            .map_err(|problem| problem.message)?;
        let share = Arc::new(Budget::default())
            .share()
            .map_err(|error| error.to_string())?;
        let staged = Staged::beside(destination, None, Arc::new(share))
            .map_err(|problem| problem.message)?;
        if offered.link.is_closed() {
            return Err(CONNECTION_LOST.to_owned());
        }
        let stream = open_stream(&offered.link, self.origin.surface, reference)?;
        stream.finish_writing();
        let announced = Totals {
            roots: 1,
            entries: MOST_ENTRIES,
            size,
        };
        let received = staged.receive(&stream, announced, ROOM_LEFT_FREE);
        let ended = stream.wait_for_the_end();
        let received = match (received, ended) {
            (Ok(received), EndCode::Ok) => received,
            (_, EndCode::Aborted | EndCode::ReconnectRequired) => {
                return Err(CONNECTION_LOST.to_owned());
            }
            (_, EndCode::SurfaceClosed) => {
                return Err("The pane the drag came from closed.".to_owned());
            }
            (Err(refusal), _) => return Err(refusal.to_string()),
            (Ok(_), _) => {
                return Err(format!(
                    "The computer the drag came from stopped sending “{name}”."
                ));
            }
        };
        if received.is_a_folder() != (item.kind == "directory") {
            return Err(format!("The host sent something else than “{name}”."));
        }
        if let Some(problem) = received.first_failure() {
            return Err(problem.message.clone());
        }
        received.place(false).map_err(|problem| problem.message)?;
        mark_what_came_from_elsewhere(to);
        Ok(())
    }
}

fn mark_what_came_from_elsewhere(path: &Path) {
    let Ok(told) = fs::symlink_metadata(path) else {
        return;
    };
    if told.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            mark_what_came_from_elsewhere(&entry.path());
        }
    } else if told.is_file()
        && let Err(error) = crate::remote_file::mark_as_foreign(path)
    {
        log::info!("mark of a dragged file: {error}");
    }
}

fn delete_old_copies(copies: &Path) {
    for entry in fs::read_dir(copies).into_iter().flatten().flatten() {
        let made = entry
            .metadata()
            .and_then(|told| told.created().or_else(|_| told.modified()));
        let is_old = made
            .ok()
            .and_then(|made| SystemTime::now().duration_since(made).ok())
            .is_some_and(|age| age > KEPT_COPIES);
        if is_old && let Err(error) = fs::remove_dir_all(entry.path()) {
            log::info!("old dragged copy {}: {error}", entry.path().display());
        }
    }
}
