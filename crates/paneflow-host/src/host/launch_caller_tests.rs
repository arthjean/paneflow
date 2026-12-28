use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::{Value, json};

use super::tests::{IMPATIENT_WITH_THE_DISK, shell_request, slow_disk, wait_until};
use super::*;
use crate::HostClient;
use crate::protocol::ClientHello;
use crate::server::ServerHandle;

const PATIENCE: Duration = Duration::from_secs(60);

struct Served {
    _home: tempfile::TempDir,
    host: Arc<SessionHost>,
    server: Option<ServerHandle>,
}

impl Served {
    fn start() -> Self {
        Self::start_with(HostTimings::default())
    }

    fn that_answers_before_a_launch_ends() -> Self {
        Self::start_with(HostTimings {
            launch_response_budget: Duration::ZERO,
            ..HostTimings::default()
        })
    }

    fn that_waits_for_every_launch() -> Self {
        Self::start_with(HostTimings {
            launch_response_budget: PATIENCE,
            ..HostTimings::default()
        })
    }

    fn start_with(timings: HostTimings) -> Self {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = SessionHost::open(home.path(), &endpoint, timings).unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        Self {
            _home: home,
            host,
            server: Some(server),
        }
    }

    fn client(&self, hello: &ClientHello) -> HostClient {
        HostClient::connect(self.server.as_ref().unwrap().endpoint(), hello).unwrap()
    }

    fn outsider(&self) -> HostClient {
        self.client(&ClientHello::control("outside-caller"))
    }

    fn connection_kept_when_refused(&self) -> paneflow_wire::client::Control {
        self.connection_at(1, None)
    }

    fn connection_at(&self, revision: u32, token: Option<&str>) -> paneflow_wire::client::Control {
        let hello = paneflow_wire::client::hello(revision, 1, token);
        let endpoint = self.server.as_ref().unwrap().endpoint();
        match paneflow_wire::client::Control::open(endpoint, &hello, PATIENCE).unwrap() {
            paneflow_wire::client::Opened::Welcome(control) => *control,
            _ => panic!("the host endpoint did not welcome a control client"),
        }
    }

    fn create(&self, request: CreateSession) -> impl FnOnce() + Send + 'static {
        let host = Arc::clone(&self.host);
        move || {
            let _ = host.create(request);
        }
    }

    fn hold_every_launch(&self) -> Sender<()> {
        let (release, released) = channel::<()>();
        let released = Mutex::new(released);
        self.host.set_barrier(Arc::new(move |now_at| {
            if now_at == Barrier::ChildNotStarted {
                let _ = released.lock().unwrap().recv();
            }
        }));
        release
    }

    fn only_session(&self) -> SessionId {
        let known = self.host.list(None);
        assert_eq!(known.len(), 1, "{known:?}");
        known[0].manifest.session.clone()
    }

    fn hold_at(&self, point: Barrier, launch: impl FnOnce() + Send + 'static) -> HeldLaunch {
        let (reached, at_point) = channel();
        let (release, released) = channel::<()>();
        let gate = Mutex::new(Some((reached, released)));
        self.host.set_barrier(Arc::new(move |now_at| {
            if now_at != point {
                return;
            }
            let held: Option<(Sender<()>, Receiver<()>)> = gate.lock().unwrap().take();
            if let Some((reached, released)) = held {
                let _ = reached.send(());
                let _ = released.recv();
            }
        }));
        let launching = std::thread::spawn(launch);
        at_point.recv_timeout(PATIENCE).unwrap();
        HeldLaunch { release, launching }
    }

    fn release(&self, held: HeldLaunch, session: &SessionId) {
        held.release.send(()).unwrap();
        held.launching.join().unwrap();
        assert!(wait_until(PATIENCE, || self.is_live(session)));
    }

    fn is_live(&self, session: &SessionId) -> bool {
        self.host
            .inspect(session)
            .is_ok_and(|summary| summary.live && !summary.pending_launch)
    }

    fn is_pending(&self, session: &SessionId) -> bool {
        self.host.inspect(session).unwrap().pending_launch
    }

    fn unrecorded_leader(&self, session: &SessionId) -> (u32, u64) {
        let sessions = self.host.lock_sessions();
        let launch = sessions[session].launch.as_ref().unwrap();
        let leader = launch
            .child
            .leader()
            .expect("the launch knows its process before it is recorded");
        (leader.pid, leader.started_at)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.host.request_shutdown(true);
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
    }
}

struct HeldLaunch {
    release: Sender<()>,
    launching: std::thread::JoinHandle<()>,
}

fn named_shell() -> (SessionId, CreateSession) {
    let session = SessionId::new();
    let request = CreateSession {
        session: Some(session.clone()),
        ..shell_request(80, 24)
    };
    (session, request)
}

fn shell_that_may_have_started_any_caller() -> (SessionId, CreateSession) {
    let (session, mut request) = named_shell();
    request
        .env
        .insert("PANEFLOW_TEST_CHILD_START_UNDATED".into(), "1".into());
    (session, request)
}

#[test]
fn a_window_is_told_that_a_pane_is_still_launching_until_its_program_runs() {
    let served = Served::start();
    let (session, request) = named_shell();
    let held = served.hold_at(Barrier::ChildNotStarted, served.create(request));
    let mut window = served.client(&ClientHello::local("paneflow-window"));
    let inspect = |window: &mut HostClient| {
        window
            .call("session.inspect", json!({"session": session}))
            .unwrap()
    };
    let sent = inspect(&mut window);
    assert_eq!(sent["pending_launch"], true, "{sent}");
    let summary: SessionSummary = serde_json::from_value(sent).unwrap();
    assert!(!summary.live);
    assert!(
        summary.owns_process(),
        "the window must not take a launching pane for an ended one"
    );
    let listed = window.list(None).unwrap();
    assert_eq!(listed[0].reconnection, SessionReconnection::Starting);
    served.release(held, &session);
    let sent = inspect(&mut window);
    assert!(sent.get("pending_launch").is_none(), "{sent}");
    assert_eq!(sent["live"], true, "{sent}");
}

fn whoami(client: &mut HostClient) -> Value {
    client.call("system.whoami", json!({})).unwrap()
}

fn classify(client: &mut HostClient, (pid, started_at): (u32, u64)) -> Value {
    client
        .call(
            "peer.classify",
            json!({"pid": pid, "started_at": started_at}),
        )
        .unwrap()
}

struct Program(std::process::Child);

impl Program {
    fn start() -> Self {
        #[cfg(windows)]
        let (program, args) = ("ping.exe", vec!["-n", "120", "127.0.0.1"]);
        #[cfg(unix)]
        let (program, args) = ("sleep", vec!["120"]);
        Self(
            std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn identity(&self) -> (u32, u64) {
        let pid = self.0.id();
        (pid, paneflow_peer::process_start_time(pid).unwrap())
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_launch_whose_process_does_not_exist_yet_delays_no_caller() {
    let served = Served::start();
    let neighbor = served.host.create(shell_request(80, 24)).unwrap().manifest;
    let neighbor_shell = neighbor.process.unwrap();
    let (slow, request) = named_shell();
    let held = served.hold_at(Barrier::ChildNotStarted, served.create(request));

    let mut outsider = served.outsider();
    assert_eq!(whoami(&mut outsider)["principal"], "external");
    let mut window = served.client(&ClientHello::local("paneflow-desktop"));
    assert_eq!(whoami(&mut window)["principal"], "window");
    let typed_since = Program::start();
    assert_eq!(
        classify(&mut outsider, typed_since.identity()),
        json!({"in_pane": false})
    );
    let placed = classify(
        &mut outsider,
        (neighbor_shell.pid, neighbor_shell.started_at.unwrap()),
    );
    assert_eq!(placed["session"], neighbor.session.as_str(), "{placed}");
    assert!(served.is_pending(&slow));
    served.release(held, &slow);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_program_older_than_a_pane_that_is_slow_to_start_is_answered_without_waiting_for_it() {
    let served = Served::start();
    std::thread::sleep(Duration::from_secs(2));
    let (starting, request) = named_shell();
    let held = served.hold_at(Barrier::ChildStarting, served.create(request));

    let mut caller = served.connection_kept_when_refused();
    let answered = caller.call("host.status", json!({})).unwrap();
    assert!(answered["payload"]["resources"].is_object(), "{answered}");
    let younger = Program::start();
    let doubtful = classify(&mut served.outsider(), younger.identity());
    assert!(doubtful["unverified"].is_string(), "{doubtful}");
    let (pid, started_at) = younger.identity();
    let made_older = classify(&mut served.outsider(), (pid, started_at / 2));
    assert_eq!(made_older, json!({"in_pane": false, "stale": true}));
    assert!(served.is_pending(&starting));
    served.release(held, &starting);
}

#[test]
fn a_caller_refused_while_a_pane_process_is_being_created_is_placed_once_the_doubt_is_gone() {
    let served = Served::start();
    let (starting, request) = shell_that_may_have_started_any_caller();
    let held = served.hold_at(Barrier::ChildStarting, served.create(request));

    let mut caller = served.connection_kept_when_refused();
    let doubtful = caller.call("system.whoami", json!({})).unwrap();
    assert_eq!(doubtful["payload"]["principal"], "unverified", "{doubtful}");
    let refused = caller.call("host.status", json!({})).unwrap();
    assert_eq!(refused["error"]["code"], "refused", "{refused}");
    assert_eq!(
        refused["error"]["data"]["placed_again_on_the_next_call"], true,
        "{refused}"
    );

    served.release(held, &starting);
    let placed = caller.call("system.whoami", json!({})).unwrap();
    assert_eq!(placed["payload"], json!({"principal": "external"}));
    let answered = caller.call("host.status", json!({})).unwrap();
    assert!(answered["payload"]["resources"].is_object(), "{answered}");
}

#[test]
fn a_process_whose_launch_is_not_recorded_yet_is_never_outside_and_delays_nobody_else() {
    let served = Served::start();
    let (starting, request) = named_shell();
    let held = served.hold_at(Barrier::LaunchCommit, served.create(request));
    let shell = served.unrecorded_leader(&starting);

    let mut outsider = served.outsider();
    assert_eq!(whoami(&mut outsider)["principal"], "external");
    let unrecorded = classify(&mut outsider, shell);
    assert!(unrecorded["unverified"].is_string(), "{unrecorded}");
    let believed_outside = served.host.place_peer(
        shell.0,
        shell.1,
        PEER_LAUNCH_SETTLE_DEADLINE,
        Acquaintance::AlreadyPlacedOutside,
    );
    assert!(
        matches!(
            believed_outside.membership,
            paneflow_peer::Membership::Unverified { .. }
        ),
        "{:?}",
        believed_outside.membership
    );
    assert!(believed_outside.undecided);
    let another_process_with_its_id = classify(&mut outsider, (shell.0, shell.1 + 1));
    assert_eq!(another_process_with_its_id["stale"], true);
    assert!(served.is_pending(&starting));

    served.release(held, &starting);
    let recorded = classify(&mut outsider, shell);
    assert_eq!(recorded["session"], starting.as_str(), "{recorded}");
}

#[test]
fn a_caller_is_placed_when_its_own_launch_is_recorded_while_another_stays_in_doubt() {
    let served = Served::start();
    let (own, request) = named_shell();
    let own_launch = served.hold_at(Barrier::LaunchCommit, served.create(request));
    let shell = served.unrecorded_leader(&own);
    let (stuck, request) = shell_that_may_have_started_any_caller();
    let stuck_launch = served.hold_at(Barrier::ChildStarting, served.create(request));

    let host = Arc::clone(&served.host);
    let (answer, answered) = channel();
    let undecided = served.hold_at(Barrier::CallerUndecided, move || {
        let _ = answer.send(host.classify_peer_within(shell.0, shell.1, PATIENCE));
    });
    served.release(own_launch, &own);
    undecided.release.send(()).unwrap();
    undecided.launching.join().unwrap();
    assert_eq!(
        answered.recv().unwrap(),
        paneflow_peer::Membership::Pane {
            session: own.to_string(),
            workspace: None,
        }
    );
    assert!(served.is_pending(&stuck));
    served.release(stuck_launch, &stuck);
}

#[test]
fn a_program_left_by_the_previous_run_of_a_pane_is_not_outside_while_that_pane_restarts() {
    let served = Served::start();
    let session = served
        .host
        .create(shell_request(80, 24))
        .unwrap()
        .manifest
        .session;
    served.host.stop(&session, None).unwrap();
    let survivor = Program::start();
    {
        let sessions = served.host.lock_sessions();
        let mut manifest = sessions[&session].manifest.lock().unwrap();
        manifest.process = Some(crate::process::ProcessIdentity::capture(survivor.0.id()));
        manifest.process_session = None;
    }
    let restarting = (Arc::clone(&served.host), session.clone());
    let held = served.hold_at(Barrier::ChildNotStarted, move || {
        let _ = restarting.0.restart(&restarting.1, None);
    });

    let placed = classify(&mut served.outsider(), survivor.identity());
    assert_eq!(placed["session"], session.as_str(), "{placed}");
    assert!(served.is_pending(&session));
    served.release(held, &session);
}

fn shell_to_create() -> Value {
    serde_json::to_value(shell_request(80, 24)).unwrap()
}

fn assert_still_starting(answer: &Value) -> SessionId {
    assert_eq!(answer["pending_launch"], true, "{answer}");
    assert_eq!(answer["live"], false, "{answer}");
    SessionId::parse(answer["session"].as_str().unwrap()).unwrap()
}

#[test]
fn a_create_that_outlasts_its_answer_names_the_session_to_follow_until_it_runs() {
    let served = Served::that_answers_before_a_launch_ends();
    let release = served.hold_every_launch();
    let mut caller = served.outsider();
    let answer = caller.call("session.create", shell_to_create()).unwrap();
    let session = assert_still_starting(&answer);
    assert_eq!(served.only_session(), session);
    drop(release);
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
}

#[test]
fn a_restart_that_outlasts_its_answer_names_the_generation_that_starts() {
    let served = Served::that_answers_before_a_launch_ends();
    let mut caller = served.outsider();
    let created = caller.call("session.create", shell_to_create()).unwrap();
    let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
    served.host.stop(&session, None).unwrap();

    let release = served.hold_every_launch();
    let restart = json!({"session": session});
    let answer = caller.call("session.restart", restart.clone()).unwrap();
    assert_eq!(assert_still_starting(&answer), session);
    assert_eq!(answer["generation"], 2);
    let again = caller.call("session.restart", restart).unwrap_err();
    assert_eq!(again.code(), Some(crate::protocol::ERR_LAUNCH_PENDING));
    drop(release);
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
    let running = served.host.inspect(&session).unwrap();
    assert_eq!(running.manifest.generation.get(), 2);
}

#[test]
fn a_launch_that_fails_after_its_answer_gives_its_reason_to_the_caller_that_follows_it() {
    let served = Served::that_answers_before_a_launch_ends();
    let release = served.hold_every_launch();
    let mut caller = served.outsider();
    let missing = json!({"shell": "paneflow-no-such-program", "cwd": std::env::temp_dir()});
    let answer = caller.call("session.create", missing.clone()).unwrap();
    let session = assert_still_starting(&answer);
    drop(release);
    let mut followed = Value::Null;
    assert!(wait_until(PATIENCE, || {
        followed = caller
            .call("session.inspect", json!({"session": session}))
            .unwrap();
        followed["pending_launch"].is_null()
    }));
    assert_eq!(followed["lifecycle"]["state"], "failed", "{followed}");
    let reason = followed["lifecycle"]["reason"].as_str().unwrap();
    assert!(reason.contains("paneflow-no-such-program"), "{followed}");

    let patient = Served::that_waits_for_every_launch();
    let mut caller = patient.connection_at(paneflow_api::history::API_REVISION, None);
    let refused = caller.call("session.create", missing).unwrap();
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("paneflow-no-such-program"), "{refused}");
}

#[test]
fn a_create_whose_program_cannot_start_leaves_one_session_however_often_it_is_repeated() {
    let served = Served::that_waits_for_every_launch();
    let mut caller = served.connection_at(paneflow_api::history::API_REVISION, None);
    let mut create = |key: &str| {
        let missing = json!({
            "shell": "paneflow-no-such-program",
            "cwd": std::env::temp_dir(),
            "idempotency_key": key,
        });
        caller.call("session.create", missing).unwrap()["error"].clone()
    };
    let refused = create("one terminal");
    let session = served.only_session();
    assert_eq!(create("one terminal"), refused);
    assert_eq!(served.only_session(), session);
    assert_eq!(
        refused["data"],
        json!({"reason": "launch_failed", "session": session}),
        "{refused}"
    );
    assert_ne!(create("another terminal"), refused);
    assert_eq!(served.host.list(None).len(), 2);
}

#[test]
fn an_older_client_is_still_refused_a_slow_launch_and_told_which_session_to_follow() {
    let served = Served::that_answers_before_a_launch_ends();
    let release = served.hold_every_launch();
    let before = paneflow_api::history::PENDING_LAUNCHES_REVISION - 1;
    let mut older = served.connection_at(before, None);
    let refused = older.call("session.create", shell_to_create()).unwrap();
    let session = served.only_session();
    assert_eq!(refused["error"]["code"], "conflict", "{refused}");
    assert_eq!(
        refused["error"]["data"],
        json!({"reason": "launch_pending", "session": session})
    );
    drop(release);
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
}

#[test]
fn an_older_client_is_told_which_session_to_follow_while_the_disk_is_slow() {
    let served = Served::start_with(IMPATIENT_WITH_THE_DISK);
    let release = slow_disk(&served.host, || {});
    let before = paneflow_api::history::PENDING_LAUNCHES_REVISION - 1;
    let mut older = served.connection_at(before, None);
    let refused = older.call("session.create", shell_to_create()).unwrap();
    let session = served.only_session();
    assert_eq!(
        refused["error"]["data"],
        json!({"reason": "launch_pending", "session": session}),
        "{refused}"
    );
    release.send(()).unwrap();
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
}

#[test]
fn a_create_sent_again_after_a_cut_while_it_launches_gives_the_one_session() {
    let served = Served::start();
    let release = served.hold_every_launch();
    let revision = paneflow_api::history::API_REVISION;
    let mut request = shell_to_create();
    request["idempotency_key"] = json!("one terminal");
    let mut caller = served.connection_at(revision, None);
    caller
        .send_request("session.create", request.clone())
        .unwrap();
    assert!(wait_until(PATIENCE, || !served.host.list(None).is_empty()));
    let token = caller.reconnect_token().to_string();
    caller.into_socket().drop_without_close();

    let mut again = served.connection_at(revision, Some(&token));
    let repeat = again.send_request("session.create", request).unwrap();
    drop(release);
    let answer = again.response(&repeat).unwrap();
    let session = served.only_session();
    assert_eq!(answer["payload"]["session"], json!(session), "{answer}");
    assert!(wait_until(PATIENCE, || served.is_live(&session)));
    assert_eq!(served.only_session(), session);
}
