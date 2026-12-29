use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::neighbors::{Presence, Turn};
use super::objects::{FileId, Refusal};
use super::windows;
use super::workdir::{Workdir, find_again, reopen, volume_of};

const MARKS_DIR_NAME: &str = "sandbox-marks";

const MAX_MARK_BYTES: u64 = 1024 * 1024 * 1024;

const NEXT_PANE_GRACE: Duration = Duration::from_secs(3);

const ENDING_PROGRAMS_PATIENCE: Duration = Duration::from_secs(1);

static TURN: Mutex<()> = Mutex::new(());

static RELEASING: Mutex<Option<PathBuf>> = Mutex::new(None);

static RELEASED: Condvar = Condvar::new();

#[derive(Debug, Default, Serialize, Deserialize)]
struct Mark {
    folder: PathBuf,
    identity: Vec<u8>,
    sid: String,
    is_complete: bool,
    is_walked: bool,
    files: Vec<FileId>,
    #[serde(default)]
    has_no_filter: bool,
    #[serde(default)]
    earlier_programs: String,
    #[serde(default)]
    boot: Option<String>,
}

fn marks_dir(home: &Path) -> PathBuf {
    home.join(MARKS_DIR_NAME)
}

fn mark_path(home: &Path, sid: &str) -> PathBuf {
    marks_dir(home).join(format!("{sid}.json"))
}

fn read_mark(path: &Path) -> std::io::Result<Mark> {
    let bytes = paneflow_home::read_regular_capped(path, MAX_MARK_BYTES)?;
    serde_json::from_slice(&bytes).map_err(std::io::Error::from)
}

fn releasing() -> MutexGuard<'static, Option<PathBuf>> {
    RELEASING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn is_being_released(folder: &Path) -> bool {
    releasing()
        .as_deref()
        .is_some_and(|released| crate::folder_claims::folders_overlap(released, folder))
}

pub(super) fn wait_for_the_release_of(folder: &Path) {
    let overlaps = |released: &mut Option<PathBuf>| {
        released
            .as_deref()
            .is_some_and(|released| crate::folder_claims::folders_overlap(released, folder))
    };
    drop(
        RELEASED
            .wait_while(releasing(), overlaps)
            .unwrap_or_else(PoisonError::into_inner),
    );
}

struct Release;

impl Release {
    fn of(folder: &Path) -> Self {
        *releasing() = Some(folder.to_path_buf());
        Self
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        *releasing() = None;
        RELEASED.notify_all();
    }
}

fn write_mark(home: &Path, mark: &Mark) -> Result<(), String> {
    paneflow_home::create_private_dir_all(&marks_dir(home))
        .and_then(|()| {
            let text = serde_json::to_vec(mark).map_err(std::io::Error::from)?;
            paneflow_home::write_atomically(&mark_path(home, &mark.sid), &text)
        })
        .map_err(|error| {
            format!(
                "cannot record the rights added to {}: {error}",
                mark.folder.display()
            )
        })
}

pub(super) fn open_to_the_sandbox(home: &Path, workdir: &Workdir) -> Result<Presence, String> {
    let shared = |error: std::io::Error| {
        format!(
            "cannot open {} to the sandbox: {error}",
            workdir.path().display()
        )
    };
    let _turn = Turn::take().map_err(shared)?;
    let presence = Presence::in_folder(workdir.sid()).map_err(shared)?;
    let Some(folder) = windows::folder_with_rights(workdir.path())? else {
        return Ok(presence);
    };
    let sandbox = windows::sandbox_of(workdir.sid())?;
    let earlier = match read_mark(&mark_path(home, workdir.sid())) {
        Ok(earlier) if earlier.is_from_before_a_restart() => {
            let earlier = earlier.with_programs_running_now();
            write_mark(home, &earlier)?;
            earlier
        }
        Ok(mut earlier) => {
            let mut programs = earlier.programs();
            if programs.add_own_windows_session() {
                earlier.earlier_programs = programs.to_string();
                write_mark(home, &earlier)?;
            }
            earlier
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Mark::default().with_programs_running_now()
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
            ) =>
        {
            Mark::default()
        }
        Err(error) => return Err(shared(error)),
    };
    if earlier.is_complete && sandbox.is_complete_on(&folder.rights, earlier.refusal()) {
        return Ok(presence);
    }
    let mut mark = Mark {
        folder: workdir.path().to_path_buf(),
        identity: workdir.identity().to_vec(),
        sid: workdir.sid().to_string(),
        is_complete: false,
        is_walked: false,
        has_no_filter: false,
        files: earlier.files,
        earlier_programs: earlier.earlier_programs,
        boot: earlier.boot,
    };
    mark.add_files(folder.volume.everything_in(folder.id));
    write_mark(home, &mark)?;
    let above = windows::rights_above(workdir.path());
    let refused = |error| windows::refused_marks(workdir.path(), &error);
    let opened = sandbox
        .open_tree(&folder, above.as_ref())
        .map_err(refused)?;
    windows::warn_without_a_filter(workdir.path(), opened.refusal);
    mark.add_files(opened.files);
    mark.has_no_filter = opened.refusal == Refusal::EntryAlone;
    mark.is_complete = true;
    write_mark(home, &mark)?;
    Ok(presence)
}

impl Mark {
    fn with_programs_running_now(self) -> Self {
        Self {
            earlier_programs: paneflow_home::EarlierPrograms::all_running_now().to_string(),
            boot: paneflow_home::this_boot(),
            ..self
        }
    }

    fn refusal(&self) -> Refusal {
        if self.has_no_filter {
            Refusal::EntryAlone
        } else {
            Refusal::FilterAndEntry
        }
    }

    fn programs(&self) -> paneflow_home::EarlierPrograms {
        paneflow_home::EarlierPrograms::parse(&self.earlier_programs)
    }

    fn is_from_before_a_restart(&self) -> bool {
        match (&self.boot, paneflow_home::this_boot()) {
            (Some(then), Some(now)) => *then != now,
            _ => self.programs().ran_before_the_computer_restarted(),
        }
    }

    fn program_left(&self, home: &Path) -> std::io::Result<Option<paneflow_home::Program>> {
        if self.is_from_before_a_restart() {
            return Ok(None);
        }
        paneflow_home::program_of_a_sandboxed_folder(home, &self.sid, &self.programs())
    }

    fn add_files(&mut self, files: Vec<FileId>) {
        self.files.extend(files);
        self.files.sort_unstable();
        self.files.dedup();
    }
}

fn close_to_the_sandbox(home: &Path, mark: &mut Mark) -> Result<(), String> {
    if paneflow_home::folder_sandbox_sid(&mark.identity) != mark.sid {
        return Err("its record names another folder".into());
    }
    let volume = volume_of(&mark.folder, &mark.identity).ok_or("its drive is not there")?;
    let found = match reopen(&mark.folder) {
        Ok(found) if found.sid() == mark.sid => Some(found),
        _ => find_again(&volume, &mark.identity)
            .map_err(|error| error.to_string())?
            .filter(|found| found.sid() == mark.sid),
    };
    let folder = found
        .as_ref()
        .map_or(mark.folder.as_path(), Workdir::path)
        .to_path_buf();
    let _release = Release::of(&folder);
    let _no_pane_starts_there = crate::folder_claims::claim_folders(
        home,
        paneflow_home::Claimant::GitAction,
        std::slice::from_ref(&folder),
        ENDING_PROGRAMS_PATIENCE,
    )
    .map_err(|error| match error {
        paneflow_home::ClaimError::Held(_) => "a sandboxed pane is open there".to_string(),
        paneflow_home::ClaimError::LeftBehind(left) => left.to_string(),
        paneflow_home::ClaimError::Io(error) => error.to_string(),
    })?;
    let _turn = Turn::take().map_err(|error| error.to_string())?;
    if Presence::exists_in(&mark.sid).map_err(|error| error.to_string())? {
        return Err("another Paneflow server has a sandboxed pane there".into());
    }
    if let Some(program) = mark.program_left(home).map_err(|error| error.to_string())? {
        return Err(format!(
            "{} (process {}) still runs there in a sandbox",
            program.name, program.pid
        ));
    }
    let root = match &found {
        Some(found) if !mark.is_walked => {
            windows::folder_with_rights(found.path())?.map(|folder| folder.id)
        }
        _ => None,
    };
    let left = windows::sandbox_of(&mark.sid)?.close(&volume, root, &mark.files);
    if left.is_empty() {
        return Ok(());
    }
    let count = left.len();
    mark.files = left;
    mark.is_complete = false;
    mark.is_walked = true;
    write_mark(home, mark)?;
    Err(format!("{count} of its files cannot be changed yet"))
}

pub fn close_folders(home: &Path) {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let Ok(entries) = std::fs::read_dir(marks_dir(home)) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.extension() != Some("json".as_ref()) {
            continue;
        }
        let closed = read_mark(&path)
            .map_err(|error| error.to_string())
            .and_then(|mut mark| {
                close_to_the_sandbox(home, &mut mark)
                    .map_err(|error| format!("{}: {error}", mark.folder.display()))
            });
        match closed {
            Ok(()) => {
                let _ = std::fs::remove_file(&path);
            }
            Err(error) => {
                log::info!("paneflow-host: the rights of a sandbox stay for now on {error}");
            }
        }
    }
}

pub fn close_folders_of_earlier_versions(home: &Path) {
    for folder in paneflow_home::sandboxed_folders_in(home).unwrap_or_default() {
        let Ok(workdir) = reopen(&folder) else {
            continue;
        };
        let is_open = || {
            let sandbox = windows::sandbox_of(workdir.sid()).ok()?;
            let folder = windows::folder_with_rights(workdir.path()).ok()??;
            sandbox.has_opened(&folder.rights).then_some(())
        };
        if mark_path(home, workdir.sid()).exists() || is_open().is_none() {
            continue;
        }
        let mut mark = Mark {
            folder: workdir.path().to_path_buf(),
            identity: workdir.identity().to_vec(),
            sid: workdir.sid().to_string(),
            ..Mark::default()
        };
        drop(workdir);
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = close_to_the_sandbox(home, &mut mark) {
            log::info!(
                "paneflow-host: the rights of a sandbox stay for now on {}: {error}",
                folder.display()
            );
        }
    }
}

pub(super) fn close_folders_unless_a_pane_follows(home: &Path) {
    in_the_background(home, |home| {
        std::thread::sleep(NEXT_PANE_GRACE);
        close_folders(home);
    });
}

pub fn close_folders_soon(home: &Path, earlier_versions: bool) {
    if !earlier_versions && !marks_dir(home).is_dir() {
        return;
    }
    in_the_background(home, move |home| {
        close_folders(home);
        if earlier_versions {
            close_folders_of_earlier_versions(home);
        }
    });
}

fn in_the_background(home: &Path, work: impl FnOnce(&Path) + Send + 'static) {
    let home = home.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("paneflow-host-sandbox-marks".into())
        .spawn(move || work(&home));
    if let Err(error) = spawned {
        log::warn!("paneflow-host: cannot take back the rights of a sandbox yet: {error}");
    }
}
#[cfg(test)]
mod tests {
    use super::super::objects::{Request, Rights, describe, rights_at, seams};
    use super::*;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    };

    struct Bench {
        root: tempfile::TempDir,
        user: String,
        marks_inheritance: bool,
    }

    impl Bench {
        fn new() -> Self {
            Self::furnished(false)
        }

        fn furnished(marks_inheritance: bool) -> Self {
            let bench = Self {
                root: tempfile::tempdir().unwrap(),
                user: windows::current_user_sid().unwrap(),
                marks_inheritance,
            };
            bench.describe("", "D:P(A;OICI;FA;;;USER)(A;OICI;FA;;;SY)");
            for folder in ["home", "other-home", "app/src/deep", "outside"] {
                std::fs::create_dir_all(bench.at(folder)).unwrap();
            }
            for file in ["app/tool.exe", "app/src/main.rs", "app/src/deep/note"] {
                std::fs::write(bench.at(file), "mine").unwrap();
            }
            bench
        }

        fn at(&self, name: &str) -> PathBuf {
            self.root.path().join(name)
        }

        fn describe(&self, name: &str, text: &str) {
            let mut text = text.replace("USER", &self.user);
            if self.marks_inheritance && text.starts_with("D:") {
                text = text.replacen('(', "ARAI(", 1);
            }
            describe(&self.at(name), &text);
        }

        fn rights(&self) -> Vec<(PathBuf, Rights)> {
            fn all(folder: &Path, found: &mut Vec<(PathBuf, Rights)>) {
                found.push((folder.to_path_buf(), rights_at(folder)));
                for entry in std::fs::read_dir(folder).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() {
                        all(&entry.path(), found);
                    } else {
                        found.push((entry.path(), rights_at(&entry.path())));
                    }
                }
            }
            let mut found = Vec::new();
            for folder in ["app", "outside"] {
                all(&self.at(folder), &mut found);
            }
            for (path, _) in &mut found {
                *path = path.strip_prefix(self.root.path()).unwrap().to_path_buf();
            }
            found.sort_by(|one, other| one.0.cmp(&other.0));
            found
        }

        fn open(&self, home: &str, folder: &str) -> Presence {
            open_to_the_sandbox(&self.at(home), &reopen(&self.at(folder)).unwrap()).unwrap()
        }

        fn close(&self, home: &str) {
            self.close_until(home, |bench| !bench.is_marked(home));
        }

        fn close_until(&self, home: &str, is_done: impl Fn(&Self) -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                close_folders(&self.at(home));
                if is_done(self) {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the folder stays open, kept by {:?}: {:#?}",
                    self.program_that_may_be_left(),
                    self.rights()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        fn rights_without_marks(&self) -> RightsByPath {
            let rights = self.rights().into_iter();
            rights
                .map(|(path, rights)| (path, rights.without_inheritance_marks()))
                .collect()
        }

        fn program_that_may_be_left(&self) -> std::io::Result<Option<paneflow_home::Program>> {
            let sid = reopen(&self.at("app")).unwrap().sid().to_string();
            let none_known = paneflow_home::EarlierPrograms::parse("");
            paneflow_home::program_of_a_sandboxed_folder(&self.at("home"), &sid, &none_known)
        }

        fn is_marked(&self, home: &str) -> bool {
            std::fs::read_dir(marks_dir(&self.at(home)))
                .unwrap()
                .next()
                .is_some()
        }

        fn mark_of(&self, folder: &str) -> PathBuf {
            mark_path(&self.at("home"), reopen(&self.at(folder)).unwrap().sid())
        }
    }

    fn move_once_nothing_reads_it(folder: &Path, to: &Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            match std::fs::rename(folder, to) {
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => assert!(
                    std::time::Instant::now() < deadline,
                    "another program still reads {}: {error}",
                    folder.display()
                ),
                moved => return moved.unwrap(),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn work_in(bench: &Bench) {
        std::fs::create_dir_all(bench.at("app/src/made/deep")).unwrap();
        for name in ["app/src/made.exe", "app/src/made/deep/file", "app/made"] {
            std::fs::write(bench.at(name), "made").unwrap();
        }
        std::fs::copy(
            bench.at("app/tool.exe"),
            bench.at("app/src/made/copied.exe"),
        )
        .unwrap();
        for place in ["app/src/moved", "app/moved"] {
            let folder = bench.at("outside").join("moved");
            std::fs::create_dir_all(folder.join("deep")).unwrap();
            std::fs::write(folder.join("deep/file"), "moved").unwrap();
            move_once_nothing_reads_it(&folder, &bench.at(place));
        }
    }

    type RightsByPath = Vec<(PathBuf, Rights)>;

    fn differences(kept: &RightsByPath, expected: &RightsByPath) -> RightsByPath {
        let without = |all: &RightsByPath, others: &RightsByPath| {
            let mut only = all.clone();
            only.retain(|one| !others.contains(one));
            only
        };
        [without(kept, expected), without(expected, kept)].concat()
    }

    fn in_any_order(rights: &RightsByPath) -> RightsByPath {
        let rights = rights.iter().cloned();
        rights
            .map(|(path, rights)| (path, rights.in_any_order()))
            .collect()
    }

    fn gives_files_nothing(set_up: &[(&str, &str)]) -> bool {
        set_up.iter().any(|(_, text)| text.contains("(A;CI;"))
    }

    fn rewrite_the_rights_in(bench: &Bench, denies: bool) {
        for (name, change) in [
            ("app/src/made", ["/grant", "*S-1-5-32-546:(OI)(CI)R"]),
            ("app/tool.exe", ["/grant", "*S-1-5-32-546:R"]),
            ("app", ["/grant", "*S-1-5-32-546:(OI)(CI)R"]),
            ("app", ["/deny", "*S-1-1-0:(CI)(DC)"]),
        ] {
            if change[0] == "/deny" && !denies {
                continue;
            }
            let changed = std::process::Command::new("icacls.exe")
                .arg(bench.at(name))
                .args(change)
                .output()
                .unwrap();
            assert!(changed.status.success(), "{changed:?}");
        }
    }

    #[test]
    fn a_closed_folder_has_the_rights_it_had_before_whatever_they_were() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_closed_folder_has_the_rights_it_had_before_whatever_they_were,
        )
        .unwrap()
        {
            return;
        }
        let set_ups: [&[(&str, &str)]; 19] = [
            &[],
            &[("app", "D:P(A;OICI;0x1301bf;;;USER)")],
            &[("app", "D:(A;OICI;0x1301bf;;;USER)(A;OICI;FA;;;WD)")],
            &[("app", "D:(D;;0x40;;;WD)(A;OICI;FA;;;USER)")],
            &[("app", "D:(D;OICIIO;0x40;;;WD)(A;OICI;FA;;;USER)")],
            &[("app", "D:(D;CI;0x40;;;WD)(A;OICI;FA;;;USER)")],
            &[("app", "D:P(A;OICI;FA;;;USER)(A;CIIO;0x80000;;;USER)")],
            &[("app", "D:P(A;OICI;0x1301bf;;;USER)(A;CIIO;0x80000;;;USER)")],
            &[("app", "D:(A;OICI;FA;;;USER)(D;OICI;0x10000;;;BG)")],
            &[("app", "S:(ML;OICI;NW;;;ME)")],
            &[("app", "S:(ML;;NWNR;;;ME)")],
            &[
                ("app", "S:(ML;OICI;NW;;;LW)"),
                ("app/src", "S:(ML;;NW;;;LW)"),
            ],
            &[("app/tool.exe", "S:(ML;;NW;;;S-1-16-6144)")],
            &[
                ("app/src", "D:P(A;OICI;FA;;;USER)"),
                ("app/src/deep", "D:P(A;OICI;0x1301bf;;;USER)"),
                ("app/src/deep/note", "D:P(A;;0x1301bf;;;USER)"),
            ],
            &[("app/src", "D:(A;OICI;FA;;;USER)(A;OICIID;0x1200a9;;;BU)")],
            &[("app/src/deep", "S:(ML;OICI;NW;;;ME)")],
            &[("app/src", "D:P(A;;FA;;;USER)")],
            &[
                ("app", "D:P(A;CI;FA;;;USER)"),
                ("app/src", "D:P(A;CI;FA;;;USER)"),
            ],
            &[("app/src", "D:P(D;CI;0x40;;;WD)(A;OICI;FA;;;USER)")],
        ];
        let cases = set_ups
            .into_iter()
            .flat_map(|set_up| [(set_up, true), (set_up, false)]);
        for (set_up, marks_inheritance) in cases {
            let case = format!("{set_up:?} {marks_inheritance}");
            let [bench, never_opened] = [(); 2].map(|()| {
                let bench = Bench::furnished(marks_inheritance);
                for (name, text) in set_up {
                    bench.describe(name, text);
                }
                bench
            });
            let before = bench.rights();
            drop(bench.open("home", "app"));
            drop(bench.open("home", "app"));
            assert_ne!(bench.rights(), before, "{case}");
            for folder in ["app", "app/src", "app/src/deep"] {
                let level = rights_at(&bench.at(folder)).level().unwrap();
                assert!(level <= windows::PANE_INTEGRITY, "{folder} {case}");
            }
            bench.close("home");
            assert_eq!(bench.rights(), before, "{case}");

            drop(bench.open("home", "app"));
            for bench in [&bench, &never_opened] {
                work_in(bench);
            }
            bench.close("home");
            assert_eq!(bench.rights(), never_opened.rights(), "{case}");

            if gives_files_nothing(set_up) || !(marks_inheritance || set_up.is_empty()) {
                continue;
            }

            drop(bench.open("home", "app"));
            for bench in [&bench, &never_opened] {
                rewrite_the_rights_in(bench, !case.contains("(D;"));
            }
            bench.close("home");
            if marks_inheritance {
                assert_eq!(bench.rights(), never_opened.rights(), "{case}");
                continue;
            }
            let marked = Bench::furnished(true);
            for (name, text) in set_up {
                marked.describe(name, text);
            }
            work_in(&marked);
            rewrite_the_rights_in(&marked, !case.contains("(D;"));
            let [kept, never_opened, marked] =
                [&bench, &never_opened, &marked].map(Bench::rights_without_marks);
            let expected_order = differences(&kept, &marked);
            let expected_entries = differences(&in_any_order(&kept), &in_any_order(&never_opened));
            assert!(
                expected_order.is_empty() && expected_entries.is_empty(),
                "{case}: kept then marked {expected_order:?}, kept then never opened {expected_entries:?}"
            );
        }
    }

    #[test]
    fn a_closing_cut_at_any_step_leaves_no_trace_once_it_is_done_again() {
        for step in 0.. {
            let bench = Bench::new();
            drop(bench.open("home", "app"));
            bench.describe("app", "D:P(A;OICI;FA;;;USER)");
            std::fs::create_dir_all(bench.at("app/later/deep")).unwrap();
            let marked = rights_at(&bench.at("app/later/deep"));
            assert!(marked.show_that_a_pane_was_open(), "{marked:?}");

            seams::cut_the_closing_after(Some(step));
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            let was_cut = loop {
                let home = bench.at("home");
                if std::panic::catch_unwind(|| close_folders(&home)).is_err() {
                    break true;
                }
                if !bench.is_marked("home") {
                    break false;
                }
                assert!(std::time::Instant::now() < deadline, "it never closes");
            };
            seams::cut_the_closing_after(None);
            bench.close("home");
            let left: Vec<_> = bench
                .rights()
                .into_iter()
                .filter(|(_, rights)| rights.show_that_a_pane_was_open())
                .collect();
            assert!(left.is_empty(), "cut at step {step}: {left:#?}");
            if !was_cut {
                assert!(step > bench.rights().len() / 2, "{step}");
                return;
            }
        }
    }

    static WARNINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    struct Warnings;

    impl log::Log for Warnings {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            if record.level() == log::Level::Warn
                && record.args().to_string().contains("access filter")
            {
                WARNINGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }

        fn flush(&self) {}
    }

    #[test]
    fn a_pane_opens_on_a_disk_without_access_filters_as_it_did_before() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_pane_opens_on_a_disk_without_access_filters_as_it_did_before,
        )
        .unwrap()
        {
            return;
        }
        log::set_logger(&Warnings).unwrap();
        log::set_max_level(log::LevelFilter::Warn);
        for request in [Request::ReadFilters, Request::SetFilters] {
            for code in [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED] {
                let bench = Bench::new();
                let before = bench.rights();
                seams::refuse(Some((request, code)));
                drop(bench.open("home", "app"));
                let opened = bench.rights();
                assert_eq!(
                    rights_at(&bench.at("app/src/deep")).level(),
                    Some(windows::PANE_INTEGRITY)
                );
                let folder = windows::folder_with_rights(&bench.at("app"));
                let sandbox = windows::sandbox_of(reopen(&bench.at("app")).unwrap().sid());
                let (folder, sandbox) = (folder.unwrap().unwrap(), sandbox.unwrap());
                assert!(sandbox.is_complete_on(&folder.rights, Refusal::EntryAlone));
                assert!(!sandbox.is_complete_on(&folder.rights, Refusal::FilterAndEntry));

                bench.describe("app/src/deep", "D:P(A;OICI;FA;;;USER)");
                let given = bench.rights();
                assert_ne!(given, opened);
                drop(bench.open("home", "app"));
                assert_eq!(bench.rights(), given, "it walked the whole folder again");
                let warned = WARNINGS.swap(0, std::sync::atomic::Ordering::SeqCst);
                assert_eq!(warned, 1, "{request:?} {code}");
                bench.describe("app/src/deep", "D:(A;OICI;FA;;;USER)(A;OICI;FA;;;SY)");
                bench.close("home");
                seams::refuse(None);
                let levels = |rights: &RightsByPath| -> Vec<_> {
                    rights.iter().map(|(_, rights)| rights.level()).collect()
                };
                assert_eq!(levels(&bench.rights()), levels(&before));
                let left = bench.rights();
                assert!(!left.iter().any(|(_, one)| one.show_that_a_pane_was_open()));
            }
        }
    }

    #[test]
    fn a_pane_never_opens_when_its_filter_is_refused_for_another_reason() {
        for request in [Request::ReadFilters, Request::SetFilters] {
            for code in [ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER] {
                let bench = Bench::new();
                seams::refuse(Some((request, code)));
                let workdir = reopen(&bench.at("app")).unwrap();
                let refused = open_to_the_sandbox(&bench.at("home"), &workdir);
                seams::refuse(None);
                assert!(refused.is_err(), "{request:?} {code}");
                assert_eq!(rights_at(&bench.at("app")).level(), None);
            }
        }
    }

    #[test]
    fn a_file_with_a_name_outside_the_folder_is_restored_after_its_name_inside_is_gone() {
        let bench = Bench::new();
        std::fs::write(bench.at("outside/tool.exe"), "shared").unwrap();
        std::fs::hard_link(bench.at("outside/tool.exe"), bench.at("app/shared.exe")).unwrap();
        let before = rights_at(&bench.at("outside/tool.exe"));
        let main = rights_at(&bench.at("app/src/main.rs"));
        let deep = rights_at(&bench.at("app/src/deep/note"));
        let presence = bench.open("home", "app");
        assert_ne!(rights_at(&bench.at("outside/tool.exe")), before);
        std::fs::remove_file(bench.at("app/shared.exe")).unwrap();
        std::fs::hard_link(bench.at("app/src/main.rs"), bench.at("outside/linked")).unwrap();
        std::fs::remove_file(bench.at("app/src/main.rs")).unwrap();
        move_once_nothing_reads_it(&bench.at("app/src/deep"), &bench.at("outside/deep"));
        std::fs::write(bench.at("outside/deep/made.exe"), "").unwrap();
        drop(presence);
        bench.close("home");
        assert_eq!(rights_at(&bench.at("outside/tool.exe")), before);
        assert_eq!(rights_at(&bench.at("outside/linked")), main);
        assert_eq!(rights_at(&bench.at("outside/deep/note")), deep);
        assert_eq!(rights_at(&bench.at("outside/deep/made.exe")).level(), None);
    }

    fn close_the_token_to_its_owner(program: &std::process::Child) {
        use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
        use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
        use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, WRITE_DAC};
        use windows_sys::Win32::System::Threading::OpenProcessToken;

        let nothing_for_the_owner: Vec<u16> =
            "D:P(A;;0x0;;;OW)".encode_utf16().chain([0]).collect();
        let mut token: HANDLE = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let closed = unsafe {
            OpenProcessToken(
                program.as_raw_handle(),
                READ_CONTROL | WRITE_DAC,
                &mut token,
            ) != 0
                && ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    nothing_for_the_owner.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                ) != 0
                && SetKernelObjectSecurity(token, DACL_SECURITY_INFORMATION, descriptor) != 0
        };
        assert!(closed, "{}", std::io::Error::last_os_error());
        drop(unsafe { OwnedHandle::from_raw_handle(token) });
        unsafe { LocalFree(descriptor) };
    }

    #[test]
    fn a_hidden_program_keeps_a_folder_open_only_until_the_computer_restarts() {
        use std::io::Read as _;

        let bench = Bench::new();
        let read = || read_mark(&bench.mark_of("app")).unwrap();
        let marked_before_a_restart_that_kept_the_system = || Mark {
            boot: Some("another".into()),
            ..read()
        };
        let marked_without_a_boot = || Mark {
            boot: None,
            earlier_programs: "4:1".into(),
            ..read()
        };
        let before_a_restart: [&dyn Fn() -> Mark; 2] = [
            &marked_before_a_restart_that_kept_the_system,
            &marked_without_a_boot,
        ];
        drop(bench.open("home", "app"));
        let mut program = std::process::Command::new("ping.exe")
            .args(["-n", "300", "127.0.0.1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = [0; 64];
        program
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut first)
            .unwrap();
        close_the_token_to_its_owner(&program);

        let kept_by = read().program_left(&bench.at("home"));
        close_folders(&bench.at("home"));
        let stays_open = bench.is_marked("home");
        let after_restarts = before_a_restart.map(|mark| {
            write_mark(&bench.at("home"), &mark()).unwrap();
            drop(bench.open("home", "app"));
            let opened_again = read();
            write_mark(&bench.at("home"), &mark()).unwrap();
            close_folders(&bench.at("home"));
            let stays_open = bench.is_marked("home");
            drop(bench.open("home", "app"));
            (opened_again, stays_open)
        });
        let ended_early = program.try_wait().unwrap();
        program.kill().unwrap();
        program.wait().unwrap();

        assert_eq!(ended_early, None, "the hidden program ended by itself");
        let kept_by = kept_by
            .unwrap()
            .map(|program| (program.pid, program.hidden));
        assert_eq!(kept_by, Some((program.id(), true)));
        assert!(stays_open);
        let known = format!(",{:x}:", std::process::id());
        for (opened_again, stays_open) in after_restarts {
            assert_eq!(opened_again.boot, paneflow_home::this_boot());
            assert!(
                opened_again.earlier_programs.contains(&known),
                "{opened_again:?}"
            );
            assert!(!stays_open);
        }
    }

    #[test]
    fn two_servers_open_and_close_the_same_or_nested_folders_in_any_order() {
        for (first, second) in [("app", "app"), ("app", "app/src"), ("app/src", "app")] {
            for first_closes_first in [true, false] {
                let bench = Bench::new();
                bench.describe("app/src/deep", "S:(ML;OICI;NW;;;ME)");
                let before = bench.rights();
                let one = bench.open("home", first);
                let two = bench.open("other-home", second);
                let mut panes = vec![("home", one), ("other-home", two)];
                if !first_closes_first {
                    panes.reverse();
                }
                let (closing, presence) = panes.remove(0);
                drop(presence);
                close_folders(&bench.at(closing));
                let still_open = if closing == "home" { second } else { first };
                let folder = windows::folder_with_rights(&bench.at(still_open))
                    .unwrap()
                    .unwrap();
                let sid = reopen(&bench.at(still_open)).unwrap().sid().to_string();
                assert!(
                    windows::sandbox_of(&sid)
                        .unwrap()
                        .is_complete_on(&folder.rights, Refusal::FilterAndEntry),
                    "{first} {second} {closing}"
                );
                drop(panes);
                close_folders(&bench.at("other-home"));
                bench.close_until("home", |bench| {
                    close_folders(&bench.at("other-home"));
                    !bench.is_marked("home") && !bench.is_marked("other-home")
                });
                assert_eq!(bench.rights(), before, "{first} {second} {closing}");
            }
        }
    }

    #[test]
    fn a_record_changed_by_hand_never_reaches_a_folder_no_pane_opened() {
        let bench = Bench::new();
        bench.describe("outside", "S:(ML;OICI;NW;;;S-1-16-6144)");
        std::fs::write(bench.at("outside/theirs"), "").unwrap();
        let before = bench.rights();
        let outside = reopen(&bench.at("outside")).unwrap();
        let folder = windows::folder_with_rights(&bench.at("outside"))
            .unwrap()
            .unwrap();
        let files = folder.volume.everything_in(folder.id);
        drop(bench.open("home", "app"));
        let path = bench.mark_of("app");
        let mut mark = read_mark(&path).unwrap();
        mark.files.extend(files.clone());
        mark.folder = bench.at("outside");
        write_mark(&bench.at("home"), &mark).unwrap();
        bench.close_until("home", |bench| bench.rights() == before);
        let mut mark = Mark {
            folder: bench.at("outside"),
            identity: outside.identity().to_vec(),
            sid: outside.sid().to_string(),
            files,
            ..Mark::default()
        };
        write_mark(&bench.at("home"), &mark).unwrap();
        close_folders(&bench.at("home"));
        assert_eq!(bench.rights(), before);
        drop(bench.open("home", "app"));
        mark = read_mark(&path).unwrap();
        mark.identity = outside.identity().to_vec();
        let opened = bench.rights();
        write_mark(&bench.at("home"), &mark).unwrap();
        close_folders(&bench.at("home"));
        assert_eq!(bench.rights(), opened);
    }

    #[test]
    fn a_hidden_program_that_ran_before_the_pane_never_keeps_its_folder_marked() {
        let bench = Bench::new();
        let before = bench.rights();
        let mut hidden = std::process::Command::new("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let _lifetime = paneflow_peer::PaneJob::contain(hidden.id(), None).unwrap();
        crate::process::tests::deny_every_access_to(&hidden);
        drop(bench.open("home", "app"));
        drop(bench.open("home", "app"));
        bench.close("home");
        let still_ran = hidden.try_wait().unwrap().is_none();
        hidden.kill().unwrap();
        hidden.wait().unwrap();
        assert!(
            still_ran,
            "the folder is closed only once the program ended"
        );
        assert_eq!(bench.rights(), before);
    }

    #[test]
    fn a_folder_stays_open_while_a_sandboxed_pane_holds_it() {
        let bench = Bench::new();
        let before = bench.rights();
        drop(bench.open("home", "app"));
        let opened = bench.rights();
        let sid = reopen(&bench.at("app")).unwrap().sid().to_string();
        let pane = paneflow_home::Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some(&sid),
        };
        let held = crate::folder_claims::claim_folders(
            &bench.at("home"),
            pane,
            &[bench.at("app/src")],
            Duration::ZERO,
        )
        .unwrap();
        close_folders(&bench.at("home"));
        assert_eq!(bench.rights(), opened);
        drop(held);
        bench.close("home");
        assert_eq!(bench.rights(), before);
    }

    #[test]
    fn a_moved_folder_is_closed_where_it_is_now_and_a_deleted_one_forgotten() {
        let bench = Bench::new();
        let before = rights_at(&bench.at("app/tool.exe"));
        drop(bench.open("home", "app"));
        let path = bench.mark_of("app");
        let mark = std::fs::read(&path).unwrap();
        move_once_nothing_reads_it(&bench.at("app"), &bench.at("moved"));
        std::fs::create_dir(bench.at("app")).unwrap();
        bench.close("home");
        assert_eq!(rights_at(&bench.at("moved/tool.exe")), before);

        std::fs::write(&path, &mark).unwrap();
        std::fs::remove_dir_all(bench.at("moved")).unwrap();
        bench.close("home");
    }

    #[test]
    fn a_folder_an_earlier_version_left_open_is_closed() {
        close_a_folder_an_earlier_version_left_open();
    }

    #[test]
    fn a_folder_an_earlier_version_left_open_is_closed_without_administrator_rights() {
        if !paneflow_process::rights::ran_with_ordinary_rights(
            a_folder_an_earlier_version_left_open_is_closed_without_administrator_rights,
        )
        .unwrap()
        {
            close_a_folder_an_earlier_version_left_open();
        }
    }

    fn close_a_folder_an_earlier_version_left_open() {
        let bench = Bench::new();
        paneflow_home::record_sandboxed_folder(&bench.at("home"), &bench.at("app")).unwrap();
        let sid = reopen(&bench.at("app")).unwrap().sid().to_string();
        let given = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                "$list = [IO.Directory]::GetAccessControl($env:OPENED); \
                 $sid = [Security.Principal.SecurityIdentifier]'{sid}'; \
                 $list.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid, 'Modify', 'ContainerInherit,ObjectInherit', 'None', 'Allow')); \
                 [IO.Directory]::SetAccessControl($env:OPENED, $list)"
            ))
            .env("OPENED", bench.at("app"))
            .output()
            .unwrap();
        assert!(given.status.success(), "{given:?}");
        let sandbox = windows::sandbox_of(&sid).unwrap();
        let opened = |name: &str| sandbox.has_opened(&rights_at(&bench.at(name)));
        assert!(opened("app") && opened("app/src/deep/note"));
        bench.close_until("home", |bench| {
            close_folders_of_earlier_versions(&bench.at("home"));
            !opened("app") && !opened("app/src/deep/note")
        });
    }
}
