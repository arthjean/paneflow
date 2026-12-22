#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::pane_facts::{PaneFacts, ProcessRef, ProgramRecord};
use paneflow_host::viewport_scan::FACTS_READS_AFTER_ACTIVITY;
use paneflow_host::{CreateSession, SessionGeneration, SessionHost, SessionId, SessionManifest};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);
const QUIET_SCANS: u64 = 8 * FACTS_READS_AFTER_ACTIVITY as u64;

struct Bench {
    home: tempfile::TempDir,
    tools: tempfile::TempDir,
    host: Arc<SessionHost>,
}

impl Bench {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let endpoint = home.path().join("host.sock");
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                viewport_scan_interval: Duration::from_millis(50),
                facts_refresh: Duration::from_millis(50),
                ..paneflow_host::HostTimings::DEFAULT
            },
        )
        .unwrap();
        Self { home, tools, host }
    }

    fn tool(&self, stem: &str) -> PathBuf {
        let path = self
            .tools
            .path()
            .join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
        if !path.is_file() {
            std::fs::copy(env!("CARGO_BIN_EXE_paneflow-session-fixture"), &path).unwrap();
        }
        path
    }

    fn create(&self, shell: &Path, args: &[&str]) -> SessionId {
        self.host
            .create(CreateSession {
                shell: Some(shell.display().to_string()),
                args: args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(160),
                rows: Some(40),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    fn program(&self, stem: &str, args: &[&str]) -> SessionId {
        let mut full = vec!["emit"];
        full.extend_from_slice(args);
        self.create(&self.tool(stem), &full)
    }

    fn shell(&self) -> SessionId {
        #[cfg(windows)]
        let session = self.create(Path::new("cmd.exe"), &["/Q", "/D"]);
        #[cfg(unix)]
        let session = self.create(Path::new("/bin/sh"), &[]);
        session
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        while let Err(error) = self
            .host
            .input(session, None, format!("{line}\r").into_bytes())
        {
            assert!(
                Instant::now() < deadline,
                "{line:?} was never accepted: {error:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn launch(&self, session: &SessionId, stem: &str, args: &[&str]) {
        let tool = self.tool(stem);
        let quoted: Vec<String> = args.iter().map(|arg| quote(arg)).collect();
        self.type_line(
            session,
            &format!(
                "{} emit {}",
                quote(&tool.display().to_string()),
                quoted.join(" ")
            ),
        );
    }

    fn facts(&self, session: &SessionId) -> PaneFacts {
        self.host
            .agent_snapshot()
            .into_iter()
            .find(|entry| &entry.session == session)
            .map(|entry| entry.facts)
            .unwrap_or_default()
    }

    fn title(&self, session: &SessionId) -> Option<String> {
        self.host
            .inspect(session)
            .ok()
            .and_then(|summary| summary.manifest.title)
    }

    fn wait_manifest(
        &self,
        session: &SessionId,
        what: &str,
        probe: impl Fn(&SessionManifest) -> bool,
    ) -> SessionManifest {
        let path = manifest_path(self.home.path(), session);
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let manifest = read_manifest(&path).ok();
            if let Some(manifest) = manifest.filter(|manifest| probe(manifest)) {
                return manifest;
            }
            assert!(
                Instant::now() < deadline,
                "{what} never reached the manifest on disk"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_facts<T>(
        &self,
        session: &SessionId,
        what: &str,
        probe: impl Fn(&PaneFacts) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let facts = self.facts(session);
            if let Some(found) = probe(&facts) {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "{what} never happened, last facts {facts:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_title_owner(&self, session: &SessionId, title_end: &str) -> ProcessRef {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let entry = self
                .host
                .agent_snapshot()
                .into_iter()
                .find(|entry| &entry.session == session);
            if let Some(owner) = entry.as_ref().and_then(|entry| {
                entry
                    .title
                    .as_deref()
                    .filter(|title| title.ends_with(title_end))
                    .and(entry.facts.title_owner.clone())
            }) {
                return owner;
            }
            assert!(
                Instant::now() < deadline,
                "the title ending {title_end:?} never got an owner, last entry {entry:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_records(&self, session: &SessionId, what: &str, ids: &[&str]) -> Vec<ProgramRecord> {
        self.wait_facts(session, what, |facts| {
            (record_ids(&facts.program_records) == ids).then(|| facts.program_records.clone())
        })
    }

    fn scans(&self) -> u64 {
        self.host.work_counters()["viewport_scans"]
            .as_u64()
            .unwrap()
    }

    fn wait_for_the_reads_after_activity_to_be_spent(&self, session: &SessionId) {
        let activity = || {
            let entry = self
                .host
                .agent_snapshot()
                .into_iter()
                .find(|entry| &entry.session == session)
                .unwrap();
            (entry.output_changed_at_ms, entry.input_at_ms)
        };
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        let mut last = activity();
        let mut quiet_since = self.scans();
        while self.scans() < quiet_since + QUIET_SCANS {
            assert!(Instant::now() < deadline, "the pane never went quiet");
            std::thread::sleep(Duration::from_millis(10));
            let now = activity();
            if now != last {
                last = now;
                quiet_since = self.scans();
            }
        }
    }

    fn stop(&self, session: &SessionId) {
        let _ = self.host.stop(session, None);
    }
}

fn quote(arg: &str) -> String {
    if cfg!(windows) {
        format!("\"{arg}\"")
    } else {
        format!("'{arg}'")
    }
}

fn stem(name: &str) -> &str {
    name.strip_suffix(".exe").unwrap_or(name)
}

fn record_ids(records: &[ProgramRecord]) -> Vec<&str> {
    records.iter().map(|record| record.id.as_str()).collect()
}

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn every_state() -> [&'static str; 5] {
    [
        "7501;state=idle:id=c",
        "7501;state=working:id=a",
        "7501;state=done:id=d",
        "7501;state=blocked:id=b",
        "7501;state=error:id=e",
    ]
}

#[test]
fn a_title_is_reported_with_the_program_that_set_it_and_survives_a_desktop_reattach() {
    let bench = Bench::start();
    let session = bench.program("claude", &["2;Claude is thinking"]);
    let leader = bench
        .host
        .inspect(&session)
        .unwrap()
        .manifest
        .process
        .unwrap()
        .pid;

    let owner = bench.wait_facts(&session, "the titled owner", |facts| {
        facts.title_owner.clone()
    });

    assert_eq!(bench.title(&session).as_deref(), Some("Claude is thinking"));
    assert_eq!(stem(&owner.name), "claude");
    assert_eq!(owner.pid, leader);
    let on_disk = bench.wait_manifest(&session, "the title", |manifest| {
        manifest.title.is_some() && manifest.facts.title_owner.is_some()
    });
    assert_eq!(on_disk.title.as_deref(), Some("Claude is thinking"));
    assert_eq!(on_disk.facts.title_owner, Some(owner.clone()));
    let reattached = bench
        .host
        .agent_snapshot()
        .into_iter()
        .find(|entry| entry.session == session)
        .unwrap();
    assert_eq!(reattached.title.as_deref(), Some("Claude is thinking"));
    assert_eq!(reattached.facts.title_owner, Some(owner));
    bench.stop(&session);
}

#[test]
fn a_title_set_fifty_milliseconds_after_a_program_starts_belongs_to_that_program() {
    let bench = Bench::start();
    let session = bench.shell();
    let shell = bench
        .host
        .inspect(&session)
        .unwrap()
        .manifest
        .process
        .unwrap()
        .pid;
    bench.wait_facts(&session, "the shell as foreground", |facts| {
        facts
            .foreground
            .as_ref()
            .filter(|process| process.pid == shell)
            .map(|_| ())
    });

    bench.launch(&session, "claude", &["--after=50", "2;late claude title"]);

    let owner = bench.wait_title_owner(&session, "late claude title");
    assert_eq!(
        stem(&owner.name),
        "claude",
        "the shell {shell} does not own the title"
    );
    assert_ne!(owner.pid, shell);
    bench.type_line(&session, "exit");
    bench.stop(&session);
}

#[test]
fn the_foreground_process_follows_a_new_program_and_its_working_directory() {
    let bench = Bench::start();
    let session = bench.shell();
    let workdir = tempfile::tempdir().unwrap();
    let workdir_path = workdir.path().canonicalize().unwrap();

    bench.launch(&session, "node", &[]);
    let node = bench.wait_facts(&session, "node in the foreground", |facts| {
        facts
            .foreground
            .clone()
            .filter(|process| stem(&process.name) == "node")
    });
    let argv0 = node.argv0.clone().expect("the argv of a child is readable");
    assert_eq!(
        stem(Path::new(&argv0).file_name().unwrap().to_str().unwrap()),
        "node"
    );
    assert_eq!(
        node.cwd
            .as_deref()
            .map(|cwd| PathBuf::from(cwd).canonicalize().unwrap()),
        Some(std::env::temp_dir().canonicalize().unwrap())
    );

    bench.type_line(&session, &format!("cd {}", workdir_path.display()));

    let moved = bench.wait_facts(&session, "the new working directory", |facts| {
        facts.foreground.clone().filter(|process| {
            process
                .cwd
                .as_deref()
                .and_then(|cwd| PathBuf::from(cwd).canonicalize().ok())
                .is_some_and(|cwd| cwd == workdir_path)
        })
    });
    assert_eq!(moved.pid, node.pid);
    bench.type_line(&session, "exit");
    bench.stop(&session);
}

#[test]
fn a_program_that_starts_silently_in_a_quiet_pane_becomes_its_foreground() {
    let bench = Bench::start();
    let session = bench.shell();
    let gates = tempfile::tempdir().unwrap();
    let awaiting = |stem: &str, options: &str, gate: &str| {
        format!(
            "{} await-file {options} {}",
            quote(&bench.tool(stem).display().to_string()),
            quote(&gates.path().join(gate).display().to_string())
        )
    };
    let in_the_foreground = |name: &str| {
        bench.wait_facts(&session, name, |facts| {
            facts
                .foreground
                .clone()
                .filter(|process| stem(&process.name) == name)
        })
    };
    bench.type_line(
        &session,
        &format!(
            "{} && {}",
            awaiting("build", "--announce", "built"),
            awaiting("node", "", "stopped")
        ),
    );
    in_the_foreground("build");
    bench.wait_for_the_reads_after_activity_to_be_spent(&session);

    std::fs::write(gates.path().join("built"), b"").unwrap();

    in_the_foreground("node");
    std::fs::write(gates.path().join("stopped"), b"").unwrap();
    bench.stop(&session);
}

#[test]
fn a_cd_in_the_foreground_shell_publishes_the_new_directory() {
    let bench = Bench::start();
    let session = bench.shell();
    let workdir = tempfile::tempdir().unwrap();
    let workdir_path = workdir.path().canonicalize().unwrap();
    #[cfg(windows)]
    let cd = format!("cd /d {}", workdir.path().display());
    #[cfg(unix)]
    let cd = format!("cd {}", workdir.path().display());

    bench.type_line(&session, &cd);

    bench.wait_facts(&session, "the shell's new directory", |facts| {
        facts
            .foreground
            .as_ref()
            .and_then(|process| process.cwd.as_deref())
            .and_then(|cwd| PathBuf::from(cwd).canonicalize().ok())
            .filter(|cwd| *cwd == workdir_path)
    });
    bench.stop(&session);
}

#[test]
fn a_pane_whose_facts_do_not_change_is_not_published_again() {
    let bench = Bench::start();
    let session = bench.program("idle-tool", &["7501;state=done:id=d"]);
    bench.wait_records(&session, "the done record", &["d"]);
    let settled = |bench: &Bench| bench.host.inspect(&session).unwrap().manifest.updated_at_ms;
    let mut before = settled(&bench);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(250));
        let now = settled(&bench);
        if now == before {
            break;
        }
        before = now;
    }

    let scans = |bench: &Bench| {
        bench.host.work_counters()["viewport_scans"]
            .as_u64()
            .unwrap()
    };
    let three_scans_later = scans(&bench) + 3;
    let deadline = Instant::now() + Duration::from_secs(30);
    while scans(&bench) < three_scans_later {
        assert!(
            Instant::now() < deadline,
            "the viewport scan never ran three times"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(
        settled(&bench),
        before,
        "three idle scans published nothing"
    );
    bench.stop(&session);
}

#[test]
fn every_record_reaches_the_snapshot_with_its_fields_its_wall_clock_time_and_its_owner() {
    let bench = Bench::start();
    let before = now_ms();
    let session = bench.program(
        "claude",
        &[
            "7501;state=blocked:id=build:kind=question:progress=40:app=cargo:title=QnVpbGQh:msg=Y29tcGlsaW5n",
            "7501;state=done:id=build/test",
            "7501;state=idle",
        ],
    );
    let leader = bench
        .host
        .inspect(&session)
        .unwrap()
        .manifest
        .process
        .unwrap()
        .pid;

    let records = bench.wait_records(&session, "three records", &["", "build", "build/test"]);

    let build = &records[1];
    assert_eq!(build.state, "blocked");
    assert_eq!(build.kind.as_deref(), Some("question"));
    assert_eq!(build.progress, Some(40));
    assert_eq!(build.app, "cargo");
    assert_eq!(build.title, "Build!");
    assert_eq!(build.message, "compiling");
    for record in &records {
        assert!(
            record.updated_at_ms >= before,
            "{record:?} carries Unix milliseconds"
        );
        assert!(record.updated_at_ms <= now_ms());
        assert_eq!(record.owner_pid, Some(leader), "{record:?}");
    }
    let first = build.updated_at_ms;

    bench.type_line(&session, "7501;state=working:id=build:msg=YWdhaW4=");
    let again = bench.wait_facts(&session, "the second report", |facts| {
        facts
            .program_records
            .iter()
            .find(|record| record.id == "build" && record.message == "again")
            .cloned()
    });
    assert!(again.updated_at_ms >= first);

    bench.type_line(&session, "7501;state=clear:id=build");
    bench.wait_records(&session, "the cleared subtree", &[""]);
    bench.stop(&session);
}

#[test]
fn a_record_reported_after_a_restart_is_stamped_with_the_current_unix_time() {
    let bench = Bench::start();
    let session = bench.shell();
    bench.launch(&session, "build-tool", &["7501;state=done:id=first"]);
    bench.wait_records(&session, "the first record", &["first"]);
    bench.host.stop(&session, None).unwrap();
    let restarted = bench.host.restart(&session, None).unwrap();
    assert_eq!(
        restarted.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    assert!(restarted.manifest.facts.program_records.is_empty());

    bench.launch(&session, "build-tool", &["7501;state=done:id=second"]);

    let records = bench.wait_records(&session, "the record after the restart", &["second"]);
    assert!(now_ms().abs_diff(records[0].updated_at_ms) < 60_000);
    bench.type_line(&session, "exit");
    bench.stop(&session);
}

#[test]
fn the_snapshot_keeps_the_256_most_recent_records() {
    let bench = Bench::start();
    let session = bench.program("claude", &[]);
    bench.wait_facts(&session, "the program in the foreground", |facts| {
        facts.foreground.clone()
    });

    bench.type_line(&session, "ids 257");

    let records = bench.wait_facts(&session, "256 records", |facts| {
        (facts.program_records.len() == 256).then(|| facts.program_records.clone())
    });
    assert!(
        records.iter().all(|record| record.id != "job0"),
        "the oldest record is evicted"
    );
    assert!(records.iter().any(|record| record.id == "job256"));
    bench.stop(&session);
}

#[test]
fn a_program_exit_releases_working_and_blocked_and_keeps_idle_done_and_error() {
    let bench = Bench::start();
    let session = bench.program("claude", &every_state());
    bench.wait_records(&session, "every state", &["a", "b", "c", "d", "e"]);

    bench.type_line(&session, "exit");

    let records = bench.wait_records(&session, "the exit's expiry", &["c", "d", "e"]);
    assert_eq!(
        records
            .iter()
            .map(|record| record.state.as_str())
            .collect::<Vec<_>>(),
        ["idle", "done", "error"]
    );
    let on_disk = bench.wait_manifest(&session, "the exit's expiry", |manifest| {
        manifest.facts.program_records.len() == 3
    });
    assert_eq!(record_ids(&on_disk.facts.program_records), ["c", "d", "e"]);
    bench.stop(&session);
}

#[test]
fn a_blocked_record_goes_when_its_owner_exits_and_the_shell_takes_the_foreground() {
    let bench = Bench::start();
    let session = bench.shell();
    let shell = bench
        .host
        .inspect(&session)
        .unwrap()
        .manifest
        .process
        .unwrap()
        .pid;
    bench.launch(
        &session,
        "claude",
        &["7501;state=blocked:id=ask", "7501;state=done:id=kept"],
    );
    let records = bench.wait_records(&session, "the blocked record", &["ask", "kept"]);
    let owner = records[0].owner_pid.expect("an owner");
    assert_ne!(owner, shell);

    bench.type_line(&session, "exit");

    bench.wait_records(&session, "the blocked record's expiry", &["kept"]);
    bench.stop(&session);
}

#[test]
fn a_working_record_stays_while_its_owner_changes_directory() {
    let bench = Bench::start();
    let session = bench.shell();
    let workdir = tempfile::tempdir().unwrap();
    let workdir_path = workdir.path().canonicalize().unwrap();
    bench.launch(&session, "claude", &["7501;state=working:id=job"]);
    let owner = bench.wait_records(&session, "the working record", &["job"])[0]
        .owner_pid
        .expect("an owner");

    bench.type_line(&session, &format!("cd {}", workdir_path.display()));

    bench.wait_facts(&session, "the owner's new directory", |facts| {
        facts
            .foreground
            .as_ref()
            .filter(|process| process.pid == owner)
            .and_then(|process| process.cwd.as_deref())
            .and_then(|cwd| PathBuf::from(cwd).canonicalize().ok())
            .filter(|cwd| *cwd == workdir_path)
    });
    assert_eq!(record_ids(&bench.facts(&session).program_records), ["job"]);
    bench.type_line(&session, "exit");
    bench.stop(&session);
}

#[test]
fn a_program_running_a_child_keeps_the_foreground_its_title_and_its_working_record() {
    let bench = Bench::start();
    let session = bench.shell();
    bench.launch(&session, "claude", &["7501;state=working:id=job"]);
    let owner = bench.wait_records(&session, "the working record", &["job"])[0]
        .owner_pid
        .expect("an owner");

    bench.type_line(
        &session,
        &format!("spawn {} emit", bench.tool("node").display()),
    );
    bench.type_line(&session, "2;Claude runs a tool");

    let title_owner = bench.wait_title_owner(&session, "Claude runs a tool");
    assert_eq!(
        title_owner.pid, owner,
        "the program, not its child, owns the title"
    );
    bench.type_line(&session, "7501;state=idle:id=scanned");
    let facts = bench.wait_facts(&session, "a scan after the child started", |facts| {
        facts
            .program_records
            .iter()
            .any(|record| record.id == "scanned")
            .then(|| facts.clone())
    });
    assert_eq!(
        facts.foreground.as_ref().map(|process| process.pid),
        Some(owner),
        "the program stays the foreground while its child runs"
    );
    assert_eq!(record_ids(&facts.program_records), ["job", "scanned"]);
    bench.type_line(&session, "exit");
    bench.stop(&session);
}

#[test]
fn a_working_record_goes_when_the_foreground_moves_away_from_its_live_owner() {
    let bench = Bench::start();
    let session = bench.shell();
    #[cfg(windows)]
    let owner = {
        bench.type_line(
            &session,
            &format!(
                "start /b \"\" {} emit \"7501;state=working:id=job\" <nul",
                quote(&bench.tool("claude").display().to_string())
            ),
        );
        let owner = bench.wait_records(&session, "the working record", &["job"])[0]
            .owner_pid
            .expect("an owner");
        bench.launch(&session, "node", &[]);
        owner
    };
    #[cfg(unix)]
    let owner = {
        let shell = bench
            .host
            .inspect(&session)
            .unwrap()
            .manifest
            .process
            .unwrap()
            .pid;
        bench.wait_facts(&session, "the shell as foreground", |facts| {
            facts
                .foreground
                .as_ref()
                .filter(|process| process.pid == shell)
                .map(|_| ())
        });
        bench.type_line(
            &session,
            &format!(
                "{} emit '7501;state=working:id=job' </dev/null &",
                quote(&bench.tool("claude").display().to_string())
            ),
        );
        let owner = bench.wait_records(&session, "the working record", &["job"])[0]
            .owner_pid
            .expect("an owner");
        assert_eq!(owner, shell, "the foreground at receipt owns the record");
        bench.type_line(&session, "sleep 30");
        owner
    };

    bench.wait_records(&session, "the working record's expiry", &[]);
    let foreground = bench.facts(&session).foreground.expect("a foreground");
    assert_ne!(foreground.pid, owner);
    assert!(
        paneflow_host::process::process_start_time(owner).is_some(),
        "the owner is still alive"
    );
    bench.stop(&session);
}

#[test]
fn a_typed_key_leaves_a_done_record_done_and_a_full_reset_removes_every_record() {
    let bench = Bench::start();
    let session = bench.program("claude", &every_state());
    bench.wait_records(&session, "every state", &["a", "b", "c", "d", "e"]);

    bench.host.input(&session, None, b"x".to_vec()).unwrap();
    bench.type_line(&session, "");
    bench.type_line(&session, "7501;state=idle:id=z");
    let kept = bench.wait_facts(&session, "a scan after the typed key", |facts| {
        facts
            .program_records
            .iter()
            .any(|record| record.id == "z")
            .then(|| facts.program_records.clone())
    });
    assert_eq!(record_ids(&kept), ["a", "b", "c", "d", "e", "z"]);
    assert_eq!(kept[3].state, "done");

    bench.type_line(&session, "ris");

    bench.wait_records(&session, "the full reset", &[]);
    bench.stop(&session);
}
