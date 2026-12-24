use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::Value;

use super::tests::{shell_request, wait_until};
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
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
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
        let hello = paneflow_wire::client::hello(1, 1, None);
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

#[test]
fn a_caller_refused_while_a_pane_process_is_being_created_is_placed_once_the_doubt_is_gone() {
    let served = Served::start();
    let (starting, request) = named_shell();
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
    let (stuck, request) = named_shell();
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
