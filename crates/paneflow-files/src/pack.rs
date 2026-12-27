use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::archive::{Entry, Kind, Stamp, Writer};
use crate::budget::{NoMemory, Share};
use crate::counted::{Counted, CountedMap};
use crate::local::shown;
use crate::problem::{Problem, Reason};
use crate::staging::is_staging;

const COPIES_OF_A_PATH: usize = 64;
const COPIES_OF_A_TARGET: usize = 8;
const LONGEST_TARGET_ON_WINDOWS: usize = 24 * 1024;
const LONGEST_TARGET_ELSEWHERE: usize = 4096;
pub const MOST_ENTRIES: u64 = 2_000_000;
pub(crate) const DEEPEST: usize = 512;
const CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub roots: u64,
    pub entries: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy)]
enum Why {
    TooDeep,
    NotUtf8,
    Special,
    System(i32),
    Other(io::ErrorKind),
}

impl Why {
    fn of(error: &io::Error) -> Self {
        error
            .raw_os_error()
            .map_or_else(|| Self::Other(error.kind()), Self::System)
    }

    fn problem(self, path: &Path) -> Problem {
        let unsupported =
            |why: &str| Problem::new(Reason::Unsupported, format!("{} {why}", shown(path)));
        match self {
            Self::TooDeep => unsupported("is too deep to be copied"),
            Self::Special => unsupported("is not a file, a folder or a link"),
            Self::NotUtf8 => not_utf8(path),
            Self::System(code) => Problem::of(&io::Error::from_raw_os_error(code), &shown(path)),
            Self::Other(kind) => Problem::of(&kind.into(), &shown(path)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum What {
    Folder,
    File(u64),
    Link,
    Failed(Why),
}

#[derive(Debug, Clone, Copy)]
struct Planned {
    what: What,
    name_at: u32,
    name_length: u32,
    depth: u16,
}

#[derive(Debug)]
pub struct Plan {
    share: Share,
    roots: Counted<PathBuf>,
    entries: Counted<Planned>,
    names: Counted<u8>,
    longest_path: usize,
    longest_target: usize,
    totals: Totals,
}

fn one_letter(pattern: &[char], letter: char) -> Option<&[char]> {
    let (first, rest) = pattern.split_first()?;
    match first {
        '?' => Some(rest),
        '[' => {
            let (rest, holds) = class(rest, letter)?;
            holds.then_some(rest)
        }
        first => (*first == letter).then_some(rest),
    }
}

fn matches(mut pattern: &[char], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let mut name = &name[..];
    let mut after_a_star: Option<(&[char], &[char])> = None;
    loop {
        if let ['*', rest @ ..] = pattern {
            after_a_star = Some((rest, name));
            pattern = rest;
            continue;
        }
        let Some((letter, left)) = name.split_first() else {
            return pattern.is_empty();
        };
        if let Some(rest) = one_letter(pattern, *letter) {
            (pattern, name) = (rest, left);
            continue;
        }
        let Some((rest, [_, further @ ..])) = after_a_star else {
            return false;
        };
        after_a_star = Some((rest, further));
        (pattern, name) = (rest, further);
    }
}

fn class(mut pattern: &[char], letter: char) -> Option<(&[char], bool)> {
    let negated = pattern.first() == Some(&'^');
    if negated {
        pattern = &pattern[1..];
    }
    let mut holds = false;
    let mut first = true;
    loop {
        match pattern {
            [']', rest @ ..] if !first => {
                return Some((rest, holds != negated));
            }
            [low, '-', high, rest @ ..] if *high != ']' => {
                holds = holds || (*low..=*high).contains(&letter);
                pattern = rest;
            }
            [one, rest @ ..] => {
                holds = holds || letter == *one;
                pattern = rest;
            }
            [] => return None,
        }
        first = false;
    }
}

fn is_a_pattern(name: &str) -> bool {
    name.contains(['*', '?', '['])
}

fn holds_a_pattern(path: &Path) -> bool {
    path.components().any(
        |component| matches!(component, Component::Normal(name) if name.to_str().is_some_and(is_a_pattern)),
    )
}

fn below(path: &Path, name: &OsStr) -> PathBuf {
    let mut below = PathBuf::with_capacity(path.as_os_str().len() + 1 + name.len());
    below.push(path);
    below.push(name);
    below
}

pub fn expand(
    path: &Path,
    share: &Share,
    goes_on: &dyn Fn() -> bool,
) -> Result<Counted<PathBuf>, Problem> {
    let mut found = Counted::new(share);
    if !holds_a_pattern(path) || fs::symlink_metadata(path).is_ok() {
        found.keep(path.to_path_buf())?;
        return Ok(found);
    }
    found.keep(PathBuf::new())?;
    for component in path.components() {
        let pattern = match component {
            Component::Normal(name) => name.to_str().filter(|name| is_a_pattern(name)),
            _ => None,
        };
        let mut next = Counted::new(share);
        if let Some(pattern) = pattern {
            let mut letters = Counted::new(share);
            for letter in pattern.chars() {
                letters.push(letter, 0)?;
            }
            if !is_valid(&letters) {
                return Err(Problem::new(
                    Reason::BadPath,
                    format!("{} is not a valid pattern", shown(path)),
                ));
            }
            matching(&found, &letters, share, goes_on, &mut next)?;
        } else {
            for path in found.iter() {
                if !goes_on() {
                    return Err(too_slow());
                }
                let path = below(path, component.as_os_str());
                if !matches!(component, Component::Normal(_)) || fs::symlink_metadata(&path).is_ok()
                {
                    next.keep(path)?;
                }
            }
        }
        found = next;
    }
    if !goes_on() {
        return Err(too_slow());
    }
    if found.is_empty() {
        return Err(Problem::new(
            Reason::NotFound,
            format!("{} matches nothing", shown(path)),
        ));
    }
    Ok(found)
}

fn matching(
    folders: &[PathBuf],
    pattern: &[char],
    share: &Share,
    goes_on: &dyn Fn() -> bool,
    found: &mut Counted<PathBuf>,
) -> Result<(), Problem> {
    let mut listed = CountedMap::new(share);
    for folder in folders {
        if !goes_on() {
            return Err(too_slow());
        }
        let Ok(real) = fs::canonicalize(folder) else {
            continue;
        };
        let text = real.capacity();
        if listed.insert(real, (), text)?.is_some() {
            continue;
        }
        let already = found.len();
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if !goes_on() {
                return Err(too_slow());
            }
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| matches(pattern, name)) {
                found.keep(below(folder, &name))?;
            }
            if found.len() as u64 > MOST_ENTRIES {
                return Err(too_many());
            }
        }
        found[already..].sort_unstable();
    }
    Ok(())
}

fn too_slow() -> Problem {
    Problem::new(
        Reason::Failed,
        "there are too many files to count in time; copy fewer at once",
    )
}

fn too_many() -> Problem {
    Problem::new(
        Reason::Unsupported,
        format!("a copy holds {MOST_ENTRIES} entries at most; copy fewer at once"),
    )
}

fn is_valid(pattern: &[char]) -> bool {
    let mut left = pattern;
    while let Some((first, rest)) = left.split_first() {
        left = if *first == '[' {
            match class(rest, ' ') {
                Some((rest, _)) => rest,
                None => return false,
            }
        } else {
            rest
        };
    }
    true
}

fn name_of(source: &Path, real: &Path) -> Result<String, Problem> {
    let named = match source.components().next_back() {
        Some(Component::Normal(name)) => Some(name),
        _ => real.file_name(),
    };
    let name = named.ok_or_else(|| {
        Problem::new(
            Reason::BadPath,
            format!(
                "{} is the root of a disk, which cannot be copied",
                shown(source)
            ),
        )
    })?;
    name.to_str()
        .map(str::to_string)
        .ok_or_else(|| not_utf8(source))
}

fn not_utf8(path: &Path) -> Problem {
    Problem::new(
        Reason::BadName,
        format!("{} has a name that is not UTF-8", shown(path)),
    )
}

fn what_is(told: &Metadata) -> What {
    if told.is_symlink() {
        What::Link
    } else if told.is_dir() {
        What::Folder
    } else if told.is_file() {
        What::File(told.len())
    } else {
        What::Failed(Why::Special)
    }
}

fn room_for_the_target(link: &Metadata) -> usize {
    if cfg!(windows) {
        return LONGEST_TARGET_ON_WINDOWS;
    }
    match usize::try_from(link.len()) {
        Ok(length) if length > 0 => length,
        _ => LONGEST_TARGET_ELSEWHERE,
    }
}

impl Plan {
    pub fn new(
        sources: &[PathBuf],
        recursive: bool,
        share: Share,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<Self, Problem> {
        let mut plan = Self {
            roots: Counted::new(&share),
            entries: Counted::new(&share),
            names: Counted::new(&share),
            longest_path: 0,
            longest_target: 0,
            totals: Totals::default(),
            share,
        };
        let mut names = CountedMap::new(&plan.share);
        for source in sources {
            if !goes_on() {
                return Err(too_slow());
            }
            let refused = |error: &io::Error| Problem::of(error, &shown(source));
            let real = fs::canonicalize(source).map_err(|error| refused(&error))?;
            let name = name_of(source, &real)?;
            let told = fs::symlink_metadata(&real).map_err(|error| refused(&error))?;
            let what = what_is(&told);
            let planned = plan.named(what, &name, 0)?;
            let text = name.capacity();
            if let Some(other) = names.insert(name, source, text)? {
                return Err(Problem::new(
                    Reason::BadPath,
                    format!(
                        "{} and {} have the same name, so one would replace the other",
                        shown(other),
                        shown(source)
                    ),
                ));
            }
            match what {
                What::Folder if !recursive => {
                    return Err(Problem::new(
                        Reason::BadPath,
                        format!("{} is a folder; copying one needs recursive", shown(source)),
                    ));
                }
                What::Failed(why) => return Err(why.problem(source)),
                What::File(_) => {
                    File::open(&real).map_err(|error| refused(&error))?;
                }
                _ => {}
            }
            plan.stretch(real.as_os_str().len() + planned.name_length as usize)?;
            plan.roots.keep(real.clone())?;
            plan.totals.roots += 1;
            plan.walk(real, planned, goes_on)?;
        }
        Ok(plan)
    }

    fn named(&mut self, what: What, name: &str, depth: u16) -> Result<Planned, Problem> {
        let (Ok(name_at), Ok(name_length)) =
            (u32::try_from(self.names.len()), u32::try_from(name.len()))
        else {
            return Err(NoMemory::ForNames.into());
        };
        self.names.extend(name.as_bytes())?;
        Ok(Planned {
            what,
            name_at,
            name_length,
            depth,
        })
    }

    fn name(&self, planned: Planned) -> &str {
        let start = planned.name_at as usize;
        let name = &self.names[start..start + planned.name_length as usize];
        std::str::from_utf8(name).unwrap_or_default()
    }

    fn stretch(&mut self, path: usize) -> Result<(), NoMemory> {
        if path > self.longest_path {
            self.share
                .take(COPIES_OF_A_PATH * (path - self.longest_path))?;
            self.longest_path = path;
        }
        Ok(())
    }

    fn stretch_target(&mut self, target: usize) -> Result<(), NoMemory> {
        if target > self.longest_target {
            self.share
                .take(COPIES_OF_A_TARGET * (target - self.longest_target))?;
            self.longest_target = target;
        }
        Ok(())
    }

    fn walk(
        &mut self,
        mut path: PathBuf,
        root: Planned,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<(), Problem> {
        let mut at = 0;
        let mut waiting = Counted::new(&self.share);
        waiting.push(root, 0)?;
        while let Some(planned) = waiting.pop() {
            let depth = planned.depth;
            if depth > 0 {
                while at >= depth {
                    path.pop();
                    at -= 1;
                }
                path.push(self.name(planned));
                at = depth;
            }
            let mut failed = None;
            match planned.what {
                What::Folder if usize::from(depth) + 1 >= DEEPEST => {
                    let what = What::Failed(Why::TooDeep);
                    self.entries.push(Planned { what, ..planned }, 0)?;
                    continue;
                }
                What::Folder => {
                    if let Err(error) = self.list(&path, depth + 1, &mut waiting, goes_on)? {
                        let what = What::Failed(Why::of(&error));
                        failed = Some(Planned { what, ..planned });
                    }
                }
                What::File(size) => self.totals.size = self.totals.size.saturating_add(size),
                What::Link | What::Failed(_) => {}
            }
            if !matches!(planned.what, What::Failed(_)) {
                self.totals.entries += 1;
            }
            self.entries.push(planned, 0)?;
            if let Some(failed) = failed {
                self.entries.push(failed, 0)?;
            }
            if self.entries.len() as u64 > MOST_ENTRIES {
                return Err(too_many());
            }
            if !goes_on() {
                return Err(too_slow());
            }
        }
        Ok(())
    }

    fn list(
        &mut self,
        folder: &Path,
        depth: u16,
        waiting: &mut Counted<Planned>,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<io::Result<()>, Problem> {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) => return Ok(Err(error)),
        };
        let (already, text) = (waiting.len(), self.names.len());
        for entry in entries {
            if !goes_on() {
                break;
            }
            let name = match entry {
                Ok(entry) => entry.file_name(),
                Err(error) => {
                    waiting.truncate(already);
                    self.names.truncate(text);
                    return Ok(Err(error));
                }
            };
            if name.to_str().is_some_and(is_staging) {
                continue;
            }
            let told_as = name.to_string_lossy();
            self.stretch(folder.as_os_str().len() + 1 + told_as.len())?;
            let what = if name.to_str().is_none() {
                What::Failed(Why::NotUtf8)
            } else {
                match fs::symlink_metadata(below(folder, &name)) {
                    Ok(told) => {
                        let what = what_is(&told);
                        if matches!(what, What::Link) {
                            self.stretch_target(room_for_the_target(&told))?;
                        }
                        what
                    }
                    Err(error) => What::Failed(Why::of(&error)),
                }
            };
            waiting.push(self.named(what, &told_as, depth)?, 0)?;
        }
        waiting[already..].sort_unstable_by(|one, other| self.name(*other).cmp(self.name(*one)));
        Ok(Ok(()))
    }

    pub const fn totals(&self) -> Totals {
        self.totals
    }

    pub fn pack<W: Write>(&self, out: W) -> io::Result<u64> {
        let mut failures = 0;
        self.pack_telling(out, |_, _| failures += 1)?;
        Ok(failures)
    }

    pub fn pack_telling<W: Write>(
        &self,
        out: W,
        mut failed: impl FnMut(&str, &Problem),
    ) -> io::Result<()> {
        let mut writer = Writer::new(out);
        let mut roots = self.roots.iter();
        let mut root = Path::new("");
        let mut path = PathBuf::new();
        let mut relative = String::new();
        let mut above: Vec<usize> = Vec::new();
        let mut below_a_failure = None;
        for planned in self.entries.iter().copied() {
            if below_a_failure.is_some_and(|depth| planned.depth > depth) {
                continue;
            }
            below_a_failure = None;
            while above.len() > usize::from(planned.depth) {
                relative.truncate(above.pop().unwrap_or_default());
                path.pop();
            }
            if planned.depth == 0 {
                if !matches!(planned.what, What::Failed(_)) {
                    root = roots.next().map_or(root, PathBuf::as_path);
                }
                path = root.to_path_buf();
            } else {
                path.push(self.name(planned));
            }
            above.push(relative.len());
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(self.name(planned));
            let packed = match planned.what {
                What::Failed(why) => Err(why.problem(&path)),
                What::Folder => folder(&path, &relative),
                What::Link => link(&path, &relative),
                What::File(size) => pack_file(&mut writer, &path, &relative, size)?,
            };
            let entry = match packed {
                Ok(entry) => entry,
                Err(problem) => {
                    failed(&relative, &problem);
                    if matches!(planned.what, What::Folder) {
                        below_a_failure = Some(planned.depth);
                    }
                    Some(Entry {
                        path: relative.clone(),
                        kind: Kind::Failed(problem),
                        mode: 0,
                        modified: None,
                    })
                }
            };
            if let Some(entry) = entry {
                writer.entry(&entry)?;
            }
        }
        writer.finish()?;
        Ok(())
    }
}

#[cfg(unix)]
fn mode_of(told: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    told.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn mode_of(told: &Metadata) -> u32 {
    if told.is_dir() {
        0o755
    } else if told.permissions().readonly() {
        0o444
    } else {
        0o644
    }
}

fn entry(relative: &str, kind: Kind, told: &Metadata) -> Entry {
    Entry {
        path: relative.to_string(),
        kind,
        mode: mode_of(told),
        modified: told.modified().ok().map(Stamp::of),
    }
}

fn folder(path: &Path, relative: &str) -> Packed {
    let told = fs::symlink_metadata(path).map_err(|error| Problem::of(&error, &shown(path)))?;
    if !told.is_dir() {
        return Err(changed(path));
    }
    Ok(Some(entry(relative, Kind::Folder, &told)))
}

fn link(path: &Path, relative: &str) -> Packed {
    let refused = |error: &io::Error| Problem::of(error, &shown(path));
    let told = fs::symlink_metadata(path).map_err(|error| refused(&error))?;
    let target = fs::read_link(path).map_err(|error| refused(&error))?;
    let target = shown(&target);
    if target.contains('\u{fffd}') {
        return Err(not_utf8(path));
    }
    let kind = Kind::Link {
        target: if cfg!(windows) {
            target.replace('\\', "/")
        } else {
            target
        },
        to_folder: leads_to_a_folder(path, &told),
    };
    Ok(Some(entry(relative, kind, &told)))
}

#[cfg(windows)]
fn leads_to_a_folder(_: &Path, told: &Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt;

    told.file_type().is_symlink_dir()
}

#[cfg(not(windows))]
fn leads_to_a_folder(path: &Path, _: &Metadata) -> bool {
    fs::metadata(path).is_ok_and(|told| told.is_dir())
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    options.open(path)
}

fn changed(path: &Path) -> Problem {
    Problem::new(
        Reason::Changed,
        format!("{} changed while it was being copied", shown(path)),
    )
}

type Packed = Result<Option<Entry>, Problem>;

fn pack_file<W: Write>(
    writer: &mut Writer<W>,
    path: &Path,
    relative: &str,
    size: u64,
) -> io::Result<Packed> {
    let opened = open(path).and_then(|file| file.metadata().map(|told| (file, told)));
    let (mut file, before) = match opened {
        Ok(opened) => opened,
        Err(error) => return Ok(Err(Problem::of(&error, &shown(path)))),
    };
    if !before.is_file() || before.len() != size {
        return Ok(Err(changed(path)));
    }
    if size == 0 {
        match file.read(&mut [0; 1]) {
            Ok(0) => {}
            Ok(_) => {
                return Ok(Err(Problem::new(
                    Reason::Unsupported,
                    format!("{} has content but tells no size", shown(path)),
                )));
            }
            Err(error) => return Ok(Err(Problem::of(&error, &shown(path)))),
        }
    }
    writer.entry(&entry(relative, Kind::File { size }, &before))?;
    let mut buffer = vec![0; usize::try_from(size).map_or(CHUNK, |size| size.min(CHUNK))];
    let most = buffer.len();
    let mut left = size;
    let mut problem = None;
    while left > 0 {
        let wanted = usize::try_from(left).map_or(most, |left| left.min(most));
        let count = match file.read(&mut buffer[..wanted]) {
            Ok(0) => {
                problem = Some(changed(path));
                break;
            }
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                problem = Some(Problem::of(&error, &shown(path)));
                break;
            }
        };
        writer.data(&buffer[..count])?;
        left -= count as u64;
    }
    buffer.fill(0);
    while left > 0 {
        let count = usize::try_from(left).map_or(most, |left| left.min(most));
        writer.data(&buffer[..count])?;
        left -= count as u64;
    }
    writer.end_of_data(size)?;
    if problem.is_none() {
        let rewritten = file.metadata().map_or(true, |after| {
            after.len() < size
                || (after.len() == size && after.modified().ok() != before.modified().ok())
        });
        problem = rewritten.then(|| changed(path));
    }
    Ok(problem.map_or(Ok(None), Err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Budget;
    use std::sync::Arc;

    fn share() -> Share {
        Arc::new(Budget::default()).share().unwrap()
    }

    fn letters(pattern: &str) -> Vec<char> {
        pattern.chars().collect()
    }

    #[test]
    fn a_pattern_matches_names_part_by_part() {
        for (pattern, name, expected) in [
            ("*.log", "a.log", true),
            ("*.log", "a.txt", false),
            ("*", "", true),
            ("a?c", "aéc", true),
            ("a?c", "ac", false),
            ("[a-c]x", "bx", true),
            ("[^a-c]x", "bx", false),
            ("[^a-c]x", "zx", true),
            ("[]]", "]", true),
            ("a*b*c", "a--b--c", true),
            ("[ab]", "", false),
        ] {
            assert_eq!(
                matches(&letters(pattern), name),
                expected,
                "{pattern} {name}"
            );
        }
        assert!(!is_valid(&letters("a[b")) && is_valid(&letters("a[]b]*")));
        assert!(!matches(&letters(&"*a".repeat(60)), &"a".repeat(59)));
    }

    #[test]
    fn a_path_that_exists_is_not_read_as_a_pattern() {
        let folder = tempfile::tempdir().unwrap();
        let root = crate::local::exact(folder.path()).unwrap();
        for name in ["a[1].txt", "a1.txt", "b.txt"] {
            fs::write(root.join(name), name).unwrap();
        }
        let names = |pattern: &str| {
            expand(&root.join(pattern), &share(), &|| true).map(|found| {
                found
                    .iter()
                    .map(|path| path.file_name().unwrap().to_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(names("a[1].txt").unwrap(), ["a[1].txt"]);
        assert_eq!(names("?[1].txt").unwrap(), ["a1.txt"]);
        assert_eq!(names("*.txt").unwrap(), ["a1.txt", "a[1].txt", "b.txt"]);
        assert_eq!(names("*.md").unwrap_err().reason, Reason::NotFound);
        assert_eq!(names("[a").unwrap_err().reason, Reason::BadPath);
        assert_eq!(
            Plan::new(&[root.join("gone")], true, share(), &|| true)
                .unwrap_err()
                .reason,
            Reason::NotFound
        );
    }
}
