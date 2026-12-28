use std::time::{Duration, Instant};

use paneflow_program_resume::{
    Action, Admission, AttemptFailure, AttemptId, AttemptPhase, CwdSource, Outcome, ProcessStamp,
    Record, RecordCwd, Report,
};

use super::*;
use crate::program_resume::{PaneOrigin, PaneToken, ReportSequence};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn shell_request() -> CreateSession {
    #[cfg(windows)]
    let (shell, args) = (
        Some("cmd.exe".to_string()),
        vec!["/Q".to_string(), "/D".to_string()],
    );
    #[cfg(unix)]
    let (shell, args) = (Some("/bin/sh".to_string()), Vec::new());
    CreateSession {
        shell,
        args,
        cwd: Some(std::env::temp_dir().display().to_string()),
        cols: Some(200),
        rows: Some(50),
        ..CreateSession::default()
    }
}

fn open_host(home: &Path) -> Arc<SessionHost> {
    open_host_with(home, HostTimings::default())
}

fn open_host_with(home: &Path, timings: HostTimings) -> Arc<SessionHost> {
    let host = SessionHost::open(home, &home.join("host.sock"), timings).unwrap();
    host.elevated.store(false, Ordering::Release);
    host
}

fn short_exit_grace() -> HostTimings {
    HostTimings {
        resume_exit_grace: Duration::from_millis(200),
        ..HostTimings::DEFAULT
    }
}

fn handles(host: &SessionHost, session: &SessionId) -> (Arc<Mutex<SessionManifest>>, Durability) {
    let sessions = host.lock_sessions();
    let record = sessions.get(session).unwrap();
    (Arc::clone(&record.manifest), Arc::clone(&record.durability))
}

fn records(host: &SessionHost, session: &SessionId) -> Vec<Record> {
    host.inspect(session)
        .unwrap()
        .manifest
        .program_resume
        .records()
        .to_vec()
}

fn on_disk(host: &SessionHost, session: &SessionId) -> SessionManifest {
    crate::manifest::read_manifest(&crate::manifest::manifest_path(host.home(), session)).unwrap()
}

fn command_report(pid: u32, argv: &[&str]) -> Report {
    Report {
        pid,
        time: now_ms() / 1000,
        action: Action::Argv(argv.iter().map(|element| (*element).to_owned()).collect()),
        cwd: None,
    }
}

fn admission(started_at: u64) -> Admission {
    Admission {
        started_at,
        ancestors: Vec::new(),
        first_process: false,
        fallback_cwd: RecordCwd {
            path: "/".into(),
            source: CwdSource::Spawn,
        },
        sandbox: None,
        facts: Default::default(),
        user: Default::default(),
    }
}

fn inject(host: &SessionHost, session: &SessionId, report: Report, admitted: Admission) {
    let (manifest, durability) = handles(host, session);
    assert!(host.commit(
        &manifest,
        &durability,
        None,
        WriteClass::Metadata,
        |record| {
            let _ = record.program_resume.apply(
                Outcome::Accepted(report),
                |_| Some(admitted),
                paneflow_peer::process_start_time,
                now_ms(),
            );
        }
    ));
}

#[cfg(unix)]
fn own_origin() -> PaneOrigin {
    let pid = std::process::id();
    PaneOrigin {
        leader: ProcessStamp {
            pid,
            started_at: crate::process::process_start_time(pid).unwrap(),
        },
        process_session: paneflow_peer::process_session(pid),
        spawn_cwd: "/".into(),
        sandbox: None,
        helper_dir: None,
    }
}

#[cfg(unix)]
fn ingest(host: &SessionHost, session: &SessionId, token: &PaneToken, report: &Report) {
    ingest_from(host, session, token, report, own_origin());
}

fn ingest_from(
    host: &SessionHost,
    session: &SessionId,
    token: &PaneToken,
    report: &Report,
    origin: PaneOrigin,
) {
    let (manifest, durability) = handles(host, session);
    let generation = manifest.lock().unwrap().generation;
    let body = paneflow_program_resume::signed_body(report, token.token());
    host.ingest_program_resume(
        &manifest,
        &durability,
        generation,
        token,
        ReportSequence {
            content: format!("7577;{body}").into_bytes(),
            truncated: false,
            origin,
        },
    );
}

#[cfg(unix)]
fn sleeper() -> (std::process::Child, ProcessStamp) {
    let child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = child.id();
    let started_at = crate::process::process_start_time(pid).unwrap();
    (child, ProcessStamp { pid, started_at })
}

fn dead_process() -> ProcessStamp {
    #[cfg(windows)]
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "exit 0"])
        .spawn()
        .unwrap();
    #[cfg(unix)]
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    let started_at = crate::process::process_start_time(pid).unwrap_or(1);
    child.wait().unwrap();
    ProcessStamp { pid, started_at }
}

struct PaneOwner {
    origin: PaneOrigin,
    _child: Option<std::process::Child>,
}

impl Drop for PaneOwner {
    fn drop(&mut self) {
        if let Some(child) = self._child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn pane_owner() -> PaneOwner {
    PaneOwner {
        origin: own_origin(),
        _child: None,
    }
}

#[cfg(windows)]
fn pane_owner() -> PaneOwner {
    let child = std::process::Command::new("cmd")
        .args(["/D", "/C", "pause"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    PaneOwner {
        origin: PaneOrigin {
            leader: ProcessStamp {
                pid,
                started_at: crate::process::process_start_time(pid).unwrap(),
            },
            process_session: None,
            spawn_cwd: "C:\\".into(),
            sandbox: None,
            helper_dir: None,
            job: Some(Arc::new(
                paneflow_peer::PaneJob::contain(pid, None).unwrap(),
            )),
        },
        _child: Some(child),
    }
}

#[test]
fn a_report_from_a_reused_pid_keeps_the_record_of_the_process_that_had_it() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    let owner = pane_owner();
    let real = owner.origin.leader;
    inject(
        &host,
        &session,
        command_report(real.pid, &["previous"]),
        admission(real.started_at - 1),
    );
    let stale = records(&host, &session);
    assert_eq!(stale.len(), 1);
    let token = PaneToken::generate().unwrap();
    ingest_from(
        &host,
        &session,
        &token,
        &command_report(real.pid, &["nvim"]),
        owner.origin.clone(),
    );
    let both = records(&host, &session);
    assert_eq!(both.len(), 2);
    let kept = both.iter().find(|record| record.id == stale[0].id).unwrap();
    assert_eq!(kept.argv, ["previous"]);
    assert_eq!(kept.owner.started_at, real.started_at - 1);
    let added = both.iter().find(|record| record.id != stale[0].id).unwrap();
    assert_eq!(added.argv, ["nvim"]);
    assert_eq!(added.owner, real);
    host.stop(&session, None).unwrap();
}

#[test]
fn each_accepted_report_is_on_disk_before_the_next_one_is_processed() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    let owner = pane_owner();
    let token = PaneToken::generate().unwrap();
    let pid = owner.origin.leader.pid;
    ingest_from(
        &host,
        &session,
        &token,
        &command_report(pid, &["first"]),
        owner.origin.clone(),
    );
    let after_first = on_disk(&host, &session);
    assert_eq!(after_first.program_resume.records().len(), 1);
    assert_eq!(after_first.program_resume.records()[0].argv, ["first"]);
    ingest_from(
        &host,
        &session,
        &token,
        &command_report(pid, &["second"]),
        owner.origin.clone(),
    );
    let after_second = on_disk(&host, &session);
    assert_eq!(after_second.program_resume.records().len(), 1);
    assert_eq!(after_second.program_resume.records()[0].argv, ["second"]);
    host.stop(&session, None).unwrap();
}

#[test]
fn two_metadata_changes_that_are_not_records_become_one_write() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    let (manifest, durability) = handles(&host, &session);
    assert!(
        wait_until(|| on_disk(&host, &session).facts.foreground.is_some()
            && host.persistence.report().queued_jobs == 0),
        "the shell's own facts are written before the metadata changes are timed"
    );
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok(())
    });
    started_rx.recv_timeout(OUTCOME_DEADLINE).unwrap();
    let before = on_disk(&host, &session).cwd;
    for cwd in ["first-metadata", "second-metadata"] {
        assert!(host.commit(
            &manifest,
            &durability,
            None,
            WriteClass::Metadata,
            |record| record.cwd = cwd.into(),
        ));
    }
    assert_eq!(host.persistence.report().queued_jobs, 1);
    assert_eq!(on_disk(&host, &session).cwd, before);
    let written = durability.written_revision();
    release_tx.send(()).unwrap();
    host.persistence.drain(OUTCOME_DEADLINE).unwrap();
    assert_eq!(on_disk(&host, &session).cwd, "second-metadata");
    assert_eq!(durability.written_revision(), written + 2);
    host.stop(&session, None).unwrap();
}

#[test]
fn an_owner_gone_before_its_watch_is_marked_exited_and_removed_after_the_grace() {
    let home = tempfile::tempdir().unwrap();
    let timings = short_exit_grace();
    let host = open_host_with(home.path(), timings);
    let session = host.create(shell_request()).unwrap().manifest.session;
    let owner = dead_process();
    inject(
        &host,
        &session,
        command_report(owner.pid, &["nvim"]),
        admission(owner.started_at),
    );
    let (manifest, durability) = handles(&host, &session);
    let (owner_write_tx, owner_write_rx) = std::sync::mpsc::channel();
    let written = Arc::clone(&manifest);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist
            && std::thread::current().name() == Some("paneflow-host-resume-owner")
        {
            let _ = owner_write_tx.send(
                written
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .program_resume
                    .records()
                    .to_vec(),
            );
        }
    }));
    host.watch_resume_owner(&session, &manifest, &durability, owner);
    let mark = owner_write_rx.recv_timeout(OUTCOME_DEADLINE).unwrap();
    assert_eq!(mark.len(), 1);
    let exited_at = mark[0]
        .exited_at_ms
        .expect("the record is marked before it is removed");
    let removal = owner_write_rx.recv_timeout(OUTCOME_DEADLINE).unwrap();
    assert!(removal.is_empty());
    assert!(wait_until(|| records(&host, &session).is_empty()));
    let grace_ms = u64::try_from(timings.resume_exit_grace.as_millis()).unwrap();
    assert!(now_ms() >= exited_at + grace_ms);
    assert!(wait_until(|| host.watched_resume_owners() == 0));
    host.stop(&session, None).unwrap();
}

#[cfg(unix)]
#[test]
fn a_host_that_dies_inside_the_exit_grace_leaves_the_record_on_disk() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host_with(home.path(), short_exit_grace());
    let session = host.create(shell_request()).unwrap().manifest.session;
    let (mut child, owner) = sleeper();
    let token = PaneToken::generate().unwrap();
    ingest(
        &host,
        &session,
        &token,
        &command_report(owner.pid, &["nvim"]),
    );
    assert!(wait_until(|| !on_disk(&host, &session)
        .program_resume
        .is_empty()));
    assert_eq!(host.watched_resume_owners(), 1);
    let (manifest, _) = handles(&host, &session);
    let (owner_write_tx, owner_write_rx) = std::sync::mpsc::channel();
    let dying = Arc::downgrade(&host);
    host.set_barrier(Arc::new(move |point| {
        if point != Barrier::ManifestPersist
            || std::thread::current().name() != Some("paneflow-host-resume-owner")
        {
            return;
        }
        let about_to_write = manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .program_resume
            .records()
            .to_vec();
        if about_to_write.is_empty()
            && let Some(host) = dying.upgrade()
        {
            host.persistence.stop_writer();
        }
        let _ = owner_write_tx.send(about_to_write);
    }));
    child.kill().unwrap();
    child.wait().unwrap();
    let mark = owner_write_rx.recv_timeout(OUTCOME_DEADLINE).unwrap();
    assert_eq!(mark.len(), 1);
    assert!(mark[0].exited_at_ms.is_some());
    let removal = owner_write_rx.recv_timeout(OUTCOME_DEADLINE).unwrap();
    assert!(removal.is_empty());
    assert!(wait_until(|| records(&host, &session).is_empty()));
    let next_host_reads = on_disk(&host, &session);
    assert_eq!(next_host_reads.program_resume.records().len(), 1);
    assert_eq!(next_host_reads.program_resume.records()[0].argv, ["nvim"]);
    assert_eq!(
        next_host_reads.program_resume.records()[0].exited_at_ms,
        None
    );
    let _ = host.request_shutdown(true);
}

#[cfg(windows)]
#[test]
fn a_windows_pane_sees_its_token_now_that_conpty_carries_osc_7577() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    host.input(&session, None, b"echo tok[%OSC7577_TOKEN%]\r\n".to_vec())
        .unwrap();
    let mut token = String::new();
    assert!(wait_until(|| host.text(&session).is_ok_and(|text| {
        token = text
            .text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("tok["))
            .filter_map(|rest| rest.strip_suffix(']'))
            .rfind(|value| !value.contains('%'))
            .unwrap_or_default()
            .to_owned();
        !token.is_empty()
    })));
    assert_eq!(token.len(), 43);
    let path = crate::manifest::manifest_path(home.path(), &session);
    assert!(!std::fs::read_to_string(&path).unwrap().contains(&token));

    host.input(
        &session,
        None,
        b"title resume-%OSC7577_TOKEN%-probe\r\n".to_vec(),
    )
    .unwrap();
    assert!(wait_until(|| host.inspect(&session).is_ok_and(|summary| {
        summary
            .manifest
            .title
            .is_some_and(|title| title.contains("resume-") && title.ends_with("-probe"))
    })));
    host.persist_record(&session, WriteClass::Critical).unwrap();
    let manifest = std::fs::read_to_string(path).unwrap();
    assert!(!manifest.contains(&token));
    assert!(manifest.contains("resume-[redacted]-probe"));
    host.stop(&session, None).unwrap();
}

fn echoed(host: &SessionHost, session: &SessionId, label: &str, variable: &str) -> String {
    #[cfg(windows)]
    let line = format!("echo {label}^[%{variable}%]end\r\n");
    #[cfg(unix)]
    let line = format!("printf '%s[%s]end\\n' {label} \"${variable}\"\n");
    host.input(session, None, line.into_bytes()).unwrap();
    let mut value = None;
    let mut screen = String::new();
    let found = wait_until(|| {
        screen = host
            .text(session)
            .map(|text| text.text)
            .unwrap_or_else(|error| format!("{error:?}"));
        value = echoed_value(&screen, label);
        value.is_some()
    });
    assert!(
        found,
        "{label}[...]end never appeared in the pane: {screen}"
    );
    value.unwrap()
}

fn echoed_value(screen: &str, label: &str) -> Option<String> {
    let marker = format!("{label}[");
    screen
        .lines()
        .filter_map(|line| line.rsplit_once(marker.as_str()))
        .filter_map(|(_, rest)| rest.split_once("]end"))
        .map(|(found, _)| {
            if found.contains('%') {
                String::new()
            } else {
                found.to_owned()
            }
        })
        .next_back()
}

#[test]
fn an_echoed_value_is_read_after_the_prompt_that_type_ahead_puts_before_it() {
    let token = "-U-4ssPN-kV52xiHUVtZRh5zhNsLIWL1gG0YjXonSpA";
    let typed_before_the_first_prompt =
        format!("printf '%s[%s]end\\n' tok \"$OSC7577_TOKEN\"\n$ tok[{token}]end\n$");
    let typed_after_the_first_prompt =
        format!("$ printf '%s[%s]end\\n' tok \"$OSC7577_TOKEN\"\ntok[{token}]end\n$");
    let unset_in_cmd = "echo tok^[%OSC7577_TOKEN%]end\ntok[%OSC7577_TOKEN%]end";
    assert_eq!(
        echoed_value(&typed_before_the_first_prompt, "tok").as_deref(),
        Some(token)
    );
    assert_eq!(
        echoed_value(&typed_after_the_first_prompt, "tok").as_deref(),
        Some(token)
    );
    assert_eq!(echoed_value(unset_in_cmd, "tok").as_deref(), Some(""));
    assert_eq!(
        echoed_value("$ printf '%s[%s]end\\n' tok \"$X\"\n", "tok"),
        None
    );
}

fn write_accept_elevated(home: &Path, accept: bool) {
    std::fs::write(
        home.join("paneflow.json"),
        format!(r#"{{"terminal": {{"program_resume": {{"accept_elevated": {accept}}}}}}}"#),
    )
    .unwrap();
}

#[test]
fn an_elevated_host_gives_a_pane_no_token_unless_accept_elevated_is_set() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    host.elevated.store(true, Ordering::Release);
    let refused = host.create(shell_request()).unwrap().manifest.session;
    assert_eq!(echoed(&host, &refused, "tok", "OSC7577_TOKEN"), "");
    write_accept_elevated(home.path(), true);
    let accepted = host.create(shell_request()).unwrap().manifest.session;
    assert_eq!(echoed(&host, &accepted, "tok", "OSC7577_TOKEN").len(), 43);
    write_accept_elevated(home.path(), false);
    host.elevated.store(false, Ordering::Release);
    let plain = host.create(shell_request()).unwrap().manifest.session;
    assert_eq!(echoed(&host, &plain, "tok", "OSC7577_TOKEN").len(), 43);
    for session in [refused, accepted, plain] {
        host.stop(&session, None).unwrap();
    }
}

#[test]
fn a_pane_gets_a_token_exactly_when_the_real_process_token_is_not_elevated() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        &home.path().join("host.sock"),
        HostTimings::default(),
    )
    .unwrap();
    let elevated = crate::program_resume::host_is_elevated();
    let session = host.create(shell_request()).unwrap().manifest.session;
    let expected = if elevated { 0 } else { 43 };
    assert_eq!(
        echoed(&host, &session, "tok", "OSC7577_TOKEN").len(),
        expected,
        "elevated: {elevated}"
    );
    write_accept_elevated(home.path(), true);
    let accepted = host.create(shell_request()).unwrap().manifest.session;
    assert_eq!(echoed(&host, &accepted, "tok", "OSC7577_TOKEN").len(), 43);
    for session in [session, accepted] {
        host.stop(&session, None).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn a_wsl_pane_gets_a_token_that_wslenv_never_forwards() {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let wsl = bin.path().join("wsl.exe");
    std::fs::copy(
        std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe"),
        &wsl,
    )
    .unwrap();
    let host = open_host(home.path());
    let mut request = shell_request();
    request.shell = Some(wsl.display().to_string());
    request.env.insert(
        "WSLENV".into(),
        "PANEFLOW_SURFACE_ID/u:OSC7577_TOKEN/u:osc7577_token".into(),
    );
    let session = host.create(request).unwrap().manifest.session;
    assert_eq!(echoed(&host, &session, "tok", "OSC7577_TOKEN").len(), 43);
    assert_eq!(
        echoed(&host, &session, "wslenv", "WSLENV"),
        "PANEFLOW_SURFACE_ID/u"
    );
    host.stop(&session, None).unwrap();
}

#[cfg(windows)]
#[test]
fn a_real_wsl_pane_keeps_its_token_out_of_linux() {
    let wsl =
        std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\wsl.exe");
    let has_distribution = wsl.exists()
        && std::process::Command::new(&wsl)
            .args(["-e", "true"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
    if !has_distribution {
        println!("skipped: no WSL distribution runs on this machine");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let mut request = shell_request();
    request.shell = Some(wsl.display().to_string());
    request.args = vec!["-e".into(), "sh".into()];
    request
        .env
        .insert("WSLENV".into(), "OSC7577_TOKEN/u".into());
    let session = host.create(request).unwrap().manifest.session;
    host.input(
        &session,
        None,
        b"printf 'linux[%s]end\\n' \"$OSC7577_TOKEN\"\n".to_vec(),
    )
    .unwrap();
    let mut seen = None;
    assert!(wait_until(|| host.text(&session).is_ok_and(|text| {
        seen = text
            .text
            .lines()
            .filter(|line| !line.contains("printf"))
            .filter_map(|line| line.split_once("linux[").map(|(_, rest)| rest))
            .filter_map(|rest| rest.trim_end().strip_suffix("]end"))
            .next_back()
            .map(str::to_owned);
        seen.is_some()
    })));
    assert_eq!(seen.as_deref(), Some(""));
    host.stop(&session, None).unwrap();
}

#[test]
fn session_inspect_shows_the_owner_facts_and_no_other_environment_variable() {
    const SECRET: &str = "inspect-must-not-show-3f9c2a71";
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command
            .args(["/D", "/C", "pause"])
            .stdout(std::process::Stdio::null());
        command
    };
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", "echo running; read -r line"])
            .stdout(std::process::Stdio::piped());
        command
    };
    let mut child = command
        .env("PANEFLOW_INSPECT_SECRET", SECRET)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    #[cfg(unix)]
    {
        let mut running = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.as_mut().unwrap()),
            &mut running,
        )
        .unwrap();
        assert_eq!(running, "running\n");
    }
    let pid = child.id();
    #[cfg(windows)]
    let origin = crate::program_resume::PaneOrigin {
        leader: ProcessStamp {
            pid,
            started_at: crate::process::process_start_time(pid).unwrap(),
        },
        process_session: None,
        spawn_cwd: "C:\\".into(),
        sandbox: None,
        helper_dir: None,
        job: Some(Arc::new(
            paneflow_peer::PaneJob::contain(pid, None).unwrap(),
        )),
    };
    #[cfg(unix)]
    let origin = own_origin();
    let admitted = crate::program_resume::admit_pid(pid, &origin).unwrap();
    inject(&host, &session, command_report(pid, &["nvim"]), admitted);
    let summary = serde_json::to_value(host.inspect(&session).unwrap()).unwrap();
    let record = &summary["program_resume"]["records"][0];
    let mut keys: Vec<&str> = record["facts"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    #[cfg(windows)]
    assert_eq!(
        keys,
        ["argv", "cwd", "executable", "parents", "path", "pathext"]
    );
    #[cfg(unix)]
    assert_eq!(
        keys,
        [
            "argv",
            "cwd",
            "executable",
            "parent_programs",
            "parents",
            "path"
        ]
    );
    assert!(record["facts"]["executable"]["known"].is_string());
    assert_eq!(
        record["facts"]["path"]["known"].as_str(),
        std::env::var("PATH").ok().as_deref()
    );
    assert!(record["facts"]["cwd"]["known"].is_string());
    assert!(record["user"]["known"].is_string());
    assert!(!summary.to_string().contains(SECRET));
    let _ = child.kill();
    let _ = child.wait();
    host.stop(&session, None).unwrap();
}

#[cfg(target_os = "linux")]
fn share_one_cpu_with_the_programs_this_thread_starts() {
    let cpu = usize::try_from(unsafe { libc::sched_getcpu() }).unwrap();
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    unsafe { libc::CPU_SET(cpu, &mut set) };
    let pinned =
        unsafe { libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) };
    assert_eq!(pinned, 0, "{}", std::io::Error::last_os_error());
}

#[cfg(target_os = "linux")]
#[test]
fn session_inspect_never_shows_a_program_caught_while_it_starts_without_its_path() {
    const STARTS: usize = 128;
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    let origin = own_origin();
    let path = std::env::var("PATH").unwrap();
    for start in 0..STARTS {
        if start == STARTS / 2 {
            share_one_cpu_with_the_programs_this_thread_starts();
        }
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let admitted = crate::program_resume::admit_pid(pid, &origin).unwrap();
        inject(&host, &session, command_report(pid, &["nvim"]), admitted);
        let summary = serde_json::to_value(host.inspect(&session).unwrap()).unwrap();
        let shown = summary["program_resume"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["owner"]["pid"] == pid)
            .map(|record| record["facts"]["path"].clone())
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            shown == serde_json::json!({ "known": path }) || shown == "unreadable",
            "pid {pid} shows PATH as {shown}"
        );
    }
    host.stop(&session, None).unwrap();
}

#[test]
fn an_elevated_host_resumes_no_reported_record_unless_accept_elevated_is_set() {
    let home = tempfile::tempdir().unwrap();
    let host = open_host(home.path());
    let session = host.create(shell_request()).unwrap().manifest.session;
    inject(
        &host,
        &session,
        command_report(4242, &["nvim"]),
        admission(1_000),
    );
    let id = records(&host, &session)[0].id;
    let request = ResumeRequest { record: Some(id) };
    let blocked = |host: &SessionHost| {
        host.inspect(&session)
            .unwrap()
            .resume_candidate
            .and_then(|candidate| candidate.blocked)
    };
    host.elevated.store(true, Ordering::Release);
    assert_eq!(blocked(&host), Some(ResumeRefusal::Elevated));
    assert!(matches!(
        host.prepare_resume(&session, &request),
        Err(HostError::ResumeRefused(ResumeRefusal::Elevated))
    ));
    assert_eq!(records(&host, &session).len(), 1);
    write_accept_elevated(home.path(), true);
    assert_ne!(blocked(&host), Some(ResumeRefusal::Elevated));
    assert!(!matches!(
        host.prepare_resume(&session, &request),
        Err(HostError::ResumeRefused(ResumeRefusal::Elevated))
    ));
    host.stop(&session, None).unwrap();
}

struct Published {
    summary: SessionSummary,
    on_disk: SessionManifest,
}

impl Published {
    fn assert_the_attempt_matches_its_record(&self) {
        let report = self.summary.resume_attempt.as_ref().unwrap();
        let store = &self.summary.manifest.program_resume;
        let held = store
            .records()
            .iter()
            .find_map(|record| record.attempt.as_ref())
            .map(|attempt| attempt.phase);
        let expected = match report.outcome {
            AttemptOutcome::Prepared => Some(AttemptPhase::Prepared),
            AttemptOutcome::Started => Some(AttemptPhase::Started),
            AttemptOutcome::Settled | AttemptOutcome::Failed | AttemptOutcome::Refused => None,
        };
        assert_eq!(held, expected, "{report:?} beside {store:?}");
    }
}

struct ResumingPane {
    _home: tempfile::TempDir,
    host: Arc<SessionHost>,
    session: SessionId,
    origin: PaneOrigin,
    attempt: AttemptId,
}

impl ResumingPane {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let host = open_host(home.path());
        let session = host.create(shell_request()).unwrap().manifest.session;
        inject(
            &host,
            &session,
            command_report(4242, &["before"]),
            admission(1_000),
        );
        let record = records(&host, &session)[0].id;
        let attempt = AttemptId::from_bytes([7; 16]);
        let (manifest, durability) = handles(&host, &session);
        assert!(host.commit(
            &manifest,
            &durability,
            None,
            WriteClass::Critical,
            |current| {
                current
                    .program_resume
                    .begin_attempt(record, attempt.clone())
                    .unwrap();
            }
        ));
        host.note_resume_attempt(
            &session,
            ResumeAttemptReport {
                attempt: Some(attempt.clone()),
                record: Some(record),
                outcome: AttemptOutcome::Prepared,
                reason: None,
                program: Some("before".into()),
                pid: None,
            },
        );
        let runtime = host
            .lock_sessions()
            .get(&session)
            .and_then(|record| record.runtime.clone())
            .unwrap();
        let process = runtime.process().unwrap();
        let origin = PaneOrigin {
            leader: ProcessStamp {
                pid: process.pid,
                started_at: process.started_at.unwrap(),
            },
            process_session: runtime.process_session(),
            spawn_cwd: std::env::temp_dir().display().to_string(),
            sandbox: None,
            helper_dir: None,
            #[cfg(windows)]
            job: runtime.pane_job(),
        };
        Self {
            _home: home,
            host,
            session,
            origin,
            attempt,
        }
    }

    fn resumed_pid(&self) -> u32 {
        self.origin.leader.pid
    }

    fn report_start(&self) {
        self.host
            .resume_attempt(
                &self.session,
                &self.attempt,
                ReportedAttempt::Started {
                    pid: self.resumed_pid(),
                },
            )
            .unwrap();
    }

    fn report_command(&self, argv: &[&str]) {
        ingest_from(
            &self.host,
            &self.session,
            &PaneToken::generate().unwrap(),
            &command_report(self.resumed_pid(), argv),
            self.origin.clone(),
        );
    }

    fn published_by(&self, step: impl FnOnce(&Self)) -> Vec<Published> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = Arc::downgrade(&self.host);
        let session = self.session.clone();
        let stepping = std::thread::current().id();
        let before_each_write = Arc::clone(&seen);
        self.host.set_barrier(Arc::new(move |point| {
            if point == Barrier::ManifestPersist
                && std::thread::current().id() == stepping
                && let Some(host) = host.upgrade()
            {
                before_each_write
                    .lock()
                    .unwrap()
                    .push(published(&host, &session));
            }
        }));
        step(self);
        self.host.set_barrier(Arc::new(|_| {}));
        let mut seen = std::mem::take(&mut *seen.lock().unwrap());
        assert!(!seen.is_empty(), "the step never published a change");
        seen.push(published(&self.host, &self.session));
        for published in &seen {
            published.assert_the_attempt_matches_its_record();
        }
        seen
    }
}

impl Drop for ResumingPane {
    fn drop(&mut self) {
        let _ = self.host.stop(&self.session, None);
    }
}

fn published(host: &SessionHost, session: &SessionId) -> Published {
    let path = crate::manifest::manifest_path(host.home(), session);
    let mut on_disk = None;
    assert!(wait_until(|| {
        on_disk = crate::manifest::read_manifest(&path).ok();
        on_disk.is_some()
    }));
    Published {
        summary: host.inspect(session).unwrap(),
        on_disk: on_disk.unwrap(),
    }
}

#[test]
fn a_resumed_owner_is_never_published_by_its_report_beside_an_open_attempt() {
    let pane = ResumingPane::new();
    pane.report_start();
    let seen = pane.published_by(|pane| pane.report_command(&["again"]));
    for published in &seen {
        let record = &published.summary.manifest.program_resume.records()[0];
        assert_eq!(record.argv, ["again"]);
        assert_eq!(record.owner, pane.origin.leader);
        let attempt = published.summary.resume_attempt.as_ref().unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Settled);
        assert_eq!(attempt.pid, Some(pane.resumed_pid()));
        for saved in published.on_disk.program_resume.records() {
            assert_eq!(saved.settled(), saved.argv == ["again"], "{saved:?}");
        }
    }
    let saved = &seen.last().unwrap().on_disk.program_resume;
    assert_eq!(saved.records().len(), 1);
    assert_eq!(saved.records()[0].argv, ["again"]);
}

#[test]
fn a_report_that_beats_the_start_notice_leaves_no_open_attempt() {
    let pane = ResumingPane::new();
    pane.published_by(|pane| pane.report_command(&["again"]));
    let seen = pane.published_by(ResumingPane::report_start);
    for published in &seen {
        assert!(published.summary.resume_candidate.as_ref().unwrap().settled);
        let attempt = published.summary.resume_attempt.as_ref().unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Settled);
        assert_eq!(attempt.pid, Some(pane.resumed_pid()));
    }
}

#[test]
fn a_start_then_the_first_typed_input_each_publish_the_attempt_with_its_record() {
    let pane = ResumingPane::new();
    let started = pane.published_by(ResumingPane::report_start);
    for published in &started {
        let attempt = published.summary.resume_attempt.as_ref().unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Started);
        assert_eq!(attempt.pid, Some(pane.resumed_pid()));
    }
    let settled = pane.published_by(|pane| {
        pane.host.input(&pane.session, None, b" ".to_vec()).unwrap();
    });
    for published in &settled {
        let attempt = published.summary.resume_attempt.as_ref().unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Settled);
    }
    assert!(settled.last().unwrap().on_disk.program_resume.records()[0].settled());
}

#[test]
fn a_failed_attempt_is_published_with_the_record_it_drops() {
    let pane = ResumingPane::new();
    let failed = pane.published_by(|pane| {
        pane.host
            .resume_attempt(
                &pane.session,
                &pane.attempt,
                ReportedAttempt::Failed(AttemptFailure::NotFound),
            )
            .unwrap();
    });
    for published in &failed {
        let attempt = published.summary.resume_attempt.as_ref().unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Failed);
        assert_eq!(attempt.reason.as_deref(), Some("not_found"));
        assert!(published.summary.manifest.program_resume.is_empty());
    }
}
