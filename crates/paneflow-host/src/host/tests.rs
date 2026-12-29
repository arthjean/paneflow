use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

#[test]
fn shutdown_deadline_is_shared_by_stalled_stops_and_keeps_inspection_responsive() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        shutdown_budget: Duration::from_secs(1),
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("shared-stop-deadline"), timings).unwrap();
    let mut sessions = Vec::new();
    for _ in 0..3 {
        sessions.push(host.create(shell_request(80, 24)).unwrap().manifest.session);
    }
    let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let blocked = Arc::clone(&release);
    let entered = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&entered);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::StopCommit {
            count.fetch_add(1, Ordering::SeqCst);
            let (lock, wake) = &*blocked;
            let guard = lock.lock().unwrap();
            drop(wake.wait_while(guard, |released| !*released).unwrap());
        }
    }));
    let running = Arc::clone(&host);
    let started = Instant::now();
    let stopping = std::thread::spawn(move || running.request_shutdown(true));
    assert!(wait_until(Duration::from_secs(3), || entered
        .load(Ordering::SeqCst)
        == 3));
    let inspect_started = Instant::now();
    for session in &sessions {
        assert!(host.inspect(session).is_ok());
    }
    assert!(inspect_started.elapsed() < Duration::from_secs(1));
    let result = stopping.join().unwrap();
    let elapsed = started.elapsed();
    let (lock, wake) = &*release;
    *lock.lock().unwrap() = true;
    wake.notify_all();
    host.set_barrier(Arc::new(|_| {}));
    assert!(
        result.is_err(),
        "a pending commit cannot acknowledge shutdown"
    );
    assert!(
        elapsed < timings.shutdown_budget + Duration::from_secs(1),
        "{elapsed:?}"
    );
    assert!(wait_until(Duration::from_secs(3), || !host.is_shutting_down()));
    for session in sessions {
        host.stop(&session, None).unwrap();
    }
}

#[test]
fn closing_many_sessions_on_a_stalled_disk_never_waits_for_one_before_the_next() {
    const PATIENCE: Duration = Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        critical_write_deadline: PATIENCE * 4,
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("close-many"), timings).unwrap();
    let sessions: Vec<_> = (0..4)
        .map(|_| {
            (
                host.create(shell_request(80, 24)).unwrap().manifest.session,
                None,
            )
        })
        .collect();
    host.persistence.drain(PATIENCE).unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = held.recv();
        Ok(())
    });
    let closing = {
        let (host, sessions) = (Arc::clone(&host), sessions.clone());
        std::thread::spawn(move || host.stop_and_remove_all(&sessions))
    };
    let all_left = wait_until(PATIENCE, || {
        sessions
            .iter()
            .all(|(session, _)| host.inspect(session).is_err())
    });
    release.send(()).unwrap();
    let closed = closing.join().unwrap();
    assert!(all_left, "a session waited for the disk write of another");
    assert_eq!(closed, vec![Ok(RemovedAfterStop::Removed); 4]);
    for (session, _) in &sessions {
        assert!(!crate::manifest::manifest_path(home.path(), session).exists());
    }
}

fn short_scan() -> HostTimings {
    HostTimings {
        viewport_scan_interval: Duration::from_millis(50),
        ..HostTimings::DEFAULT
    }
}

pub(super) fn shell_request(cols: u16, rows: u16) -> CreateSession {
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
        cols: Some(cols),
        rows: Some(rows),
        ..CreateSession::default()
    }
}

#[test]
fn a_drawn_session_lives_without_a_process_and_ends_at_once_even_when_stuck() {
    use crate::drawn::{DrawnProgram, ScreenEvent, Waited};
    const PATIENCE: Duration = Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let program = DrawnProgram::new("sample", move |screen| {
        let size = screen.size();
        screen
            .write(format!("drawn {}x{}", size.cols, size.rows).as_bytes())
            .map_err(|error| error.to_string())?;
        loop {
            match screen.wait(None) {
                Waited::Event(ScreenEvent::Input(bytes)) if bytes == b"stick" => {
                    let _ = released.lock().unwrap().recv();
                }
                Waited::Event(ScreenEvent::Input(bytes)) => {
                    let _ = screen.write(&bytes);
                }
                Waited::Event(_) | Waited::Elapsed => {}
                Waited::Closed => return Ok(()),
            }
        }
    });
    let request = CreateSession {
        cols: Some(70),
        rows: Some(20),
        ..CreateSession::default()
    };
    let created = host
        .create_noting(request, Some(program), &mut None)
        .unwrap();
    let session = created.manifest.session.clone();
    assert!(created.live && created.manifest.process.is_none());
    assert_eq!(created.manifest.lifecycle, SessionLifecycle::Running);
    let shows = |wanted: &str| {
        wait_until(PATIENCE, || {
            host.text(&session)
                .is_ok_and(|shown| shown.text.contains(wanted))
        })
    };
    assert!(shows("drawn 70x20"));
    assert_eq!(host.input(&session, None, b" typed".to_vec()).unwrap(), 6);
    assert!(shows("typed"));

    host.input(&session, None, b"stick".to_vec()).unwrap();
    let ended = host.stop(&session, None).unwrap();
    assert!(!ended.live);
    assert!(
        !ended.manifest.lifecycle.holds_ownership(),
        "{:?}",
        ended.manifest.lifecycle
    );
    release.send(()).unwrap();

    let again = host.restart(&session, None).unwrap();
    assert!(again.live && again.manifest.process.is_none());
    assert!(shows("drawn 70x20"));
    host.stop(&session, None).unwrap();
}

#[test]
fn a_title_the_shell_sets_keeps_the_name_the_pane_was_created_with() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let mut request = shell_request(80, 24);
    request.title = Some("agent-pane".to_string());
    let session = host.create(request).unwrap().manifest.session;
    #[cfg(windows)]
    let retitle = b"title renamed-by-shell\r\n".to_vec();
    #[cfg(unix)]
    let retitle = b"printf '\\033]0;renamed-by-shell\\007'\n".to_vec();
    host.input(&session, Some(SessionGeneration::FIRST), retitle)
        .unwrap();
    let reached = |title: &str| {
        if cfg!(windows) {
            title.ends_with("renamed-by-shell")
        } else {
            title == "renamed-by-shell"
        }
    };
    assert!(
        wait_until(Duration::from_secs(15), || host
            .inspect(&session)
            .is_ok_and(|summary| summary
                .manifest
                .title
                .as_deref()
                .is_some_and(reached))),
        "the terminal title reaches the manifest, last seen {:?}",
        host.inspect(&session)
            .ok()
            .and_then(|summary| summary.manifest.title)
    );
    let summary = host.inspect(&session).unwrap();
    assert_eq!(summary.manifest.name.as_deref(), Some("agent-pane"));
    assert_eq!(crate::control::surface_name(&summary), "agent-pane");
    host.stop(&session, None).unwrap();
}

#[test]
fn a_launch_command_follows_its_session_through_a_restart_but_not_to_a_replacement() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let mut created = None;
    host.create_noting(shell_request(80, 24), None, &mut created)
        .unwrap();
    let created = created.expect("the creation reports the session it made");
    let session = created.session().clone();
    let shows = |text: &str| host.text(&session).unwrap().text.contains(text);

    host.stop(&session, None).unwrap();
    host.restart(&session, None).unwrap();
    host.type_into_created(&created, b"echo after-a-restart\r")
        .unwrap();
    assert!(wait_until(Duration::from_secs(30), || shows(
        "after-a-restart"
    )));

    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
    let mut again = shell_request(80, 24);
    again.session = Some(session.clone());
    host.create(again).unwrap();
    let refused = host.type_into_created(&created, b"echo into-a-replacement\r");
    assert!(
        matches!(
            refused,
            Err(TypingError::NothingQueued(HostError::SessionNotFound(_)))
        ),
        "{refused:?}"
    );
    host.stop(&session, None).unwrap();
}

#[cfg(unix)]
#[test]
fn a_process_named_fx_becomes_an_agent_only_once_it_reports_app_fx() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let session = host
        .create(shell_request(100, 24))
        .unwrap()
        .manifest
        .session;
    let observed_fx = |host: &SessionHost| {
        host.inspect(&session).is_ok_and(|summary| {
            summary
                .manifest
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.current_observation.as_ref())
                .is_some_and(|observation| observation.id == "sh.fx.cli")
        })
    };

    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        format!(
            "printf '\\033]2;fx v0.0.12 | paneflow\\007'; {}\n",
            process_named("fx", 4)
        )
        .into_bytes(),
    )
    .unwrap();
    let fx_in_the_foreground = |host: &SessionHost| {
        host.inspect(&session).is_ok_and(|summary| {
            summary
                .manifest
                .facts
                .foreground
                .as_ref()
                .is_some_and(|process| process.argv0.as_deref() == Some("fx"))
        })
    };
    assert!(
        wait_until(Duration::from_secs(15), || fx_in_the_foreground(&host)),
        "a scan records the fx process as the pane's foreground"
    );
    assert!(
        !observed_fx(&host),
        "an fx process titled like the agent reports no app and must not become an agent row"
    );

    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        format!(
            "printf '\\033]7501;state=idle:app=fx\\007'; {}\n",
            process_named("fx", 4)
        )
        .into_bytes(),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(15), || observed_fx(&host)),
        "an OSC 7501 report with app=fx confirms the runtime"
    );
    host.stop(&session, None).unwrap();
}

pub(super) fn wait_until(deadline: Duration, mut check: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + deadline;
    while Instant::now() < until {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    false
}

#[test]
fn checkpoint_staging_admits_two_captures_and_the_third_waits_for_a_release() {
    let staging = Arc::new(CheckpointStaging::default());
    let soon = || Instant::now() + Duration::from_millis(100);
    let first = staging.admit(1024, soon()).unwrap();
    let second = staging.admit(2048, soon()).unwrap();
    let refused = staging.admit(1, soon());
    assert!(matches!(refused, Err(HostError::Busy(_))));
    assert_eq!(staging.report().active, MAX_CONCURRENT_CHECKPOINTS);
    assert_eq!(staging.report().staged_bytes, 3072);
    assert_eq!(staging.report().refused, 1);
    drop(first);
    let third = staging.admit(4096, soon()).unwrap();
    assert_eq!(staging.report().staged_bytes, 6144);
    let full = staging.admit(1, soon());
    assert!(matches!(full, Err(HostError::Busy(_))));
    assert_eq!(staging.report().refused, 2);
    for estimate in [
        crate::protocol::MAX_CHECKPOINT_BYTES + 1,
        CHECKPOINT_STAGING_BUDGET_BYTES - 6144 + 1,
        CHECKPOINT_STAGING_BUDGET_BYTES + 1,
    ] {
        let started = Instant::now();
        let oversized = staging.admit(estimate, Instant::now() + Duration::from_secs(5));
        assert!(
            matches!(
                oversized,
                Err(HostError::Runtime(RuntimeError::CheckpointTooLarge { bytes, .. })) if bytes == estimate
            ),
            "an estimate above the checkpoint limit is permanent, never busy"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "no staging wait"
        );
    }
    assert_eq!(staging.report().refused, 5);
    assert_eq!(staging.report().staged_bytes, 6144);
    drop(second);
    drop(third);
    let report = staging.report();
    assert_eq!((report.active, report.staged_bytes), (0, 0));
    assert_eq!(report.peak_staged_bytes, 6144);
}

#[test]
fn a_staged_checkpoint_releases_its_admission_when_dropped() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("staging"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let staged = host.checkpoint(&session, None).unwrap();
    let held = host.resource_report().checkpoints;
    assert_eq!(held.active, 1);
    assert_eq!(held.staged_bytes, staged.snapshot.len());
    assert!(held.staged_bytes > 0);
    drop(staged);
    let released = host.resource_report().checkpoints;
    assert_eq!((released.active, released.staged_bytes), (0, 0));
    let resources = host.resource_report();
    let runtime = resources
        .sessions
        .iter()
        .find(|entry| entry.session == session)
        .unwrap()
        .runtime
        .expect("a live session reports its runtime");
    assert_eq!(
        runtime.tail_budget_bytes,
        crate::protocol::MAX_OUTPUT_TAIL_BYTES
    );
    assert!(runtime.tail_allocated_bytes >= runtime.tail_retained_bytes);
    assert!(runtime.tail_allocated_bytes <= runtime.tail_budget_bytes);
    assert_eq!(
        runtime.input_budget_bytes,
        crate::runtime::MAX_INPUT_QUEUE_BYTES
    );
    host.stop(&session, None).unwrap();
}

#[test]
fn oversized_terminal_dimensions_are_refused_before_reaching_the_engine() {
    assert!(validate_dimensions(80, 24).is_ok());
    assert!(validate_dimensions(4096, 1024).is_ok());
    assert!(matches!(
        validate_dimensions(0, 24),
        Err(HostError::InvalidRequest(_))
    ));
    assert!(matches!(
        validate_dimensions(u16::MAX, u16::MAX),
        Err(HostError::InvalidRequest(_))
    ));
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("dimensions"), HostTimings::default()).unwrap();
    let mut request = shell_request(80, 24);
    request.cols = Some(u16::MAX);
    request.rows = Some(u16::MAX);
    assert!(matches!(
        host.create(request),
        Err(HostError::InvalidRequest(_))
    ));
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    assert!(matches!(
        host.resize(&session, None, u16::MAX, u16::MAX, None),
        Err(HostError::InvalidRequest(_))
    ));
    assert!(host.inspect(&session).unwrap().live);
    host.stop(&session, None).unwrap();
}

fn exited_manifest(home: &Path, workspace: &WorkspaceId, updated_at_ms: u64) -> SessionId {
    finished_manifest(
        home,
        workspace,
        SessionLifecycle::Exited {
            code: 0,
            signal: None,
        },
        updated_at_ms,
    )
}

fn finished_manifest(
    home: &Path,
    workspace: &WorkspaceId,
    lifecycle: SessionLifecycle,
    updated_at_ms: u64,
) -> SessionId {
    let session = SessionId::new();
    let cwd = home
        .join("worktrees")
        .join("paneflow-a1b2c3d4")
        .join("feat-a-reasonably-long-branch-name")
        .join("crates")
        .join("paneflow-host");
    let manifest = SessionManifest {
        schema: MANIFEST_SCHEMA_VERSION,
        session: session.clone(),
        workspace: Some(workspace.clone()),
        generation: SessionGeneration::FIRST,
        host_instance: HostInstanceToken::new(),
        cwd: cwd.display().to_string(),
        launch: SessionLaunch {
            shell: "sh".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            unset_env: Vec::new(),
            cols: 80,
            rows: 24,
            sandbox: false,
            sandbox_unix_scope: false,
            sandbox_folder: None,
            drawn: false,
            host: None,
            profile: Default::default(),
        },
        lifecycle,
        process: None,
        process_session: None,
        name: None,
        title: Some("claude \u{00b7} feat/a-reasonably-long-branch-name".to_string()),
        current_cwd: Some(cwd.display().to_string()),
        last_hook: None,
        hook_revision: 0,
        generation_started_at_ms: None,
        declared_status: None,
        program_status_capable: false,
        program_status_reported: false,
        facts: Default::default(),
        runtime: None,
        final_output: None,
        program_resume: Default::default(),
        host_protocol_version: HOST_PROTOCOL_VERSION,
        host_build_id: crate::protocol::host_build_id(),
        created_at_ms: updated_at_ms,
        updated_at_ms,
    };
    crate::manifest::write_manifest(home, &manifest).unwrap();
    session
}

fn summary_at(workspace: Option<&WorkspaceId>, live: bool, updated_at_ms: u64) -> SessionSummary {
    SessionSummary {
        manifest: SessionManifest {
            schema: MANIFEST_SCHEMA_VERSION,
            session: SessionId::new(),
            workspace: workspace.cloned(),
            generation: SessionGeneration::FIRST,
            host_instance: HostInstanceToken::new(),
            cwd: "/tmp".to_string(),
            launch: SessionLaunch {
                shell: "sh".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                unset_env: Vec::new(),
                cols: 80,
                rows: 24,
                sandbox: false,
                sandbox_unix_scope: false,
                sandbox_folder: None,
                drawn: false,
                host: None,
                profile: Default::default(),
            },
            lifecycle: if live {
                SessionLifecycle::Running
            } else {
                SessionLifecycle::Exited {
                    code: 0,
                    signal: None,
                }
            },
            process: None,
            process_session: None,
            name: None,
            title: None,
            current_cwd: None,
            last_hook: None,
            hook_revision: 0,
            generation_started_at_ms: None,
            declared_status: None,
            program_status_capable: false,
            program_status_reported: false,
            facts: Default::default(),
            runtime: None,
            final_output: None,
            program_resume: Default::default(),
            host_protocol_version: HOST_PROTOCOL_VERSION,
            host_build_id: crate::protocol::host_build_id(),
            created_at_ms: updated_at_ms,
            updated_at_ms,
        },
        live,
        owned: true,
        pending_launch: false,
        launch_operation: None,
        descendants_unresolved: 0,
        durability_error: None,
        resume_candidate: None,
        resume_attempt: None,
    }
}

#[test]
fn a_listing_never_drops_a_running_session_however_many_are_open() {
    let workspace = WorkspaceId::new();
    let summaries: Vec<SessionSummary> = (0..40)
        .map(|index| summary_at(Some(&workspace), true, index))
        .collect();

    let windowed = inactive_window(summaries, INACTIVE_ROWS_PER_WORKSPACE);

    assert_eq!(
        windowed.len(),
        40,
        "every running session is listed whatever the window allows"
    );
}

#[test]
fn the_inactive_window_counts_each_workspace_on_its_own() {
    let first = WorkspaceId::new();
    let second = WorkspaceId::new();
    let mut summaries = Vec::new();
    for index in 0..20u64 {
        summaries.push(summary_at(Some(&first), false, index));
        summaries.push(summary_at(Some(&second), false, index));
        summaries.push(summary_at(None, false, index));
    }

    let windowed = inactive_window(summaries, INACTIVE_ROWS_PER_WORKSPACE);

    for wanted in [Some(&first), Some(&second), None] {
        let kept = windowed
            .iter()
            .filter(|summary| summary.manifest.workspace.as_ref() == wanted)
            .count();
        assert_eq!(
            kept, INACTIVE_ROWS_PER_WORKSPACE,
            "each workspace keeps its own preview of finished sessions"
        );
    }
}

#[test]
fn the_inactive_window_keeps_the_most_recent_of_a_workspace() {
    let workspace = WorkspaceId::new();
    let mut summaries: Vec<SessionSummary> = (0..20u64)
        .map(|index| summary_at(Some(&workspace), false, index))
        .collect();
    let newest = summaries[19].manifest.session.clone();
    let oldest = summaries[0].manifest.session.clone();
    summaries.rotate_left(7);

    let windowed = inactive_window(summaries, INACTIVE_ROWS_PER_WORKSPACE);

    assert!(
        windowed.iter().any(|s| s.manifest.session == newest),
        "the freshest finished session is previewed"
    );
    assert!(
        !windowed.iter().any(|s| s.manifest.session == oldest),
        "the stalest finished session falls outside the window"
    );
}

#[test]
fn a_heavy_day_of_agents_still_fits_one_frame() {
    const OPEN_TERMINALS: usize = 50;
    const WORKSPACES: usize = 8;

    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let owner = host.instance().clone();

    let mut summaries = Vec::new();
    for _ in 0..OPEN_TERMINALS {
        summaries.push(summary_at(Some(&WorkspaceId::new()), true, now_ms()));
    }
    for _ in 0..WORKSPACES {
        let workspace = WorkspaceId::new();
        for index in 0..40u64 {
            summaries.push(summary_at(Some(&workspace), false, index));
        }
    }

    let rows: Vec<SessionRow> = inactive_window(summaries, INACTIVE_ROWS_PER_WORKSPACE)
        .into_iter()
        .map(|summary| SessionRow::of(summary, &owner))
        .collect();
    assert_eq!(
        rows.len(),
        OPEN_TERMINALS + WORKSPACES * INACTIVE_ROWS_PER_WORKSPACE
    );

    let frame = serde_json::to_vec(&json!({"sessions": rows})).unwrap();
    assert!(
        frame.len() * 2 < crate::protocol::MAX_CONTROL_FRAME_BYTES,
        "{OPEN_TERMINALS} agents plus a preview per workspace must fit a frame twice over, got {} bytes",
        frame.len()
    );
}

#[test]
fn a_session_finished_yesterday_is_forgotten_and_a_fresh_one_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let workspace = WorkspaceId::new();
    let now = now_ms();
    let yesterday = exited_manifest(
        home.path(),
        &workspace,
        now - FINISHED_RECORD_MAX_AGE_MS - 60_000,
    );
    let recent = exited_manifest(home.path(), &workspace, now - 60_000);
    let stale_data = paneflow_home::host_session_data_dir_in(home.path(), yesterday.as_str());
    std::fs::create_dir_all(&stale_data).unwrap();
    std::fs::write(stale_data.join("last-hook-event.json"), b"{}").unwrap();

    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let listed = host.list(None);

    assert!(
        listed.iter().any(|s| s.manifest.session == recent),
        "a session that ended an hour ago is still there after a restart"
    );
    assert!(
        !listed.iter().any(|s| s.manifest.session == yesterday),
        "a session that ended more than a day ago is forgotten"
    );
    assert!(
        !crate::manifest::manifest_path(home.path(), &yesterday).exists(),
        "a forgotten record leaves no file behind"
    );
    assert!(
        !stale_data.exists(),
        "the retention sweep takes the forgotten session's hook seed with it"
    );
}

#[test]
fn only_a_known_pane_without_a_sandbox_shares_the_budget_of_final_texts() {
    let home = tempfile::tempdir().unwrap();
    let workspace = WorkspaceId::new();
    let ordinary = exited_manifest(home.path(), &workspace, now_ms());
    let sandboxed = exited_manifest(home.path(), &workspace, now_ms());
    let path = crate::manifest::manifest_path(home.path(), &sandboxed);
    let mut manifest = crate::manifest::read_manifest(&path).unwrap();
    manifest.launch.sandbox = true;
    crate::manifest::write_manifest(home.path(), &manifest).unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let shares = |name: &str| host.is_a_pane_without_a_sandbox(name.as_ref());

    assert!(shares(ordinary.as_str()));
    assert!(!shares(sandboxed.as_str()));
    assert!(!shares(SessionId::new().as_str()));
    assert!(!shares("not a session"));
}

#[test]
fn a_session_interrupted_before_a_week_away_is_still_there_on_return() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let workspace = WorkspaceId::new();
    let week = 7 * 24 * 60 * 60 * 1000;
    let now = now_ms();
    let interrupted =
        finished_manifest(home.path(), &workspace, SessionLifecycle::Lost, now - week);
    let finished = exited_manifest(home.path(), &workspace, now - week);

    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let listed = host.list(None);

    assert!(
        listed.iter().any(|s| s.manifest.session == interrupted),
        "a session left running before a week away is waiting on return"
    );
    assert!(
        !listed.iter().any(|s| s.manifest.session == finished),
        "a session that ended on its own that week is gone"
    );
}

#[test]
fn a_session_the_machine_rebooted_under_is_kept_for_a_month() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let workspace = WorkspaceId::new();
    let now = now_ms();
    let kept = finished_manifest(
        home.path(),
        &workspace,
        SessionLifecycle::Lost,
        now - INTERRUPTED_RECORD_MAX_AGE_MS + 60_000,
    );
    let dropped = finished_manifest(
        home.path(),
        &workspace,
        SessionLifecycle::Lost,
        now - INTERRUPTED_RECORD_MAX_AGE_MS - 60_000,
    );

    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let listed = host.list(None);

    assert!(
        listed.iter().any(|s| s.manifest.session == kept),
        "an interrupted session is kept for a month"
    );
    assert!(
        !listed.iter().any(|s| s.manifest.session == dropped),
        "an interrupted session older than a month is finally forgotten"
    );
}

#[test]
fn a_live_session_is_never_forgotten_however_old_it_is() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let live = host.create(shell_request(80, 24)).unwrap();
    let (manifest, durability) = {
        let sessions = host.lock_sessions();
        let record = &sessions[&live.manifest.session];
        (Arc::clone(&record.manifest), Arc::clone(&record.durability))
    };
    host.commit(&manifest, &durability, None, WriteClass::Metadata, |m| {
        m.updated_at_ms = 1
    });

    host.trim_terminated_records();

    assert!(
        host.list(None)
            .iter()
            .any(|s| s.manifest.session == live.manifest.session),
        "an agent that has been running for days is never forgotten"
    );

    let _ = host.stop(&live.manifest.session, None);
}

#[test]
fn a_listing_leaves_the_launch_environment_out_so_many_sessions_still_fit_a_frame() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();

    let mut request = shell_request(80, 24);
    request.env = (0..40)
        .map(|i| (format!("LAB_VAR_{i:02}"), "x".repeat(256)))
        .collect();
    let created = host.create(request).unwrap();

    let listed = host.list(None);
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].manifest.launch.env.is_empty(),
        "a listing must not carry every session's environment"
    );

    let inspected = host.inspect(&created.manifest.session).unwrap();
    assert_eq!(
        inspected.manifest.launch.env.len(),
        40,
        "inspecting one session still answers with its environment"
    );

    let frame = serde_json::to_vec(&json!({"sessions": host.list(None)})).unwrap();
    assert!(
        frame.len() * 32 < crate::protocol::MAX_CONTROL_FRAME_BYTES,
        "one listed session must leave room for many more, got {} bytes",
        frame.len()
    );

    let _ = host.stop(&created.manifest.session, None);
}

#[cfg(unix)]
const DECLARE_BLOCKED_COMMAND: &[u8] =
    b"printf '\\033]7501;state=blocked:kind=question:app=terraform\\007'\r\n";

#[cfg(windows)]
const DECLARE_BLOCKED_COMMAND: &[u8] = b"start /b powershell -NoProfile -Command \"[Console]::Write([char]27 + ']7501;state=blocked:kind=question:app=terraform' + [char]7); Start-Sleep 120\"\r\n";

#[cfg(unix)]
const QUERY_PROGRAM_STATUS_COMMAND: &[u8] = b"printf '\\033]7501;?\\007'; sleep 30\r\n";

#[cfg(windows)]
const QUERY_PROGRAM_STATUS_COMMAND: &[u8] = b"powershell -NoProfile -Command \"[Console]::Write([char]27 + ']7501;?' + [char]7); Start-Sleep 30\"\r\n";

#[cfg(windows)]
#[test]
fn a_running_windows_session_keeps_a_pane_job_named_after_it_until_it_stops() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("named-pane-job"),
        HostTimings {
            tail_release_grace: Duration::from_millis(100),
            ..HostTimings::DEFAULT
        },
    )
    .unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    let name = paneflow_peer::pane_job_name(session.as_str(), created.manifest.generation.get());
    let leader = created.manifest.process.expect("a pane leader");
    let job = paneflow_peer::PaneJob::open(&name)
        .unwrap()
        .expect("the session's job is named after it");
    let leaders = [paneflow_peer::PaneLeader {
        session: session.to_string(),
        workspace: None,
        pid: 0,
        started_at: 0,
        process_session: None,
        job: Some(Arc::new(job)),
    }];
    assert!(matches!(
        paneflow_peer::classify(leader.pid, leader.started_at.unwrap(), &leaders),
        paneflow_peer::Membership::Pane { .. }
    ));
    host.stop(&session, Some(created.manifest.generation))
        .unwrap();
    drop(leaders);
    assert!(
        wait_until(Duration::from_secs(20), || {
            paneflow_peer::PaneJob::open(&name).is_ok_and(|job| job.is_none())
        }),
        "a stopped session releases its named job"
    );
}

#[test]
fn an_answered_support_query_is_published_and_a_new_generation_starts_without_it() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("program-status-capability"),
        short_scan(),
    )
    .unwrap();
    let session = host
        .create(shell_request(120, 24))
        .unwrap()
        .manifest
        .session;
    let capable_in_snapshot = |host: &SessionHost| {
        host.agent_snapshot()
            .into_iter()
            .find(|entry| entry.session == session)
            .is_some_and(|entry| entry.program_status_capable)
    };
    assert!(
        !host
            .inspect(&session)
            .unwrap()
            .manifest
            .program_status_capable
    );

    host.input(&session, None, QUERY_PROGRAM_STATUS_COMMAND.to_vec())
        .unwrap();

    assert!(
        wait_until(Duration::from_secs(20), || capable_in_snapshot(&host)),
        "the scan publishes the capability once the engine has answered"
    );
    assert!(
        host.inspect(&session)
            .unwrap()
            .manifest
            .program_status_capable
    );
    assert_eq!(
        host.inspect(&session).unwrap().manifest.declared_status,
        None,
        "a capability is not a declared status"
    );

    host.stop(&session, None).unwrap();
    let restarted = host.restart(&session, None).unwrap();
    assert_eq!(
        restarted.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    assert!(!restarted.manifest.program_status_capable);
    assert!(!capable_in_snapshot(&host));
    host.stop(&session, None).unwrap();
}

#[test]
fn the_viewport_scan_publishes_a_declared_status() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = home.path().join("host.sock");
    let host = SessionHost::open(home.path(), &endpoint, short_scan()).unwrap();
    let created = host.create(shell_request(100, 24)).unwrap();
    let session = created.manifest.session.clone();
    assert!(created.manifest.declared_status.is_none());

    let manifest = Arc::clone(&host.lock_sessions()[&session].manifest);
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let once = AtomicBool::new(false);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist
            && manifest.lock().unwrap().declared_status.is_some()
            && !once.swap(true, Ordering::SeqCst)
        {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15))
                .unwrap();
        }
    }));
    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        DECLARE_BLOCKED_COMMAND.to_vec(),
    )
    .unwrap();
    let blocked = |manifest: &SessionManifest| {
        manifest
            .declared_status
            .as_ref()
            .is_some_and(|declared| declared.state == "blocked")
    };
    assert!(
        wait_until(Duration::from_secs(15), || {
            host.inspect(&session)
                .is_ok_and(|summary| blocked(&summary.manifest))
        }),
        "a declared status reaches the manifest without any hook"
    );
    assert!(
        host.inspect(&session).unwrap().manifest.runtime.is_none(),
        "a plain shell is never mistaken for an agent runtime"
    );
    entered_rx.recv_timeout(Duration::from_secs(15)).unwrap();
    let path = crate::manifest::manifest_path(home.path(), &session);
    let persisted_while_paused = blocked(&read_manifest(&path).unwrap());
    release_tx.send(()).unwrap();
    host.set_barrier(Arc::new(|_| {}));
    assert!(
        !persisted_while_paused,
        "inspection observes the viewport edge before its persistence completes"
    );
    assert!(
        wait_until(Duration::from_secs(15), || {
            read_manifest(&path).is_ok_and(|manifest| blocked(&manifest))
        }),
        "the edge is persisted, not only held in memory"
    );

    host.stop(&session, None).unwrap();
}

#[test]
fn the_host_assigns_durable_ids_persists_manifests_and_stops_owned_processes() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = PathBuf::from("test-endpoint");
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let record = paneflow_home::host_instance_record_path_in(home.path());
    let identity: HostIdentity = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(&identity.host_instance, host.instance());
    assert_eq!(identity.protocol, HOST_PROTOCOL_VERSION);
    assert!(host.list(None).is_empty());

    let workspace = WorkspaceId::new();
    let mut request = shell_request(80, 24);
    request.workspace = Some(workspace.clone());
    request.title = Some("shell".to_string());
    let created = host.create(request).unwrap();
    let session = created.manifest.session.clone();
    assert!(created.live);
    assert!(created.owned);
    assert_eq!(created.manifest.lifecycle, SessionLifecycle::Running);
    assert_eq!(created.manifest.generation, SessionGeneration::FIRST);
    assert_eq!(&created.manifest.host_instance, host.instance());
    let process = created.manifest.process.expect("process identity recorded");
    assert!(process.pid != 0);
    assert!(
        process.started_at.is_some(),
        "kernel start time is captured"
    );
    assert_ne!(
        session.to_string(),
        process.pid.to_string(),
        "the durable id is not the pid"
    );
    assert_eq!(
        created.manifest.launch.env.get("PANEFLOW_SESSION_ID"),
        None,
        "host-set variables are not stored as user launch metadata"
    );

    let manifest_path = crate::manifest::manifest_path(home.path(), &session);
    let on_disk = read_manifest(&manifest_path).unwrap();
    let durable = |manifest: SessionManifest| SessionManifest {
        name: None,
        title: None,
        updated_at_ms: 0,
        facts: crate::pane_facts::PaneFacts {
            title_owner: None,
            foreground: None,
            ..manifest.facts
        },
        ..manifest
    };
    assert_eq!(
        durable(on_disk),
        durable(created.manifest.clone()),
        "the manifest on disk carries the same durable identity as the one in memory"
    );
    assert_eq!(host.list(Some(&workspace)).len(), 1);
    assert!(host.list(Some(&WorkspaceId::new())).is_empty());

    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        b"echo HOST_ROUNDTRIP\r\n".to_vec(),
    )
    .unwrap();
    assert!(wait_until(Duration::from_secs(15), || {
        let slice = host.output(&session, None, 0, 1 << 20).unwrap();
        String::from_utf8_lossy(&slice.data).contains("HOST_ROUNDTRIP")
    }));
    let checkpoint = host
        .checkpoint(&session, Some(SessionGeneration::FIRST))
        .unwrap();
    assert!(checkpoint.offset > 0);
    assert!(matches!(
        host.checkpoint(&session, Some(SessionGeneration::FIRST.next())),
        Err(HostError::GenerationMismatch { .. })
    ));
    assert!(matches!(
        host.inspect(&SessionId::new()),
        Err(HostError::SessionNotFound(_))
    ));

    let stopped = host.stop(&session, Some(SessionGeneration::FIRST)).unwrap();
    assert!(!stopped.live);
    assert!(matches!(
        stopped.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    assert!(
        !process.is_provably_live(),
        "the owned process tree is gone"
    );
    assert!(
        wait_until(Duration::from_secs(5), || {
            read_manifest(&manifest_path)
                .is_ok_and(|on_disk| matches!(on_disk.lifecycle, SessionLifecycle::Exited { .. }))
        }),
        "the final lifecycle revision reaches disk without blocking the stop"
    );
    let on_disk = read_manifest(&manifest_path).unwrap();
    assert_eq!(on_disk.session, session, "identity survives the exit");
    let again = host.stop(&session, None).unwrap();
    assert!(!again.live, "stopping an exited session is idempotent");
    assert!(matches!(
        host.input(&session, None, b"x".to_vec()),
        Err(HostError::Runtime(RuntimeError::NotLive)) | Err(HostError::SessionNotLive(_))
    ));
}

#[test]
fn a_program_that_just_ended_is_read_with_its_exit_code_while_the_exit_is_being_recorded() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("just-ended"), short_scan()).unwrap();
    let session = host
        .create(shell_request(80, 24))
        .unwrap()
        .manifest
        .session
        .clone();
    let (told, exit) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ExitTold {
            told.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(30));
        }
    }));
    host.input(&session, None, b"exit 7\r".to_vec()).unwrap();
    exit.recv_timeout(Duration::from_secs(30)).unwrap();
    let read = std::thread::scope(|scope| {
        let read = scope.spawn(|| host.terminal_process(&session, None));
        std::thread::sleep(Duration::from_millis(100));
        release.send(()).unwrap();
        read.join().unwrap()
    });
    assert_eq!(read.unwrap().last_exit.unwrap().code, Some(7));
}

#[test]
fn agent_ingress_rejects_old_generations_and_persists_the_accepted_seed() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("agent-ingress"),
        HostTimings::default(),
    )
    .unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    let accepted = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.notification",
        "tool": "claude",
        "tool_name": "AskUserQuestion",
        "hook_payload": {
            "hook_event_name": "PermissionRequest",
            "tool_name": "AskUserQuestion",
            "message": "Choose one"
        }
    }))
    .unwrap();
    let subscription = host.subscribe_agents();
    let response = host.ingest_agent_event(&accepted).unwrap();
    assert_eq!(response["accepted"], true);
    assert_eq!(response["durable"], true);
    assert_eq!(response["revision"], 1);
    assert!(
        subscription.frames.try_recv().is_ok(),
        "a fresh event is broadcast"
    );
    let mut unfenced = accepted.clone();
    unfenced.generation = None;
    let rejected = host.ingest_agent_event(&unfenced).unwrap();
    assert_eq!(rejected["accepted"], false);
    assert_eq!(rejected["revision"], 1);
    assert!(subscription.frames.try_recv().is_err());
    let seed_path = paneflow_home::host_session_data_dir_in(home.path(), session.as_str())
        .join("last-hook-event.json");
    let seed: Value = serde_json::from_slice(&std::fs::read(seed_path).unwrap()).unwrap();
    assert_eq!(
        seed,
        json!({
            "hook_event_name": "PermissionRequest",
            "tool_name": "AskUserQuestion",
            "runtime_generation": 1,
            "revision": 1
        })
    );

    host.stop(&session, None).unwrap();
    host.restart(&session, None).unwrap();
    while subscription.frames.try_recv().is_ok() {}
    let rejected = host.ingest_agent_event(&accepted).unwrap();
    assert_eq!(rejected["accepted"], false);
    assert_eq!(
        rejected["reason"],
        "the event names a generation this session has left"
    );
    assert!(
        subscription.frames.try_recv().is_err(),
        "a rejected event is never broadcast"
    );
    host.stop(&session, None).unwrap();
}

#[test]
fn forgetting_a_session_takes_its_hook_seed_directory_with_it() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("agent-seed-cleanup"),
        HostTimings::default(),
    )
    .unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    let event = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "tool": "claude",
        "hook_payload": {"hook_event_name": "Stop"}
    }))
    .unwrap();
    host.ingest_agent_event(&event).unwrap();
    let session_dir = paneflow_home::host_session_data_dir_in(home.path(), session.as_str());
    assert!(session_dir.join("last-hook-event.json").is_file());

    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
    assert!(
        !session_dir.exists(),
        "a forgotten session leaves no hook seed behind at {}",
        session_dir.display()
    );
}

#[test]
fn a_requested_session_id_is_created_once_and_never_silently_replaced() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("test-endpoint"),
        HostTimings::default(),
    )
    .unwrap();
    let referenced = SessionId::new();
    let created = host
        .create(CreateSession {
            session: Some(referenced.clone()),
            ..shell_request(80, 24)
        })
        .unwrap();
    assert_eq!(created.manifest.session, referenced);
    assert!(created.live);
    assert!(matches!(
        host.create(CreateSession {
            session: Some(referenced.clone()),
            ..shell_request(80, 24)
        }),
        Err(HostError::SessionExists { .. })
    ));
    assert_eq!(host.list(None).len(), 1);
    host.stop(&referenced, None).unwrap();
}

#[test]
fn a_new_host_instance_marks_inherited_running_records_lost_and_never_signals_them() {
    let home = tempfile::tempdir().unwrap();
    let session = {
        let host =
            SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
        let created = host.create(shell_request(80, 24)).unwrap();
        created.manifest.session
    };
    let manifest_path = crate::manifest::manifest_path(home.path(), &session);
    let before = read_manifest(&manifest_path).unwrap();
    assert_eq!(before.lifecycle, SessionLifecycle::Running);

    let host = SessionHost::open(home.path(), Path::new("second"), after_a_stop()).unwrap();
    let adopted = host.inspect(&session).unwrap();
    assert!(!adopted.live);
    assert!(!adopted.owned);
    assert_eq!(adopted.manifest.lifecycle, SessionLifecycle::Lost);
    assert_ne!(&adopted.manifest.host_instance, host.instance());
    let subscription = host.subscribe_agents();
    let event = AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": adopted.manifest.generation,
        "kind": "ai.prompt_submit",
        "tool": "claude",
    }))
    .unwrap();
    let rejected = host.ingest_agent_event(&event).unwrap();
    assert_eq!(rejected["accepted"], false);
    assert_eq!(
        rejected["reason"],
        "the event belongs to a previous host instance"
    );
    assert_eq!(host.inspect(&session).unwrap().manifest.hook_revision, 0);
    assert!(read_manifest(&manifest_path).unwrap().last_hook.is_none());
    assert!(subscription.frames.try_recv().is_err());
    assert_eq!(
        read_manifest(&manifest_path).unwrap().lifecycle,
        SessionLifecycle::Lost
    );
    assert!(matches!(
        host.stop(&session, None),
        Err(HostError::ProcessUnverified(_))
    ));
    assert!(matches!(
        host.checkpoint(&session, None),
        Err(HostError::SessionNotLive(_))
    ));
    assert!(manifest_path.exists(), "the record stays for inspection");
}

#[test]
fn a_session_that_waits_for_its_restoration_answers_that_it_is_starting() {
    let home = tempfile::tempdir().unwrap();
    let session = {
        let host =
            SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
        host.create(shell_request(80, 24)).unwrap().manifest.session
    };
    let host = SessionHost::open(home.path(), Path::new("second"), after_a_stop()).unwrap();
    let refusals = || {
        [
            host.text(&session).err(),
            host.checkpoint(&session, None).err(),
            host.output_stream(&session, None).err(),
            host.prepare_resume(&session, &ResumeRequest { record: None })
                .err(),
        ]
        .map(Option::unwrap)
    };

    let ticket = host.expect_restore(&session).unwrap();
    assert!(host.inspect(&session).unwrap().pending_launch);
    for refusal in refusals() {
        assert!(
            matches!(&refusal, HostError::LaunchPending(waiting) if *waiting == session),
            "{refusal:?}"
        );
    }

    host.end_restore(&ticket);
    assert!(!host.inspect(&session).unwrap().pending_launch);
    for refusal in refusals() {
        assert!(
            matches!(&refusal, HostError::SessionNotLive(ended) if *ended == session),
            "{refusal:?}"
        );
    }
}

#[test]
fn an_explicit_restart_starts_a_new_generation_as_an_ordinary_shell() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("restart"), HostTimings::default()).unwrap();
    #[cfg_attr(windows, allow(unused_mut))]
    let mut request = shell_request(80, 24);
    #[cfg(unix)]
    {
        request.args = vec!["-s".to_string()];
    }
    assert!(!request.args.is_empty());
    let created = host.create(request).unwrap();
    let session = created.manifest.session.clone();
    assert!(matches!(
        host.restart(&session, None),
        Err(HostError::SessionLive(_))
    ));
    let stopped = host.stop(&session, None).unwrap();
    assert!(!stopped.live);
    assert_eq!(
        stopped.reconnection(host.instance()),
        match stopped.manifest.lifecycle.clone() {
            SessionLifecycle::Exited { code, signal } =>
                SessionReconnection::Exited { code, signal },
            other => panic!("unexpected lifecycle {other:?}"),
        }
    );

    assert!(matches!(
        host.restart(&session, Some(SessionGeneration::FIRST.next())),
        Err(HostError::GenerationMismatch { .. })
    ));
    let restarted = host
        .restart(&session, Some(SessionGeneration::FIRST))
        .unwrap();
    assert_eq!(restarted.manifest.session, session);
    assert_eq!(
        restarted.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    assert!(restarted.live);
    assert!(
        restarted.manifest.launch.args.is_empty(),
        "a restart never replays the recorded command"
    );
    assert_ne!(restarted.manifest.process, stopped.manifest.process);
    assert_eq!(
        restarted.reconnection(host.instance()),
        SessionReconnection::Live
    );
    let on_disk = read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    assert_eq!(on_disk.generation, SessionGeneration::FIRST.next());
    assert!(matches!(
        host.request_shutdown(false),
        Err(HostError::SessionsLive { count: 1 })
    ));
    host.stop(&session, None).unwrap();
    assert_eq!(
        host.request_shutdown(false),
        Ok(ShutdownReport {
            ended: Vec::new(),
            unresolved: Vec::new(),
        })
    );
}

#[test]
fn a_record_owned_by_a_previous_host_reconnects_as_host_replaced() {
    let home = tempfile::tempdir().unwrap();
    let session = {
        let host =
            SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
        host.create(shell_request(80, 24)).unwrap().manifest.session
    };
    let host = SessionHost::open(home.path(), Path::new("second"), after_a_stop()).unwrap();
    let adopted = host.inspect(&session).unwrap();
    assert!(matches!(
        adopted.reconnection(host.instance()),
        SessionReconnection::HostReplaced { ref current_owner, ref previous_owner }
            if current_owner == host.instance() && previous_owner == &adopted.manifest.host_instance
    ));
    let restarted = host.restart(&session, None).unwrap();
    assert_eq!(
        restarted.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    assert_eq!(&restarted.manifest.host_instance, host.instance());
    assert!(restarted.owned && restarted.live);
    host.stop(&session, None).unwrap();
    host.retire();
    assert!(!paneflow_home::host_instance_record_path_in(home.path()).exists());
}

fn after_a_stop() -> HostTimings {
    HostTimings {
        owner_lock_wait: Duration::from_secs(30),
        ..HostTimings::DEFAULT
    }
}

#[test]
fn a_home_is_free_only_once_the_last_write_of_its_stopped_server_ends() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        critical_write_deadline: Duration::from_millis(500),
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("first"), timings).unwrap();
    let (entered, under_way) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = entered.send(());
        let _ = held.recv();
        Ok(())
    });
    under_way.recv_timeout(PATIENCE).unwrap();
    let gone = Arc::downgrade(&host);
    host.retire();
    drop(host);
    assert!(wait_until(PATIENCE, || gone.strong_count() == 0));
    assert!(matches!(
        OwnerLock::acquire(home.path(), Duration::ZERO),
        Err(OwnerLockError::Held(_))
    ));
    drop(release);
    OwnerLock::acquire(home.path(), PATIENCE).unwrap();
}

#[test]
fn a_server_owns_its_home_until_its_process_ends() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
    host.own_home_until_this_process_ends();
    let gone = Arc::downgrade(&host);
    host.retire();
    drop(host);
    assert!(wait_until(PATIENCE, || gone.strong_count() == 0));
    assert!(matches!(
        OwnerLock::acquire(home.path(), Duration::from_millis(100)),
        Err(OwnerLockError::Held(_))
    ));
}

#[test]
fn two_hosts_cannot_own_one_home_at_the_same_time() {
    let home = tempfile::tempdir().unwrap();
    let first = SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
    let short_wait = HostTimings {
        owner_lock_wait: Duration::from_millis(25),
        ..HostTimings::DEFAULT
    };
    assert!(matches!(
        SessionHost::open(home.path(), Path::new("second"), short_wait),
        Err(HostError::OwnerBusy(_))
    ));
    drop(first);
    SessionHost::open(home.path(), Path::new("third"), after_a_stop()).unwrap();
}

#[test]
fn unsupported_manifests_are_left_in_place() {
    let home = tempfile::tempdir().unwrap();
    let dir = paneflow_home::host_sessions_dir_in(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let garbage = dir.join(format!("{}.json", SessionId::new()));
    std::fs::write(&garbage, b"{\"schema\": 99}").unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("endpoint"), HostTimings::default()).unwrap();
    assert!(host.list(None).is_empty());
    assert_eq!(std::fs::read(&garbage).unwrap(), b"{\"schema\": 99}");
}

#[test]
fn a_pane_is_handed_and_shares_only_the_endpoints_its_server_serves() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    let session = SessionId::new();
    let pane_endpoint = paneflow_home::pane_endpoint_path(home.path(), session.as_str());
    let claimed: BTreeMap<String, String> = paneflow_home::RETIRED_ENDPOINT_ENV
        .iter()
        .map(|key| (key.to_string(), pane_endpoint.display().to_string()))
        .collect();
    let named_endpoints = |sandbox: bool| -> BTreeMap<String, PathBuf> {
        host.launch_env(&session, SessionGeneration::FIRST, None, &claimed, sandbox)
            .into_iter()
            .filter_map(|(key, value)| {
                let named = paneflow_home::server_endpoint_from_url(&value).or_else(|| {
                    let path = PathBuf::from(&value);
                    let pipe = value
                        .get(..9)
                        .is_some_and(|head| head.eq_ignore_ascii_case(r"\\.\pipe\"));
                    let socket =
                        path.is_absolute() && path.extension().is_some_and(|ext| ext == "sock");
                    (pipe || socket).then_some(path)
                })?;
                Some((key, named))
            })
            .collect()
    };
    let served = |served: &Path| {
        BTreeMap::from([
            ("PANEFLOW_HOST_ENDPOINT".to_string(), served.to_path_buf()),
            (paneflow_home::SERVER_ENV.to_string(), served.to_path_buf()),
        ])
    };
    assert_eq!(named_endpoints(false), served(&endpoint));
    let mut sandboxed = served(&pane_endpoint);
    sandboxed.insert(
        paneflow_home::PANE_HOST_ENDPOINT_ENV.to_string(),
        pane_endpoint.clone(),
    );
    assert_eq!(named_endpoints(true), sandboxed);
    assert_eq!(
        host.sandbox_plan(&session, home.path(), &BTreeMap::new())
            .shared_endpoints,
        vec![endpoint]
    );
}

#[test]
fn every_pane_marker_the_host_exports_is_shed_by_a_nested_desktop() {
    let env = launch_env(
        &SessionId::new(),
        SessionGeneration::FIRST,
        Some(&WorkspaceId::new()),
        Path::new("/home/x/.paneflow"),
        Path::new("/run/paneflow-host.sock"),
        Some(&std::env::temp_dir().join("paneflow-helpers")),
        &BTreeMap::new(),
    );
    for key in env.keys().filter(|key| key.starts_with("PANEFLOW_")) {
        assert!(
            key == "PANEFLOW_HOME" || crate::env::PANE_CONTEXT_ENV.contains(&key.as_str()),
            "{key} is exported to panes but a desktop launched from one would inherit it"
        );
    }
}

#[test]
fn launch_env_identifies_the_durable_session_and_drops_forbidden_keys() {
    let session = SessionId::new();
    let workspace = WorkspaceId::new();
    let user = BTreeMap::from([
        ("KEEP_ME".to_string(), "yes".to_string()),
        ("CLAUDECODE".to_string(), "1".to_string()),
        ("LD_PRELOAD".to_string(), "x".to_string()),
        ("TMUX".to_string(), "x".to_string()),
        ("PANEFLOW_SESSION_ID".to_string(), "forged".to_string()),
        ("BAD=NAME".to_string(), "x".to_string()),
    ]);
    let helper_dir = std::env::temp_dir().join("paneflow-helpers");
    let env = launch_env(
        &session,
        SessionGeneration::FIRST,
        Some(&workspace),
        Path::new("/home/x/.paneflow"),
        Path::new("/run/paneflow-host.sock"),
        Some(&helper_dir),
        &user,
    );
    assert_eq!(env.get("KEEP_ME").map(String::as_str), Some("yes"));
    assert_eq!(env.get("PANEFLOW_SESSION_ID"), Some(&session.to_string()));
    assert_eq!(
        env.get("PANEFLOW_SESSION_DIR").map(PathBuf::from),
        Some(
            Path::new("/home/x/.paneflow")
                .join("host")
                .join("session-data")
                .join(session.as_str())
        )
    );
    assert_eq!(
        env.get("PANEFLOW_RUNTIME_GENERATION").map(String::as_str),
        Some("1")
    );
    assert!(
        !env.contains_key("PANEFLOW_WORKSPACE_ID"),
        "the legacy integer marker is never forged from a UUID; a client reading it parses it as u64"
    );
    assert_eq!(
        env.get("PANEFLOW_WORKSPACE_UUID"),
        Some(&workspace.to_string()),
        "hooks address the durable workspace, not a GPUI surface"
    );
    assert_eq!(
        env.get("PANEFLOW_HOST_ENDPOINT").map(String::as_str),
        Some("/run/paneflow-host.sock")
    );
    assert_eq!(
        env.get("PANEFLOW_BIN_DIR").map(PathBuf::from),
        Some(helper_dir.clone())
    );
    assert_eq!(
        std::env::split_paths(env.get("PATH").expect("PATH"))
            .next()
            .as_deref(),
        Some(helper_dir.as_path()),
        "the host-local helper directory leads the child PATH"
    );
    assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
    for key in ["CLAUDECODE", "LD_PRELOAD", "TMUX", "BAD=NAME"] {
        assert!(!env.contains_key(key), "{key} must not reach the child");
    }

    let legacy = BTreeMap::from([
        ("PANEFLOW_WORKSPACE_ID".to_string(), "7".to_string()),
        ("PANEFLOW_WORKSPACE_UUID".to_string(), "forged".to_string()),
        (
            "PANEFLOW_HOST_ENDPOINT".to_string(),
            "/tmp/forged.sock".to_string(),
        ),
    ]);
    let env = launch_env(
        &session,
        SessionGeneration::FIRST,
        Some(&workspace),
        Path::new("/home/x/.paneflow"),
        Path::new("/run/paneflow-host.sock"),
        None,
        &legacy,
    );
    assert_eq!(
        env.get("PANEFLOW_WORKSPACE_ID").map(String::as_str),
        Some("7"),
        "a caller-provided workspace marker keeps the existing hook routing"
    );
    assert_eq!(
        env.get("PANEFLOW_WORKSPACE_UUID"),
        Some(&workspace.to_string()),
        "a forged durable workspace never reaches the child"
    );
    assert_eq!(
        env.get("PANEFLOW_HOST_ENDPOINT").map(String::as_str),
        Some("/run/paneflow-host.sock")
    );
    assert!(
        !env.contains_key("PANEFLOW_BIN_DIR"),
        "a missing helper directory is reported, never invented"
    );
}

#[test]
fn a_restart_after_an_upgrade_replaces_the_persisted_helper_directory_of_the_old_version() {
    let home = std::env::temp_dir().join("paneflow-upgrade-home");
    let stale = home.join("cache").join("bin").join("0.16.0");
    let older = home.join("cache").join("bin").join("0.15.1");
    let current = home
        .join("cache")
        .join("bin")
        .join(crate::helpers::HELPER_VERSION);
    let user_dir = PathBuf::from("/usr/local/bin");
    let persisted_path =
        std::env::join_paths([&stale, &stale, &older, &user_dir]).expect("joinable PATH");
    let persisted = BTreeMap::from([
        ("PANEFLOW_BIN_DIR".to_string(), stale.display().to_string()),
        (
            "PATH".to_string(),
            persisted_path.to_string_lossy().into_owned(),
        ),
    ]);

    let env = launch_env(
        &SessionId::new(),
        SessionGeneration::FIRST.next(),
        None,
        &home,
        Path::new("/run/paneflow-host.sock"),
        Some(&current),
        &persisted,
    );

    assert_eq!(
        env.get("PANEFLOW_BIN_DIR").map(PathBuf::from),
        Some(current.clone()),
        "the running host owns the helper directory, a persisted one is never replayed"
    );
    let path: Vec<PathBuf> = std::env::split_paths(env.get("PATH").expect("PATH")).collect();
    assert_eq!(path, vec![current, user_dir]);
}

pub(super) fn unverified_record(host: &SessionHost, reason: &str) -> SessionId {
    let session = SessionId::new();
    let manifest = SessionManifest {
        schema: MANIFEST_SCHEMA_VERSION,
        session: session.clone(),
        workspace: None,
        generation: SessionGeneration::FIRST,
        host_instance: host.instance().clone(),
        cwd: std::env::temp_dir().display().to_string(),
        launch: SessionLaunch {
            shell: "sh".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            unset_env: Vec::new(),
            cols: 80,
            rows: 24,
            sandbox: false,
            sandbox_unix_scope: false,
            sandbox_folder: None,
            drawn: false,
            host: None,
            profile: Default::default(),
        },
        lifecycle: SessionLifecycle::Unverified {
            reason: reason.to_string(),
        },
        process: None,
        process_session: None,
        name: None,
        title: None,
        current_cwd: None,
        last_hook: None,
        hook_revision: 0,
        generation_started_at_ms: None,
        declared_status: None,
        program_status_capable: false,
        program_status_reported: false,
        facts: Default::default(),
        runtime: None,
        final_output: None,
        program_resume: Default::default(),
        host_protocol_version: HOST_PROTOCOL_VERSION,
        host_build_id: crate::protocol::host_build_id(),
        created_at_ms: now_ms(),
        updated_at_ms: now_ms(),
    };
    host.lock_sessions().insert(
        session.clone(),
        SessionRecord::fresh(Arc::new(Mutex::new(manifest))),
    );
    session
}

#[test]
fn concurrent_restarts_of_one_generation_commit_at_most_one_new_generation() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("race"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&session, None).unwrap();
    host.set_barrier(Arc::new(|point| {
        if point == Barrier::RestartPersist {
            std::thread::sleep(Duration::from_millis(300));
        }
    }));
    let outcomes: Vec<Result<SessionSummary, HostError>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let host = &host;
                let session = &session;
                scope.spawn(move || host.restart(session, Some(SessionGeneration::FIRST)))
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    });
    let committed = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
    assert_eq!(committed, 1, "exactly one restart commits: {outcomes:?}");
    assert!(
        outcomes.iter().any(|outcome| matches!(
            outcome,
            Err(HostError::GenerationMismatch { .. }) | Err(HostError::LaunchPending(_))
        )),
        "the loser is refused with a typed error: {outcomes:?}"
    );
    let settled = host.inspect(&session).unwrap();
    assert_eq!(settled.manifest.generation, SessionGeneration::FIRST.next());
    assert!(settled.live);
    host.stop(&session, None).unwrap();
}

#[test]
fn a_stop_of_generation_one_never_writes_exited_into_generation_two() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("stale-stop"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let weak = Arc::downgrade(&host);
    let racing = session.clone();
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::StopCommit
            && counter.fetch_add(1, Ordering::SeqCst) == 0
            && let Some(host) = weak.upgrade()
        {
            host.restart(&racing, Some(SessionGeneration::FIRST))
                .expect("the process of generation one is gone, so the restart is admitted");
        }
    }));
    let after_stop = host.stop(&session, Some(SessionGeneration::FIRST)).unwrap();
    assert_eq!(
        after_stop.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    assert_eq!(
        after_stop.manifest.lifecycle,
        SessionLifecycle::Running,
        "the stale stop outcome is dropped at commit instead of overwriting the new generation"
    );
    assert!(after_stop.live);
    let on_disk = read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    assert_eq!(on_disk.lifecycle, SessionLifecycle::Running);
    host.set_barrier(Arc::new(|_| {}));
    host.stop(&session, None).unwrap();
}

#[test]
fn a_stop_whose_session_is_removed_meanwhile_answers_that_it_ended() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("removed-stop"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let weak = Arc::downgrade(&host);
    let ended = session.clone();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist
            && let Some(host) = weak.upgrade()
        {
            let _ = host.remove(&ended);
        }
    }));
    let stopped = host.stop(&session, None);
    assert!(
        matches!(host.inspect(&session), Err(HostError::SessionNotFound(_))),
        "the session is removed before the stop answers"
    );
    let stopped = stopped.unwrap();
    assert_eq!(stopped.manifest.session, session);
    assert!(!stopped.live);
    assert!(!stopped.manifest.lifecycle.is_running());
    assert!(matches!(
        host.stop(&session, None),
        Err(HostError::SessionNotFound(_))
    ));
}

#[test]
fn a_restart_whose_persist_fails_restores_the_prior_record_without_a_stranded_start() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("persist-failure"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let prior = host.stop(&session, None).unwrap();
    host.persistence.drain(Duration::from_secs(5)).unwrap();
    let sessions_dir = paneflow_home::host_sessions_dir_in(home.path());
    let blocked = sessions_dir.clone();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::RestartPersist && blocked.is_dir() {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let replaced = std::fs::remove_dir_all(&blocked)
                    .and_then(|()| std::fs::write(&blocked, b"not a directory"));
                match replaced {
                    Ok(()) => break,
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(error) => panic!("cannot replace the sessions directory: {error}"),
                }
            }
        }
    }));
    let failed = host.restart(&session, Some(SessionGeneration::FIRST));
    assert!(
        matches!(failed, Err(HostError::Storage(_))),
        "a persist failure is a typed error: {failed:?}"
    );
    let restored = host.inspect(&session).unwrap();
    assert_eq!(restored.manifest.generation, SessionGeneration::FIRST);
    assert_eq!(restored.manifest.lifecycle, prior.manifest.lifecycle);
    assert!(!restored.pending_launch, "no launch stays registered");
    assert!(!restored.live);
    host.set_barrier(Arc::new(|_| {}));
    std::fs::remove_file(&sessions_dir).unwrap();
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let restarted = host
        .restart(&session, Some(SessionGeneration::FIRST))
        .unwrap();
    assert_eq!(
        restarted.manifest.generation,
        SessionGeneration::FIRST.next()
    );
    host.stop(&session, None).unwrap();
}

const PATIENCE: Duration = Duration::from_secs(60);

pub(super) const IMPATIENT_WITH_THE_DISK: HostTimings = HostTimings {
    critical_write_deadline: Duration::from_millis(500),
    launch_response_budget: Duration::from_secs(1),
    ..HostTimings::DEFAULT
};

pub(super) fn slow_disk(
    host: &SessionHost,
    then: impl FnOnce() + Send + 'static,
) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = held.recv_timeout(PATIENCE * 2);
        then();
        Ok(())
    });
    release
}

fn waits_for_the_disk(started: &SessionSummary) {
    assert!(started.pending_launch && !started.live, "{started:?}");
    assert_eq!(started.manifest.process, None);
    assert!(
        started
            .durability_error
            .as_deref()
            .is_some_and(|reason| reason.contains("once the disk has taken it")),
        "{started:?}"
    );
}

fn stands_in_for_the_sessions(home: &Path) {
    let sessions = paneflow_home::host_sessions_dir_in(home);
    let replaced = wait_until(PATIENCE, || {
        std::fs::remove_dir_all(&sessions)
            .and_then(|()| std::fs::write(&sessions, b"not a directory"))
            .is_ok()
    });
    assert!(replaced);
}

#[test]
fn sessions_are_taken_back_without_waiting_for_the_disk_one_after_the_other() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        critical_write_deadline: PATIENCE * 4,
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("take-back"), timings).unwrap();
    let saved: Vec<_> = (0..3)
        .map(|_| {
            let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
            host.stop(&session, None).unwrap();
            host.record_to_save(&session).unwrap().0
        })
        .collect();
    host.persistence.drain(PATIENCE).unwrap();
    let release = slow_disk(&host, || {});
    host.trim_terminated_records_at(u64::MAX);
    let (done, all_back) = std::sync::mpsc::channel();
    let taking = {
        let (host, saved) = (Arc::clone(&host), saved.clone());
        std::thread::spawn(move || {
            for record in saved {
                host.take_back(record).unwrap();
            }
            let _ = done.send(());
        })
    };
    let came_back = all_back.recv_timeout(PATIENCE);
    release.send(()).unwrap();
    taking.join().unwrap();
    assert!(came_back.is_ok(), "a session waited for the disk");
    host.persistence.drain(PATIENCE).unwrap();
    for record in &saved {
        assert!(crate::manifest::manifest_path(home.path(), &record.session).exists());
    }
}

#[test]
fn a_session_taken_back_twice_at_once_keeps_one_record_that_is_written_and_deleted() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("twice"), HostTimings::DEFAULT).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&session, None).unwrap();
    let saved = host.record_to_save(&session).unwrap().0;
    host.trim_terminated_records_at(u64::MAX);
    host.persistence.drain(PATIENCE).unwrap();
    let (arrived, arrivals) = std::sync::mpsc::channel();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::TakenBackRead {
            let (go_on, held) = std::sync::mpsc::channel::<()>();
            arrived.send(go_on).unwrap();
            let _ = held.recv_timeout(PATIENCE);
        }
    }));
    let taken_back_until_its_insertion = || {
        let (host, saved) = (Arc::clone(&host), saved.clone());
        let taking = std::thread::spawn(move || host.take_back(saved));
        (taking, arrivals.recv_timeout(PATIENCE).unwrap())
    };
    let first = taken_back_until_its_insertion();
    let second = taken_back_until_its_insertion();
    for (taking, go_on) in [first, second] {
        go_on.send(()).unwrap();
        taking.join().unwrap().unwrap();
    }
    host.set_barrier(Arc::new(|_| {}));
    let path = crate::manifest::manifest_path(home.path(), &session);
    host.persist_record(&session, WriteClass::Critical).unwrap();
    assert!(path.exists(), "a write answered as done was ignored");
    host.remove(&session).unwrap();
    assert!(!path.exists(), "a deletion answered as done was ignored");
}

#[test]
fn a_session_taken_back_while_its_files_are_deleted_comes_back_from_its_copy() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("deleting"), HostTimings::DEFAULT).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&session, None).unwrap();
    let copy = SessionManifest {
        title: Some("the copy".into()),
        ..host.record_to_save(&session).unwrap().0
    };
    host.persistence.drain(PATIENCE).unwrap();
    let release = slow_disk(&host, || {});
    host.trim_terminated_records_at(u64::MAX);
    let deleting = {
        let (host, release) = (Arc::downgrade(&host), Mutex::new(Some(release)));
        Arc::new(move |point| {
            if point == Barrier::TakenBackRead
                && let Some(release) = release.lock().unwrap().take()
            {
                release.send(()).unwrap();
                host.upgrade().unwrap().persistence.drain(PATIENCE).unwrap();
            }
        })
    };
    host.set_barrier(deleting);
    host.take_back(copy).unwrap();
    host.set_barrier(Arc::new(|_| {}));
    host.persistence.drain(PATIENCE).unwrap();
    assert_eq!(
        host.inspect(&session).unwrap().manifest.title.as_deref(),
        Some("the copy")
    );
    assert!(crate::manifest::manifest_path(home.path(), &session).exists());
}

#[test]
fn input_for_a_terminal_that_waits_for_the_disk_is_refused_at_once_and_never_typed_later() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("not-yet"), IMPATIENT_WITH_THE_DISK).unwrap();
    let release = slow_disk(&host, || {});
    let started = host.create(shell_request(80, 24)).unwrap();
    waits_for_the_disk(&started);
    let session = started.manifest.session;
    let target = || WriteTarget {
        session: &session,
        generation: None,
        remote_generation: None,
    };
    let command = || b"echo too-early\r".to_vec();
    let refused = [
        host.input_from(target(), command(), InputOrigin::Typed)
            .err(),
        host.input_answered(
            target(),
            command(),
            InputOrigin::Typed,
            InputAnswer::WhenArrived,
        )
        .err(),
        host.paste_from(target(), command(), true).err(),
    ];
    for refusal in refused {
        assert!(
            matches!(refusal, Some(HostError::LaunchPending(_))),
            "{refusal:?}"
        );
    }
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || host
        .inspect(&session)
        .unwrap()
        .live));
    let written = host.input_answered(
        target(),
        b"echo in-time\r".to_vec(),
        InputOrigin::Typed,
        InputAnswer::WhenArrived,
    );
    written.unwrap();
    let screen = || host.text(&session).unwrap().text;
    assert!(wait_until(PATIENCE, || screen().contains("in-time")));
    assert!(!screen().contains("too-early"));
    host.stop(&session, None).unwrap();
}

#[test]
fn a_session_made_again_under_an_old_name_inherits_nothing_and_loses_nothing() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("same-name"), IMPATIENT_WITH_THE_DISK).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&session, None).unwrap();
    host.persistence.drain(PATIENCE).unwrap();
    let folder = host.session_data_dir(&session);
    std::fs::write(folder.join("old"), "").unwrap();
    let release = slow_disk(&host, || {});
    host.remove(&session).unwrap();
    let again = CreateSession {
        session: Some(session.clone()),
        ..shell_request(80, 24)
    };
    waits_for_the_disk(&host.create(again).unwrap());
    assert!(!folder.join("old").exists());
    std::fs::write(folder.join("new"), "").unwrap();
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || host
        .inspect(&session)
        .unwrap()
        .live));
    host.persistence.drain(PATIENCE).unwrap();
    assert!(folder.join("new").exists());
    assert!(crate::manifest::manifest_path(home.path(), &session).exists());
    host.stop(&session, None).unwrap();
}

#[test]
fn a_create_on_a_slow_disk_starts_once_its_record_is_written() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("slow-create"),
        IMPATIENT_WITH_THE_DISK,
    )
    .unwrap();
    let release = slow_disk(&host, || {});
    let started = host.create(shell_request(80, 24)).unwrap();
    waits_for_the_disk(&started);
    let session = started.manifest.session;
    let record = crate::manifest::manifest_path(home.path(), &session);
    assert!(!record.exists());
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || {
        let running = host.inspect(&session).unwrap();
        running.live && running.durability_error.is_none()
    }));
    assert!(record.exists());
    host.stop(&session, None).unwrap();
}

#[test]
fn a_restart_on_a_slow_disk_keeps_the_prior_record_until_the_new_one_is_written() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("slow-restart"),
        IMPATIENT_WITH_THE_DISK,
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    assert!(wait_until(PATIENCE, || host
        .inspect(&session)
        .unwrap()
        .live));
    let prior = host.stop(&session, None).unwrap();
    host.persistence.drain(PATIENCE).unwrap();
    let on_disk = || read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    let release = slow_disk(&host, || {});
    let restarted = host
        .restart(&session, Some(SessionGeneration::FIRST))
        .unwrap();
    waits_for_the_disk(&restarted);
    assert_eq!(on_disk().generation, SessionGeneration::FIRST);
    assert_eq!(on_disk().lifecycle, prior.manifest.lifecycle);
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || host
        .inspect(&session)
        .unwrap()
        .live));
    assert_eq!(on_disk().generation, SessionGeneration::FIRST.next());
    host.stop(&session, None).unwrap();
}

#[test]
fn a_disk_that_breaks_while_a_terminal_waits_for_it_ends_the_launch_with_the_reason() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("breaking-disk"),
        IMPATIENT_WITH_THE_DISK,
    )
    .unwrap();
    let broken = home.path().to_path_buf();
    let release = slow_disk(&host, move || stands_in_for_the_sessions(&broken));
    let started = host.create(shell_request(80, 24)).unwrap();
    waits_for_the_disk(&started);
    let session = started.manifest.session;
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || {
        !host.inspect(&session).unwrap().pending_launch
    }));
    let failed = host.inspect(&session).unwrap();
    assert!(
        matches!(&failed.manifest.lifecycle, SessionLifecycle::Failed { reason }
            if reason.contains("cannot write the session manifest")),
        "{failed:?}"
    );
    assert_eq!(failed.manifest.process, None);
}

#[test]
fn a_create_on_a_broken_disk_is_refused_with_the_reason_and_leaves_no_session() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("broken-disk"),
        HostTimings::default(),
    )
    .unwrap();
    stands_in_for_the_sessions(home.path());
    let refused = host.create(shell_request(80, 24));
    assert!(
        matches!(&refused, Err(HostError::Storage(reason))
            if reason.contains("cannot write the session manifest")
                && !reason.contains("did not complete")),
        "{refused:?}"
    );
    assert!(host.list(None).is_empty());
}

#[test]
fn a_home_that_cannot_be_written_is_refused_with_the_reason() {
    let home = tempfile::tempdir().unwrap();
    let record = paneflow_home::host_instance_record_path_in(home.path());
    std::fs::create_dir_all(record.join("in the way")).unwrap();
    let refused = SessionHost::open(
        home.path(),
        Path::new("unwritable-home"),
        HostTimings::default(),
    )
    .map(|_| ());
    assert!(
        matches!(&refused, Err(HostError::Storage(reason))
            if reason.contains(&record.display().to_string())),
        "{refused:?}"
    );
}

#[test]
fn a_terminal_closed_while_it_waits_for_the_disk_never_starts() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("closed-early"),
        IMPATIENT_WITH_THE_DISK,
    )
    .unwrap();
    let release = slow_disk(&host, || {});
    let started = host.create(shell_request(80, 24)).unwrap();
    waits_for_the_disk(&started);
    let session = started.manifest.session;
    assert!(matches!(
        host.stop(&session, None),
        Err(HostError::LaunchPending(_))
    ));
    assert!(wait_until(PATIENCE, || {
        !host.inspect(&session).unwrap().pending_launch
    }));
    assert_eq!(host.inspect(&session).unwrap().manifest.process, None);
    host.remove(&session).unwrap();
    assert!(host.list(None).is_empty());
    release.send(()).unwrap();
    host.persistence.drain(PATIENCE).unwrap();
    assert!(!crate::manifest::manifest_path(home.path(), &session).exists());
    assert!(!host.session_data_dir(&session).exists());
}

#[test]
fn a_stop_during_the_launch_terminates_the_child_instead_of_publishing_it() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("late-child"), HostTimings::default()).unwrap();
    let weak = Arc::downgrade(&host);
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    let id = SessionId::new();
    let racing = id.clone();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::LaunchCommit
            && counter.fetch_add(1, Ordering::SeqCst) == 0
            && let Some(host) = weak.upgrade()
        {
            assert!(
                matches!(host.stop(&racing, None), Err(HostError::LaunchPending(_))),
                "a stop during the launch is refused as pending, never advertised as done"
            );
            assert!(matches!(
                host.remove(&racing),
                Err(HostError::LaunchPending(_))
            ));
            assert!(matches!(
                host.restart(&racing, None),
                Err(HostError::LaunchPending(_))
            ));
        }
    }));
    let created = host
        .create(CreateSession {
            session: Some(id.clone()),
            ..shell_request(80, 24)
        })
        .unwrap();
    assert!(
        !created.live,
        "the cancelled launch never publishes a live session"
    );
    assert!(!created.pending_launch);
    assert!(matches!(
        created.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    let process = created
        .manifest
        .process
        .expect("the late child identity is recorded");
    assert!(!process.is_provably_live(), "the late child was terminated");
    host.set_barrier(Arc::new(|_| {}));
}

#[test]
fn launch_owner_thread_failure_is_reconciled_by_the_existing_scan() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("launch-owner-failure"), short_scan()).unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    host.stop(&session, Some(created.manifest.generation))
        .unwrap();
    let mut spec = SpawnSpec {
        shell: created.manifest.launch.shell.clone(),
        args: Vec::new(),
        cwd: std::env::temp_dir(),
        env: BTreeMap::new(),
        unset_env: Vec::new(),
        cols: 80,
        rows: 24,
        scrollback_lines: 500,
        appearance: None,
        cell: None,
        xt_checksum: crate::runtime::XtChecksum::default(),
        session: None,
        sandbox: None,
        program_resume: None,
        drawn: None,
        far: None,
        timings: HostTimings::default(),
        sleep_room: None,
    };
    spec.env
        .insert("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "1000".into());
    let handle =
        SessionRuntime::launch(spec, created.manifest.generation, Arc::new(|_| {})).unwrap();
    {
        let mut sessions = host.lock_sessions();
        let record = sessions.get_mut(&session).unwrap();
        record.runtime = None;
        record.manifest.lock().unwrap().lifecycle = SessionLifecycle::Starting;
        record.launch = Some(PendingLaunch {
            operation: 99,
            generation: created.manifest.generation,
            cancel: Some(handle.canceller()),
            cancelled: None,
            fallback_owner: None,
            early_start: None,
            child: LaunchChild::Starting(None),
            replaced_leader: None,
            late_restore: false,
            replaces_restore: false,
        });
    }
    host.fail_launch_owner_spawn.store(true, Ordering::Release);
    host.own_late_launch(session.clone(), 99, handle);
    assert!(host.inspect(&session).unwrap().pending_launch);
    assert!(wait_until(Duration::from_secs(5), || {
        let summary = host.inspect(&session).unwrap();
        !summary.pending_launch && summary.live
    }));
    let summary = host.inspect(&session).unwrap();
    let identity = summary.manifest.process.unwrap();
    assert!(identity.is_provably_live());
    assert!(
        !host
            .stop(&session, Some(summary.manifest.generation))
            .unwrap()
            .owns_process()
    );
    assert!(!identity.is_provably_live());
}

fn unlaunched_record(host: &SessionHost, session: &SessionId) -> SessionRecord {
    SessionRecord::fresh(Arc::new(Mutex::new(SessionManifest {
        schema: MANIFEST_SCHEMA_VERSION,
        session: session.clone(),
        workspace: None,
        generation: SessionGeneration::FIRST,
        host_instance: host.instance().clone(),
        cwd: std::env::temp_dir().display().to_string(),
        launch: SessionLaunch {
            shell: "sh".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            unset_env: Vec::new(),
            cols: 80,
            rows: 24,
            sandbox: false,
            sandbox_unix_scope: false,
            sandbox_folder: None,
            drawn: false,
            host: None,
            profile: Default::default(),
        },
        lifecycle: SessionLifecycle::Starting,
        process: None,
        process_session: None,
        name: None,
        title: None,
        current_cwd: None,
        last_hook: None,
        hook_revision: 0,
        generation_started_at_ms: None,
        declared_status: None,
        program_status_capable: false,
        program_status_reported: false,
        facts: Default::default(),
        runtime: None,
        final_output: None,
        program_resume: Default::default(),
        host_protocol_version: HOST_PROTOCOL_VERSION,
        host_build_id: crate::protocol::host_build_id(),
        created_at_ms: now_ms(),
        updated_at_ms: now_ms(),
    })))
}

fn hold_unresolved_launches(host: &SessionHost, count: usize) -> Vec<(SessionId, OperationId)> {
    let mut sessions = host.lock_sessions();
    (0..count)
        .map(|index| {
            let session = SessionId::new();
            let operation = u64::MAX - index as u64;
            let mut record = unlaunched_record(host, &session);
            record.launch = Some(PendingLaunch {
                operation,
                generation: SessionGeneration::FIRST,
                cancel: None,
                cancelled: None,
                fallback_owner: None,
                early_start: None,
                child: LaunchChild::Starting(None),
                replaced_leader: None,
                late_restore: false,
                replaces_restore: false,
            });
            sessions.insert(session.clone(), record);
            (session, operation)
        })
        .collect()
}

fn pending_launches(host: &SessionHost) -> usize {
    host.lock_sessions()
        .values()
        .filter(|record| record.launch.is_some())
        .count()
}

#[test]
fn a_create_waits_for_capacity_when_the_late_restores_are_full() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("restoration-admission"),
        HostTimings {
            launch_admission_deadline: Duration::ZERO,
            ..HostTimings::default()
        },
    )
    .unwrap();
    let held = hold_unresolved_launches(
        &host,
        MAX_PENDING_LAUNCHES + saved_sessions::MAX_LATE_RESTORES,
    );
    for (session, _) in &held {
        host.admit_late_restore(session, SessionGeneration::FIRST);
    }

    let refused = host.create(shell_request(80, 24));
    if let Ok(created) = &refused {
        host.stop(&created.manifest.session, None).unwrap();
    }
    assert!(matches!(refused, Err(HostError::Busy(_))), "{refused:?}");
    assert_eq!(host.resource_report().pending_launches, held.len());

    let (session, operation) = &held[0];
    let _ = host.fail_launch(session, *operation, "released by the test".into());
    host.admit_late_restore(&held.last().unwrap().0, SessionGeneration::FIRST);
    let created = host.create(shell_request(80, 24)).unwrap();
    assert!(created.live);
    host.stop(&created.manifest.session, None).unwrap();
    host.lock_sessions().clear();
}

#[test]
fn a_ninth_create_waits_for_a_launch_slot_and_starts_once_a_launch_fails() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("admission-wait"),
        HostTimings::default(),
    )
    .unwrap();
    let held = hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let queued = Arc::clone(&host);
    let started = Instant::now();
    let ninth = std::thread::spawn(move || queued.create(shell_request(80, 24)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !ninth.is_finished(),
        "the ninth create waits instead of being refused"
    );
    let (session, operation) = &held[0];
    let _ = host.fail_launch(session, *operation, "released by the test".into());
    let created = ninth
        .join()
        .unwrap()
        .expect("the queued create starts once a launch slot frees");
    assert!(created.live);
    assert!(started.elapsed() < HostTimings::DEFAULT.launch_admission_deadline);
    host.stop(&created.manifest.session, None).unwrap();
    host.lock_sessions().clear();
}

#[test]
fn twelve_concurrent_creates_all_start_and_never_exceed_eight_pending_launches() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("admission-burst"),
        HostTimings::default(),
    )
    .unwrap();
    host.set_barrier(Arc::new(|point| {
        if point == Barrier::LaunchCommit {
            std::thread::sleep(Duration::from_millis(150));
        }
    }));
    let done = Arc::new(AtomicBool::new(false));
    let monitor = {
        let host = Arc::clone(&host);
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut peak = 0;
            while !done.load(Ordering::Acquire) {
                peak = peak.max(pending_launches(&host));
                std::thread::sleep(Duration::from_millis(2));
            }
            peak
        })
    };
    let creates: Vec<_> = (0..12)
        .map(|_| {
            let host = Arc::clone(&host);
            std::thread::spawn(move || host.create(shell_request(80, 24)))
        })
        .collect();
    let results: Vec<_> = creates
        .into_iter()
        .map(|create| create.join().unwrap())
        .collect();
    done.store(true, Ordering::Release);
    let peak = monitor.join().unwrap();
    host.set_barrier(Arc::new(|_| {}));
    let refused = results.iter().filter(|result| result.is_err()).count();
    assert_eq!(
        refused,
        0,
        "{:?}",
        results
            .iter()
            .filter_map(|r| r.as_ref().err())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        peak, MAX_PENDING_LAUNCHES,
        "the burst fills the launch slots without exceeding them"
    );
    for created in results.into_iter().flatten() {
        assert!(host.inspect(&created.manifest.session).unwrap().live);
        host.stop(&created.manifest.session, None).unwrap();
    }
}

#[test]
fn a_create_queued_behind_eight_stuck_launches_is_refused_at_its_admission_deadline() {
    let home = tempfile::tempdir().unwrap();
    const ADMISSION_DEADLINE: Duration = Duration::from_millis(500);
    let timings = HostTimings {
        launch_admission_deadline: ADMISSION_DEADLINE,
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("admission-deadline"), timings).unwrap();
    hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let id = SessionId::new();
    let started = Instant::now();
    let refused = host.create(CreateSession {
        session: Some(id.clone()),
        ..shell_request(80, 24)
    });
    let waited = started.elapsed();
    assert!(
        matches!(&refused, Err(HostError::Busy(_))),
        "{:?}",
        refused.as_ref().err()
    );
    assert!(waited >= ADMISSION_DEADLINE, "{waited:?}");
    assert!(
        waited < ADMISSION_DEADLINE + Duration::from_secs(1),
        "{waited:?}"
    );
    assert!(
        !host.lock_sessions().contains_key(&id),
        "a refused launch leaves no session record"
    );
    assert_eq!(
        host.resource_report().pending_launches,
        MAX_PENDING_LAUNCHES
    );
    let summaries = host.list(None);
    assert!(
        summaries.iter().all(|summary| summary.pending_launch
            && summary.reconnection(host.instance()) == SessionReconnection::Starting),
        "a pending launch is reported as starting, never as a verified process"
    );
    host.lock_sessions().clear();
}

#[test]
fn a_queued_create_returns_shutting_down_as_soon_as_shutdown_begins() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("admission-shutdown"),
        HostTimings::default(),
    )
    .unwrap();
    hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let queued = Arc::clone(&host);
    let ninth = std::thread::spawn(move || {
        let started = Instant::now();
        (queued.create(shell_request(80, 24)), started.elapsed())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ninth.is_finished(), "the create is queued");
    let _ = host.shutdown_until(
        |_| Ok(()),
        Instant::now() + Duration::from_millis(500),
        false,
    );
    let (result, waited) = ninth.join().unwrap();
    assert!(
        matches!(&result, Err(HostError::ShuttingDown)),
        "{:?}",
        result.as_ref().err()
    );
    assert!(
        waited < HostTimings::DEFAULT.launch_admission_deadline,
        "{waited:?}"
    );
    assert_eq!(pending_launches(&host), MAX_PENDING_LAUNCHES);
    host.lock_sessions().clear();
}

#[test]
fn a_restart_waits_in_the_same_admission_queue_as_create() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("admission-restart"),
        HostTimings::default(),
    )
    .unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    host.stop(&session, Some(created.manifest.generation))
        .unwrap();
    let held = hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let queued = Arc::clone(&host);
    let target = session.clone();
    let restart = std::thread::spawn(move || queued.restart(&target, None));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !restart.is_finished(),
        "the restart waits for a launch slot instead of being refused"
    );
    let (fake, operation) = &held[0];
    let _ = host.fail_launch(fake, *operation, "released by the test".into());
    let restarted = restart
        .join()
        .unwrap()
        .expect("the queued restart starts once a launch slot frees");
    assert!(restarted.live);
    assert_eq!(
        restarted.manifest.generation,
        created.manifest.generation.next()
    );
    host.stop(&session, None).unwrap();
    host.lock_sessions().clear();
}

#[test]
fn a_queued_create_whose_id_appears_meanwhile_returns_session_exists_without_launching() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("admission-exists"),
        HostTimings::default(),
    )
    .unwrap();
    let held = hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let id = SessionId::new();
    let queued = Arc::clone(&host);
    let requested = id.clone();
    let ninth = std::thread::spawn(move || {
        queued.create(CreateSession {
            session: Some(requested),
            ..shell_request(80, 24)
        })
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ninth.is_finished(), "the create is queued");
    {
        let record = unlaunched_record(&host, &id);
        host.lock_sessions().insert(id.clone(), record);
    }
    let (fake, operation) = &held[0];
    let _ = host.fail_launch(fake, *operation, "released by the test".into());
    let result = ninth.join().unwrap();
    assert!(
        matches!(&result, Err(HostError::SessionExists { session }) if *session == id),
        "{:?}",
        result.as_ref().err()
    );
    let sessions = host.lock_sessions();
    let competing = &sessions[&id];
    assert!(
        competing.launch.is_none() && competing.runtime.is_none(),
        "the woken create launched no process"
    );
    drop(sessions);
    assert_eq!(pending_launches(&host), MAX_PENDING_LAUNCHES - 1);
    host.lock_sessions().clear();
}

#[test]
fn a_create_admitted_after_waiting_still_answers_within_the_response_budget() {
    let home = tempfile::tempdir().unwrap();
    const RESPONSE_BUDGET: Duration = Duration::from_secs(3);
    const TEST_DEADLINE: Duration = Duration::from_secs(60);
    let timings = HostTimings {
        launch_response_budget: RESPONSE_BUDGET,
        launch_admission_deadline: TEST_DEADLINE,
        critical_write_deadline: TEST_DEADLINE,
        ..HostTimings::DEFAULT
    };
    let host = SessionHost::open(home.path(), Path::new("admission-budget"), timings).unwrap();
    let held = hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let releasing = Arc::clone(&host);
    let (fake, operation) = held[0].clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(RESPONSE_BUDGET);
        let _ = releasing.fail_launch(&fake, operation, "released by the test".into());
    });
    let id = SessionId::new();
    let (answer_given, answer) = std::sync::mpsc::channel();
    let answer = Mutex::new(answer);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ChildStarting {
            let _ = answer.lock().unwrap().recv_timeout(TEST_DEADLINE);
        }
    }));
    let answered = host.create(CreateSession {
        session: Some(id.clone()),
        ..shell_request(80, 24)
    });
    answer_given.send(()).unwrap();
    release.join().unwrap();
    assert!(
        answered
            .as_ref()
            .is_ok_and(|started| started.pending_launch && started.manifest.session == id),
        "{answered:?}"
    );
    assert!(wait_until(TEST_DEADLINE, || {
        host.inspect(&id)
            .is_ok_and(|summary| !summary.pending_launch)
    }));
    let _ = host.stop(&id, None);
    host.lock_sessions().clear();
}

#[test]
fn a_panicked_runtime_keeps_ownership_until_a_stop_confirms_the_exit() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("panic"), HostTimings::default()).unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    let process = created.manifest.process.unwrap();
    let runtime = host.lock_sessions()[&session].runtime.clone().unwrap();
    runtime.inject_panic();
    assert!(
        wait_until(Duration::from_secs(5), || {
            matches!(
                host.inspect(&session).unwrap().manifest.lifecycle,
                SessionLifecycle::Unverified { .. }
            )
        }),
        "the panic surfaces as an unverified record"
    );
    let unverified = host.inspect(&session).unwrap();
    assert!(unverified.owns_process());
    assert!(matches!(
        unverified.reconnection(host.instance()),
        SessionReconnection::Unverified { .. }
    ));
    assert!(process.is_provably_live(), "no signal was fabricated");
    assert!(matches!(
        host.remove(&session),
        Err(HostError::OwnershipUnresolved { .. })
    ));
    assert!(matches!(
        host.restart(&session, None),
        Err(HostError::OwnershipUnresolved { .. })
    ));
    assert!(matches!(
        host.checkpoint(&session, None),
        Err(HostError::Runtime(RuntimeError::Unverified(_)))
    ));
    let stopped = host.stop(&session, None).unwrap();
    assert!(matches!(
        stopped.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    assert!(!process.is_provably_live());
    host.remove(&session).unwrap();
}

#[test]
fn a_child_that_exits_just_after_its_stop_deadline_lets_the_host_shut_down() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("late-exit"), HostTimings::default()).unwrap();
    let mut request = shell_request(80, 24);
    if cfg!(unix) {
        request.args = vec!["-c".to_string(), "exec sleep 600".to_string()];
    }
    let session = host.create(request).unwrap().manifest.session;
    let weak = Arc::downgrade(&host);
    let racing = session.clone();
    let exited_before_commit = Arc::new(AtomicUsize::new(0));
    let witness = Arc::clone(&exited_before_commit);
    host.set_barrier(Arc::new(move |point| {
        if point != Barrier::StopCommit {
            return;
        }
        let Some(host) = weak.upgrade() else {
            return;
        };
        let exited = wait_until(Duration::from_secs(5), || {
            matches!(
                host.inspect(&racing)
                    .map(|summary| summary.manifest.lifecycle),
                Ok(SessionLifecycle::Exited { .. })
            )
        });
        if exited {
            witness.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let late = host.stop_until(&session, None, Instant::now());
    host.set_barrier(Arc::new(|_| {}));
    assert_eq!(
        exited_before_commit.load(Ordering::SeqCst),
        1,
        "the child's exit was committed while the stop outcome waited to be written"
    );
    let recovered = wait_until(Duration::from_secs(10), || {
        host.inspect(&session)
            .is_ok_and(|summary| !summary.owns_process())
    });
    let lifecycle = host
        .inspect(&session)
        .map(|summary| summary.manifest.lifecycle);
    let retry = host.stop(&session, None);
    let shutdown = host.request_shutdown(true);
    assert!(
        recovered && shutdown.is_ok(),
        "the child is gone, yet the session stays owned: late stop {late:?}, lifecycle {lifecycle:?}, retried stop {retry:?}, shutdown {shutdown:?}"
    );
}

#[test]
fn an_unverified_session_whose_process_is_gone_no_longer_blocks_the_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("stale-unverified"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let stopped = host.stop(&session, None).unwrap();
    assert!(matches!(
        stopped.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    assert!(
        wait_until(Duration::from_secs(5), || host.lock_sessions()[&session]
            .runtime
            .is_none()),
        "the exited runtime is released"
    );
    {
        let sessions = host.lock_sessions();
        let mut manifest = sessions[&session].manifest.lock().unwrap();
        manifest.lifecycle = SessionLifecycle::Unverified {
            reason: "the stop could not be confirmed".into(),
        };
    }
    assert!(host.inspect(&session).unwrap().owns_process());
    let retried = host.stop(&session, None);
    let shutdown = host.request_shutdown(true);
    assert!(
        retried
            .as_ref()
            .is_ok_and(|summary| !summary.owns_process())
            && shutdown.is_ok(),
        "a process that is provably gone releases its session: stop {retried:?}, shutdown {shutdown:?}"
    );
}

#[test]
fn an_unverified_session_whose_pid_now_belongs_to_another_process_no_longer_blocks_the_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("recycled-unverified"),
        HostTimings::default(),
    )
    .unwrap();
    let session = unverified_record(&host, "the stop could not be confirmed");
    let newcomer = crate::process::ProcessIdentity::capture(std::process::id());
    host.lock_sessions()[&session]
        .manifest
        .lock()
        .unwrap()
        .process = Some(crate::process::ProcessIdentity {
        started_at: newcomer.started_at.map(|time| time - 1),
        ..newcomer
    });
    let stopped = host.stop(&session, None);
    let shutdown = host.request_shutdown(true);
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|summary| summary.manifest.lifecycle == SessionLifecycle::Lost)
            && shutdown.is_ok(),
        "another process behind the recorded pid proves the pane's own is gone: stop {stopped:?}, shutdown {shutdown:?}"
    );
}

#[cfg(windows)]
#[test]
fn a_descendant_left_running_by_an_exited_shell_is_stopped_at_quit() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("orphaned-descendant"),
        HostTimings::default(),
    )
    .unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("shell.ps1"),
        "$program = Start-Process ping -ArgumentList '-n 60 127.0.0.1' -WindowStyle Hidden -PassThru\r\n\
         Set-Content \"$PSScriptRoot\\program\" $program.Id\r\n",
    )
    .unwrap();
    let mut request = shell_request(80, 24);
    request.shell = Some("powershell.exe".to_string());
    request.args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]
        .map(str::to_string)
        .into_iter()
        .chain([folder.path().join("shell.ps1").display().to_string()])
        .collect();
    let session = host.create(request).unwrap().manifest.session;
    let orphaned = wait_until(Duration::from_secs(10), || {
        host.inspect(&session).is_ok_and(|summary| {
            summary.descendants_unresolved > 0
                && matches!(
                    summary.manifest.lifecycle,
                    SessionLifecycle::Unverified { .. }
                )
        })
    });
    assert!(
        orphaned,
        "the shell exited and left its descendant running: {:?}",
        host.inspect(&session)
    );
    let program = crate::process::ProcessIdentity::capture(
        std::fs::read_to_string(folder.path().join("program"))
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    );
    let lived = program.is_provably_live();
    let shutdown = host.request_shutdown(true);
    let ended = !program.is_provably_live();
    if !ended {
        crate::process::terminate_windows_process_tree(
            program.pid,
            Instant::now() + Duration::from_secs(10),
        );
    }
    assert!(lived, "the program outlives the shell");
    assert!(
        ended
            && shutdown
                .as_ref()
                .is_ok_and(|report| report.unresolved.is_empty()),
        "the quit stops the descendant: shutdown {shutdown:?}"
    );
}

#[test]
fn forced_shutdown_succeeds_when_a_workspace_removes_a_session_after_the_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("shutdown"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let weak = Arc::downgrade(&host);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ShutdownSnapshot {
            let host = weak.upgrade().unwrap();
            host.stop(&session, None).unwrap();
            host.remove(&session).unwrap();
        }
    }));
    let report = host.request_shutdown(true).unwrap();
    assert!(report.unresolved.is_empty());
    assert!(host.list(None).is_empty());
}

#[test]
fn a_forced_shutdown_with_unresolved_ownership_keeps_the_host_serving() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("shutdown"), HostTimings::default()).unwrap();
    let session = unverified_record(&host, "the wait handle was lost");
    let refused = host.request_shutdown(true);
    assert!(
        matches!(
            &refused,
            Err(HostError::SessionsUnresolved { sessions })
                if sessions.len() == 1 && sessions[0].session == session
        ),
        "the shutdown names the unresolved session: {refused:?}"
    );
    assert!(!host.is_shutting_down());
    assert!(host.create(shell_request(80, 24)).is_ok());
    for summary in host.live_sessions() {
        host.stop(&summary.manifest.session, None).unwrap();
    }
    host.lock_sessions().remove(&session);
    assert!(host.request_shutdown(false).is_ok());
    assert!(host.is_shutting_down());
    assert!(matches!(
        host.create(shell_request(80, 24)),
        Err(HostError::ShuttingDown)
    ));
}

#[test]
fn a_scan_waiting_to_persist_cannot_overwrite_a_restarted_generation() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("scan-restart"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let target = host
        .live_scan_targets()
        .into_iter()
        .find(|target| target.session == session)
        .unwrap();
    host.stop(&session, None).unwrap();
    let weak = Arc::downgrade(&host);
    let named = session.clone();
    let once = AtomicBool::new(false);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist && !once.swap(true, Ordering::SeqCst) {
            weak.upgrade()
                .unwrap()
                .restart(&named, Some(SessionGeneration::FIRST))
                .unwrap();
        }
    }));
    assert!(
        host.commit_scan(&target, &[], |manifest| manifest.title =
            Some("old scan".into()))
            .is_some()
    );
    host.set_barrier(Arc::new(|_| {}));
    let stored = read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    assert_eq!(stored.generation, SessionGeneration::FIRST.next());
    assert_eq!(stored.lifecycle, SessionLifecycle::Running);
    host.stop(&session, None).unwrap();
}

#[test]
fn a_scan_waiting_to_persist_cannot_recreate_a_removed_record() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("scan-remove"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let target = host
        .live_scan_targets()
        .into_iter()
        .find(|target| target.session == session)
        .unwrap();
    host.stop(&session, None).unwrap();
    let weak = Arc::downgrade(&host);
    let named = session.clone();
    let once = AtomicBool::new(false);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist && !once.swap(true, Ordering::SeqCst) {
            weak.upgrade().unwrap().remove(&named).unwrap();
        }
    }));
    assert!(
        host.commit_scan(&target, &[], |manifest| manifest.title =
            Some("old scan".into()))
            .is_some()
    );
    host.set_barrier(Arc::new(|_| {}));
    assert!(!crate::manifest::manifest_path(home.path(), &session).exists());
    assert!(!host.session_data_dir(&session).exists());
    assert!(
        host.commit_scan(&target, &[], |_| panic!("removed state cannot be updated"))
            .is_none()
    );
}

#[test]
fn shutdown_keeps_unsaved_final_state_owned_until_retry_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("shutdown-durability"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let path = crate::manifest::manifest_path(home.path(), &session);
    let blocked = path.clone();
    host.set_barrier(Arc::new(move |point| {
        if point != Barrier::StopCommit {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let replaced = std::fs::remove_file(&blocked)
                .or_else(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                })
                .and_then(|()| std::fs::create_dir(&blocked));
            match replaced {
                Ok(()) => break,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("cannot replace the manifest with a directory: {error}"),
            }
        }
    }));
    host.stop(&session, None).unwrap();
    host.set_barrier(Arc::new(|_| {}));
    assert!(matches!(
        host.request_shutdown(false),
        Err(HostError::Storage(_))
    ));
    assert!(!host.is_shutting_down());
    let summary = host.inspect(&session).unwrap();
    assert!(!summary.owns_process());
    assert!(summary.durability_error.is_some());
    std::fs::remove_dir(&path).unwrap();
    assert!(host.request_shutdown(false).is_ok());
    assert!(host.is_shutting_down());
    assert!(host.inspect(&session).unwrap().durability_error.is_none());
    let stored = read_manifest(&path).unwrap();
    assert!(matches!(stored.lifecycle, SessionLifecycle::Exited { .. }));
}

#[test]
fn a_duplicate_hook_retries_failed_seed_persistence_without_another_notification() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("seed-retry"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let path = host
        .session_data_dir(&session)
        .join(crate::manifest::LAST_HOOK_EVENT_FILE);
    std::fs::create_dir(&path).unwrap();
    let event = AgentEvent::from_params(&json!({
        "session": session, "runtime_generation": 1,
        "kind": "ai.stop", "tool": "claude", "emitted_at_ms": 42,
    }))
    .unwrap();
    let subscription = host.subscribe_agents();
    let first = host.ingest_agent_event(&event).unwrap();
    assert_eq!(first["durable"], false);
    assert!(subscription.frames.try_recv().is_ok());
    let retry = host.ingest_agent_event(&event).unwrap();
    assert_eq!(retry["durable"], false);
    assert!(subscription.frames.try_recv().is_err());
    std::fs::remove_dir(&path).unwrap();
    let recovered = host.ingest_agent_event(&event).unwrap();
    assert_eq!(recovered["durable"], true);
    assert_eq!(recovered["revision"], first["revision"]);
    assert!(subscription.frames.try_recv().is_err());
    let seed: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(seed["revision"], first["revision"]);
    assert!(host.inspect(&session).unwrap().durability_error.is_none());
    host.stop(&session, None).unwrap();
}

#[test]
fn a_retried_agent_event_after_an_ambiguous_ack_is_acknowledged_but_not_notified_twice() {
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("receipts"), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let event = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "tool": "claude",
        "emitted_at_ms": 1_700_000_000_000u64,
        "hook_payload": {"hook_event_name": "Stop"}
    }))
    .unwrap();
    let subscription = host.subscribe_agents();
    let first = host.ingest_agent_event(&event).unwrap();
    assert_eq!(first["revision"], 1);
    assert!(subscription.frames.try_recv().is_ok());
    let retried = host.ingest_agent_event(&event).unwrap();
    assert_eq!(retried["accepted"], true);
    assert_eq!(retried["duplicate"], true);
    assert_eq!(retried["revision"], 1);
    assert_eq!(retried["durable"], true);
    assert!(
        subscription.frames.try_recv().is_err(),
        "a retry never notifies twice"
    );
    assert_eq!(host.inspect(&session).unwrap().manifest.hook_revision, 1);
    let next = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "tool": "claude",
        "emitted_at_ms": 1_700_000_000_001u64,
        "hook_payload": {"hook_event_name": "Stop"}
    }))
    .unwrap();
    let advanced = host.ingest_agent_event(&next).unwrap();
    assert_eq!(advanced["revision"], 2);
    assert_eq!(subscription.frames.try_recv().unwrap()["revision"], 2);
    host.stop(&session, None).unwrap();
}

#[test]
fn parallel_hook_commits_publish_in_revision_order_before_returning_acknowledgements() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("parallel-hook-order"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let subscription = host.subscribe_agents();
    let start = Arc::new(std::sync::Barrier::new(3));
    let mut threads = Vec::new();
    for message in ["first", "second"] {
        let host = Arc::clone(&host);
        let session = session.clone();
        let start = Arc::clone(&start);
        threads.push(std::thread::spawn(move || {
            let event = AgentEvent::from_params(&json!({
                "session": session, "runtime_generation": 1,
                "kind": "ai.notification", "tool": "claude", "message": message,
                "hook_payload": {"hook_event_name": "PermissionRequest"},
            }))
            .unwrap();
            start.wait();
            host.ingest_agent_event(&event).unwrap()
        }));
    }
    start.wait();
    let first = subscription
        .frames
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    let second = subscription
        .frames
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(first["revision"], 1);
    assert_eq!(second["revision"], 2);
    for thread in threads {
        assert_eq!(thread.join().unwrap()["accepted"], true);
    }
    assert_eq!(
        host.agent_snapshot()[0]
            .last_hook
            .as_ref()
            .unwrap()
            .event
            .as_ref(),
        Some(&second)
    );
    host.stop(&session, None).unwrap();
}

#[test]
fn accepted_hook_frames_fit_the_reload_limit_and_oversized_events_never_commit() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("hook-size-limit"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let mut event = AgentEvent::from_params(&json!({
        "session": session, "runtime_generation": 1,
        "kind": "ai.prompt_submit", "tool": "claude",
        "hook_payload": {"hook_event_name": "UserPromptSubmit", "padding": "x".repeat(28 * 1024)},
    }))
    .unwrap();
    let accepted = host.ingest_agent_event(&event).unwrap();
    assert_eq!(accepted["durable"], true);
    let path = crate::manifest::manifest_path(home.path(), &session);
    let size = std::fs::metadata(&path).unwrap().len();
    assert!(size > 48 * 1024 && size <= crate::manifest::MAX_MANIFEST_BYTES);
    let stored = read_manifest(&path).unwrap();
    assert_eq!(stored.hook_revision, 1);
    event.payload["padding"] = json!("x".repeat(40 * 1024));
    assert!(matches!(
        host.ingest_agent_event(&event),
        Err(HostError::InvalidRequest(_))
    ));
    assert_eq!(host.inspect(&session).unwrap().manifest.hook_revision, 1);
    assert_eq!(read_manifest(&path).unwrap().hook_revision, 1);
    let mut oversized = stored;
    oversized.title = Some("x".repeat(crate::manifest::MAX_MANIFEST_BYTES as usize));
    assert_eq!(
        crate::manifest::write_manifest(home.path(), &oversized)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(read_manifest(&path).unwrap().hook_revision, 1);
    host.stop(&session, None).unwrap();
}

#[test]
fn a_delayed_seed_write_never_recreates_a_removed_session_directory() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("seed-barrier"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let directory = host.session_data_dir(&session);
    assert!(directory.is_dir());
    let event = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "tool": "claude",
        "hook_payload": {"hook_event_name": "Stop"}
    }))
    .unwrap();
    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
    assert!(!directory.exists());
    assert!(matches!(
        host.ingest_agent_event(&event),
        Err(HostError::SessionNotFound(_))
    ));
    let late_seed = crate::manifest::write_hook_seed(
        home.path(),
        &session,
        &crate::manifest::encode_hook_seed("Stop", None, SessionGeneration::FIRST, 1),
        false,
    );
    assert!(
        late_seed.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "a late seed write is refused instead of recreating the directory"
    );
    assert!(
        !directory.exists(),
        "nothing recreated {}",
        directory.display()
    );
}

fn session_end_hook(session: &SessionId, generation: SessionGeneration) -> AgentEvent {
    AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": generation.get(),
        "kind": "ai.session_end",
        "tool": "codex",
        "hook_payload": {"hook_event_name": "SessionEnd"}
    }))
    .unwrap()
}

#[test]
fn a_restart_gives_a_record_without_a_data_directory_its_directory_back() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = Path::new("restart-data-directory");
    let session = {
        let host = SessionHost::open(home.path(), endpoint, HostTimings::default()).unwrap();
        let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
        host.stop(&session, None).unwrap();
        host.request_shutdown(false).unwrap();
        session
    };
    let directory = paneflow_home::host_session_data_dir_in(home.path(), session.as_str());
    std::fs::remove_dir_all(&directory).unwrap();

    let host = SessionHost::open(home.path(), endpoint, HostTimings::default()).unwrap();
    let generation = host.restart(&session, None).unwrap().manifest.generation;
    assert!(
        directory.is_dir(),
        "a record written before session data directories existed gets one on restart"
    );
    let ack = host
        .ingest_agent_event(&session_end_hook(&session, generation))
        .unwrap();
    assert_eq!(ack["durable"], true);
    assert!(
        directory
            .join(crate::manifest::LAST_HOOK_EVENT_FILE)
            .is_file()
    );
    host.stop(&session, None).unwrap();
    assert!(host.request_shutdown(false).is_ok());
}

#[test]
fn a_data_directory_lost_mid_session_never_holds_the_final_state_or_the_quit() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("lost-data-directory"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let directory = host.session_data_dir(&session);
    std::fs::remove_dir_all(&directory).unwrap();

    let ack = host
        .ingest_agent_event(&session_end_hook(&session, SessionGeneration::FIRST))
        .unwrap();
    assert_eq!(
        ack["durable"], true,
        "the manifest holds the hook even when its seed has nowhere to go"
    );
    host.stop(&session, None).unwrap();
    assert!(host.request_shutdown(false).is_ok());
    assert_eq!(host.inspect(&session).unwrap().durability_error, None);
    let stored = read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    assert!(matches!(stored.lifecycle, SessionLifecycle::Exited { .. }));
    assert!(stored.last_hook.is_some());
    assert!(
        !directory.exists(),
        "a skipped seed never recreates the lost directory"
    );
}

#[test]
fn a_shutdown_answers_only_once_the_final_output_of_a_stopped_session_is_saved() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("shutdown-final-output"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    assert!(
        wait_until(Duration::from_secs(15), || host
            .text(&session)
            .is_ok_and(|text| !text.text.trim().is_empty())),
        "the shell prints before it is stopped, so its final output is not empty"
    );
    host.stop(&session, None).unwrap();
    host.request_shutdown(false).unwrap();

    assert!(
        crate::cold_text::path(home.path(), &session).is_file(),
        "the cold write of the final output lands before the shutdown answers"
    );
    let stored = read_manifest(&crate::manifest::manifest_path(home.path(), &session)).unwrap();
    assert!(
        stored
            .final_output
            .is_some_and(|final_output| final_output.text_available),
        "the saved record points at the final output"
    );
}

#[test]
fn a_hook_without_a_tool_takes_the_runtime_the_pane_runs() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("pane-runtime-tool"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let untooled = json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "hook_payload": {"hook_event_name": "Stop"},
    });
    assert_eq!(
        host.attribute_agent_tool(&untooled),
        Err(crate::agent::UNIDENTIFIED_TOOL)
    );
    {
        let sessions = host.lock_sessions();
        let mut manifest = sessions[&session].manifest.lock().unwrap();
        manifest.runtime = Some(HostedSessionRuntime {
            current_observation: Some(crate::runtime_observer::RuntimeObservation {
                id: "com.openai.codex".to_string(),
                pid: 77,
                pid_started_at: Some(5),
                process_group: 77,
                process_name: "codex".to_string(),
                argv: None,
            }),
            launch_binding: None,
        });
    }
    let attributed = host.attribute_agent_tool(&untooled).unwrap();
    assert_eq!(attributed["tool"], "codex");
    let named = json!({"session": session, "tool": "claude", "kind": "ai.stop"});
    assert_eq!(host.attribute_agent_tool(&named).unwrap()["tool"], "claude");
    host.stop(&session, None).unwrap();
}

fn burst_event(session: &SessionId, sequence: usize) -> AgentEvent {
    AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.tool_use",
        "tool": "claude",
        "hook_payload": {"hook_event_name": "PostToolUse", "sequence": sequence},
    }))
    .unwrap()
}

fn slow_durability(host: &SessionHost, latency: Duration) {
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist {
            std::thread::sleep(latency);
        }
    }));
}

fn percentile(sorted: &[Duration], fraction: f64) -> Duration {
    let rank = ((sorted.len() as f64) * fraction).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

struct HookBurst {
    home: tempfile::TempDir,
    host: Arc<SessionHost>,
    session: SessionId,
    p95: Duration,
    by_revision: Vec<(u64, usize)>,
}

fn run_hook_burst(label: &str) -> HookBurst {
    const HOOKS: usize = 200;
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new(label), HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    slow_durability(&host, Duration::from_millis(100));
    let start = Arc::new(std::sync::Barrier::new(HOOKS));
    let workers = (0..HOOKS)
        .map(|sequence| {
            let host = Arc::clone(&host);
            let session = session.clone();
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                let event = burst_event(&session, sequence);
                start.wait();
                let began = Instant::now();
                let response = host.ingest_agent_event(&event).unwrap();
                (began.elapsed(), response, sequence)
            })
        })
        .collect::<Vec<_>>();
    let results = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect::<Vec<_>>();
    let mut latencies = results
        .iter()
        .map(|(elapsed, _, _)| *elapsed)
        .collect::<Vec<_>>();
    latencies.sort();
    let p50 = percentile(&latencies, 0.50);
    let p95 = percentile(&latencies, 0.95);
    let max = latencies[latencies.len() - 1];
    eprintln!(
        "hook burst: {HOOKS} hooks, 100 ms durability latency: p50 {p50:?} p95 {p95:?} max {max:?}"
    );
    let mut by_revision = results
        .iter()
        .map(|(_, response, sequence)| {
            assert_eq!(response["accepted"], true, "{response}");
            assert_eq!(response["durable"], true, "{response}");
            (response["revision"].as_u64().unwrap(), *sequence)
        })
        .collect::<Vec<_>>();
    by_revision.sort_unstable();
    assert_eq!(
        by_revision
            .iter()
            .map(|(revision, _)| *revision)
            .collect::<Vec<_>>(),
        (1..=HOOKS as u64).collect::<Vec<_>>(),
        "no event is lost"
    );
    HookBurst {
        home,
        host,
        session,
        p95,
        by_revision,
    }
}

#[test]
fn a_hook_burst_with_slow_durability_loses_nothing_and_never_queues_behind_the_lock() {
    const HOOKS: usize = 200;
    let HookBurst {
        home,
        host,
        session,
        p95,
        by_revision,
    } = run_hook_burst("hook-burst");
    assert!(
        p95 < Duration::from_secs(2),
        "p95 {p95:?}: hooks must not wait for each other's durability"
    );

    for (revision, sequence) in &by_revision[HOOKS - MAX_HOOK_RECEIPTS..] {
        let duplicate = host
            .ingest_agent_event(&burst_event(&session, *sequence))
            .unwrap();
        assert_eq!(duplicate["duplicate"], true, "{duplicate}");
        assert_eq!(duplicate["durable"], true, "{duplicate}");
        assert_eq!(duplicate["revision"], *revision, "{duplicate}");
    }
    let (_, evicted) = by_revision[HOOKS - MAX_HOOK_RECEIPTS - 1];
    let replayed = host
        .ingest_agent_event(&burst_event(&session, evicted))
        .unwrap();
    assert_eq!(
        replayed["duplicate"],
        Value::Null,
        "receipts are evicted in acceptance order: {replayed}"
    );

    host.set_barrier(Arc::new(|_| {}));
    let manifest_path = paneflow_home::host_session_manifest_path_in(home.path(), session.as_str());
    let on_disk = read_manifest(&manifest_path).unwrap();
    assert_eq!(
        on_disk.hook_revision,
        HOOKS as u64 + 1,
        "every acknowledged hook reached disk"
    );
    host.stop(&session, None).unwrap();
}

#[test]
fn a_hook_reaching_a_stopped_persistence_writer_is_answered_not_durable_at_once() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("hook-stopped-writer"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.persistence.stop_writer();
    let response = host.ingest_agent_event(&burst_event(&session, 0)).unwrap();
    assert_eq!(response["accepted"], true, "{response}");
    assert_eq!(response["durable"], false, "{response}");
    assert_eq!(
        response["persistence_error"],
        "the persistence service has stopped"
    );
    let duplicate = host.ingest_agent_event(&burst_event(&session, 0)).unwrap();
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(
        duplicate["durable"], false,
        "a retry still reports the stopped writer"
    );
}

fn next_frame_of_type(subscription: &crate::agent::AgentSubscription, kind: &str) -> Value {
    next_frame_where(subscription, kind, |_| true)
}

fn next_frame_where(
    subscription: &crate::agent::AgentSubscription,
    kind: &str,
    accepts: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match subscription.frames.recv_timeout(remaining) {
            Ok(frame) if frame["type"] == kind && accepts(&frame) => return frame,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    panic!("no matching {kind} frame was broadcast");
}

#[test]
fn manifest_changes_are_pushed_to_agent_followers_as_session_frames() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("session-frames"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let subscription = host.follow_agents();

    host.bind_runtime(&session, None, Some("com.openai.codex"))
        .unwrap();
    let bound = next_frame_of_type(&subscription, "session");
    assert_eq!(bound["entry"]["session"], session.to_string());

    let target = host
        .live_scan_targets()
        .into_iter()
        .find(|target| target.session == session)
        .unwrap();
    assert_eq!(
        host.commit_scan(&target, &[], |record| record.program_status_capable = true),
        Some(true)
    );
    let observed = next_frame_where(&subscription, "session", |frame| {
        frame["entry"]["program_status_capable"] == true
    });
    assert_eq!(observed["entry"]["session"], session.to_string());

    while subscription.frames.try_recv().is_ok() {}
    host.ingest_agent_event(&burst_event(&session, 0)).unwrap();
    assert_eq!(next_frame_of_type(&subscription, "event")["type"], "event");

    host.stop(&session, None).unwrap();
    while subscription.frames.try_recv().is_ok() {}
    host.remove(&session).unwrap();
    let removed = next_frame_of_type(&subscription, "session_removed");
    assert_eq!(removed["session"], session.to_string());
}

#[test]
fn a_hook_revision_is_never_readable_before_its_event_is_on_the_stream() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("read-during-hook"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let manifest = Arc::clone(&host.lock_sessions().get(&session).unwrap().manifest);
    let subscription = Arc::new(Mutex::new(host.follow_agents()));
    let (report, observed) = std::sync::mpsc::channel();
    let reader_of = Arc::downgrade(&host);
    let stream = Arc::clone(&subscription);
    host.set_barrier(Arc::new(move |point| {
        if point != Barrier::HookPublish {
            return;
        }
        let revision_is_locked = manifest.try_lock().is_err();
        let (done, finished) = std::sync::mpsc::channel();
        let (host, stream, report) = (
            reader_of.upgrade().unwrap(),
            Arc::clone(&stream),
            report.clone(),
        );
        std::thread::spawn(move || {
            let shown = host.agent_snapshot()[0].last_hook.is_some();
            let streamed = stream
                .lock()
                .unwrap()
                .frames
                .try_iter()
                .any(|frame| frame["type"] == "event");
            report.send((shown, streamed)).unwrap();
            let _ = done.send(());
        });
        if revision_is_locked {
            let _ = finished.recv_timeout(Duration::from_millis(500));
        } else {
            finished
                .recv_timeout(Duration::from_secs(30))
                .expect("the revision is readable, so the reader must finish to prove anything");
        }
    }));

    host.ingest_agent_event(&burst_event(&session, 0)).unwrap();

    let (shown, streamed) = observed.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(shown, "the reader saw the accepted hook");
    assert!(
        streamed,
        "a reader that sees the hook finds its event on the stream"
    );
    host.set_barrier(Arc::new(|_| {}));
    host.stop(&session, None).unwrap();
}

#[test]
fn a_row_published_after_a_later_read_of_its_pane_says_it_was_read_first() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("row-read-order"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&session, None).unwrap();
    let subscription = host.follow_agents();
    let reader = Arc::downgrade(&host);
    let (report, overtaking) = std::sync::mpsc::channel();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::RowPublish {
            let read = reader.upgrade().unwrap().agent_snapshot()[0].read_order;
            report.send(read).unwrap();
        }
    }));

    host.announce_session_change(&session);

    let published = subscription.frames.try_iter().last().unwrap();
    let published = published["entry"]["read_order"].as_u64().unwrap();
    let overtaking = overtaking.try_iter().last().unwrap();
    assert!(published < overtaking, "{published} then {overtaking}");
    host.set_barrier(Arc::new(|_| {}));
}

#[test]
fn no_row_of_a_pane_follows_the_removal_of_that_pane_on_the_stream() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("removal-during-scan"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.ingest_agent_event(&burst_event(&session, 0)).unwrap();
    host.stop(&session, None).unwrap();
    let subscription = host.follow_agents();
    let remover = Arc::downgrade(&host);
    let removed = session.clone();
    let once = AtomicBool::new(false);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::RowPublish && !once.swap(true, Ordering::SeqCst) {
            remover.upgrade().unwrap().remove(&removed).unwrap();
        }
    }));

    host.announce_session_change(&session);

    let order: Vec<String> = subscription
        .frames
        .try_iter()
        .map(|frame| frame["type"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(order.last().map(String::as_str), Some("session_removed"));
}

#[cfg(unix)]
fn process_named(name: &str, seconds: u32) -> String {
    format!("bash -c 'exec -a {name} bash -c \"sleep {seconds}; :\"'")
}

#[cfg(unix)]
fn claude_in_foreground_after_echo(_bin: &Path, line: &str) -> Vec<u8> {
    format!("echo {line}; {}\r\n", process_named("claude", 30)).into_bytes()
}

#[cfg(windows)]
fn claude_in_foreground_after_echo(bin: &Path, line: &str) -> Vec<u8> {
    let system_root = std::env::var_os("SystemRoot").unwrap();
    let claude = bin.join("claude.exe");
    std::fs::copy(
        Path::new(&system_root).join("System32").join("PING.EXE"),
        &claude,
    )
    .unwrap();
    format!(
        "echo {line} & \"{}\" -n 30 127.0.0.1 >NUL\r\n",
        claude.display()
    )
    .into_bytes()
}

#[test]
fn a_foreground_agent_process_is_observed_without_any_hook_and_a_stale_hook_is_not() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("foreground-observation"),
        HostTimings::default(),
    )
    .unwrap();
    let created = host.create(shell_request(100, 24)).unwrap();
    let session = created.manifest.session.clone();
    let observed = |host: &SessionHost| {
        host.inspect(&session)
            .unwrap()
            .manifest
            .runtime
            .and_then(|runtime| runtime.current_observation)
            .map(|observation| observation.id)
    };

    let hook = crate::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.stop",
        "tool": "claude",
        "hook_payload": {"hook_event_name": "Stop"}
    }))
    .unwrap();
    host.ingest_agent_event(&hook).unwrap();
    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        b"echo SHELL_MARKER\r\n".to_vec(),
    )
    .unwrap();
    assert!(wait_until(Duration::from_secs(15), || {
        host.text(&session)
            .is_ok_and(|text| text.text.contains("SHELL_MARKER"))
    }));
    let scans = || host.work_counters()["viewport_scans"].as_u64().unwrap();
    let three_scans_later = scans() + 3;
    assert!(
        wait_until(Duration::from_secs(15), || scans() >= three_scans_later),
        "the viewport scan never ran three times"
    );
    assert_eq!(
        observed(&host),
        None,
        "a hook left by an agent that exited does not make the shell an agent"
    );

    let bin = tempfile::tempdir().unwrap();
    host.input(
        &session,
        Some(SessionGeneration::FIRST),
        claude_in_foreground_after_echo(bin.path(), "AGENT_MARKER"),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(15), || {
            observed(&host).as_deref() == Some("com.anthropic.claude-code")
        }),
        "a process named claude in the foreground is the agent"
    );

    host.stop(&session, None).unwrap();
}

#[test]
fn new_sessions_follow_the_configured_checksum_reports_and_drop_only_an_invalid_extension() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("xt-checksum"),
        HostTimings::default(),
    )
    .unwrap();
    let config = home.path().join("paneflow.json");
    assert_eq!(
        host.current_spawn_settings().xt_checksum,
        crate::runtime::XtChecksum::default()
    );

    std::fs::write(
        &config,
        r#"{"terminal": {"xt_checksum_report": true, "xt_checksum_extension": 4}}"#,
    )
    .unwrap();
    let opted_in = crate::runtime::XtChecksum {
        report: true,
        extension: 4,
    };
    assert_eq!(host.current_spawn_settings().xt_checksum, opted_in);

    std::fs::write(
        &config,
        r#"{"terminal": {"xt_checksum_report": true, "xt_checksum_extension": 32}}"#,
    )
    .unwrap();
    let extension_dropped = crate::runtime::XtChecksum {
        report: true,
        extension: 0,
    };
    assert_eq!(host.current_spawn_settings().xt_checksum, extension_dropped);

    std::fs::write(&config, r#"{"terminal": {"xt_checksum_report": tru"#).unwrap();
    assert_eq!(host.current_spawn_settings().xt_checksum, extension_dropped);

    std::fs::write(&config, r#"{"terminal": {}}"#).unwrap();
    assert_eq!(
        host.current_spawn_settings().xt_checksum,
        crate::runtime::XtChecksum::default()
    );
}

#[test]
fn a_session_whose_terminal_is_gone_reports_no_memory_and_why() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("memory"), HostTimings::default()).unwrap();
    let created = host.create(shell_request(80, 24)).unwrap();
    let session = created.manifest.session.clone();
    let entry = |host: &SessionHost| {
        host.resource_report()
            .sessions
            .into_iter()
            .find(|entry| entry.session == session)
            .unwrap()
    };
    let live = entry(&host);
    assert!(live.memory.unwrap().resident_bytes > 0, "{live:?}");
    assert!(live.memory_unavailable.is_none());

    host.lock_sessions()[&session]
        .runtime
        .clone()
        .unwrap()
        .inject_panic();
    assert!(
        wait_until(Duration::from_secs(5), || entry(&host).memory.is_none()),
        "a panicked runtime stops reporting memory"
    );
    let gone = entry(&host);
    assert_eq!(gone.memory_unavailable, Some(MemoryUnavailable::Exited));
    let encoded = serde_json::to_value(&gone).unwrap();
    assert!(encoded["memory"].is_null(), "{encoded}");
    assert_eq!(encoded["memory_unavailable"], json!("exited"));

    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
}

#[test]
fn host_status_lists_sessions_without_a_runtime_and_says_why() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("memory-absent"),
        HostTimings::default(),
    )
    .unwrap();
    let not_started = unverified_record(&host, "restored without a process");
    let stopped = host.create(shell_request(80, 24)).unwrap().manifest.session;
    host.stop(&stopped, None).unwrap();
    let entry = |host: &SessionHost, session: &SessionId| {
        host.resource_report()
            .sessions
            .into_iter()
            .find(|entry| &entry.session == session)
    };

    let waiting = entry(&host, &not_started).expect("a session without a runtime is listed");
    assert_eq!(waiting.memory, None);
    assert_eq!(waiting.runtime, None);
    assert_eq!(
        waiting.memory_unavailable,
        Some(MemoryUnavailable::NotStarted)
    );
    assert_eq!(
        serde_json::to_value(&waiting).unwrap()["memory_unavailable"],
        json!("not_started")
    );

    assert!(
        wait_until(Duration::from_secs(5), || entry(&host, &stopped)
            .is_some_and(|entry| entry.runtime.is_none())),
        "a stopped session releases its runtime"
    );
    let exited = entry(&host, &stopped).expect("an exited session stays listed");
    assert_eq!(exited.memory, None);
    assert_eq!(exited.memory_unavailable, Some(MemoryUnavailable::Exited));
}

#[test]
fn host_status_bounds_the_memory_reads_of_silent_sessions() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("memory-fanout"),
        HostTimings::default(),
    )
    .unwrap();
    const SESSIONS: usize = 8;
    let sessions: Vec<SessionId> = (0..SESSIONS)
        .map(|_| host.create(shell_request(80, 24)).unwrap().manifest.session)
        .collect();
    let runtimes: Vec<_> = sessions
        .iter()
        .map(|session| host.lock_sessions()[session].runtime.clone().unwrap())
        .collect();
    for runtime in &runtimes {
        assert!(
            wait_until(Duration::from_secs(15), || runtime
                .output(0, 1)
                .is_ok_and(|slice| !slice.data.is_empty())),
            "every shell has started before the measurement"
        );
    }
    for runtime in &runtimes {
        runtime.inject_stall(Duration::from_secs(3));
    }

    let started = Instant::now();
    let report = host.resource_report();
    let elapsed = started.elapsed();
    assert!(
        elapsed < crate::runtime::MEMORY_USAGE_BUDGET + Duration::from_secs(1),
        "host.status took {elapsed:?} for {SESSIONS} silent sessions: one shared deadline bounds the memory reads"
    );
    for session in &sessions {
        let entry = report
            .sessions
            .iter()
            .find(|entry| &entry.session == session)
            .expect("every session is listed");
        assert_eq!(entry.memory, None);
        assert_eq!(entry.memory_unavailable, Some(MemoryUnavailable::Timeout));
    }
    for session in &sessions {
        host.stop(session, None).unwrap();
    }
}

#[test]
fn a_program_exit_retires_its_declared_blocker_everywhere_it_is_published() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = Path::new("exit-retires-blocker");
    let host = SessionHost::open(home.path(), endpoint, HostTimings::default()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let target = host
        .live_scan_targets()
        .into_iter()
        .find(|target| target.session == session)
        .unwrap();
    let declared = |state: &str, message: &str| crate::program_status::DeclaredStatus {
        state: state.to_string(),
        kind: None,
        progress: None,
        app: String::new(),
        title: String::new(),
        message: message.to_string(),
        ..crate::program_status::DeclaredStatus::default()
    };
    host.commit_scan(&target, &[], |record| {
        record.declared_status = Some(declared("blocked", "Apply?"));
    });
    assert_eq!(
        host.inspect(&session).unwrap().manifest.declared_status,
        Some(declared("blocked", "Apply?"))
    );

    host.input(&session, None, b"exit\r\n".to_vec()).unwrap();
    assert!(wait_until(Duration::from_secs(15), || {
        matches!(
            host.inspect(&session).unwrap().manifest.lifecycle,
            SessionLifecycle::Exited { .. }
        )
    }));
    let late_scan = host.commit_scan(&target, &[], |record| {
        record.declared_status = Some(declared("blocked", "late"));
    });

    assert_eq!(
        late_scan,
        Some(false),
        "a scan taken before the exit lands nowhere"
    );
    assert_eq!(
        host.inspect(&session).unwrap().manifest.declared_status,
        None
    );
    let entry = host
        .agent_snapshot()
        .into_iter()
        .find(|entry| entry.session == session)
        .unwrap();
    assert_eq!(entry.declared_status, None);
    let manifest_path = crate::manifest::manifest_path(home.path(), &session);
    assert!(wait_until(Duration::from_secs(5), || {
        read_manifest(&manifest_path)
            .is_ok_and(|on_disk| matches!(on_disk.lifecycle, SessionLifecycle::Exited { .. }))
    }));

    drop(host);
    let reopened = SessionHost::open(home.path(), endpoint, after_a_stop()).unwrap();
    assert_eq!(
        reopened.inspect(&session).unwrap().manifest.declared_status,
        None,
        "a later attach never sees the blocker again"
    );
}

#[cfg(unix)]
#[test]
fn a_program_without_an_agent_reaches_the_agent_snapshot_with_its_declared_status() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = Path::new("declared-status-without-agent");
    let host = SessionHost::open(home.path(), endpoint, short_scan()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let declared_of = |host: &SessionHost| {
        host.agent_snapshot()
            .into_iter()
            .find(|entry| entry.session == session)
            .and_then(|entry| entry.declared_status)
    };

    host.input(
        &session,
        None,
        b"printf '\\033]7501;state=working:id=build:app=cargo\\033\\\\\\033]7501;state=error:id=build/test:msg=MiBmYWlsZWQ=\\033\\\\'\r\n"
            .to_vec(),
    )
    .unwrap();

    assert!(
        wait_until(Duration::from_secs(15), || declared_of(&host)
            .is_some_and(|declared| declared.state == "error")),
        "the scan publishes the status of a session no agent runs in"
    );
    let declared = declared_of(&host).unwrap();
    assert_eq!(declared.app, "cargo", "inherited from build");
    assert_eq!(declared.message, "2 failed");
    let manifest = host.inspect(&session).unwrap().manifest;
    assert_eq!(manifest.declared_status, Some(declared));
    assert_eq!(manifest.runtime, None, "no agent was observed");
    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
}

#[cfg(unix)]
#[test]
fn a_manual_reset_retires_the_published_declared_status_without_new_output() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = Path::new("declared-status-reset");
    let host = SessionHost::open(home.path(), endpoint, short_scan()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let declared_of = |host: &SessionHost| host.inspect(&session).unwrap().manifest.declared_status;

    host.input(
        &session,
        None,
        b"sh -c \"printf '\\033]7501;state=blocked:kind=question:app=terraform\\033\\\\\\\\'; sleep 30; true\"\r\n"
            .to_vec(),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(15), || declared_of(&host)
            .is_some_and(|declared| declared.state == "blocked")),
        "the blocked status is published first"
    );

    host.reset_terminal(&session, None).unwrap();

    assert!(
        wait_until(Duration::from_secs(5), || declared_of(&host).is_none()),
        "a reset clears the published status although the program prints nothing"
    );
    host.stop(&session, None).unwrap();
    host.remove(&session).unwrap();
}

#[test]
fn the_final_text_is_served_while_its_cold_write_is_still_queued() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("final-text-queued"),
        HostTimings {
            final_drain_budget: Duration::from_secs(3600),
            ..HostTimings::default()
        },
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let (marker, exit) = if cfg!(windows) {
        ("echo FINAL_MAR^KER\r\n", "exit\r\n")
    } else {
        ("echo FINAL_MAR''KER\n", "exit\n")
    };
    host.input(&session, None, marker.as_bytes().to_vec())
        .unwrap();
    assert!(wait_until(Duration::from_secs(15), || {
        host.text(&session)
            .is_ok_and(|text| text.text.contains("FINAL_MARKER"))
    }));
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = release_rx.recv_timeout(Duration::from_secs(30));
        Ok(())
    });
    host.input(&session, None, exit.as_bytes().to_vec())
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(15), || {
            host.text(&session).is_ok_and(|text| !text.live)
        }),
        "the session exits and its record completes"
    );
    let text = host.text(&session).unwrap();
    release_tx.send(()).unwrap();
    host.persistence.drain(Duration::from_secs(5)).unwrap();
    assert!(
        text.available && text.complete && text.text.contains("FINAL_MARKER"),
        "a completed record serves its final text before the cold write lands: {text:?}"
    );
    let cold = host.text(&session).unwrap();
    assert!(cold.available && cold.text == text.text);
}

#[test]
fn every_read_across_a_session_exit_answers_with_its_text() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("read-across-exit"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let (marker, exit) = if cfg!(windows) {
        ("echo EXIT_MAR^KER\r\n", "exit\r\n")
    } else {
        ("echo EXIT_MAR''KER\n", "exit\n")
    };
    host.input(&session, None, marker.as_bytes().to_vec())
        .unwrap();
    assert!(wait_until(Duration::from_secs(15), || {
        host.text(&session)
            .is_ok_and(|text| text.text.contains("EXIT_MARKER"))
    }));
    host.input(&session, None, exit.as_bytes().to_vec())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let text = host
            .text(&session)
            .unwrap_or_else(|error| panic!("a read during the exit failed: {error}"));
        if !text.live {
            assert!(
                text.available && text.text.contains("EXIT_MARKER"),
                "{text:?}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "the session never exited");
    }
}

struct RestartedProgram {
    _home: tempfile::TempDir,
    host: Arc<SessionHost>,
    session: SessionId,
    release: std::sync::mpsc::Sender<()>,
}

fn a_restarted_program_whose_last_output_is_being_recorded() -> RestartedProgram {
    const PATIENCE: Duration = Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("two-runs"), short_scan()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let print = |marker: &str| {
        let line = if cfg!(windows) {
            format!("echo {marker}_R^UN\r")
        } else {
            format!("echo {marker}_R''UN\n")
        };
        let shown = format!("{marker}_RUN");
        host.input(&session, None, line.into_bytes()).unwrap();
        assert!(wait_until(PATIENCE, || {
            host.text(&session)
                .is_ok_and(|read| read.text.contains(&shown))
        }));
    };
    print("FIRST");
    host.input(&session, None, b"exit\r".to_vec()).unwrap();
    assert!(wait_until(PATIENCE, || {
        host.text(&session)
            .is_ok_and(|read| !read.live && read.text.contains("FIRST_RUN"))
    }));
    host.restart(&session, None).unwrap();
    print("SECOND");
    let (told, reached) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::FinalOutput {
            told.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(PATIENCE);
        }
    }));
    host.input(&session, None, b"exit\r".to_vec()).unwrap();
    reached.recv_timeout(PATIENCE).unwrap();
    RestartedProgram {
        _home: home,
        host,
        session,
        release,
    }
}

#[test]
fn the_last_output_of_a_restarted_program_is_never_the_one_of_its_previous_run() {
    let ended = a_restarted_program_whose_last_output_is_being_recorded();
    let read = std::thread::scope(|scope| {
        let read = scope.spawn(|| ended.host.text(&ended.session));
        std::thread::sleep(Duration::from_millis(100));
        ended.release.send(()).unwrap();
        read.join().unwrap().unwrap()
    });
    assert!(
        read.text.contains("SECOND_RUN") && !read.text.contains("FIRST_RUN"),
        "{read:?}"
    );
}

#[test]
fn a_read_that_waits_for_the_last_output_stops_when_the_program_starts_again() {
    const PATIENCE: Duration = Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(home.path(), Path::new("replaced"), short_scan()).unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let (told, reached) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::FinalOutput {
            let _ = told.send(());
            let _ = held.lock().unwrap().recv_timeout(PATIENCE);
        }
    }));
    host.input(&session, None, b"exit\r".to_vec()).unwrap();
    reached.recv_timeout(PATIENCE).unwrap();
    let read = std::thread::scope(|scope| {
        let read = scope.spawn(|| host.text(&session));
        std::thread::sleep(Duration::from_millis(100));
        host.restart(&session, None).unwrap();
        read.join().unwrap()
    });
    release.send(()).unwrap();
    assert!(
        read.as_ref().is_ok_and(|read| read.live)
            || matches!(read, Err(HostError::LaunchPending(_))),
        "the read answers for the program that runs now: {read:?}"
    );
    drop(release);
    host.stop(&session, None).unwrap();
}

#[test]
fn a_last_output_that_takes_long_to_record_is_late_and_not_gone() {
    let ended = a_restarted_program_whose_last_output_is_being_recorded();
    let read = ended.host.text(&ended.session);
    ended.release.send(()).unwrap();
    assert!(
        matches!(&read, Err(HostError::Runtime(RuntimeError::Deadline(_)))),
        "{read:?}"
    );
    assert!(wait_until(Duration::from_secs(30), || {
        ended
            .host
            .text(&ended.session)
            .is_ok_and(|read| read.text.contains("SECOND_RUN"))
    }));
}

#[cfg(target_os = "linux")]
fn children_of_this_process() -> Vec<u32> {
    let mut children = Vec::new();
    for task in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let listed = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        children.extend(
            listed
                .split_whitespace()
                .filter_map(|pid| pid.parse::<u32>().ok()),
        );
    }
    children
}

#[cfg(target_os = "linux")]
#[test]
fn a_pane_leader_read_before_its_launch_commits_is_classified_as_that_pane() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("peer-launch-race"),
        HostTimings::default(),
    )
    .unwrap();
    let (reached, at_commit) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new((reached, released)));
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::LaunchCommit {
            let gate = gate.lock().unwrap();
            let _ = gate.0.send(());
            let _ = gate.1.recv();
        }
    }));
    let create = {
        let host = Arc::clone(&host);
        std::thread::spawn(move || host.create(shell_request(80, 24)))
    };
    at_commit.recv().unwrap();
    let leader = *children_of_this_process()
        .first()
        .expect("the pane shell is running before its launch commits");
    let started_at = paneflow_peer::process_start_time(leader).unwrap();
    assert!(host.pane_leaders().is_empty());
    let classify = {
        let host = Arc::clone(&host);
        std::thread::spawn(move || host.classify_peer(leader, started_at))
    };
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();
    let created = create.join().unwrap().unwrap();
    host.set_barrier(Arc::new(|_| {}));
    assert_eq!(
        classify.join().unwrap(),
        paneflow_peer::Membership::Pane {
            session: created.manifest.session.to_string(),
            workspace: created.manifest.workspace.as_ref().map(ToString::to_string),
        }
    );
    host.stop(&created.manifest.session, None).unwrap();
    host.lock_sessions().clear();
}

#[test]
fn a_session_that_completes_before_its_launch_commits_is_still_released() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("early-completion"),
        HostTimings::default(),
    )
    .unwrap();
    host.set_barrier(Arc::new(|point| {
        if point == Barrier::LaunchCommit {
            std::thread::sleep(Duration::from_millis(500));
        }
    }));
    let mut request = shell_request(80, 24);
    #[cfg(windows)]
    request.args.extend(["/C".to_string(), "exit".to_string()]);
    #[cfg(unix)]
    {
        request.args = vec!["-c".to_string(), "exit 0".to_string()];
    }
    let session = host.create(request).unwrap().manifest.session;
    host.set_barrier(Arc::new(|_| {}));
    let released = wait_until(Duration::from_secs(30), || {
        host.lock_sessions()
            .get(&session)
            .is_some_and(|record| record.runtime.is_none())
    });
    assert!(
        released,
        "the runtime of {session}, which completed before its launch committed, is never released"
    );
}

#[test]
fn a_zero_admission_deadline_refuses_a_create_queued_behind_eight_stuck_launches_at_once() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        launch_admission_deadline: Duration::ZERO,
        ..HostTimings::default()
    };
    let host = SessionHost::open(home.path(), Path::new("zero-admission"), timings).unwrap();
    hold_unresolved_launches(&host, MAX_PENDING_LAUNCHES);
    let refused = host.create(shell_request(80, 24));
    assert!(
        matches!(&refused, Err(HostError::Busy(reason)) if reason.contains("after waiting 0ns")),
        "{:?}",
        refused.as_ref().err()
    );
    assert_eq!(pending_launches(&host), MAX_PENDING_LAUNCHES);
    host.lock_sessions().clear();
}

#[test]
fn a_zero_response_budget_answers_a_slow_create_as_pending_and_the_launch_still_starts() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        launch_response_budget: Duration::ZERO,
        ..HostTimings::default()
    };
    let host = SessionHost::open(home.path(), Path::new("zero-response"), timings).unwrap();
    let id = SessionId::new();
    let mut request = CreateSession {
        session: Some(id.clone()),
        ..shell_request(80, 24)
    };
    request
        .env
        .insert("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "500".into());
    let answered = host.create(request);
    assert!(
        answered
            .as_ref()
            .is_ok_and(|started| started.pending_launch && started.manifest.session == id),
        "{answered:?}"
    );
    assert!(wait_until(Duration::from_secs(10), || {
        host.inspect(&id)
            .is_ok_and(|summary| !summary.pending_launch && summary.live)
    }));
    host.stop(&id, None).unwrap();
}

#[test]
fn a_zero_scan_interval_keeps_scanning_at_the_floored_period() {
    let home = tempfile::tempdir().unwrap();
    let timings = HostTimings {
        viewport_scan_interval: Duration::ZERO,
        ..HostTimings::default()
    };
    let host = SessionHost::open(home.path(), Path::new("zero-scan"), timings).unwrap();
    assert_eq!(
        host.timings().scan_period(),
        crate::timings::SHORTEST_PERIOD
    );
    let first = host.viewport_scans.get();
    assert!(
        wait_until(Duration::from_secs(10), || host.viewport_scans.get()
            > first + 1),
        "a host opened with a zero scan interval stopped scanning"
    );
}

#[test]
fn a_late_launch_that_no_longer_owns_its_session_leaves_the_open_pane_endpoint() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("superseded-launch"),
        HostTimings::default(),
    )
    .unwrap();
    let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
    let superseded = host.next_operation();
    host.open_pane_endpoint(&session, None, host.next_operation())
        .unwrap();
    host.fail_launch(&session, superseded, "the shell did not start".into());
    assert!(host.pane_endpoint_open(&session));
    host.close_pane_endpoint(&session);
    host.stop(&session, None).unwrap();
}

#[test]
fn a_launch_that_fails_after_its_session_was_removed_closes_the_pane_endpoint() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        home.path(),
        Path::new("removed-launch"),
        HostTimings::default(),
    )
    .unwrap();
    let removed = SessionId::new();
    let launch = host.next_operation();
    host.open_pane_endpoint(&removed, None, launch).unwrap();
    host.fail_launch(&removed, launch, "removed".into());
    assert!(!host.pane_endpoint_open(&removed));
}

#[test]
fn a_sandboxed_pane_restarts_in_the_folder_it_was_launched_in_whatever_it_reported() {
    let home = tempfile::tempdir().unwrap();
    let launched_in = tempfile::tempdir().unwrap();
    let reported = tempfile::tempdir().unwrap();
    let exited = SessionLifecycle::Exited {
        code: 0,
        signal: None,
    };
    let session = finished_manifest(home.path(), &WorkspaceId::new(), exited, now_ms());
    let path = crate::manifest::manifest_path(home.path(), &session);
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored["launch"]["sandbox"] = json!(true);
    stored["cwd"] = json!(launched_in.path());
    stored["current_cwd"] = json!(reported.path());
    std::fs::write(&path, stored.to_string()).unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    #[cfg(windows)]
    host.use_sandbox_helper(std::env::var_os("ComSpec").unwrap().into());

    let _ = host.restart(&session, None);

    assert_eq!(
        host.inspect(&session).unwrap().manifest.cwd,
        launched_in.path().display().to_string(),
        "a program in the pane chooses what it reports, so a report must not choose what the sandbox opens"
    );
    let _ = host.request_shutdown(true);
}

fn save_a_finished_sandboxed_pane(home: &Path, folder: &Path) {
    let exited = SessionLifecycle::Exited {
        code: 0,
        signal: None,
    };
    let session = finished_manifest(home, &WorkspaceId::new(), exited, now_ms());
    let path = crate::manifest::manifest_path(home, &session);
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored["launch"]["sandbox"] = json!(true);
    stored["cwd"] = json!(folder);
    std::fs::write(&path, stored.to_string()).unwrap();
}

#[test]
fn a_server_without_its_saved_sessions_still_restricts_the_folders_of_their_sandboxed_panes() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    save_a_finished_sandboxed_pane(home.path(), project.path());
    paneflow_home::serve_without_saved_sessions(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
    assert!(host.list(None).is_empty());
    assert_eq!(
        paneflow_home::sandboxed_folders_in(home.path()).unwrap(),
        [project.path().canonicalize().unwrap()]
    );
    let _ = host.request_shutdown(true);
}

#[test]
fn discarding_the_saved_sessions_still_restricts_the_folders_of_their_sandboxed_panes() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    save_a_finished_sandboxed_pane(home.path(), project.path());
    crate::bootstrap::discard_saved_sessions(home.path()).unwrap();
    assert!(
        crate::manifest::list_manifest_paths(home.path())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        paneflow_home::sandboxed_folders_in(home.path()).unwrap(),
        [project.path().canonicalize().unwrap()]
    );
}

#[test]
fn a_server_lists_again_the_folders_of_its_sandboxed_panes_but_none_it_would_refuse() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let scripts = paneflow_home::lua_dir_in(home.path());
    std::fs::create_dir_all(&scripts).unwrap();
    for cwd in [project.path(), &scripts] {
        save_a_finished_sandboxed_pane(home.path(), cwd);
    }

    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();

    let folder = project.path().canonicalize().unwrap();
    assert_eq!(
        paneflow_home::sandboxed_folders_in(home.path()).unwrap(),
        std::slice::from_ref(&folder)
    );
    host.trust_folder(&folder).unwrap();
    let _ = host.request_shutdown(true);
    drop(host);
    let host = SessionHost::open(home.path(), &endpoint, after_a_stop()).unwrap();
    assert_eq!(
        paneflow_home::sandboxed_folders_in(home.path()).unwrap(),
        Vec::<PathBuf>::new(),
        "a new server keeps the choice"
    );
    let _ = host.request_shutdown(true);
}

#[cfg(windows)]
#[test]
fn a_sandboxed_pane_restarted_while_its_endpoint_closes_on_a_connected_client_gets_it_back() {
    const PATIENCE: Duration = Duration::from_secs(60);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let main_endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &main_endpoint, HostTimings::default()).unwrap();
    let shell_ignoring_the_sandbox_arguments = std::env::var_os("ComSpec").unwrap();
    host.use_sandbox_helper(shell_ignoring_the_sandbox_arguments.into());
    let server =
        crate::server::ServerHandle::spawn(Arc::clone(&host), main_endpoint.clone()).unwrap();
    let mut request = shell_request(80, 24);
    request.sandbox = true;
    request.cwd = Some(cwd.path().display().to_string());
    let session = host.create(request).unwrap().manifest.session;
    let endpoint = paneflow_home::pane_endpoint_path(home.path(), session.as_str());
    let whoami = || {
        let hello = crate::protocol::ClientHello::control("pane-client");
        let mut client = crate::HostClient::connect(&endpoint, &hello).unwrap();
        let answer = client.call("system.whoami", json!({})).unwrap();
        assert_eq!(answer["session"], session.as_str(), "{answer}");
        client
    };
    let still_connected = whoami();

    let (progress, progressed) = std::sync::mpsc::channel();
    let finish_closing = host.pane_endpoints.hold_next_close(progress.clone());
    let stopping = {
        let (host, session) = (Arc::clone(&host), session.clone());
        std::thread::spawn(move || host.stop(&session, None))
    };
    assert!(wait_until(PATIENCE, || !host.pane_endpoint_open(&session)));
    let restarting = {
        let (host, session) = (Arc::clone(&host), session.clone());
        std::thread::spawn(move || {
            let restarted = host.restart(&session, None);
            let _ = progress.send(());
            restarted
        })
    };
    progressed.recv_timeout(PATIENCE).unwrap();
    finish_closing.send(()).unwrap();
    let restarted = restarting.join().unwrap().unwrap();
    assert!(restarted.manifest.launch.sandbox);
    stopping.join().unwrap().unwrap();
    drop(whoami());

    drop(still_connected);
    host.stop(&session, None).unwrap();
    server.stop().unwrap();
}

fn kept_history(host: &SessionHost, session: &SessionId) -> (Option<usize>, Option<usize>) {
    use paneflow_terminal_ghostty as ghostty;
    let checkpoint = host.checkpoint(session, None).unwrap();
    let mut decoder = ghostty::SnapshotDecoder::from_bytes(&checkpoint.snapshot).unwrap();
    let copy = decoder
        .decode(ghostty::SnapshotRestore {
            cell_width: 8,
            cell_height: 16,
            max_scrollback: None,
            appearance: ghostty::TerminalAppearance::default(),
        })
        .unwrap();
    (
        copy.scrollback_max_lines().unwrap(),
        copy.scrollback_max_bytes().unwrap(),
    )
}

#[test]
fn a_new_terminal_keeps_the_configured_history_and_a_running_one_keeps_its_own() {
    let kept = |lines: usize| (Some(lines), Some(lines * 1024));
    let home = tempfile::tempdir().unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("scrollback"), HostTimings::default()).unwrap();
    let config = home.path().join("paneflow.json");
    let started = |profile| {
        host.create(CreateSession {
            profile,
            ..shell_request(80, 24)
        })
        .unwrap()
        .manifest
        .session
    };
    let first = started(TerminalSurfaceProfile::Normal);
    assert_eq!(kept_history(&host, &first), kept(10_000));

    for (configured, lines, agent_lines) in [
        ("50000", 50_000, 10_000),
        ("500", 500, 500),
        ("1", 100, 100),
        ("9000000", 100_000, 10_000),
        ("null", 10_000, 10_000),
    ] {
        std::fs::write(
            &config,
            format!(r#"{{"terminal": {{"scrollback_lines": {configured}}}}}"#),
        )
        .unwrap();
        let normal = started(TerminalSurfaceProfile::Normal);
        let agent = started(TerminalSurfaceProfile::Agent);
        assert_eq!(kept_history(&host, &normal), kept(lines), "{configured}");
        assert_eq!(
            kept_history(&host, &agent),
            kept(agent_lines),
            "{configured}"
        );
        assert_eq!(kept_history(&host, &first), kept(10_000), "{configured}");
        host.stop(&normal, None).unwrap();
        host.stop(&agent, None).unwrap();
    }

    std::fs::write(&config, r#"{"terminal": {"scrollback_lines": 50000}}"#).unwrap();
    let agent = started(TerminalSurfaceProfile::Agent);
    for (session, lines) in [(&first, 50_000), (&agent, 10_000)] {
        host.stop(session, None).unwrap();
        host.restart(session, None).unwrap();
        assert_eq!(kept_history(&host, session), kept(lines));
        host.stop(session, None).unwrap();
    }
}
