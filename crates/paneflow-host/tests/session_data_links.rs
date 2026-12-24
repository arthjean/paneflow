use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use paneflow_home::links::{link_directory, unlink_directory};
use paneflow_host::SessionId;
use paneflow_host::cold_text::{self, FINAL_OUTPUT_FILE};
use paneflow_host::manifest::{self, LAST_HOOK_EVENT_FILE};
use paneflow_host::resume_launch;
use paneflow_program_resume::AttemptId;
use paneflow_resume_handoff::{CwdSource, Handoff};

const SWAPS: usize = 60;

const PATIENCE: Duration = Duration::from_secs(120);

const OUTSIDE: &str = "kept outside";

fn any_pane(_session: &OsStr) -> bool {
    true
}

struct Bench {
    _dir: tempfile::TempDir,
    home: PathBuf,
    outside: PathBuf,
    session: SessionId,
    attempt: AttemptId,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let real = paneflow_home::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let bench = Self {
            home: real.join("home"),
            outside: real.join("outside"),
            session: SessionId::new(),
            attempt: resume_launch::new_attempt().unwrap(),
            _dir: dir,
        };
        std::fs::create_dir_all(bench.folder()).unwrap();
        std::fs::create_dir(&bench.outside).unwrap();
        for name in bench.names() {
            std::fs::write(bench.outside.join(name), OUTSIDE).unwrap();
        }
        bench
    }

    fn folder(&self) -> PathBuf {
        paneflow_home::host_session_data_dir_in(&self.home, self.session.as_str())
    }

    fn handoff(&self) -> PathBuf {
        resume_launch::handoff_path(&self.folder(), &self.attempt)
    }

    fn names(&self) -> Vec<PathBuf> {
        let handoff = self.handoff();
        [
            Path::new(FINAL_OUTPUT_FILE),
            Path::new(LAST_HOOK_EVENT_FILE),
            &handoff,
            &resume_launch::cmd_script_path(&handoff),
        ]
        .iter()
        .map(|path| path.file_name().unwrap().into())
        .collect()
    }

    fn outside_now(&self) -> BTreeMap<PathBuf, Option<String>> {
        std::fs::read_dir(&self.outside)
            .unwrap()
            .flatten()
            .map(|entry| {
                (
                    entry.file_name().into(),
                    std::fs::read_to_string(entry.path()).ok(),
                )
            })
            .collect()
    }

    fn untouched(&self) -> BTreeMap<PathBuf, Option<String>> {
        self.names()
            .into_iter()
            .map(|name| (name, Some(OUTSIDE.to_owned())))
            .collect()
    }

    fn write_handoff(&self, attempt: &AttemptId) -> bool {
        let handoff = Handoff {
            attempt: attempt.to_string(),
            cwd: "/work".to_owned(),
            cwd_source: CwdSource::Report,
            program_path: None,
            argv: vec!["nvim".to_owned()],
            variables: Vec::new(),
        };
        resume_launch::write_handoff(&self.folder(), &handoff, attempt).is_ok()
    }

    fn write_script(&self, attempt: &AttemptId) -> bool {
        let launcher = self.home.join("paneflow-resume.exe");
        let handoff = resume_launch::handoff_path(&self.folder(), attempt);
        resume_launch::write_cmd_script(&launcher, &handoff).is_ok()
    }
}

type Use = (&'static str, fn(&Bench) -> bool);

const USES: &[Use] = &[
    ("writing the final text", |bench| {
        cold_text::write(&bench.home, &bench.session, "from the pane").is_ok()
    }),
    ("reading the final text", |bench| {
        let text = cold_text::read(&bench.home, &bench.session);
        assert_ne!(text.as_deref(), Some(OUTSIDE), "read outside the folder");
        text.is_some()
    }),
    ("keeping the texts within their budget", |bench| {
        cold_text::enforce_budget(&bench.home, 0, any_pane) > 0
    }),
    ("writing the last hook event", |bench| {
        manifest::write_hook_seed(&bench.home, &bench.session, b"{}", true).is_ok()
    }),
    ("writing a handoff and its script", |bench| {
        let attempt = resume_launch::new_attempt().unwrap();
        bench.write_handoff(&attempt) | bench.write_script(&attempt)
    }),
    ("removing an attempt", |bench| {
        let written = bench.write_handoff(&bench.attempt);
        resume_launch::remove_attempt_files(&bench.handoff());
        written
    }),
    ("removing every handoff", |bench| {
        let written = bench.write_handoff(&bench.attempt);
        resume_launch::remove_handoffs_except(&bench.folder(), None);
        written
    }),
    ("removing the session", |bench| {
        manifest::remove_session_data(&bench.home, &bench.session);
        !bench.folder().exists()
    }),
];

#[test]
fn a_session_folder_that_is_a_link_leads_the_server_nowhere() {
    let mut followed = Vec::new();
    for (name, act) in USES {
        let bench = Bench::new();
        std::fs::remove_dir(bench.folder()).unwrap();
        link_directory(&bench.outside, &bench.folder()).unwrap();
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| act(&bench)));
        if read.is_err() || bench.outside_now() != bench.untouched() {
            followed.push(*name);
        }
    }
    assert_eq!(followed, Vec::<&str>::new(), "these followed the link");
}

#[test]
fn a_session_folder_swapped_for_a_link_during_the_operation_leads_the_server_nowhere() {
    let mut followed = Vec::new();
    for (name, act) in USES {
        let bench = Bench::new();
        let done = AtomicBool::new(false);
        let swaps = AtomicUsize::new(0);
        let folder = bench.folder();
        let moved = bench.home.join("moved");
        std::fs::create_dir(&moved).unwrap();
        let mut worked = 0_usize;
        let mut refused = 0_usize;
        let read = std::thread::scope(|scope| {
            scope.spawn(|| {
                for turn in 0_usize.. {
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = std::fs::rename(&folder, moved.join(turn.to_string()));
                    if link_directory(&bench.outside, &folder).is_ok() {
                        std::hint::spin_loop();
                        let _ = unlink_directory(&folder);
                        swaps.fetch_add(1, Ordering::AcqRel);
                    }
                    let _ = std::fs::create_dir(&folder);
                    let _ = std::fs::write(folder.join(FINAL_OUTPUT_FILE), "inside");
                }
            });
            let started = Instant::now();
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                while started.elapsed() < PATIENCE
                    && (swaps.load(Ordering::Acquire) < SWAPS || worked == 0 || refused == 0)
                {
                    if act(&bench) {
                        worked += 1;
                    } else {
                        refused += 1;
                    }
                }
            }));
            done.store(true, Ordering::Release);
            read
        });
        let swaps = swaps.into_inner();
        println!("{name}: {swaps} swaps, {worked} done, {refused} refused");
        if read.is_err() || bench.outside_now() != bench.untouched() {
            followed.push(*name);
            continue;
        }
        assert!(
            swaps >= SWAPS && worked > 0 && refused > 0,
            "{name}: the swaps never met the server: {swaps} swaps, {worked} done, {refused} refused"
        );
    }
    assert_eq!(followed, Vec::<&str>::new(), "these followed the link");
}

#[cfg(unix)]
#[test]
fn a_file_of_a_session_that_is_a_link_is_never_read_or_written_through() {
    use std::os::unix::fs::symlink;
    let bench = Bench::new();
    let secret = bench.outside.join(FINAL_OUTPUT_FILE);
    let text = bench.folder().join(FINAL_OUTPUT_FILE);
    symlink(&secret, &text).unwrap();
    assert_eq!(cold_text::read(&bench.home, &bench.session), None);
    assert_eq!(cold_text::enforce_budget(&bench.home, 0, any_pane), 0);
    cold_text::write(&bench.home, &bench.session, "from the pane").unwrap();
    assert_eq!(
        cold_text::read(&bench.home, &bench.session).as_deref(),
        Some("from the pane")
    );
    assert_eq!(bench.outside_now(), bench.untouched());
}

#[test]
fn a_huge_file_planted_as_a_final_text_never_costs_another_session_its_text() {
    let bench = Bench::new();
    cold_text::write(&bench.home, &bench.session, "worth keeping").unwrap();
    let planter = SessionId::new();
    let folder = paneflow_home::host_session_data_dir_in(&bench.home, planter.as_str());
    std::fs::create_dir(&folder).unwrap();
    std::fs::File::create(folder.join(FINAL_OUTPUT_FILE))
        .unwrap()
        .set_len(4 * cold_text::COLD_TEXT_BUDGET_BYTES)
        .unwrap();

    assert_eq!(
        cold_text::enforce_budget(&bench.home, cold_text::COLD_TEXT_BUDGET_BYTES, any_pane),
        1
    );
    assert!(!folder.join(FINAL_OUTPUT_FILE).exists());
    assert_eq!(
        cold_text::read(&bench.home, &bench.session).as_deref(),
        Some("worth keeping")
    );
}

#[test]
fn many_texts_of_sandboxed_panes_never_cost_another_session_its_own() {
    let bench = Bench::new();
    let mine = &bench.session;
    cold_text::write(&bench.home, mine, "worth keeping").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(cold_text::path(&bench.home, mine))
        .unwrap()
        .set_modified(old)
        .unwrap();
    let planters: Vec<_> = (0..20).map(|_| SessionId::new()).collect();
    for planter in &planters {
        let folder = paneflow_home::host_session_data_dir_in(&bench.home, planter.as_str());
        std::fs::create_dir(folder).unwrap();
        cold_text::write(&bench.home, planter, &"x".repeat(100)).unwrap();
    }

    let evicted = cold_text::enforce_budget(&bench.home, 1000, |session| session == mine.as_str());

    assert_eq!(evicted, 0);
    assert_eq!(
        cold_text::read(&bench.home, mine).as_deref(),
        Some("worth keeping")
    );
}

#[cfg(windows)]
fn hold_open(path: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(path)
        .unwrap()
}

#[cfg(windows)]
#[test]
fn a_text_that_cannot_be_deleted_never_costs_another_session_its_own() {
    for bytes in [4 * cold_text::COLD_TEXT_BUDGET_BYTES, 900] {
        let bench = Bench::new();
        let planter = SessionId::new();
        let folder = paneflow_home::host_session_data_dir_in(&bench.home, planter.as_str());
        std::fs::create_dir(&folder).unwrap();
        let planted = folder.join(FINAL_OUTPUT_FILE);
        let file = std::fs::File::create(&planted).unwrap();
        file.set_len(bytes).unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1 << 30))
            .unwrap();
        drop(file);
        let held = hold_open(&planted);
        cold_text::write(&bench.home, &bench.session, &"k".repeat(600)).unwrap();

        assert_eq!(cold_text::enforce_budget(&bench.home, 1000, any_pane), 0);

        assert!(cold_text::read(&bench.home, &bench.session).is_some());
        drop(held);
        assert_eq!(cold_text::enforce_budget(&bench.home, 1000, any_pane), 1);
        assert!(!planted.exists());
        assert!(cold_text::read(&bench.home, &bench.session).is_some());
    }
}
