use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use paneflow_api::methods::terminal_files::{DOWNLOAD, DownloadReady};
use paneflow_wire::bytes::{ByteStream, EndCode};
use paneflow_wire::link::{Link, LinkError};
use serde_json::json;
use tempfile::NamedTempFile;

mod kinds;
mod marks;

pub(crate) use kinds::danger_of;
use marks::{Copy, Origin};

const ANSWER: Duration = Duration::from_secs(30);
const PIECE: usize = 64 * 1024;
const MOST_COPIES_OF_A_NAME: u32 = 100;
const FOLDER: &str = "Paneflow";
const UNNAMED_HOST: &str = "Remote Host";
const UNNAMED_FILE: &str = "file";
const INTERRUPTED: &str = "The connection to the server was interrupted.";
const CANCELLED: &str = "The download was cancelled.";
const NOT_SENT: &str = "The host did not send the file.";

#[derive(Default)]
pub(crate) struct Progress {
    received: AtomicU64,
    size: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub(crate) fn share(&self) -> f32 {
        match self.size.load(Ordering::Relaxed) {
            0 => 0.,
            size => (self.received.load(Ordering::Relaxed) as f64 / size as f64) as f32,
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

pub(crate) struct Wanted {
    pub(crate) link: Link,
    pub(crate) session: String,
    pub(crate) surface: u64,
    pub(crate) host: String,
    pub(crate) label: String,
    pub(crate) cwd: String,
    pub(crate) path: String,
}

pub(crate) fn last_part(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(windows)]
pub(crate) fn mark_as_foreign(path: &Path) -> io::Result<()> {
    marks::write_that_it_came_from_elsewhere(path)
}

fn as_a_file_name(name: &str, otherwise: &str) -> String {
    let safe: String = name
        .chars()
        .map(|letter| match letter {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            letter if letter.is_control() => '-',
            letter => letter,
        })
        .collect();
    match safe.trim_matches([' ', '.']) {
        "" => otherwise.to_owned(),
        _ => safe.trim_start().trim_end_matches([' ', '.']).to_owned(),
    }
}

fn explained(error: &LinkError) -> String {
    if error.is_transport() {
        INTERRUPTED.to_owned()
    } else {
        error.message.clone()
    }
}

fn reason_of(code: EndCode) -> &'static str {
    match code {
        EndCode::Aborted | EndCode::ReconnectRequired => INTERRUPTED,
        EndCode::SurfaceClosed => "The terminal closed.",
        EndCode::Policy => "The terminal refused to send the file.",
        EndCode::ResourceExhausted => "The remote host ran out of resources sending the file.",
        EndCode::Ok
        | EndCode::RefNotFound
        | EndCode::SubprotocolNotSupported
        | EndCode::Internal => NOT_SENT,
    }
}

impl Wanted {
    pub(crate) fn fetch(&self, downloads: &Path) -> Result<PathBuf, String> {
        self.fetch_into(&downloads.join(FOLDER), &Progress::default())
    }

    pub(crate) fn fetch_into(&self, folder: &Path, progress: &Progress) -> Result<PathBuf, String> {
        let folder = folder.join(as_a_file_name(&self.label, UNNAMED_HOST));
        std::fs::create_dir_all(&folder).map_err(|error| {
            log::warn!("download folder {}: {error}", folder.display());
            "Paneflow could not create a folder for the download.".to_owned()
        })?;
        let copies = marks::untouched_copies(&folder, &self.host);
        let known = copies.iter().find(|copy| {
            copy.origin.cwd == self.cwd
                && copy.origin.asked == self.path
                && copy.origin.version.is_some()
        });
        let (mut reference, mut ready) =
            self.ask(known.and_then(|copy| copy.origin.version.as_deref()))?;
        if ready.not_modified {
            if let Some(copy) = known.filter(|copy| copy.origin.path == ready.path) {
                return Ok(copy.path.clone());
            }
            (reference, ready) = self.ask(None)?;
        }
        let stream = self
            .link
            .latest()
            .open_bytes(self.surface, &reference, ANSWER)
            .map_err(|error| explained(&error))?;
        let name = as_a_file_name(&ready.name, UNNAMED_FILE);
        let not_saved = |error: &io::Error| {
            log::warn!("download of {name} to {}: {error}", folder.display());
            format!(
                "Paneflow could not save {name} in {}. The disk may be full.",
                folder.display()
            )
        };
        let mut partial = tempfile::Builder::new()
            .prefix(".partial-")
            .tempfile_in(&folder)
            .map_err(|error| not_saved(&error))?;
        progress.size.store(ready.size, Ordering::Relaxed);
        receive(&stream, ready.size, &mut partial, progress, not_saved)?;
        let origin = self.origin_of(&ready);
        marks::write(partial.path(), &origin);
        if let Err(error) = partial.as_file().set_modified(origin.modified_at()) {
            log::info!("date of {name}: {error}");
        }
        let replaced = copies.iter().find(|copy| copy.origin.path == ready.path);
        keep(partial, &folder, &name, replaced).map_err(|error| not_saved(&error))
    }

    fn ask(&self, version: Option<&str>) -> Result<(String, DownloadReady), String> {
        let reference = format!("{DOWNLOAD}{}", uuid::Uuid::new_v4());
        let mut asked = json!({
            "session": self.session,
            "ref": reference,
            "path": self.path,
        });
        if let Some(version) = version {
            asked["if_none_match"] = json!(version);
        }
        let answer = self
            .link
            .latest()
            .call_if_supported("terminal.download_begin", asked, ANSWER)
            .map_err(|error| explained(&error))?
            .ok_or_else(|| {
                format!(
                    "The Paneflow server on {} is too old to send files.",
                    self.label
                )
            })?;
        serde_json::from_value(answer)
            .map(|ready| (reference, ready))
            .map_err(|_| NOT_SENT.to_owned())
    }

    fn origin_of(&self, ready: &DownloadReady) -> Origin {
        let modified = ready
            .modified_at
            .as_deref()
            .and_then(|date| date.parse::<jiff::Timestamp>().ok())
            .map_or_else(SystemTime::now, SystemTime::from);
        Origin {
            host: self.host.clone(),
            cwd: self.cwd.clone(),
            asked: self.path.clone(),
            path: ready.path.clone(),
            version: ready.version.clone(),
            size: ready.size,
            modified: marks::nanos(modified),
        }
    }
}

fn receive(
    mut stream: &ByteStream,
    size: u64,
    partial: &mut NamedTempFile,
    progress: &Progress,
    not_saved: impl Fn(&io::Error) -> String,
) -> Result<(), String> {
    let mut piece = vec![0; PIECE];
    let mut received = 0;
    while let Ok(count @ 1..) = io::Read::read(&mut stream, &mut piece) {
        received += count as u64;
        if progress.is_cancelled() {
            return Err(CANCELLED.to_owned());
        }
        progress.received.store(received, Ordering::Relaxed);
        if received > size {
            return Err(NOT_SENT.to_owned());
        }
        partial
            .write_all(&piece[..count])
            .map_err(|error| not_saved(&error))?;
    }
    match stream.wait_for_the_end() {
        EndCode::Ok if received == size => Ok(()),
        code => Err(reason_of(code).to_owned()),
    }
}

fn numbered(name: &str, number: u32) -> String {
    let path = Path::new(name);
    match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) => format!(
            "{} ({number}).{}",
            stem.to_string_lossy(),
            extension.to_string_lossy()
        ),
        _ => format!("{name} ({number})"),
    }
}

fn keep(
    mut partial: NamedTempFile,
    folder: &Path,
    name: &str,
    replaced: Option<&Copy>,
) -> io::Result<PathBuf> {
    if let Some(copy) = replaced {
        partial
            .persist(&copy.path)
            .map_err(|refused| refused.error)?;
        return Ok(copy.path.clone());
    }
    paneflow_files::check_name(name).map_err(|problem| io::Error::other(problem.message))?;
    for number in 1..=MOST_COPIES_OF_A_NAME {
        let path = match number {
            1 => folder.join(name),
            _ => folder.join(numbered(name, number)),
        };
        match partial.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(refused) if refused.error.kind() == io::ErrorKind::AlreadyExists => {
                partial = refused.file;
            }
            Err(refused) => return Err(refused.error),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_from_the_host_is_safe_on_every_disk() {
        for (given, kept) in [
            ("report.pdf", "report.pdf"),
            ("12:30.log", "12-30.log"),
            ("..\\..\\x.txt", "..-..-x.txt"),
            (".bashrc", ".bashrc"),
            ("run.exe. ", "run.exe"),
            ("a\u{7}b", "a-b"),
            ("..", UNNAMED_FILE),
            ("", UNNAMED_FILE),
        ] {
            assert_eq!(as_a_file_name(given, UNNAMED_FILE), kept, "{given:?}");
        }
        assert_eq!(as_a_file_name("prod/eu", UNNAMED_HOST), "prod-eu");
        assert_eq!(as_a_file_name(" . ", UNNAMED_HOST), UNNAMED_HOST);
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_extension() {
        assert_eq!(numbered("plot.png", 2), "plot (2).png");
        assert_eq!(numbered("Makefile", 3), "Makefile (3)");
        assert_eq!(numbered(".bashrc", 2), ".bashrc (2)");
    }

    #[test]
    fn a_name_that_is_taken_keeps_its_file() {
        let folder = tempfile::tempdir().unwrap();
        let taken = folder.path().join("a.txt");
        std::fs::write(&taken, "mine").unwrap();
        let mut partial = NamedTempFile::new_in(folder.path()).unwrap();
        partial.write_all(b"theirs").unwrap();
        let kept = keep(partial, folder.path(), "a.txt", None).unwrap();
        assert_eq!(kept, folder.path().join("a (2).txt"));
        assert_eq!(std::fs::read(&taken).unwrap(), b"mine");
        assert_eq!(std::fs::read(&kept).unwrap(), b"theirs");
    }

    #[test]
    fn the_name_of_a_path_reads_on_both_kinds_of_hosts() {
        assert_eq!(last_part("/srv/out/a.png"), "a.png");
        assert_eq!(last_part("C:\\out\\a.png"), "a.png");
        assert_eq!(last_part("a.png"), "a.png");
    }
}
