use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SendError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use paneflow_home::held::Folder;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use zeroize::Zeroizing;

pub(crate) const FOLDER: &str = "asleep";
const EXTENSION: &str = ".sleep";
const NAME_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
const MAGIC: [u8; 8] = *b"PFSLEEP1";
const CHUNK_BYTES: usize = 64 * 1024;
const HEADER_BYTES: usize = MAGIC.len() + 4;
const TAG_BYTES: usize = 16;

type Job = Box<dyn FnOnce() + Send>;

enum Order {
    Next(Job),
    At(Instant, Job),
}

pub(crate) struct SleepRoom {
    folder: Arc<Folder>,
    jobs: Sender<Order>,
    taken: AtomicBool,
    #[cfg(test)]
    pub(crate) on_write: Mutex<Option<OnWrite>>,
    #[cfg(test)]
    pub(crate) on_written: Mutex<Option<OnWritten>>,
}

#[cfg(test)]
pub(crate) type OnWrite = Box<dyn FnMut(usize) -> io::Result<()> + Send>;

#[cfg(test)]
pub(crate) type OnWritten = Box<dyn FnMut(&SealedFile) + Send>;

pub(crate) struct Turn(Arc<SleepRoom>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.taken.store(false, Ordering::Release);
    }
}

impl std::fmt::Debug for SleepRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SleepRoom")
            .field("folder", &self.folder.path())
            .finish_non_exhaustive()
    }
}

impl PartialEq for SleepRoom {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for SleepRoom {}

impl SleepRoom {
    pub(crate) fn reserve(host_folder: &Path) -> io::Result<Arc<Self>> {
        let (folder, _) = Folder::led_to(host_folder)?.folder_or_new(OsStr::new(FOLDER))?;
        report_leftovers(&folder);
        let (jobs, todo) = channel();
        std::thread::Builder::new()
            .name("paneflow-host-sleep".into())
            .spawn(move || work(&todo))?;
        Ok(Arc::new(Self {
            folder: Arc::new(folder),
            jobs,
            taken: AtomicBool::new(false),
            #[cfg(test)]
            on_write: Mutex::new(None),
            #[cfg(test)]
            on_written: Mutex::new(None),
        }))
    }

    pub(crate) fn take_turn(self: &Arc<Self>) -> Option<Turn> {
        (!self.taken.swap(true, Ordering::AcqRel)).then(|| Turn(Arc::clone(self)))
    }

    pub(crate) fn later(&self, job: impl FnOnce() + Send + 'static) {
        if let Err(SendError(Order::Next(job))) = self.jobs.send(Order::Next(Box::new(job))) {
            job();
        }
    }

    pub(crate) fn at(&self, due: Instant, job: impl FnOnce() + Send + 'static) {
        let _ = self.jobs.send(Order::At(due, Box::new(job)));
    }

    pub(crate) fn empty_within(&self, patience: Duration) {
        let folder = Arc::clone(&self.folder);
        let (done, emptied) = channel();
        self.later(move || {
            report_leftovers(&folder);
            let _ = done.send(());
        });
        let _ = emptied.recv_timeout(patience);
    }

    pub(crate) fn seal(
        self: &Arc<Self>,
        content: &[u8],
        given_up: &AtomicBool,
    ) -> io::Result<SealedFile> {
        let mut name = [0; NAME_BYTES];
        let mut key = Zeroizing::new([0; KEY_BYTES]);
        getrandom::fill(&mut name).map_err(io::Error::other)?;
        getrandom::fill(key.as_mut_slice()).map_err(io::Error::other)?;
        let name: OsString = format!("{:032x}{EXTENSION}", u128::from_le_bytes(name)).into();
        let new = self.folder.new_private_file(&name)?;
        let mut sealed = SealedFile {
            room: Arc::clone(self),
            file: Mutex::new(None),
            name,
            key,
            content_bytes: content.len(),
            file_bytes: 0,
        };
        let out = Watched {
            out: BufWriter::new(new.file()),
            given_up,
            #[cfg(test)]
            room: self,
            #[cfg(test)]
            written: 0,
        };
        let sealing = SealingWriter::new(out, cipher(&sealed.key)?)?;
        let mut compressing = DeflateEncoder::new(sealing, Compression::fast());
        compressing.write_all(content)?;
        compressing.finish()?.finish()?;
        sealed.file_bytes = new.file().metadata()?.len();
        drop(new);
        *sealed
            .file
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(self.folder.file_to_delete(&sealed.name)?);
        #[cfg(test)]
        if let Some(on_written) = self.on_written.lock().expect("the hook").as_mut() {
            on_written(&sealed);
        }
        if !sealed.holds(content)? {
            return Err(io::Error::other("the file does not read back"));
        }
        Ok(sealed)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        self.folder.path()
    }
}

fn next_job(todo: &Receiver<Order>, waiting: &mut Vec<(Instant, Job)>) -> Option<Job> {
    loop {
        let first = (0..waiting.len()).min_by_key(|&index| waiting[index].0);
        let order = match first {
            Some(first) => {
                let left = waiting[first].0.saturating_duration_since(Instant::now());
                match todo.recv_timeout(left) {
                    Err(RecvTimeoutError::Timeout) => return Some(waiting.swap_remove(first).1),
                    Err(RecvTimeoutError::Disconnected) => return None,
                    Ok(order) => order,
                }
            }
            None => todo.recv().ok()?,
        };
        match order {
            Order::Next(job) => return Some(job),
            Order::At(due, job) => waiting.push((due, job)),
        }
    }
}

fn work(todo: &Receiver<Order>) {
    let mut waiting = Vec::new();
    while let Some(job) = next_job(todo, &mut waiting) {
        if catch_unwind(AssertUnwindSafe(job)).is_err() {
            log::error!("paneflow-host: a step of putting a terminal to sleep panicked");
        }
    }
}

fn is_ours(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_suffix(EXTENSION))
        .is_some_and(|name| {
            name.len() == 2 * NAME_BYTES && name.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

fn report_leftovers(folder: &Folder) {
    if let Err(error) = delete_files_of(folder) {
        log::warn!("paneflow-host: files of sleeping terminals remain: {error}");
    }
}

fn delete_files_of(folder: &Folder) -> io::Result<()> {
    let mut refused = None;
    for name in folder.names()?.iter().filter(|name| is_ours(name)) {
        match folder.delete_file(name) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => refused = Some(error),
            _ => {}
        }
    }
    refused.map_or(Ok(()), Err)
}

pub(crate) struct SealedFile {
    room: Arc<SleepRoom>,
    file: Mutex<Option<File>>,
    name: OsString,
    key: Zeroizing<[u8; KEY_BYTES]>,
    content_bytes: usize,
    file_bytes: u64,
}

impl Drop for SealedFile {
    fn drop(&mut self) {
        let folder = Arc::clone(&self.room.folder);
        let file = self.file.get_mut().unwrap_or_else(PoisonError::into_inner);
        let (name, file) = (std::mem::take(&mut self.name), file.take());
        self.room.later(move || {
            let deleted = match &file {
                Some(file) => folder.delete_opened(&name, file),
                None => folder.delete_file(&name),
            };
            if let Err(error) = deleted
                && error.kind() != io::ErrorKind::NotFound
            {
                log::warn!("paneflow-host: the file of a sleeping terminal remains: {error}");
            }
        });
    }
}

impl SealedFile {
    pub(crate) fn room(&self) -> &SleepRoom {
        &self.room
    }

    pub(crate) fn file_bytes(&self) -> u64 {
        self.file_bytes
    }

    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        let mut content = Vec::with_capacity(self.content_bytes);
        self.with_content(|opened| {
            opened
                .take(self.content_bytes as u64 + 1)
                .read_to_end(&mut content)
        })?;
        if content.len() == self.content_bytes {
            Ok(content)
        } else {
            Err(bad("it does not have its length"))
        }
    }

    fn holds(&self, content: &[u8]) -> io::Result<bool> {
        let mut rest = content;
        let mut read = vec![0; CHUNK_BYTES];
        self.with_content(|mut opened| {
            loop {
                let count = opened.read(&mut read)?;
                if count == 0 {
                    return Ok(rest.is_empty());
                }
                let Some(left) = rest.strip_prefix(&read[..count]) else {
                    return Ok(false);
                };
                rest = left;
            }
        })
    }

    fn with_content<T>(
        &self,
        act: impl FnOnce(DeflateDecoder<OpeningReader<'_>>) -> io::Result<T>,
    ) -> io::Result<T> {
        let file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = file.as_ref().ok_or_else(|| bad("it is not open"))?;
        file.seek(SeekFrom::Start(0))?;
        let mut found = [0; HEADER_BYTES];
        file.read_exact(&mut found)?;
        if found != header() || file.metadata()?.len() != self.file_bytes {
            return Err(bad("it is not the file that was written"));
        }
        act(DeflateDecoder::new(OpeningReader {
            file,
            left: self.file_bytes - HEADER_BYTES as u64,
            key: cipher(&self.key)?,
            chunk: Vec::new(),
            opened: 0..0,
            index: 0,
        }))
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> std::path::PathBuf {
        self.room.folder.path().join(&self.name)
    }

    #[cfg(test)]
    pub(crate) fn damage(&self) {
        let mut bytes = std::fs::read(self.path()).expect("the file");
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        std::fs::write(self.path(), bytes).expect("damaged");
    }
}

fn bad(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_owned())
}

fn header() -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..MAGIC.len()].copy_from_slice(&MAGIC);
    header[MAGIC.len()..].copy_from_slice(&(CHUNK_BYTES as u32).to_le_bytes());
    header
}

fn nonce(index: u32, last: bool) -> Nonce {
    let mut bytes = [0; 12];
    bytes[7..11].copy_from_slice(&index.to_be_bytes());
    bytes[11] = u8::from(last);
    Nonce::assume_unique_for_key(bytes)
}

fn cipher(key: &[u8; KEY_BYTES]) -> io::Result<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key)
        .map(LessSafeKey::new)
        .map_err(|_| io::Error::other("the cipher refused its key"))
}

struct Watched<'a, W> {
    out: W,
    given_up: &'a AtomicBool,
    #[cfg(test)]
    room: &'a SleepRoom,
    #[cfg(test)]
    written: usize,
}

impl<W: Write> Write for Watched<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.given_up.load(Ordering::Acquire) {
            return Err(io::Error::other("the terminal is in use again"));
        }
        #[cfg(test)]
        {
            let mut on_write = self
                .room
                .on_write
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(on_write) = on_write.as_mut() {
                on_write(self.written)?;
            }
            self.written += bytes.len();
        }
        self.out.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

struct SealingWriter<W: Write> {
    out: W,
    key: LessSafeKey,
    pending: Vec<u8>,
    index: u32,
}

impl<W: Write> SealingWriter<W> {
    fn new(mut out: W, key: LessSafeKey) -> io::Result<Self> {
        out.write_all(&header())?;
        Ok(Self {
            out,
            key,
            pending: Vec::with_capacity(CHUNK_BYTES + TAG_BYTES),
            index: 0,
        })
    }

    fn seal(&mut self, last: bool) -> io::Result<()> {
        self.key
            .seal_in_place_append_tag(
                nonce(self.index, last),
                Aad::from(header()),
                &mut self.pending,
            )
            .map_err(|_| io::Error::other("a part could not be encrypted"))?;
        let written = self.out.write_all(&self.pending);
        self.pending.clear();
        written?;
        self.index = self
            .index
            .checked_add(1)
            .ok_or_else(|| io::Error::other("the content is too long"))?;
        Ok(())
    }

    fn finish(mut self) -> io::Result<()> {
        self.seal(true)?;
        self.out.flush()
    }
}

impl<W: Write> Write for SealingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.pending.len() == CHUNK_BYTES {
            self.seal(false)?;
        }
        let taken = bytes.len().min(CHUNK_BYTES - self.pending.len());
        self.pending.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct OpeningReader<'a> {
    file: &'a File,
    left: u64,
    key: LessSafeKey,
    chunk: Vec<u8>,
    opened: std::ops::Range<usize>,
    index: u32,
}

impl OpeningReader<'_> {
    fn open_next(&mut self) -> io::Result<()> {
        let size = self.left.min((CHUNK_BYTES + TAG_BYTES) as u64);
        self.left -= size;
        self.chunk.resize(size as usize, 0);
        self.file.read_exact(&mut self.chunk)?;
        let opened = self
            .key
            .open_in_place(
                nonce(self.index, self.left == 0),
                Aad::from(header()),
                &mut self.chunk,
            )
            .map_err(|_| bad("it was changed"))?
            .len();
        self.opened = 0..opened;
        self.index = self
            .index
            .checked_add(1)
            .ok_or_else(|| bad("it is too long"))?;
        Ok(())
    }
}

impl Read for OpeningReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        while self.opened.is_empty() {
            if self.left == 0 {
                return Ok(0);
            }
            self.open_next()?;
        }
        let count = bytes.len().min(self.opened.len());
        let from = self.opened.start;
        bytes[..count].copy_from_slice(&self.chunk[from..from + count]);
        self.opened.start += count;
        Ok(count)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    static KEPT: AtomicBool = AtomicBool::new(false);

    pub(crate) fn files_in(folder: &Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(folder)
            .expect("the folder")
            .map(|entry| entry.expect("an entry").path())
            .collect()
    }

    fn finish_jobs(room: &SleepRoom) {
        let (done, finished) = channel();
        room.later(move || done.send(()).expect("a listener"));
        finished
            .recv_timeout(Duration::from_secs(60))
            .expect("the jobs finish");
    }

    fn holds(bytes: &[u8], needle: &[u8]) -> bool {
        bytes.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn a_file_hides_its_text_and_its_key_and_refuses_every_change() {
        let home = tempfile::tempdir().unwrap();
        let room = SleepRoom::reserve(home.path()).unwrap();
        for size in [0, 10, 70_000, 700_000] {
            let mut content = vec![0; size];
            getrandom::fill(&mut content).unwrap();
            content.extend_from_slice(b"WITNESS-TEXT-IN-THE-HISTORY");
            let sealed = room.seal(&content, &KEPT).unwrap();
            let good = std::fs::read(sealed.path()).unwrap();
            assert_eq!(good.len() as u64, sealed.file_bytes());
            assert!(!holds(&good, b"WITNESS"));
            for part in sealed.key.chunks(8) {
                assert!(!holds(&good, part), "the key is not in the file");
            }
            assert_eq!(sealed.read().unwrap(), content);
            let chunk = CHUNK_BYTES + TAG_BYTES;
            let mut changed = vec![
                Vec::new(),
                good[..good.len() - 1].to_vec(),
                good[..HEADER_BYTES].to_vec(),
                [good.as_slice(), b"x"].concat(),
            ];
            for at in [0, 9, HEADER_BYTES, good.len() / 2, good.len() - 1] {
                let mut flipped = good.clone();
                flipped[at] ^= 1;
                changed.push(flipped);
            }
            if good.len() > HEADER_BYTES + 2 * chunk {
                changed.push(good[..HEADER_BYTES + chunk].to_vec());
                let mut swapped = good.clone();
                let (first, second) = swapped[HEADER_BYTES..].split_at_mut(chunk);
                first.swap_with_slice(&mut second[..chunk]);
                changed.push(swapped);
            }
            for bytes in changed {
                std::fs::write(sealed.path(), bytes).unwrap();
                assert!(sealed.read().is_err());
            }
            let path = sealed.path();
            drop(sealed);
            finish_jobs(&room);
            assert!(!path.exists());
        }
    }

    #[test]
    fn two_files_with_one_content_share_no_key_and_no_bytes() {
        let home = tempfile::tempdir().unwrap();
        let room = SleepRoom::reserve(home.path()).unwrap();
        let [first, second] = [(); 2].map(|()| room.seal(b"the same", &KEPT).unwrap());
        assert_ne!(first.key, second.key);
        assert_ne!(
            std::fs::read(first.path()).unwrap()[HEADER_BYTES..],
            std::fs::read(second.path()).unwrap()[HEADER_BYTES..]
        );
    }

    #[test]
    fn a_start_deletes_the_files_a_crash_left_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let room = SleepRoom::reserve(home.path()).unwrap();
        let left = room.seal(b"left behind", &KEPT).unwrap();
        let (path, bytes) = (left.path(), std::fs::read(left.path()).unwrap());
        let name = path.file_name().unwrap().to_owned();
        drop(left);
        finish_jobs(&room);
        std::fs::write(&path, bytes).unwrap();
        let beside = home.path().join(&name);
        let notes = room.path().join("notes.sleep");
        let inside = room.path().join("a-folder").join(&name);
        std::fs::create_dir(inside.parent().unwrap()).unwrap();
        for kept in [&beside, &notes, &inside] {
            std::fs::write(kept, b"kept").unwrap();
        }
        drop(room);
        let again = SleepRoom::reserve(home.path()).unwrap();
        assert!(!again.path().join(&name).exists());
        for kept in [&beside, &notes, &inside] {
            assert_eq!(std::fs::read(kept).unwrap(), b"kept");
        }
    }

    #[test]
    fn a_leftover_that_cannot_be_deleted_does_not_turn_sleep_off() {
        let home = tempfile::tempdir().unwrap();
        let folder = SleepRoom::reserve(home.path()).unwrap().path().to_owned();
        let stuck = folder.join(format!("{:032x}{EXTENSION}", 7));
        std::fs::create_dir(&stuck).unwrap();
        let left = folder.join(format!("{:032x}{EXTENSION}", 8));
        std::fs::write(&left, b"left behind").unwrap();
        let room = SleepRoom::reserve(home.path()).expect("sleep still works");
        assert!(stuck.exists() && !left.exists());
        let sealed = room.seal(b"kept", &KEPT).unwrap();
        assert_eq!(sealed.read().unwrap(), b"kept");
    }

    #[test]
    fn a_folder_that_leads_elsewhere_is_never_cleaned() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let name = format!("{:032x}{EXTENSION}", 7);
        let kept = elsewhere.path().join(name);
        std::fs::write(&kept, b"kept").unwrap();
        let link = home.path().join(FOLDER);
        #[cfg(unix)]
        std::os::unix::fs::symlink(elsewhere.path(), &link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([&link, &elsewhere.path().to_path_buf()])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(SleepRoom::reserve(home.path()).is_err());
        assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
    }

    #[test]
    fn a_failed_or_abandoned_write_leaves_no_file() {
        let home = tempfile::tempdir().unwrap();
        let room = SleepRoom::reserve(home.path()).unwrap();
        let mut content = vec![0; 400_000];
        getrandom::fill(&mut content).unwrap();
        *room.on_write.lock().unwrap() = Some(Box::new(|written| {
            if written > 100_000 {
                Err(io::ErrorKind::StorageFull.into())
            } else {
                Ok(())
            }
        }));
        let full = room.seal(&content, &KEPT).err().unwrap();
        assert_eq!(full.kind(), io::ErrorKind::StorageFull);
        *room.on_write.lock().unwrap() = None;
        assert!(room.seal(&content, &AtomicBool::new(true)).is_err());
        finish_jobs(&room);
        assert!(files_in(room.path()).is_empty());
        assert!(room.seal(&content, &KEPT).is_ok(), "the next try works");
    }
}
