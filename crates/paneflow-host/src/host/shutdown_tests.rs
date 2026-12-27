use super::tests::{shell_request, wait_until};
use super::*;
use crate::client::HostClient;
use crate::protocol::ClientHello;
use crate::server::ServerHandle;

const PATIENCE: Duration = Duration::from_secs(30);
const ONE_STOP: Duration = Duration::from_secs(1);
const LONGER_THAN_ONE_STOP: Duration = Duration::from_millis(1_500);
const LONGER_THAN_ONE_WRITE: Duration = Duration::from_millis(5_500);

#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: std::sync::Condvar,
}

impl Gate {
    fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        drop(self.changed.wait_while(state, |state| !state.1).unwrap());
    }

    fn await_held(&self) {
        let (state, waited) = self
            .changed
            .wait_timeout_while(self.state.lock().unwrap(), PATIENCE, |state| !state.0)
            .unwrap();
        drop(state);
        assert!(!waited.timed_out(), "the stop never reached the held step");
    }

    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

struct Opened(Arc<Gate>);

impl Drop for Opened {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct Served {
    home: tempfile::TempDir,
    host: Arc<SessionHost>,
    server: ServerHandle,
    session: SessionId,
}

impl Served {
    fn start() -> Self {
        Self::start_with(HostTimings {
            stop_action_budget: ONE_STOP,
            ..HostTimings::DEFAULT
        })
    }

    fn start_with(timings: HostTimings) -> Self {
        let home = tempfile::tempdir().unwrap();
        let endpoint = crate::endpoint::host_endpoint_path(home.path());
        let host = SessionHost::open(home.path(), &endpoint, timings).unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        let session = host.create(shell_request(80, 24)).unwrap().manifest.session;
        Self {
            home,
            host,
            server,
            session,
        }
    }

    fn client(&self) -> HostClient {
        HostClient::connect(self.server.endpoint(), &ClientHello::local("shutdown-test")).unwrap()
    }

    fn stop_in_background(
        &self,
    ) -> std::thread::JoinHandle<Result<Value, crate::client::HostClientError>> {
        let mut client = self.client();
        std::thread::spawn(move || {
            client.call_within(
                "host.shutdown",
                json!({"force": true, "save": true}),
                PATIENCE * 3,
            )
        })
    }

    fn hold_at(&self, held: Barrier) -> (Arc<Gate>, Opened) {
        let gate = Arc::new(Gate::default());
        let step = Arc::clone(&gate);
        self.host.set_barrier(Arc::new(move |point| {
            if point == held {
                step.hold();
            }
        }));
        (Arc::clone(&gate), Opened(gate))
    }

    fn hold_the_writer(&self) -> (Arc<Gate>, Opened) {
        let gate = Arc::new(Gate::default());
        let step = Arc::clone(&gate);
        self.host.persistence.spawn_exclusive(move || {
            step.hold();
            Ok(())
        });
        (Arc::clone(&gate), Opened(gate))
    }

    fn assert_a_kill_now_loses_nothing(&self) {
        let survivor = tempfile::tempdir().unwrap();
        for folder in [
            paneflow_home::host_sessions_dir_in,
            paneflow_home::host_session_data_root_in,
        ] {
            copy_folder(&folder(self.home.path()), &folder(survivor.path()));
        }
        let next = SessionHost::open(
            survivor.path(),
            Path::new("after-a-kill"),
            HostTimings::DEFAULT,
        )
        .unwrap();
        let found = next.inspect(&self.session).unwrap();
        assert!(!found.live && !found.owned, "{found:?}");
        let restored = next
            .restart(&self.session, Some(found.manifest.generation))
            .unwrap();
        assert!(restored.live, "{restored:?}");
        next.request_shutdown(true).unwrap();
    }

    fn assert_stopped_and_saved(self) {
        assert!(
            wait_until(PATIENCE, || HostClient::connect(
                self.server.endpoint(),
                &ClientHello::local("shutdown-test")
            )
            .is_err()),
            "the server still answers after a confirmed stop"
        );
        assert!(self.host.owned_sessions().is_empty());
        let stored = read_manifest(&crate::manifest::manifest_path(
            self.home.path(),
            &self.session,
        ))
        .unwrap();
        assert!(
            matches!(stored.lifecycle, SessionLifecycle::Exited { .. }),
            "{stored:?}"
        );
        assert!(stored.final_output.is_some(), "{stored:?}");
    }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else if !entry.file_name().to_string_lossy().contains(".tmp.") {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn a_stop_outlasts_a_held(
    hold: impl FnOnce(&Served) -> (Arc<Gate>, Opened),
    held_for: Duration,
    live: bool,
) {
    let served = Served::start();
    let (gate, opened) = hold(&served);
    let stop = served.stop_in_background();
    gate.await_held();
    std::thread::sleep(held_for);
    assert_eq!(served.host.inspect(&served.session).unwrap().live, live);
    served.assert_a_kill_now_loses_nothing();
    drop(opened);
    let stopped = stop.join().unwrap();
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|reply| reply["stopping"] == true),
        "{stopped:?}"
    );
    served.assert_stopped_and_saved();
}

#[test]
fn a_stop_waits_for_a_slow_layout_save_with_every_pane_still_running() {
    a_stop_outlasts_a_held(
        |served| served.hold_at(Barrier::ShutdownSave),
        LONGER_THAN_ONE_STOP,
        true,
    );
}

#[test]
fn a_stop_waits_for_slow_records_with_every_pane_still_running() {
    a_stop_outlasts_a_held(Served::hold_the_writer, LONGER_THAN_ONE_WRITE, true);
}

#[test]
fn a_stop_waits_for_a_pane_that_is_slow_to_end() {
    a_stop_outlasts_a_held(
        |served| served.hold_at(Barrier::StopCommit),
        LONGER_THAN_ONE_STOP,
        false,
    );
}

#[test]
fn a_stop_waits_for_a_slow_final_output() {
    a_stop_outlasts_a_held(
        |served| served.hold_at(Barrier::FinalOutput),
        LONGER_THAN_ONE_STOP,
        false,
    );
}

#[test]
fn a_stop_waits_for_slow_final_records() {
    let served = Served::start();
    let gate = Arc::new(Gate::default());
    let step = Arc::clone(&gate);
    let opened = Opened(Arc::clone(&gate));
    let weak = Arc::downgrade(&served.host);
    served.host.set_barrier(Arc::new(move |point| {
        if point == Barrier::StopCommit
            && let Some(host) = weak.upgrade()
        {
            let step = Arc::clone(&step);
            host.persistence.spawn_exclusive(move || {
                step.hold();
                Ok(())
            });
        }
    }));
    let stop = served.stop_in_background();
    gate.await_held();
    std::thread::sleep(LONGER_THAN_ONE_STOP);
    served.assert_a_kill_now_loses_nothing();
    drop(opened);
    let stopped = stop.join().unwrap();
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|reply| reply["stopping"] == true),
        "{stopped:?}"
    );
    served.assert_stopped_and_saved();
}

#[test]
fn a_stop_goes_on_once_the_program_whose_output_it_awaits_is_removed() {
    let served = Served::start();
    let (gate, _opened) = served.hold_at(Barrier::FinalOutput);
    let typed = b"exit\r".to_vec();
    served.host.input(&served.session, None, typed).unwrap();
    gate.await_held();
    let stop = served.stop_in_background();
    assert!(wait_until(PATIENCE, || {
        served
            .host
            .shutdown_step()
            .is_some_and(|step| step.starts_with("saving the final output"))
    }));
    served.host.remove(&served.session).unwrap();
    let stopped = stop.join().unwrap();
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|reply| reply["stopping"] == true),
        "{stopped:?}"
    );
}

#[test]
fn a_stop_waits_for_a_pane_that_is_still_starting() {
    let served = Served::start();
    let (gate, opened) = served.hold_at(Barrier::LaunchCommit);
    let creating = Arc::clone(&served.host);
    let launch = std::thread::spawn(move || creating.create(shell_request(80, 24)));
    gate.await_held();
    let stop = served.stop_in_background();
    assert!(wait_until(PATIENCE, || served.host.is_shutting_down()));
    std::thread::sleep(Duration::from_millis(300));
    drop(opened);
    let stopped = stop.join().unwrap();
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|reply| reply["stopping"] == true),
        "{stopped:?}"
    );
    let _ = launch.join().unwrap();
    served.assert_stopped_and_saved();
}

#[test]
fn a_stop_during_the_start_of_a_program_that_ended_by_itself_is_confirmed() {
    let served = Served::start();
    let (gate, opened) = served.hold_at(Barrier::StartAwaited);
    let mut request = shell_request(80, 24);
    #[cfg(windows)]
    request.args.extend(["/C".into(), "exit".into()]);
    #[cfg(unix)]
    request.args.extend(["-c".into(), "exit".into()]);
    let creating = Arc::clone(&served.host);
    let launch = std::thread::spawn(move || creating.create(request));
    gate.await_held();
    assert!(wait_until(PATIENCE, || served.host.list(None).iter().any(
        |row| matches!(row.manifest.lifecycle, SessionLifecycle::Exited { .. })
    )));
    let stop = served.stop_in_background();
    assert!(wait_until(PATIENCE, || served
        .host
        .lock_sessions()
        .values()
        .all(|record| record
            .launch
            .as_ref()
            .is_none_or(|launch| launch.cancelled.is_some()))
        && served.host.is_shutting_down()));
    drop(opened);
    let stopped = stop.join().unwrap();
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|reply| reply["stopping"] == true),
        "{stopped:?}"
    );
    let ended = launch.join().unwrap().unwrap();
    assert!(
        matches!(ended.manifest.lifecycle, SessionLifecycle::Exited { .. }),
        "{ended:?}"
    );
    served.assert_stopped_and_saved();
}

#[test]
fn an_idle_stop_counts_a_pane_that_is_still_starting() {
    let served = Served::start();
    for session in served.host.owned_sessions() {
        served.host.stop(&session.manifest.session, None).unwrap();
    }
    let (gate, opened) = served.hold_at(Barrier::LaunchCommit);
    let creating = Arc::clone(&served.host);
    let launch = std::thread::spawn(move || creating.create(shell_request(80, 24)));
    gate.await_held();
    let refused = crate::server::stop_if_idle(&served.host, 0);
    assert!(
        matches!(refused, Err(HostError::InUse { programs: 1, .. })),
        "{refused:?}"
    );
    assert!(!served.host.is_shutting_down());
    drop(opened);
    launch.join().unwrap().unwrap();
    assert_eq!(served.host.owned_sessions().len(), 1);
}

#[test]
fn an_idle_stop_that_closed_the_door_starts_no_program_and_admits_no_client() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = crate::endpoint::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
    let server = crate::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
    let (tried, outcome) = std::sync::mpsc::channel();
    let weak = Arc::downgrade(&host);
    let reached = endpoint.clone();
    host.set_barrier(Arc::new(move |point| {
        if point == Barrier::ShutdownSnapshot
            && let Some(host) = weak.upgrade()
        {
            let created = host.create(shell_request(80, 24)).map(|_| ());
            let answer = paneflow_wire::client::call_once(
                reached.as_path(),
                &serde_json::json!({
                    "api_revision": 1,
                    "method": "server.status",
                    "payload": {},
                }),
                PATIENCE,
            )
            .unwrap();
            let _ = tried.send((created, answer.json().unwrap()));
        }
    }));
    crate::server::stop_if_idle(&host, 0).unwrap();
    let (created, answer) = outcome.recv().unwrap();
    assert!(
        matches!(created, Err(HostError::ShuttingDown)),
        "{created:?}"
    );
    assert_eq!(answer["error"]["code"], "conflict", "{answer}");
    assert_eq!(
        answer["error"]["data"]["reason"], "shutting_down",
        "{answer}"
    );
    server.stop().unwrap();
}

#[test]
fn a_second_stop_joins_the_one_under_way() {
    let served = Served::start();
    let (gate, opened) = served.hold_at(Barrier::StopCommit);
    let first = served.stop_in_background();
    gate.await_held();
    let joining = Arc::clone(&served.host);
    let second = std::thread::spawn(move || joining.request_shutdown(true));
    std::thread::sleep(Duration::from_millis(300));
    drop(opened);
    let stopped = first.join().unwrap();
    assert!(stopped.is_ok(), "{stopped:?}");
    let joined = second.join().unwrap();
    assert!(joined.is_ok(), "{joined:?}");
    served.assert_stopped_and_saved();
}

static REPORTED_STEPS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[test]
fn a_stop_command_follows_a_slow_stop_to_its_end_and_reports_its_step() {
    let served = Served::start();
    let (gate, opened) = served.hold_at(Barrier::StopCommit);
    let home = served.home.path().to_path_buf();
    let endpoint = served.server.endpoint().to_path_buf();
    let stop = std::thread::spawn(move || {
        crate::bootstrap::stop_incompatible_host(&home, &endpoint, |step| {
            REPORTED_STEPS.lock().unwrap().push(step.to_string());
        })
    });
    gate.await_held();
    std::thread::sleep(crate::protocol::REQUEST_DEADLINE + Duration::from_millis(500));
    drop(opened);
    let Served {
        home: _home,
        host,
        server: _server,
        session,
    } = served;
    drop(host);
    let stopped = stop.join().unwrap();
    assert_eq!(stopped, Ok(()));
    let steps = REPORTED_STEPS.lock().unwrap();
    assert!(
        steps
            .iter()
            .any(|step| step.starts_with(&format!("waiting for session {session} (process"))),
        "{steps:?}"
    );
}

#[cfg(windows)]
#[test]
fn a_stop_ends_a_program_born_while_the_others_were_being_killed() {
    let home = tempfile::tempdir().unwrap();
    let born = home.path().join("born");
    let go = home.path().join("go");
    let ready = home.path().join("ready");
    let late = home.path().join("late.vbs");
    let parent = home.path().join("parent.vbs");
    let touch = |path: &Path| {
        format!(
            "CreateObject(\"Scripting.FileSystemObject\").CreateTextFile \"{}\"\r\n",
            path.display()
        )
    };
    std::fs::write(&late, format!("{}WScript.Sleep 60000\r\n", touch(&born))).unwrap();
    std::fs::write(
        &parent,
        format!(
            "{}Do Until CreateObject(\"Scripting.FileSystemObject\").FileExists(\"{}\")\r\nWScript.Sleep 10\r\nLoop\r\nCreateObject(\"WScript.Shell\").Run \"wscript //B \"\"{}\"\"\", 0, False\r\nWScript.Sleep 60000\r\n",
            touch(&ready),
            go.display(),
            late.display()
        ),
    )
    .unwrap();
    let host =
        SessionHost::open(home.path(), Path::new("late-birth"), HostTimings::DEFAULT).unwrap();
    let mut request = shell_request(80, 24);
    request.args = vec![
        "/D".into(),
        "/C".into(),
        format!("wscript //B {}", parent.display()),
    ];
    let session = host.create(request).unwrap().manifest.session;
    assert!(wait_until(PATIENCE, || ready.exists()), "the pane runs");
    let runtime = host.lock_sessions()[&session].runtime.clone().unwrap();
    let seen = born.clone();
    runtime.before_termination(move || {
        std::fs::write(&go, b"").unwrap();
        wait_until(PATIENCE, || seen.exists());
    });
    drop(runtime);
    let stopped = host.request_shutdown(true);
    assert!(born.exists(), "the program started during the kill");
    assert!(
        stopped
            .as_ref()
            .is_ok_and(|report| report.unresolved.is_empty()),
        "{stopped:?}"
    );
    assert!(host.owned_sessions().is_empty());
}

#[test]
fn a_stop_that_cannot_save_in_time_stops_nothing_and_can_be_retried() {
    let served = Served::start_with(HostTimings {
        shutdown_budget: ONE_STOP,
        ..HostTimings::DEFAULT
    });
    let (gate, opened) = served.hold_the_writer();
    gate.await_held();
    let refused = served
        .stop_in_background()
        .join()
        .unwrap()
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Nothing was stopped"), "{refused}");
    assert!(refused.contains("stop the server again"), "{refused}");
    assert!(served.host.inspect(&served.session).unwrap().live);
    drop(opened);
    assert!(wait_until(PATIENCE, || served
        .stop_in_background()
        .join()
        .unwrap()
        .is_ok()));
    served.assert_stopped_and_saved();
}

#[test]
fn a_blocked_stop_names_the_session_and_its_process_and_can_be_retried() {
    let served = Served::start_with(HostTimings {
        shutdown_budget: ONE_STOP,
        ..HostTimings::DEFAULT
    });
    let process = served
        .host
        .inspect(&served.session)
        .unwrap()
        .manifest
        .process
        .unwrap();
    let (gate, opened) = served.hold_at(Barrier::StopCommit);
    let stop = served.stop_in_background();
    gate.await_held();
    let named = format!("session {} (process {})", served.session, process.pid);
    let status = served.client().call("host.status", json!({})).unwrap();
    assert_eq!(status["stopping"], format!("waiting for {named} to end"));
    let refused = stop.join().unwrap().unwrap_err().to_string();
    for part in [
        served.session.as_str(),
        &format!("process {}", process.pid),
        "The server is still running",
        "stop the server again",
    ] {
        assert!(refused.contains(part), "{refused}");
    }
    let status = served.client().call("host.status", json!({})).unwrap();
    assert_eq!(status["stopping"], Value::Null);
    drop(opened);
    assert!(wait_until(PATIENCE, || served
        .stop_in_background()
        .join()
        .unwrap()
        .is_ok()));
    served.assert_stopped_and_saved();
}

#[test]
fn a_slow_save_leaves_the_stop_its_whole_time() {
    const SAVE: Duration = Duration::from_secs(2);
    const END: Duration = Duration::from_millis(1_500);
    let served = Served::start_with(HostTimings {
        shutdown_budget: Duration::from_secs(3),
        ..HostTimings::DEFAULT
    });
    served.host.set_barrier(Arc::new(|point| match point {
        Barrier::ShutdownSave => std::thread::sleep(SAVE),
        Barrier::StopCommit => std::thread::sleep(END),
        _ => {}
    }));
    let stopped = served.stop_in_background().join().unwrap();
    assert!(stopped.is_ok(), "{stopped:?}");
    served.assert_stopped_and_saved();
}

fn start_in_background(
    home: &Path,
) -> std::thread::JoinHandle<Result<bool, crate::bootstrap::BootstrapError>> {
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        crate::bootstrap::ensure_host_with(
            &home,
            "opened-during-a-stop",
            crate::bootstrap::HostLifetime::OutlivesCaller,
            || {
                Err(crate::bootstrap::BootstrapError::Prepare(
                    "a new server is needed".into(),
                ))
            },
        )
        .map(|adoption| adoption.started)
    })
}

#[test]
fn an_app_opened_during_a_slow_stop_waits_for_it_and_needs_a_new_server() {
    let served = Served::start();
    let (gate, opened) = served.hold_at(Barrier::StopCommit);
    let stop = served.stop_in_background();
    gate.await_held();
    let start = start_in_background(served.home.path());
    std::thread::sleep(LONGER_THAN_ONE_STOP);
    drop(opened);
    let stopped = stop.join().unwrap();
    assert!(stopped.is_ok(), "{stopped:?}");
    let Served {
        home: _home,
        host,
        server: _server,
        ..
    } = served;
    drop(host);
    let started = start.join().unwrap();
    assert!(
        started
            .as_ref()
            .is_err_and(|error| error.to_string().contains("a new server is needed")),
        "{started:?}"
    );
}

#[test]
fn an_app_opened_during_a_stop_that_fails_joins_the_server_that_stays() {
    let served = Served::start_with(HostTimings {
        shutdown_budget: ONE_STOP,
        ..HostTimings::DEFAULT
    });
    let (gate, opened) = served.hold_at(Barrier::StopCommit);
    let stop = served.stop_in_background();
    gate.await_held();
    let start = start_in_background(served.home.path());
    assert!(stop.join().unwrap().is_err());
    let started = start.join().unwrap();
    assert!(matches!(started, Ok(false)), "{started:?}");
    drop(opened);
    assert!(wait_until(PATIENCE, || served
        .stop_in_background()
        .join()
        .unwrap()
        .is_ok()));
}
