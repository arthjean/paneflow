use super::tests::shell_request;
use super::*;

const PATIENCE: Duration = Duration::from_secs(30);

struct Waiting {
    host: Arc<SessionHost>,
    session: SessionId,
    ticket: RestoreTicket,
    _home: tempfile::TempDir,
}

impl Waiting {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let session = {
            let host =
                SessionHost::open(home.path(), Path::new("first"), HostTimings::default()).unwrap();
            host.create(shell_request(80, 24)).unwrap().manifest.session
        };
        let host =
            SessionHost::open(home.path(), Path::new("second"), HostTimings::default()).unwrap();
        let ticket = host.expect_restore(&session).unwrap();
        Self {
            host,
            session,
            ticket,
            _home: home,
        }
    }

    fn restore(&self) -> Result<RestoreEnd, HostError> {
        self.host.restore_session(&self.ticket, PATIENCE)
    }

    fn listed(&self) -> SessionSummary {
        let listed = self.host.list(None);
        listed
            .into_iter()
            .find(|row| row.manifest.session == self.session)
            .unwrap()
    }

    fn types(&self, keys: &[u8]) {
        self.host.input(&self.session, None, keys.to_vec()).unwrap();
    }

    fn never_starts(&self) {
        assert_eq!(self.restore().unwrap(), RestoreEnd::Withdrawn);
        let listed = self.listed();
        assert!(!listed.live && !listed.pending_launch, "{listed:?}");
        assert_eq!(listed.manifest.generation, SessionGeneration::FIRST);
        assert_ne!(listed.manifest.lifecycle, SessionLifecycle::Starting);
    }

    fn when_first_at(
        &self,
        wanted: Barrier,
        act: impl Fn(&SessionHost, &SessionId) + Send + Sync + 'static,
    ) {
        let (host, session) = (Arc::downgrade(&self.host), self.session.clone());
        let done = AtomicBool::new(false);
        self.host.set_barrier(Arc::new(move |point| {
            if point == wanted
                && !done.swap(true, Ordering::AcqRel)
                && let Some(host) = host.upgrade()
            {
                act(&host, &session);
            }
        }));
    }
}

#[test]
fn a_session_stopped_while_it_waits_for_its_restoration_never_starts() {
    let stops: [fn(&SessionHost, &SessionId); 2] = [
        |host, session| {
            let stopped = host.stop(session, None).unwrap();
            assert!(!stopped.live && !stopped.pending_launch, "{stopped:?}");
        },
        |host, session| drop(host.stop_and_keep_record(session).unwrap()),
    ];
    for stop in stops {
        let waiting = Waiting::new();
        stop(&waiting.host, &waiting.session);
        waiting.never_starts();
        assert!(
            waiting
                .host
                .record_to_save(&waiting.session)
                .is_some_and(|(record, _)| record.session == waiting.session)
        );
    }
}

#[test]
fn a_session_closed_while_it_waits_for_its_restoration_is_gone() {
    let waiting = Waiting::new();
    let closed = waiting
        .host
        .stop_and_remove_all(&[(waiting.session.clone(), None)]);
    assert!(
        matches!(closed.as_slice(), [Ok(RemovedAfterStop::Removed)]),
        "{closed:?}"
    );
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn);
    assert!(waiting.host.list(None).is_empty());
}

#[test]
fn a_stop_that_meets_the_restoration_before_its_launch_prevents_it() {
    let waiting = Waiting::new();
    waiting.when_first_at(Barrier::RestartChecked, |host, session| {
        host.stop(session, None).unwrap();
    });
    waiting.never_starts();
}

#[test]
fn a_stop_that_meets_the_launch_of_a_restoration_ends_it_for_good() {
    for (met, has_its_shell) in [
        (Barrier::RestartPersist, true),
        (Barrier::RestartPersist, false),
        (Barrier::LaunchCommit, true),
    ] {
        let waiting = Waiting::new();
        if !has_its_shell {
            let sessions = waiting.host.lock_sessions();
            let mut manifest = sessions[&waiting.session].manifest.lock().unwrap();
            manifest.launch.shell = "no-such-shell".into();
            manifest.launch.args.clear();
        }
        waiting.when_first_at(met, |host, session| {
            let stop = host.stop(session, None);
            assert!(matches!(stop, Err(HostError::LaunchPending(_))), "{stop:?}");
            let listed = host.inspect(session).unwrap();
            assert!(listed.pending_launch && !listed.live, "{listed:?}");
        });
        assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn, "{met:?}");
        let ended = waiting.listed();
        assert!(!ended.live && !ended.pending_launch, "{ended:?}");
        let started = ended.manifest.launch.shell != "no-such-shell";
        assert_eq!(started, has_its_shell, "{ended:?}");
        assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn, "{met:?}");
        assert_eq!(
            waiting.listed().manifest.generation,
            ended.manifest.generation
        );
    }
}

#[test]
fn a_restart_by_the_user_takes_the_place_of_the_restoration() {
    let waiting = Waiting::new();
    let restarted = waiting.host.restart(&waiting.session, None).unwrap();
    waiting.types(b"exit\r");
    let deadline = Instant::now() + PATIENCE;
    while waiting.listed().live {
        assert!(Instant::now() < deadline, "the program never ends");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn);
    let listed = waiting.listed();
    assert!(!listed.live && !listed.pending_launch, "{listed:?}");
    assert_eq!(listed.manifest.generation, restarted.manifest.generation);
}

#[test]
fn an_older_restoration_does_not_act_for_a_newer_one() {
    let waiting = Waiting::new();
    assert_eq!(waiting.host.expect_restore(&waiting.session), None);
    waiting.host.end_restore(&waiting.ticket);
    let newer = waiting.host.expect_restore(&waiting.session).unwrap();
    waiting.host.end_restore(&waiting.ticket);
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn);
    assert!(waiting.listed().pending_launch);
    assert_eq!(
        waiting.host.restore_session(&newer, PATIENCE).unwrap(),
        RestoreEnd::Started
    );
    waiting.host.stop(&waiting.session, None).unwrap();
}

#[test]
fn a_restored_program_that_ends_between_two_tries_is_starting_for_the_list_and_for_a_read() {
    let waiting = Waiting::new();
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Started);
    let (told, ended) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    waiting.when_first_at(Barrier::ExitTold, move |_, _| {
        told.send(()).unwrap();
        let _ = held.lock().unwrap().recv_timeout(PATIENCE);
    });
    waiting.types(b"echo last words\rexit\r");
    ended.recv_timeout(PATIENCE).unwrap();
    let is_starting = || {
        let listed = waiting.listed();
        assert!(!listed.live && listed.pending_launch, "{listed:?}");
        let read = waiting.host.text(&waiting.session);
        assert!(matches!(read, Err(HostError::LaunchPending(_))), "{read:?}");
        let opened = waiting.host.output_stream(&waiting.session, None);
        assert!(matches!(opened, Err(HostError::LaunchPending(_))));
    };
    is_starting();
    release.send(()).unwrap();
    is_starting();

    waiting.host.end_restore(&waiting.ticket);
    let read = waiting.host.text(&waiting.session).unwrap();
    assert!(read.text.contains("last words") && !read.live, "{read:?}");
    let listed = waiting.listed();
    assert!(!listed.live && !listed.pending_launch, "{listed:?}");
}

#[test]
fn a_program_listed_as_ended_is_never_read_as_live() {
    let waiting = Waiting::new();
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Started);
    waiting.host.end_restore(&waiting.ticket);
    for _ in 0..20 {
        waiting.types(b"exit\r");
        let deadline = Instant::now() + PATIENCE;
        while waiting.listed().live {
            assert!(Instant::now() < deadline, "the program never ends");
            std::thread::yield_now();
        }
        let read = waiting.host.text(&waiting.session).unwrap();
        assert!(!read.live && read.complete, "{read:?}");
        let restarted = || waiting.host.restart(&waiting.session, None);
        while let Err(refused) = restarted() {
            assert!(Instant::now() < deadline, "{refused}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    waiting.host.stop(&waiting.session, None).unwrap();
}

#[test]
fn a_session_stopped_before_its_restoration_is_expected_never_starts() {
    let home = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        SessionHost::open(home.path(), Path::new(name), HostTimings::default()).unwrap()
    };
    let session = {
        let host = open("first");
        let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
        host.request_shutdown(true).unwrap();
        session
    };
    let host = open("second");
    host.stop(&session, None).unwrap();
    assert_eq!(host.expect_restore(&session), None);
    assert!(!host.inspect(&session).unwrap().pending_launch);
    host.restart(&session, None).unwrap();
    host.stop(&session, None).unwrap();
}

fn cannot_start(waiting: &Waiting, prevented: bool) {
    let folder = waiting.host.session_data_dir(&waiting.session);
    if prevented {
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, "").unwrap();
    } else {
        std::fs::remove_file(&folder).unwrap();
    }
}

#[test]
fn a_failed_restart_by_the_user_leaves_the_restoration_waiting() {
    let waiting = Waiting::new();
    let shell = |name: &str| {
        let sessions = waiting.host.lock_sessions();
        let mut manifest = sessions[&waiting.session].manifest.lock().unwrap();
        manifest.launch.args.clear();
        std::mem::replace(&mut manifest.launch.shell, name.into())
    };
    let works = shell("no-such-shell");
    waiting.host.restart(&waiting.session, None).unwrap_err();
    assert!(waiting.listed().pending_launch);
    cannot_start(&waiting, true);
    waiting.host.restart(&waiting.session, None).unwrap_err();
    cannot_start(&waiting, false);
    shell(&works);
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Started);
    assert!(waiting.listed().live);
    waiting.host.stop(&waiting.session, None).unwrap();
}

#[test]
fn a_try_that_meets_a_failing_restart_by_the_user_starts_the_session_itself() {
    let waiting = Waiting::new();
    let works = {
        let sessions = waiting.host.lock_sessions();
        let mut manifest = sessions[&waiting.session].manifest.lock().unwrap();
        manifest.launch.args.clear();
        std::mem::replace(&mut manifest.launch.shell, "no-such-shell".into())
    };
    waiting.when_first_at(Barrier::RestartChecked, move |host, session| {
        host.restart(session, None).unwrap_err();
        let sessions = host.lock_sessions();
        let mut manifest = sessions[session].manifest.lock().unwrap();
        manifest.launch.shell.clone_from(&works);
    });
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Started);
    assert!(waiting.listed().live);
    waiting.host.stop(&waiting.session, None).unwrap();
}

#[test]
fn a_restoration_goes_on_after_the_stop_of_the_server_failed() {
    let waiting = Waiting::new();
    let stuck = super::tests::unverified_record(&waiting.host, "the wait handle was lost");
    let (host, ticket) = (Arc::clone(&waiting.host), waiting.ticket.clone());
    let (over, restored) = std::sync::mpsc::channel();
    waiting.when_first_at(Barrier::ShutdownSnapshot, move |_, _| {
        let (host, ticket, over) = (Arc::clone(&host), ticket.clone(), over.clone());
        std::thread::spawn(move || over.send(host.restore_session(&ticket, PATIENCE)));
        std::thread::sleep(Duration::from_millis(200));
    });
    let refused = waiting.host.request_shutdown(true);
    assert!(
        matches!(&refused, Err(HostError::SessionsUnresolved { sessions }) if sessions.len() == 1),
        "{refused:?}"
    );
    let restored = restored.recv_timeout(PATIENCE).unwrap();
    assert_eq!(restored.unwrap(), RestoreEnd::Started);
    waiting.host.lock_sessions().remove(&stuck);
    waiting.host.request_shutdown(true).unwrap();
}

#[test]
fn a_server_that_stops_ends_the_restorations_that_wait() {
    let waiting = Waiting::new();
    waiting.host.request_shutdown(false).unwrap();
    waiting.never_starts();
}

#[cfg(windows)]
#[test]
fn a_stop_of_the_server_ends_what_a_waiting_session_left_running() {
    let waiting = Waiting::new();
    {
        let sessions = waiting.host.lock_sessions();
        let mut manifest = sessions[&waiting.session].manifest.lock().unwrap();
        manifest.launch.shell = "powershell.exe".into();
    }
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Started);
    let folder = tempfile::tempdir().unwrap();
    let deadline = Instant::now() + PATIENCE;
    let until = |what: &str, done: &dyn Fn() -> bool| {
        while !done() {
            assert!(Instant::now() < deadline, "{what}: {:?}", waiting.listed());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let runtime = Arc::clone(
        waiting.host.lock_sessions()[&waiting.session]
            .runtime
            .as_ref()
            .unwrap(),
    );
    until("the shell is ready", &|| {
        runtime.text().is_ok_and(|text| text.ends_with('>'))
    });
    let told = folder.path().join("program");
    let leave = format!(
        "(Start-Process ping -ArgumentList '-n 120 127.0.0.1' -WindowStyle Hidden -PassThru).Id | Set-Content '{}'\r",
        told.display()
    );
    waiting.types(leave.as_bytes());
    until("the program runs", &|| {
        std::fs::read_to_string(&told).is_ok_and(|pid| pid.ends_with('\n'))
    });
    waiting.types(b"exit\r");
    until("the shell ends before its program", &|| {
        let listed = waiting.listed();
        !listed.live && listed.descendants_unresolved > 0
    });
    assert!(waiting.listed().pending_launch);
    let program = std::fs::read_to_string(&told).unwrap();
    let program = crate::process::ProcessIdentity::capture(program.trim().parse().unwrap());
    let lived = program.is_provably_live();
    let plain = waiting.host.request_shutdown(false);
    let survived = program.is_provably_live();
    let forced = waiting.host.request_shutdown(true);
    let ended = !program.is_provably_live();
    if !ended {
        crate::process::terminate_windows_process_tree(program.pid, Instant::now() + PATIENCE);
    }
    assert!(lived && survived, "the program outlives its shell");
    assert!(
        matches!(plain, Err(HostError::SessionsLive { .. })),
        "{plain:?}"
    );
    assert!(ended && forced.is_ok(), "{forced:?}");
    assert_eq!(waiting.restore().unwrap(), RestoreEnd::Withdrawn);
}
