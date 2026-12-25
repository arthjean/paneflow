use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::budget::{NoMemory, Share};
use crate::names::quoted;
use crate::problem::{Problem, Reason};

const BLOCK: usize = 512;
const COPIES_OF_A_NAME: usize = 2;
const COPIES_OF_A_FAILURE: usize = 5;
const LARGEST_RECORDS: u64 = 1024 * 1024;
const LARGEST_OCTAL: u64 = 0o777_7777_7777;
const PADDING_AFTER_THE_END: usize = 1024 * 1024;
const FAILED: &str = "PANEFLOW.failed";
const TARGET: &str = "PANEFLOW.target";
const FOLDER: &str = "folder";
const NANOS: i128 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp(i128);

impl Stamp {
    pub fn of(time: SystemTime) -> Self {
        let nanos = |span: Duration| i128::try_from(span.as_nanos()).unwrap_or(i128::MAX);
        Self(match time.duration_since(UNIX_EPOCH) {
            Ok(after) => nanos(after),
            Err(before) => -nanos(before.duration()),
        })
    }

    pub fn time(self) -> Option<SystemTime> {
        let span = self.0.unsigned_abs();
        let span = Duration::new(
            u64::try_from(span / NANOS.unsigned_abs()).ok()?,
            u32::try_from(span % NANOS.unsigned_abs()).ok()?,
        );
        if self.0 < 0 {
            UNIX_EPOCH.checked_sub(span)
        } else {
            UNIX_EPOCH.checked_add(span)
        }
    }

    fn whole_seconds(self) -> Option<u64> {
        let seconds = u64::try_from(self.0 / NANOS).ok()?;
        (self.0 % NANOS == 0 && self.0 >= 0 && seconds <= LARGEST_OCTAL).then_some(seconds)
    }

    fn text(self) -> String {
        let span = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        let text = format!(
            "{sign}{}.{:09}",
            span / NANOS.unsigned_abs(),
            span % NANOS.unsigned_abs()
        );
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }

    fn parse(text: &str) -> Option<Self> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, text),
        };
        let (seconds, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        if seconds.is_empty()
            || !seconds
                .bytes()
                .chain(fraction.bytes())
                .all(|digit| digit.is_ascii_digit())
        {
            return None;
        }
        let seconds = i128::from(seconds.parse::<i64>().ok()?);
        let nanos: String = fraction
            .chars()
            .chain("000000000".chars())
            .take(9)
            .collect();
        let value = seconds * NANOS + nanos.parse::<i128>().ok()?;
        Some(Self(if negative { -value } else { value }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File { size: u64 },
    Link { target: String, to_folder: bool },
    Failed(Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
    pub mode: u32,
    pub modified: Option<Stamp>,
}

#[derive(Serialize)]
struct FailedEntry<'a> {
    path: &'a str,
    #[serde(flatten)]
    problem: &'a Problem,
}

#[derive(Deserialize)]
struct FailedRecord {
    path: String,
    reason: Reason,
    message: String,
}

fn record(key: &str, value: &str) -> Vec<u8> {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    format!("{length} {key}={value}\n").into_bytes()
}

struct Header {
    kind: u8,
    mode: u32,
    size: u64,
    modified: u64,
}

fn octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    field[..width].copy_from_slice(format!("{value:0width$o}").as_bytes());
}

fn fitting(field: &mut [u8], text: &str) -> bool {
    if text.is_ascii() && text.len() <= field.len() {
        field[..text.len()].copy_from_slice(text.as_bytes());
        return true;
    }
    let ascii: Vec<u8> = text
        .bytes()
        .filter(u8::is_ascii)
        .take(field.len())
        .collect();
    field[..ascii.len()].copy_from_slice(&ascii);
    false
}

impl Header {
    fn block(&self, path: &str, target: &str) -> ([u8; BLOCK], bool, bool) {
        let mut block = [0; BLOCK];
        let path_fits = fitting(&mut block[..100], path);
        octal(&mut block[100..108], self.mode.into());
        octal(&mut block[108..116], 0);
        octal(&mut block[116..124], 0);
        octal(&mut block[124..136], self.size);
        octal(&mut block[136..148], self.modified);
        block[156] = self.kind;
        let target_fits = fitting(&mut block[157..257], target);
        block[257..265].copy_from_slice(b"ustar\x0000");
        let sum = checksum(&block);
        block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        (block, path_fits, target_fits)
    }
}

fn checksum(block: &[u8; BLOCK]) -> u64 {
    block
        .iter()
        .enumerate()
        .map(|(at, byte)| {
            if (148..156).contains(&at) {
                u64::from(b' ')
            } else {
                u64::from(*byte)
            }
        })
        .sum()
}

pub(crate) const fn padding(size: u64) -> usize {
    let over = (size % BLOCK as u64) as usize;
    if over == 0 { 0 } else { BLOCK - over }
}

pub struct Writer<W>(W);

impl<W: Write> Writer<W> {
    pub const fn new(out: W) -> Self {
        Self(out)
    }

    fn records(&mut self, kind: u8, records: &[u8]) -> io::Result<()> {
        let size = records.len() as u64;
        let header = Header {
            kind,
            mode: 0o644,
            size,
            modified: 0,
        };
        self.0.write_all(&header.block("paneflow.pax", "").0)?;
        self.0.write_all(records)?;
        self.0.write_all(&[0; BLOCK][..padding(size)])
    }

    pub fn entry(&mut self, entry: &Entry) -> io::Result<()> {
        let (kind, size, target, to_folder) = match &entry.kind {
            Kind::Folder => (b'5', 0, "", false),
            Kind::File { size } => (b'0', *size, "", false),
            Kind::Link { target, to_folder } => (b'2', 0, target.as_str(), *to_folder),
            Kind::Failed(problem) => {
                let failed = serde_json::to_string(&FailedEntry {
                    path: &entry.path,
                    problem,
                })?;
                return self.records(b'g', &record(FAILED, &failed));
            }
        };
        let path = match entry.kind {
            Kind::Folder => format!("{}/", entry.path),
            _ => entry.path.clone(),
        };
        let whole_seconds = entry.modified.and_then(Stamp::whole_seconds);
        let header = Header {
            kind,
            mode: entry.mode & 0o777,
            size: if size > LARGEST_OCTAL { 0 } else { size },
            modified: whole_seconds.unwrap_or(0),
        };
        let (block, path_fits, target_fits) = header.block(&path, target);
        let mut records = Vec::new();
        if !path_fits {
            records.extend(record("path", &path));
        }
        if !target_fits {
            records.extend(record("linkpath", target));
        }
        if size > LARGEST_OCTAL {
            records.extend(record("size", &size.to_string()));
        }
        if let (Some(modified), None) = (entry.modified, whole_seconds) {
            records.extend(record("mtime", &modified.text()));
        }
        if to_folder {
            records.extend(record(TARGET, FOLDER));
        }
        if !records.is_empty() {
            self.records(b'x', &records)?;
        }
        self.0.write_all(&block)
    }

    pub fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    pub fn end_of_data(&mut self, size: u64) -> io::Result<()> {
        self.0.write_all(&[0; BLOCK][..padding(size)])
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.0.write_all(&[0; 2 * BLOCK])?;
        self.0.flush()?;
        Ok(self.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Broken {
    #[error("{0}")]
    Malformed(String),
    #[error("the stream failed: {0}")]
    Read(#[from] io::Error),
    #[error(transparent)]
    NoMemory(#[from] NoMemory),
}

fn malformed<T>(why: impl Into<String>) -> Result<T, Broken> {
    Err(Broken::Malformed(why.into()))
}

fn text_of(field: &[u8]) -> Result<String, Broken> {
    let end = field.iter().position(|byte| *byte == 0);
    utf8(&field[..end.unwrap_or(field.len())]).map(str::to_string)
}

fn utf8(bytes: &[u8]) -> Result<&str, Broken> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(_) => malformed("a name in the tar is not UTF-8"),
    }
}

fn number(field: &[u8]) -> Result<u64, Broken> {
    let digits = field
        .iter()
        .copied()
        .skip_while(|byte| *byte == b' ')
        .take_while(|byte| !matches!(byte, 0 | b' '));
    let mut value: u64 = 0;
    for digit in digits {
        if !(b'0'..=b'7').contains(&digit) {
            return malformed("a header of the tar holds a number that is not octal");
        }
        value = value * 8 + u64::from(digit - b'0');
    }
    Ok(value)
}

struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = Result<(&'a str, &'a str), Broken>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let bytes = self.0;
        let parsed = bytes
            .iter()
            .position(|byte| *byte == b' ')
            .and_then(|space| {
                let digits = std::str::from_utf8(&bytes[..space]).ok()?;
                let length = digits.parse::<usize>().ok()?;
                let line = bytes.get(space + 1..length)?.strip_suffix(b"\n")?;
                let equals = line.iter().position(|byte| *byte == b'=')?;
                Some((length, &line[..equals], &line[equals + 1..]))
            });
        let Some((length, key, value)) = parsed else {
            return Some(malformed("a PAX record of the tar is malformed"));
        };
        self.0 = &bytes[length..];
        Some(utf8(key).and_then(|key| Ok((key, utf8(value)?))))
    }
}

#[derive(Default)]
struct Overrides {
    path: Option<String>,
    target: Option<String>,
    size: Option<u64>,
    modified: Option<Stamp>,
    to_folder: bool,
}

impl Overrides {
    fn of(records: &[u8]) -> Result<Self, Broken> {
        let mut overrides = Self::default();
        let (mut path, mut target) = (None, None);
        for record in Records(records) {
            let (key, value) = record?;
            match key {
                "path" => path = Some(value),
                "linkpath" => target = Some(value),
                "size" => match value.parse() {
                    Ok(size) => overrides.size = Some(size),
                    Err(_) => return malformed("a size in the tar is not a number"),
                },
                "mtime" => match Stamp::parse(value) {
                    Some(modified) => overrides.modified = Some(modified),
                    None => return malformed("a time in the tar is not a number"),
                },
                TARGET => overrides.to_folder = value == FOLDER,
                _ if key.starts_with("GNU.sparse") => {
                    return malformed("sparse files are not accepted");
                }
                _ => {}
            }
        }
        overrides.path = path.map(str::to_string);
        overrides.target = target.map(str::to_string);
        Ok(overrides)
    }
}

pub struct Reader<R> {
    from: R,
    left: u64,
    padding: usize,
    share: Option<Arc<Share>>,
    held: usize,
}

impl<R: Read> Reader<R> {
    pub(crate) fn sharing(from: R, share: Arc<Share>) -> Self {
        Self {
            share: Some(share),
            ..Self::new(from)
        }
    }

    pub const fn new(from: R) -> Self {
        Self {
            from,
            left: 0,
            padding: 0,
            share: None,
            held: 0,
        }
    }

    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), Broken> {
        match self.from.read_exact(buffer) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                malformed("the stream ended before the end of the tar")
            }
            filled => Ok(filled?),
        }
    }

    pub fn data(&mut self, buffer: &mut [u8]) -> Result<usize, Broken> {
        let wanted = usize::try_from(self.left).map_or(buffer.len(), |left| left.min(buffer.len()));
        if wanted == 0 {
            return Ok(0);
        }
        self.fill(&mut buffer[..wanted])?;
        self.left -= wanted as u64;
        Ok(wanted)
    }

    pub fn skip_data(&mut self) -> Result<(), Broken> {
        let mut buffer = [0; 16 * 1024];
        while self.data(&mut buffer)? > 0 {}
        let padding = std::mem::take(&mut self.padding);
        self.fill(&mut buffer[..padding])
    }

    fn records(&mut self, size: u64, copies: usize) -> Result<Vec<u8>, Broken> {
        if size > LARGEST_RECORDS {
            return malformed("the PAX records of an entry are too long");
        }
        let text = usize::try_from(size).unwrap_or(usize::MAX);
        if let Some(share) = &self.share {
            let held = text.saturating_mul(copies);
            share.take(held)?;
            self.held += held;
        }
        let mut bytes = vec![0; text];
        self.fill(&mut bytes)?;
        self.fill(&mut [0; BLOCK][..padding(size)])?;
        Ok(bytes)
    }

    fn end(&mut self) -> Result<(), Broken> {
        let mut block = [0; BLOCK];
        self.fill(&mut block)?;
        if block != [0; BLOCK] {
            return malformed("the end of the tar is malformed");
        }
        let mut after = 0;
        loop {
            let count = match self.from.read(&mut block) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                read => read?,
            };
            after += count;
            if count == 0 {
                return Ok(());
            }
            if after > PADDING_AFTER_THE_END || block[..count].iter().any(|byte| *byte != 0) {
                return malformed("something follows the end of the tar");
            }
        }
    }

    pub fn next_entry(&mut self) -> Result<Option<Entry>, Broken> {
        self.skip_data()?;
        let mut overrides = None;
        loop {
            if overrides.is_none()
                && let Some(share) = &self.share
            {
                share.give_back(std::mem::take(&mut self.held));
            }
            let mut block = [0; BLOCK];
            self.fill(&mut block)?;
            if block == [0; BLOCK] {
                if overrides.is_some() {
                    return malformed("a PAX header of the tar has no entry");
                }
                self.end()?;
                return Ok(None);
            }
            if number(&block[148..156])? != checksum(&block) || &block[257..262] != b"ustar" {
                return malformed("a header of the tar is malformed");
            }
            let size = number(&block[124..136])?;
            match block[156] {
                b'x' if overrides.is_none() => {
                    overrides = Some(Overrides::of(&self.records(size, COPIES_OF_A_NAME)?)?);
                }
                b'g' if overrides.is_none() => {
                    let records = self.records(size, COPIES_OF_A_FAILURE)?;
                    if let Some(failed) = Self::failed(&records)? {
                        return Ok(Some(failed));
                    }
                }
                b'x' | b'g' => return malformed("a PAX header of the tar has no entry"),
                kind => return self.described(&block, kind, size, overrides).map(Some),
            }
        }
    }

    fn failed(records: &[u8]) -> Result<Option<Entry>, Broken> {
        let mut found = None;
        for record in Records(records) {
            let (key, value) = record?;
            match key {
                FAILED => found = Some(value),
                "path" | "linkpath" | "size" | "mtime" => {
                    return malformed("the tar sets a name, a size or a time for every entry");
                }
                _ => {}
            }
        }
        let Some(told) = found else {
            return Ok(None);
        };
        let Ok(told) = serde_json::from_str::<FailedRecord>(told) else {
            return malformed("a failure told in the tar is malformed");
        };
        Ok(Some(Entry {
            path: told.path,
            kind: Kind::Failed(Problem::new(told.reason, told.message)),
            mode: 0,
            modified: None,
        }))
    }

    fn described(
        &mut self,
        block: &[u8; BLOCK],
        kind: u8,
        size: u64,
        overrides: Option<Overrides>,
    ) -> Result<Entry, Broken> {
        let overrides = overrides.unwrap_or_default();
        let path = match overrides.path {
            Some(path) => path,
            None => {
                let name = text_of(&block[..100])?;
                let prefix = if &block[257..263] == b"ustar\0" {
                    text_of(&block[345..500])?
                } else {
                    String::new()
                };
                if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                }
            }
        };
        let size = overrides.size.unwrap_or(size);
        let kind = match kind {
            b'0' | 0 => Kind::File { size },
            b'5' if size == 0 => Kind::Folder,
            b'2' if size == 0 => Kind::Link {
                target: match overrides.target {
                    Some(target) => target,
                    None => text_of(&block[157..257])?,
                },
                to_folder: overrides.to_folder,
            },
            b'1' => {
                return malformed(format!(
                    "{} is a hard link, which is not accepted",
                    quoted(&path)
                ));
            }
            _ => {
                return malformed(format!(
                    "{} is not a file, a folder or a symbolic link",
                    quoted(&path)
                ));
            }
        };
        if let Kind::File { size } = kind {
            self.left = size;
            self.padding = padding(size);
        }
        let seconds = i128::from(number(&block[136..148])?);
        Ok(Entry {
            path,
            kind,
            mode: u32::try_from(number(&block[100..108])? & 0o777).unwrap_or(0),
            modified: overrides.modified.or(Some(Stamp(seconds * NANOS))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::problem::Reason;

    fn file(path: &str, size: u64, modified: i128) -> Entry {
        Entry {
            path: path.into(),
            kind: Kind::File { size },
            mode: 0o640,
            modified: Some(Stamp(modified)),
        }
    }

    fn read_all(mut bytes: &[u8]) -> Result<Vec<(Entry, Vec<u8>)>, Broken> {
        let mut reader = Reader::new(&mut bytes);
        let mut all = Vec::new();
        while let Some(entry) = reader.next_entry()? {
            let mut content = Vec::new();
            let mut buffer = [0; 7];
            loop {
                let count = reader.data(&mut buffer)?;
                if count == 0 {
                    break;
                }
                content.extend(&buffer[..count]);
            }
            all.push((entry, content));
        }
        Ok(all)
    }

    #[test]
    fn every_kind_of_entry_reads_back_as_it_was_written() {
        let long = format!("{}/x", "d".repeat(300));
        let entries = [
            Entry {
                path: "folder".into(),
                kind: Kind::Folder,
                mode: 0o755,
                modified: Some(Stamp(0)),
            },
            file("folder/plain", 1000, 1_700_000_000 * NANOS),
            file("folder/日本語 é", 512, 1_700_000_000 * NANOS + 123_456_789),
            file(&long, 0, -1_500_000_000),
            file("folder/record\n9 path=x", 3, 5),
            Entry {
                path: "folder/link".into(),
                kind: Kind::Link {
                    target: format!("../{long}"),
                    to_folder: true,
                },
                mode: 0o777,
                modified: Some(Stamp(NANOS)),
            },
            Entry {
                path: "folder/gone".into(),
                kind: Kind::Failed(Problem::new(Reason::Changed, "it went \"away\"\n")),
                mode: 0,
                modified: None,
            },
            file("after", 1, 0),
        ];
        let mut writer = Writer::new(Vec::new());
        for entry in &entries {
            writer.entry(entry).unwrap();
            if let Kind::File { size } = entry.kind {
                writer.data(&vec![b'z'; size as usize]).unwrap();
                writer.end_of_data(size).unwrap();
            }
        }
        let bytes = writer.finish().unwrap();
        assert_eq!(bytes.len() % BLOCK, 0);
        let read = read_all(&bytes).unwrap();
        assert_eq!(read.len(), entries.len());
        for ((entry, content), written) in read.iter().zip(&entries) {
            let mut expected = written.clone();
            if expected.kind == Kind::Folder {
                expected.path.push('/');
            }
            assert_eq!(*entry, expected);
            if let Kind::File { size } = written.kind {
                assert_eq!(content.len() as u64, size);
            }
        }
        for cut in [
            bytes.len() - 1,
            bytes.len() - 2 * BLOCK,
            bytes.len() - BLOCK,
            700,
            0,
        ] {
            assert!(
                matches!(read_all(&bytes[..cut]), Err(Broken::Malformed(_))),
                "cut at {cut}"
            );
        }
        let mut padded = bytes.clone();
        padded.extend([0; 8 * BLOCK]);
        assert_eq!(read_all(&padded).unwrap().len(), entries.len());
        padded.push(1);
        assert!(read_all(&padded).is_err());
    }

    #[test]
    fn a_size_past_eight_gibibytes_is_kept() {
        let size = LARGEST_OCTAL + 1;
        let mut writer = Writer::new(Vec::new());
        writer.entry(&file("huge", size, 0)).unwrap();
        let bytes = writer.finish().unwrap();
        let entry = Reader::new(&bytes[..]).next_entry().unwrap().unwrap();
        assert_eq!(entry.kind, Kind::File { size });
    }

    #[test]
    fn a_time_reads_back_to_the_nanosecond() {
        for (nanos, text) in [
            (0, "0"),
            (1, "0.000000001"),
            (-1, "-0.000000001"),
            (-1_500_000_000, "-1.5"),
            (10 * NANOS, "10"),
            (1_700_000_000 * NANOS + 120_000_000, "1700000000.12"),
        ] {
            assert_eq!(Stamp(nanos).text(), text);
            assert_eq!(Stamp::parse(text), Some(Stamp(nanos)));
            assert_eq!(Stamp::of(Stamp(nanos).time().unwrap()).0 / 100, nanos / 100);
        }
        for text in ["", "-", "x", "1.x", ".5", "99999999999999999999"] {
            assert_eq!(Stamp::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_tar_that_is_not_plain_is_refused() {
        let header = |kind: u8| {
            let header = Header {
                kind,
                mode: 0o644,
                size: 0,
                modified: 0,
            };
            let mut bytes = header.block("a", "b").0.to_vec();
            bytes.extend([0; 2 * BLOCK]);
            bytes
        };
        for kind in *b"1346LKSx" {
            assert!(read_all(&header(kind)).is_err(), "{}", char::from(kind));
        }
        let mut damaged = header(b'0');
        damaged[0] = b'c';
        assert!(read_all(&damaged).is_err());
        for records in [
            record("path", "everywhere"),
            b"99 path=short\n".to_vec(),
            b"nonsense".to_vec(),
        ] {
            let mut writer = Writer::new(Vec::new());
            writer.records(b'g', &records).unwrap();
            assert!(read_all(&writer.finish().unwrap()).is_err());
        }
    }
}
