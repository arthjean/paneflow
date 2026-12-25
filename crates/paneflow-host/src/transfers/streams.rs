use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::terminal_files::{DOWNLOAD, DroppedKind};
use paneflow_files::{Destination, MOST_ENTRIES, Problem, Refusal, Share, Staged, Totals, Working};
use paneflow_home::held::{Folder, NewFile};
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream, EndCode, StreamLink};

use super::{BatchKey, Ended, Expected, Slot, TransferLimits, Transfers, finish, stop};
use crate::far::Far;
use crate::host::SessionHost;
use crate::worker_lane::SurfaceStream;

const CHUNK: usize = 64 * 1024;
const ROOM_CHECK: u64 = 16 * 1024 * 1024;
const REASON_SENT_WITHIN: Duration = Duration::from_secs(2);
const REASON_LOOK: Duration = Duration::from_millis(10);

impl From<Refusal> for Ended {
    fn from(refusal: Refusal) -> Self {
        let code = match refusal {
            Refusal::Broken(_) => EndCode::Policy,
            Refusal::NoSpace(_) | Refusal::NoMemory(_) => EndCode::ResourceExhausted,
            Refusal::Cut(_) => EndCode::Aborted,
            Refusal::Failed(_) => EndCode::Internal,
        };
        Self::new(code, refusal.to_string())
    }
}

fn cut(error: &io::Error) -> Ended {
    Ended::new(EndCode::Aborted, format!("the stream was cut: {error}"))
}

fn not_written(error: &io::Error, name: &str) -> Ended {
    Problem::of(error, name).into()
}

fn end(bytes: &ByteStream, link: &StreamLink, tells: bool, ended: Result<(), Ended>) {
    let Err(ended) = ended else {
        return bytes.end(EndCode::Ok);
    };
    log::info!(
        "paneflow-host: a file of a terminal ended early: {}",
        ended.why
    );
    bytes.stop_reading();
    if tells && bytes.ended().is_none() && bytes.write_all(ended.why.as_bytes()).is_ok() {
        bytes.finish_writing();
        let until = Instant::now() + REASON_SENT_WITHIN;
        while link.held() > 0 && link.is_connected() && Instant::now() < until {
            std::thread::sleep(REASON_LOOK);
        }
    }
    bytes.end(ended.code);
}

impl Transfers {
    pub(crate) fn serve(
        host: &Arc<SessionHost>,
        surface: u64,
        link: &StreamLink,
        stream: SurfaceStream,
    ) -> Result<(), SurfaceStream> {
        let transfers = host.transfers();
        let mut table = transfers.table();
        let waits_here = table
            .waiting
            .get(&stream.reference)
            .is_some_and(|waiting| waiting.is_for(surface, &stream.client_id));
        if !waits_here {
            return Err(stream);
        }
        if stream.subprotocol != BYTES_SUBPROTOCOL {
            stream.bytes.end(EndCode::SubprotocolNotSupported);
            return Ok(());
        }
        let Some(waiting) = table.waiting.remove(&stream.reference) else {
            return Err(stream);
        };
        let bytes = Arc::new(stream.bytes);
        if let Some(batch) = waiting
            .expected
            .batch()
            .and_then(|key| table.batches.get_mut(key))
        {
            batch.running.push(Arc::downgrade(&bytes));
        }
        drop(table);
        let spawned = std::thread::Builder::new()
            .name("paneflow-transfer".into())
            .spawn({
                let (host, bytes, link) = (Arc::clone(host), Arc::clone(&bytes), link.clone());
                let key = waiting.expected.batch().cloned();
                let tells = !stream.reference.starts_with(DOWNLOAD);
                move || {
                    let ended = run(&host, waiting.expected, &bytes);
                    if let (Err(ended), Some(key)) = (&ended, &key) {
                        abandon(&host, key, &bytes, ended);
                    }
                    end(&bytes, &link, tells, ended);
                }
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-host: a file stream cannot run: {error}");
            bytes.end(EndCode::ResourceExhausted);
        }
        Ok(())
    }
}

fn abandon(host: &SessionHost, key: &BatchKey, bytes: &Arc<ByteStream>, ended: &Ended) {
    let batch = host.transfers().table().end_batch(key);
    if let Some(mut batch) = batch {
        let this = Arc::downgrade(bytes);
        batch.running.retain(|stream| !Weak::ptr_eq(stream, &this));
        log::info!(
            "paneflow-host: files of a terminal are dropped: {}",
            ended.why
        );
        stop(batch, EndCode::Aborted);
    }
}

fn run(host: &Arc<SessionHost>, expected: Expected, bytes: &Arc<ByteStream>) -> Result<(), Ended> {
    match expected {
        Expected::Upload {
            batch,
            index,
            name,
            size,
        } => {
            let place = folder_of(host, &batch)?;
            let _working = working(&place.share, CHUNK)?;
            let path = receive_file(
                &place.folder,
                &name,
                size,
                bytes,
                &host.transfers().limits(),
            )?;
            arrived(host, &batch, index, Slot::Here(path), bytes)
        }
        Expected::Item {
            batch,
            index,
            name,
            size,
            kind,
        } => {
            let received = receive_item(host, &batch, &name, size, kind, bytes)?;
            arrived(
                host,
                &batch,
                index,
                Slot::Staged(Box::new(received.park())),
                bytes,
            )
        }
        Expected::File {
            file,
            size,
            share: _held,
        } => send_file(file, size, bytes),
        Expected::Far {
            far,
            reference,
            share,
        } => {
            let _working = working(&share, 2 * CHUNK)?;
            relay(&far, &reference, bytes)
        }
    }
}

fn working(share: &Share, bytes: usize) -> Result<Working, Ended> {
    Working::on(share, bytes).map_err(|full| Problem::from(full).into())
}

struct PlaceOf {
    folder: PathBuf,
    is_kept: bool,
    share: Arc<Share>,
    into: Option<Arc<Destination>>,
    _held: Option<Arc<super::kept::KeptFolder>>,
}

fn batch_ended() -> Ended {
    Ended::new(EndCode::Aborted, "the rest of the files was given up")
}

fn folder_of(host: &SessionHost, key: &BatchKey) -> Result<PlaceOf, Ended> {
    let table = host.transfers().table();
    let batch = table.batches.get(key).ok_or_else(batch_ended)?;
    let held = match &batch.place {
        super::Place::Kept(kept) => Some(Arc::clone(kept)),
        super::Place::Shell(_) => None,
    };
    Ok(PlaceOf {
        folder: batch.place.folder().to_path_buf(),
        is_kept: held.is_some(),
        share: Arc::clone(&batch.share),
        into: batch.into.clone(),
        _held: held,
    })
}

fn arrived(
    host: &Arc<SessionHost>,
    key: &BatchKey,
    index: usize,
    slot: Slot,
    bytes: &ByteStream,
) -> Result<(), Ended> {
    if let Some(code) = bytes.ended() {
        return Err(Ended::new(code, "the stream was cut"));
    }
    let whole = {
        let mut table = host.transfers().table();
        let batch = table.batches.get_mut(key).ok_or_else(batch_ended)?;
        batch.slots[index] = slot;
        batch.until = Instant::now() + host.transfers().limits().waits;
        if batch.is_whole() {
            table.end_batch(key)
        } else {
            None
        }
    };
    whole.map_or(Ok(()), |batch| finish(host, batch))
}

fn create(folder: &Folder, name: &str) -> io::Result<(NewFile, String)> {
    let mut number = 1;
    loop {
        let free = paneflow_files::numbered(name, number, false);
        match folder.new_private_file(OsStr::new(&free)) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 10_000 => {
                number += 1;
            }
            made => return made.map(|file| (file, free)),
        }
    }
}

fn receive_file(
    folder: &Path,
    name: &str,
    size: u64,
    bytes: &ByteStream,
    limits: &TransferLimits,
) -> Result<PathBuf, Ended> {
    let opened = Folder::to_write_in(folder)
        .and_then(|opened| opened.ok_or_else(|| io::Error::other("the folder changed")))
        .map_err(|error| not_written(&error, name))?;
    let (file, free) = create(&opened, name).map_err(|error| not_written(&error, name))?;
    let place = Destination::find(folder, true, 1)?;
    let mut buffer = vec![0; CHUNK];
    let mut written = 0;
    loop {
        let read = bytes.read(&mut buffer).map_err(|error| cut(&error))?;
        if read == 0 {
            break;
        }
        let count = read as u64;
        if written + count > size {
            return Err(Ended::new(
                EndCode::Policy,
                format!("{name:?} has more than the {size} bytes announced"),
            ));
        }
        file.file()
            .write_all(&buffer[..read])
            .map_err(|error| not_written(&error, name))?;
        if (written + count) / ROOM_CHECK > written / ROOM_CHECK {
            place.check(0, limits.left_free, false)?;
        }
        written += count;
    }
    if written < size {
        return Err(Ended::new(
            EndCode::Policy,
            format!("{name:?} has {written} bytes, and {size} were announced"),
        ));
    }
    Ok(folder.join(free))
}

fn receive_item(
    host: &SessionHost,
    key: &BatchKey,
    name: &str,
    size: u64,
    kind: DroppedKind,
    bytes: &ByteStream,
) -> Result<paneflow_files::Received, Ended> {
    let transfers = host.transfers();
    let limits = transfers.limits();
    let place = folder_of(host, key)?;
    let _working = working(&place.share, Working::TO_RECEIVE)?;
    let destination = place.into.as_ref().ok_or_else(batch_ended)?.named(name)?;
    let received = Staged::beside(destination, Some(&transfers.journal), place.share)?
        .with_files_up_to(place.is_kept.then_some(limits.file))
        .receive(
            bytes,
            Totals {
                roots: 1,
                entries: MOST_ENTRIES,
                size,
            },
            limits.left_free,
        )?;
    if let Some(problem) = received.first_failure() {
        return Err(problem.clone().into());
    }
    if received.failed() > 0 || received.is_a_folder() != (kind == DroppedKind::Directory) {
        return Err(Ended::new(
            EndCode::Policy,
            format!("the tar of {name:?} does not hold the item that was announced"),
        ));
    }
    Ok(received)
}

fn send_file(mut file: std::fs::File, size: u64, bytes: &ByteStream) -> Result<(), Ended> {
    let mut left = size;
    let mut buffer = vec![0; CHUNK];
    while left > 0 {
        let most = usize::try_from(left).unwrap_or(CHUNK).min(CHUNK);
        let count = match file.read(&mut buffer[..most]) {
            Ok(0) => {
                return Err(Ended::new(
                    EndCode::Internal,
                    "the file was cut while it was read",
                ));
            }
            Err(error) => return Err(Ended::new(EndCode::Internal, error.to_string())),
            Ok(count) => count,
        };
        bytes
            .write_all(&buffer[..count])
            .map_err(|error| cut(&error))?;
        left -= count as u64;
    }
    Ok(())
}

fn copy(from: &ByteStream, to: &ByteStream) -> io::Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        match from.read(&mut buffer)? {
            0 => return Ok(()),
            count => to.write_all(&buffer[..count])?,
        }
    }
}

struct StopsReading<'a>(&'a ByteStream);

impl Drop for StopsReading<'_> {
    fn drop(&mut self) {
        self.0.stop_reading();
    }
}

fn relay(far: &Far, reference: &str, near: &Arc<ByteStream>) -> Result<(), Ended> {
    let there = far
        .open_bytes(reference)
        .map_err(|error| Ended::new(EndCode::Internal, error.message))?;
    let there = Arc::new(there);
    std::thread::scope(|scope| {
        let _stops = StopsReading(near);
        std::thread::Builder::new()
            .name("paneflow-transfer-relay".into())
            .spawn_scoped(scope, || match copy(near, &there) {
                Ok(()) => there.finish_writing(),
                Err(_) if near.ended().is_some() => there.end(EndCode::Aborted),
                Err(_) => {}
            })
            .map_err(|error| Ended::new(EndCode::ResourceExhausted, error.to_string()))?;
        if reference.starts_with(DOWNLOAD) {
            if let Err(error) = copy(&there, near)
                && near.ended().is_some()
            {
                there.end(EndCode::Aborted);
                return Err(cut(&error));
            }
            return match there.wait_for_the_end() {
                EndCode::Ok => Ok(()),
                code => Err(Ended::new(code, "")),
            };
        }
        let mut told = Vec::new();
        let _ = (&*there)
            .take(crate::far::LONGEST_REASON)
            .read_to_end(&mut told);
        match there.wait_for_the_end() {
            EndCode::Ok => Ok(()),
            code => Err(Ended::new(
                code,
                crate::far::told(&String::from_utf8_lossy(&told)),
            )),
        }
    })
}
