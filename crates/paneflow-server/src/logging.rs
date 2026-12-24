use std::fs::File;
use std::io::{self, Seek as _, Write};
use std::str::FromStr;

use log::LevelFilter;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    fn filter(self) -> LevelFilter {
        match self {
            Self::Error => LevelFilter::Error,
            Self::Warn => LevelFilter::Warn,
            Self::Info => LevelFilter::Info,
            Self::Debug => LevelFilter::Debug,
            Self::Trace => LevelFilter::Trace,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogSize(u64);

impl FromStr for LogSize {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let digits = text
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(text.len());
        let (count, unit) = text.split_at(digits);
        let unit: u64 = match unit.trim().to_ascii_lowercase().as_str() {
            "" | "b" => 1,
            "kb" => 1_000,
            "mb" => 1_000_000,
            "gb" => 1_000_000_000,
            "k" | "kib" => 1 << 10,
            "m" | "mib" => 1 << 20,
            "g" | "gib" => 1 << 30,
            _ => return Err("write a size such as 50MiB, or 0 for no limit".into()),
        };
        count
            .parse::<u64>()
            .ok()
            .and_then(|count| count.checked_mul(unit))
            .map(Self)
            .ok_or_else(|| "write a size such as 50MiB, or 0 for no limit".into())
    }
}

struct LogFile {
    file: File,
    limit: u64,
}

impl Write for LogFile {
    fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        let written = self.file.metadata()?.len();
        if self.limit > 0 && written > 0 && written + record.len() as u64 > self.limit {
            let _ = empty(&self.file).and_then(|()| self.file.rewind());
        }
        self.file.write_all(record)?;
        Ok(record.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(unix)]
fn empty(file: &File) -> io::Result<()> {
    file.set_len(0)
}

#[cfg(windows)]
fn empty(file: &File) -> io::Result<()> {
    file.set_len(0).or_else(|_| empty_an_append_only(file))
}

#[cfg(windows)]
fn empty_an_append_only(file: &File) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile,
    };
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    unsafe { File::from_raw_handle(handle) }.set_len(0)
}

#[cfg(unix)]
fn standard_error() -> io::Result<File> {
    use std::os::fd::AsFd as _;
    Ok(File::from(io::stderr().as_fd().try_clone_to_owned()?))
}

#[cfg(windows)]
fn standard_error() -> io::Result<File> {
    use std::os::windows::io::AsHandle as _;
    Ok(File::from(io::stderr().as_handle().try_clone_to_owned()?))
}

pub fn start(level: Option<LogLevel>, format: LogFormat, limit: LogSize) {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(level) = level {
        builder = env_logger::Builder::new();
        builder
            .filter_level(level.filter().min(LevelFilter::Info))
            .filter_module("paneflow", level.filter());
    }
    if format == LogFormat::Json {
        builder.format(|output, record| {
            let line = serde_json::json!({
                "time": output.timestamp_millis().to_string(),
                "level": record.level().as_str().to_ascii_lowercase(),
                "target": record.target(),
                "message": record.args().to_string(),
            });
            writeln!(output, "{line}")
        });
    }
    if let Ok(file) = standard_error()
        && file.metadata().is_ok_and(|metadata| metadata.is_file())
    {
        builder.target(env_logger::Target::Pipe(Box::new(LogFile {
            file,
            limit: limit.0,
        })));
    }
    let logger = builder.build();
    let most = logger.filter();
    paneflow_host::pairing::log_through(logger, most);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_size_takes_a_unit_and_refuses_what_it_cannot_read() {
        for (text, bytes) in [
            ("0", 0),
            ("512", 512),
            ("50MiB", 50 << 20),
            ("2kb", 2_000),
            ("1 GiB", 1 << 30),
        ] {
            assert_eq!(text.parse(), Ok(LogSize(bytes)), "{text}");
        }
        for text in ["", "MiB", "-1", "5 parsecs", "99999999999999999999"] {
            assert!(text.parse::<LogSize>().is_err(), "{text}");
        }
    }

    #[test]
    fn a_log_file_is_emptied_before_a_record_would_pass_its_limit() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("host.log");
        let mut log = LogFile {
            file: File::options()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap(),
            limit: 10,
        };
        let mut kept = Vec::new();
        for record in ["first\n", "two\n", "three\n", "longer than the limit\n"] {
            log.write_all(record.as_bytes()).unwrap();
            kept.push(std::fs::read_to_string(&path).unwrap());
        }
        assert_eq!(
            kept,
            [
                "first\n",
                "first\ntwo\n",
                "three\n",
                "longer than the limit\n"
            ]
        );
        log.limit = 0;
        log.write_all(b"more\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "longer than the limit\nmore\n"
        );
    }
}
