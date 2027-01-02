use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use paneflow_api::methods::host::{ClientCallError, PERFORM_ACTIONS};
use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, HostClientError};
use paneflow_wire::link::{Link, LinkError, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::app::server_restart::Outdated;

pub(crate) const APP_KIND: &str = "app";
pub(crate) const PERFORM_EVENT: &str = "client.perform";
const REPLY_METHOD: &str = "client.reply";
const REPLY_DEADLINE: Duration = Duration::from_secs(10);
const REACHABILITY_PROBE: Duration = Duration::from_secs(1);
pub(crate) const COUNTERS_METHOD: &str = "system.counters";

static LINKS: LazyLock<Mutex<HashMap<PathBuf, Link>>> = LazyLock::new(Mutex::default);

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StreamFrame {
    Frame(Value),
    Restarted(Value),
    Disconnected,
    Resumed,
}

struct Subscriber {
    id: u64,
    endpoint: PathBuf,
    method: String,
    tagged: bool,
    wake: Option<crate::app::wake::AppWake>,
    sender: Sender<StreamFrame>,
}

impl Subscriber {
    fn deliver(&self, frame: &StreamFrame) -> bool {
        let frame = match frame {
            StreamFrame::Frame(payload) if self.tagged => {
                StreamFrame::Frame(json!({"event": self.method, "payload": payload}))
            }
            other => other.clone(),
        };
        let sent = self.sender.send(frame).is_ok();
        if let Some(wake) = &self.wake {
            wake.notify();
        }
        sent
    }
}

static SUBSCRIBERS: LazyLock<Mutex<Vec<Subscriber>>> = LazyLock::new(Mutex::default);
static NEXT_SUBSCRIBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

type StreamKey = (PathBuf, String);

static STREAM_GATES: LazyLock<Mutex<HashMap<StreamKey, Arc<Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

fn stream_gate(endpoint: &Path, method: &str) -> Arc<Mutex<()>> {
    Arc::clone(
        STREAM_GATES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((endpoint.to_path_buf(), method.to_string()))
            .or_default(),
    )
}

pub(crate) struct Subscription {
    id: u64,
    endpoint: PathBuf,
    method: String,
    followed: bool,
    frames: Receiver<StreamFrame>,
}

impl Subscription {
    pub(crate) fn try_recv(&self) -> Option<StreamFrame> {
        self.frames.try_recv().ok()
    }

    pub(crate) fn recv_timeout(
        &self,
        wait: Duration,
    ) -> Result<StreamFrame, std::sync::mpsc::RecvTimeoutError> {
        self.frames.recv_timeout(wait)
    }

    pub(crate) fn recv(&self) -> Result<StreamFrame, std::sync::mpsc::RecvError> {
        self.frames.recv()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if !self.followed {
            SUBSCRIBERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|subscriber| subscriber.id != self.id);
            return;
        }
        let gate = stream_gate(&self.endpoint, &self.method);
        let _held = gate.lock().unwrap_or_else(PoisonError::into_inner);
        let mut subscribers = SUBSCRIBERS.lock().unwrap_or_else(PoisonError::into_inner);
        subscribers.retain(|subscriber| subscriber.id != self.id);
        let last = !subscribers.iter().any(|subscriber| {
            subscriber.endpoint == self.endpoint && subscriber.method == self.method
        });
        drop(subscribers);
        if !last {
            return;
        }
        let link = LINKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.endpoint)
            .cloned();
        if let Some(link) = link {
            let _ = link.unfollow(&self.method);
        }
    }
}

pub(crate) fn follow(
    endpoint: &Path,
    method: &str,
    params: Value,
) -> Result<(Value, Subscription), HostClientError> {
    let link = link(endpoint)?;
    let gate = stream_gate(endpoint, method);
    let held = gate.lock().unwrap_or_else(PoisonError::into_inner);
    let (sender, frames) = channel();
    let id = NEXT_SUBSCRIBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let shared = {
        let mut subscribers = SUBSCRIBERS.lock().unwrap_or_else(PoisonError::into_inner);
        let shared = subscribers
            .iter()
            .any(|subscriber| subscriber.endpoint == endpoint && subscriber.method == method);
        subscribers.push(Subscriber {
            id,
            endpoint: endpoint.to_path_buf(),
            method: method.to_string(),
            tagged: false,
            wake: None,
            sender,
        });
        shared
    };
    let subscription = Subscription {
        id,
        endpoint: endpoint.to_path_buf(),
        method: method.to_string(),
        followed: true,
        frames,
    };
    if shared {
        return Ok((Value::Null, subscription));
    }
    match link.follow(method, params) {
        Ok(header) => Ok((header, subscription)),
        Err(error) => {
            drop(held);
            drop(subscription);
            Err(HostClientError::Protocol(error.to_string()))
        }
    }
}

pub(crate) fn subscribe_events(
    endpoint: &Path,
    event_types: &[&str],
) -> Result<Subscription, HostClientError> {
    link(endpoint)?;
    Ok(listen(endpoint, event_types, None))
}

pub(crate) fn listen(
    endpoint: &Path,
    event_types: &[&str],
    wake: Option<crate::app::wake::AppWake>,
) -> Subscription {
    let (sender, frames) = channel();
    let id = NEXT_SUBSCRIBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    SUBSCRIBERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .extend(event_types.iter().map(|event_type| Subscriber {
            id,
            endpoint: endpoint.to_path_buf(),
            method: (*event_type).to_string(),
            tagged: true,
            wake: wake.clone(),
            sender: sender.clone(),
        }));
    Subscription {
        id,
        endpoint: endpoint.to_path_buf(),
        method: event_types.join(","),
        followed: false,
        frames,
    }
}

pub(crate) fn forward(endpoint: &Path, method: Option<&str>, frame: StreamFrame) {
    let mut reached = std::collections::HashSet::new();
    SUBSCRIBERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|subscriber| {
            subscriber.endpoint != endpoint
                || method.is_some_and(|method| subscriber.method != method)
                || !reached.insert(subscriber.id)
                || subscriber.deliver(&frame)
        });
}

pub(crate) const SERVER_CHECKED: &str = "the running server is being checked for an update";

pub(crate) fn link(endpoint: &Path) -> Result<Link, HostClientError> {
    let mut links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(link) = links.get(endpoint) {
        return Ok(link.clone());
    }
    if crate::server_update::is_checking() {
        return Err(HostClientError::Unreachable {
            endpoint: endpoint.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, SERVER_CHECKED),
        });
    }
    let hello = LinkHello::new(
        APP_KIND,
        crate::terminal::host_link::CLIENT_NAME,
        env!("CARGO_PKG_VERSION"),
    )
    .performing(PERFORM_ACTIONS.iter().map(|(action, _)| *action));
    let link =
        Link::open(endpoint, hello, answer_event).map_err(|error| refusal(endpoint, error))?;
    links.insert(endpoint.to_path_buf(), link.clone());
    Ok(link)
}

pub(crate) fn known_link(endpoint: &Path) -> Option<Link> {
    LINKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(endpoint)
        .cloned()
}

#[cfg(test)]
pub(crate) fn adopt_history_for_test(endpoint: &Path, history: paneflow_api::history::History) {
    adopt_as_for_test(endpoint, endpoint.into(), history);
}

#[cfg(test)]
pub(crate) fn adopt_for_test(endpoint: &Path, through: paneflow_wire::Endpoint) -> Link {
    adopt_as_for_test(endpoint, through, paneflow_api::history::History::shipped())
}

#[cfg(test)]
fn adopt_as_for_test(
    endpoint: &Path,
    through: paneflow_wire::Endpoint,
    history: paneflow_api::history::History,
) -> Link {
    let mut hello = LinkHello::new(
        APP_KIND,
        crate::terminal::host_link::CLIENT_NAME,
        env!("CARGO_PKG_VERSION"),
    )
    .performing(PERFORM_ACTIONS.iter().map(|(action, _)| *action));
    hello.history = history;
    let path = endpoint.to_path_buf();
    let link = Link::open(through, hello, move |link, event| {
        answer_event_at(&path, link, event)
    })
    .expect("a link through the test endpoint");
    LINKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(endpoint.to_path_buf(), link.clone());
    link
}

pub(crate) fn request(
    endpoint: &Path,
    method: &str,
    params: Value,
    deadline: Duration,
) -> Result<Value, String> {
    link(endpoint)
        .map_err(|error| error.to_string())?
        .call_once_placed(method, params, deadline)
        .map_err(|error| error.message)
}

#[cfg(test)]
pub(crate) fn forget(endpoint: &Path) {
    let removed = LINKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(endpoint);
    SUBSCRIBERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|subscriber| subscriber.endpoint != endpoint);
    if let Some(link) = removed {
        link.close();
    }
}

pub(crate) fn current_endpoint() -> Option<PathBuf> {
    crate::terminal::host_link::host_endpoint().map(|target| target.endpoint)
}

pub(crate) fn client(endpoint: &Path, hello: &ClientHello) -> Result<HostClient, HostClientError> {
    HostClient::over_control(link(endpoint)?, hello)
}

#[cfg(test)]
pub(crate) fn opened_links() -> Vec<PathBuf> {
    LINKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .cloned()
        .collect()
}

fn refusal(endpoint: &Path, error: LinkError) -> HostClientError {
    match paneflow_ipc_client::line_wire::Wire::connect_with_timeout(
        endpoint,
        1024,
        REACHABILITY_PROBE,
    ) {
        Err(source) => HostClientError::Unreachable {
            endpoint: endpoint.display().to_string(),
            source,
        },
        Ok(_) if error.is_disconnection() => HostClientError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            error.message,
        )),
        Ok(_) => HostClientError::Protocol(format!(
            "the Paneflow server on {} refused its control connection: {error}",
            endpoint.display()
        )),
    }
}

fn answer_event(link: &Link, event: LinkEvent) {
    let Some(endpoint) = link.endpoint().local_path() else {
        return;
    };
    answer_event_at(endpoint, link, event);
}

fn answer_event_at(endpoint: &Path, link: &Link, event: LinkEvent) {
    let (event_type, payload) = match event {
        LinkEvent::Event {
            event_type,
            payload,
        } => (event_type, payload),
        LinkEvent::Followed { method, header } => {
            forward(endpoint, Some(&method), StreamFrame::Restarted(header));
            return;
        }
        LinkEvent::Connected {
            resumed, revision, ..
        } => {
            if current_endpoint().as_deref() == Some(endpoint) {
                crate::app::server_restart::connected(revision, resumed);
            }
            if resumed {
                forward(endpoint, None, StreamFrame::Resumed);
            }
            return;
        }
        LinkEvent::NoCommonRevision => {
            if current_endpoint().as_deref() == Some(endpoint) {
                crate::app::server_restart::notify(Outdated::NoCommonRevision);
            }
            return;
        }
        LinkEvent::RevisionTooLow { required } => {
            if current_endpoint().as_deref() == Some(endpoint) {
                crate::app::server_restart::notify(Outdated::RevisionTooLow { required });
            }
            return;
        }
        LinkEvent::Disconnected => {
            forward(endpoint, None, StreamFrame::Disconnected);
            return;
        }
    };
    if event_type != PERFORM_EVENT {
        forward(endpoint, Some(&event_type), StreamFrame::Frame(payload));
        return;
    }
    answer(link, payload, perform);
}

pub(crate) fn answer(
    link: &Link,
    payload: Value,
    perform: impl FnOnce(&Value) -> Result<Value, String> + Send + 'static,
) {
    let link = link.clone();
    let _ = std::thread::Builder::new()
        .name("paneflow-client-perform".into())
        .spawn(move || {
            let reply = match perform(&payload) {
                Ok(result) => json!({"request_id": payload["request_id"], "result": result}),
                Err(reason) => json!({
                    "request_id": payload["request_id"],
                    "error": ClientCallError::failed(&reason),
                }),
            };
            if let Err(error) = link.call(REPLY_METHOD, reply, REPLY_DEADLINE) {
                log::warn!("client.reply for {} failed: {error}", payload["action"]);
            }
        });
}

pub(crate) fn perform(payload: &Value) -> Result<Value, String> {
    let action = payload["action"].as_str().unwrap_or_default();
    let method = PERFORM_ACTIONS
        .iter()
        .find(|(name, _)| *name == action)
        .map(|(_, method)| *method)
        .ok_or_else(|| format!("this client runs no action named {action}"))?;
    if method == COUNTERS_METHOD {
        return Ok(crate::work_counters::counters());
    }
    let args = match &payload["args"] {
        Value::Null => json!({}),
        args => args.clone(),
    };
    crate::perform_queue::perform_on_window(method, args)
}

#[cfg(test)]
mod tests {
    use gpui::TestBackgroundExecutorExt as _;
    use std::time::Instant;

    use paneflow_host::CreateSession;
    use serde_json::json;

    use super::*;

    const WAIT: Duration = Duration::from_secs(30);

    struct Server {
        _running: crate::test_server::TestServer,
        endpoint: PathBuf,
        _home: tempfile::TempDir,
    }

    impl Server {
        fn start() -> Self {
            let home = tempfile::tempdir().expect("a server home");
            let running = crate::test_server::TestServer::start(home.path());
            Self {
                endpoint: running.endpoint.clone(),
                _running: running,
                _home: home,
            }
        }
    }

    fn passes_in_its_own_window(test: &str) {
        let home = tempfile::tempdir().expect("a new server home");
        let output = crate::app::layout_pins::isolated_child(
            home.path(),
            &[
                "--ignored",
                "--exact",
                &format!("control_link::tests::{test}"),
            ],
        )
        .output()
        .expect("the isolated window test starts");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn a_window_opened_while_a_pane_is_slow_to_start_reads_its_shortcuts() {
        const LONGER_THAN_THE_SERVER_WAITS: Duration = Duration::from_secs(6);
        let home = tempfile::tempdir().expect("a server home");
        let server = crate::test_server::TestServer::start(home.path());
        let gate = home.path().join("slow-pane");
        let slow = paneflow_host::CreateSession {
            shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.to_string()),
            cwd: Some(std::env::temp_dir().display().to_string()),
            env: [(
                "PANEFLOW_TEST_CHILD_START_GATE".to_string(),
                gate.display().to_string(),
            )]
            .into(),
            ..Default::default()
        };
        std::thread::scope(|scope| {
            scope.spawn(|| server.host().create(slow));
            let deadline = Instant::now() + WAIT;
            while !gate.exists() {
                assert!(Instant::now() < deadline, "the slow pane never started");
                std::thread::sleep(Duration::from_millis(10));
            }
            let window = scope.spawn(|| {
                crate::app::layout_pins::isolated_child(
                    home.path(),
                    &[
                        "--ignored",
                        "--exact",
                        "control_link::tests::a_new_window_reads_its_shortcuts",
                    ],
                )
                .output()
                .expect("the new window starts")
            });
            std::thread::sleep(LONGER_THAN_THE_SERVER_WAITS);
            std::fs::remove_file(&gate).expect("the slow pane starts");
            let read = window.join().expect("the new window ends");
            assert!(
                read.status.success() && String::from_utf8_lossy(&read.stdout).contains("1 passed"),
                "{} {}",
                String::from_utf8_lossy(&read.stdout),
                String::from_utf8_lossy(&read.stderr)
            );
        });
        server.stop();
    }

    #[test]
    #[ignore = "run by a_window_opened_while_a_pane_is_slow_to_start_reads_its_shortcuts"]
    fn a_new_window_reads_its_shortcuts() {
        crate::app::layout_pins::assert_isolated_home();
        let home = paneflow_home::paneflow_home().expect("isolated test home");
        let endpoint = paneflow_home::host_endpoint_path(&home);
        request(&endpoint, "keymap.list", json!({}), WAIT).expect("the window reads its shortcuts");
    }

    #[cfg(windows)]
    #[test]
    fn a_window_refused_by_an_administrators_server_reads_why() {
        use paneflow_process::rights::{ORDINARY_INTEGRITY, integrity_of_this_process};
        if integrity_of_this_process().unwrap() > ORDINARY_INTEGRITY {
            return;
        }
        let home = tempfile::tempdir().expect("a server home");
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let _closed =
            paneflow_host::server::bind_with_sddl(&endpoint, "administrator", "D:P(A;;GA;;;SY)")
                .expect("a pipe closed to this program");
        let Err(refused) = client(&endpoint, &ClientHello::local("test")) else {
            panic!("a closed pipe admitted the window");
        };
        assert!(
            refused
                .to_string()
                .contains(paneflow_ipc_client::HELD_BY_ADMINISTRATOR),
            "{refused}"
        );
    }

    fn heard(events: &Receiver<LinkEvent>, wanted: impl Fn(&LinkEvent) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !wanted(
            &events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the window's connection reports the awaited event"),
        ) {}
    }

    fn window_already_connected(
        cx: &mut gpui::TestAppContext,
        endpoint: &Path,
        history: paneflow_api::history::History,
    ) -> (
        Link,
        Receiver<LinkEvent>,
        gpui::Entity<crate::PaneFlowApp>,
        gpui::VisualTestContext,
    ) {
        let mut hello = LinkHello::new(APP_KIND, "test", "1");
        hello.history = history;
        let (sent, events) = channel();
        let link = Link::open(endpoint, hello, move |link, event| {
            answer_event(link, event.clone());
            let _ = sent.send(event);
        })
        .expect("the window's connection");
        LINKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(endpoint.to_path_buf(), link.clone());
        heard(&events, |event| {
            matches!(event, LinkEvent::Connected { .. })
        });
        let (app, cx) = cx.add_window_view(|window, cx| {
            crate::PaneFlowApp::watch_server_revision(window, cx);
            crate::PaneFlowApp::start(crate::app::bootstrap::Startup::Conformance, cx)
        });
        cx.run_until_parked_with_frame();
        (link, events, app, cx)
    }

    #[test]
    fn compatible_connections_clear_stale_server_restart_choices() {
        passes_in_its_own_window("server_restart_window");
    }

    #[test]
    fn reconnecting_to_the_same_old_server_keeps_its_restart_notice() {
        passes_in_its_own_window("same_old_server_window");
    }

    #[gpui::test]
    #[ignore = "run by reconnecting_to_the_same_old_server_keeps_its_restart_notice"]
    fn same_old_server_window(cx: &mut gpui::TestAppContext) {
        use paneflow_api::history::{History, Revision};
        crate::app::layout_pins::assert_isolated_home();
        cx.executor().allow_parking();
        let home = paneflow_home::paneflow_home().expect("isolated test home");
        let server = crate::test_server::TestServer::start(&home);
        let served = History::shipped();
        let needed = served.newest() + 1;
        let history = History::new(
            served.min(),
            served.newest(),
            vec![Revision {
                added_methods: &["demo.newer"],
                ..Revision::new(needed)
            }],
        )
        .expect("fixture history");
        let (link, events, app, mut cx) = window_already_connected(cx, &server.endpoint, history);
        let cx = &mut cx;
        link.call("demo.newer", json!({}), WAIT)
            .expect_err("the server is too old for this action");
        heard(&events, |event| {
            matches!(event, LinkEvent::RevisionTooLow { .. })
        });
        cx.run_until_parked_with_frame();
        assert!(cx.update(|_, cx| app.read(cx).server_restart.is_some()));
        link.drop_connection_for_test();
        heard(&events, |event| {
            matches!(event, LinkEvent::Connected { resumed: true, .. })
        });
        cx.run_until_parked_with_frame();
        assert!(
            cx.update(|_, cx| app.read(cx).server_restart.is_some()),
            "reconnecting to the same old server closed a notice that is still true"
        );
        answer_event(
            &link,
            LinkEvent::Connected {
                client_id: link.client_id(),
                resumed: false,
                revision: needed,
            },
        );
        cx.run_until_parked_with_frame();
        assert!(
            cx.update(|_, cx| app.read(cx).server_restart.is_none()),
            "a server new enough for the action left its notice open"
        );
    }

    #[gpui::test]
    #[ignore = "run by compatible_connections_clear_stale_server_restart_choices"]
    fn server_restart_window(cx: &mut gpui::TestAppContext) {
        crate::app::layout_pins::assert_isolated_home();
        cx.executor().allow_parking();
        let home = paneflow_home::paneflow_home().expect("isolated test home");
        let server = crate::test_server::TestServer::start(&home);
        let (_window, _events, app, mut cx) = window_already_connected(
            cx,
            &server.endpoint,
            paneflow_api::history::History::shipped(),
        );
        let cx = &mut cx;
        let mut hello = LinkHello::new(APP_KIND, "test", "1");
        let newer = hello.history.newest() + 1;
        hello.history =
            paneflow_api::history::History::new(newer, newer, vec![]).expect("fixture history");
        assert!(Link::open(&server.endpoint, hello, answer_event).is_err());
        cx.run_until_parked_with_frame();
        assert!(cx.update(|_, cx| app.read(cx).server_restart.is_some()));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked_with_frame();
        let (sent, received) = channel();
        let link = Link::open(
            &server.endpoint,
            LinkHello::new(APP_KIND, "test", "1"),
            move |link, event| {
                answer_event(link, event);
                let _ = sent.send(());
            },
        )
        .expect("compatible connection");
        received.recv_timeout(WAIT).expect("connected");
        cx.run_until_parked_with_frame();
        assert!(
            cx.update(|_, cx| app.read(cx).server_restart.is_none()),
            "a new connection left a stale confirmation open"
        );
        for resumed in [true, false] {
            answer_event(&link, LinkEvent::NoCommonRevision);
            cx.run_until_parked_with_frame();
            assert!(cx.update(|_, cx| app.read(cx).server_restart.is_some()));
            answer_event(
                &link,
                LinkEvent::Connected {
                    client_id: link.client_id(),
                    resumed,
                    revision: paneflow_api::history::API_REVISION,
                },
            );
            cx.run_until_parked_with_frame();
            assert!(
                cx.update(|_, cx| app.read(cx).server_restart.is_none()),
                "a compatible reconnect left a stale notice open"
            );
        }
        link.close();
    }

    #[test]
    fn a_started_window_answers_client_perform_with_no_endpoint_of_its_own() {
        let home = tempfile::tempdir().expect("a window home");
        let output = crate::app::layout_pins::isolated_child(
            home.path(),
            &[
                "--ignored",
                "--exact",
                "control_link::tests::perform_window",
                "--nocapture",
            ],
        )
        .output()
        .expect("the isolated window test starts");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn endpoints_named_after(home: &Path) -> Vec<String> {
        let fingerprint = paneflow_home::home_fingerprint(home);
        #[cfg(windows)]
        let directory = PathBuf::from(r"\\.\pipe\");
        #[cfg(unix)]
        let directory = paneflow_home::runtime_dir();
        let mut names: Vec<String> = std::fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("cannot list {}: {error}", directory.display()))
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(&fingerprint))
            .collect();
        names.sort();
        names
    }

    fn performed_by_another_client(
        cx: &mut gpui::VisualTestContext,
        endpoint: &Path,
        client_id: &str,
        action: &str,
    ) -> Result<Value, LinkError> {
        let (sent, answered) = channel();
        let endpoint = endpoint.to_path_buf();
        let params = json!({"client_id": client_id, "action": action, "timeout_ms": 20000});
        std::thread::spawn(move || {
            let outside = Link::open(
                &endpoint,
                LinkHello::new("cli", "paneflow-test", "test"),
                |_, _| {},
            )
            .expect("another client connects");
            let _ = sent.send(outside.call("client.perform", params, WAIT));
            outside.close();
        });
        let deadline = Instant::now() + WAIT;
        loop {
            cx.run_until_parked_with_frame();
            if let Ok(answer) = answered.try_recv() {
                return answer;
            }
            assert!(
                Instant::now() < deadline,
                "client.perform {action} never answered"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    #[ignore = "run by a_started_window_answers_client_perform_with_no_endpoint_of_its_own"]
    fn perform_window(cx: &mut gpui::TestAppContext) {
        use crate::PaneFlowApp;
        use crate::app::bootstrap::Startup;
        crate::app::layout_pins::assert_isolated_home();
        cx.executor().allow_parking();
        let home = paneflow_home::paneflow_home().expect("isolated test home");
        let server = crate::test_server::TestServer::start(&home);
        let served = endpoints_named_after(&home);
        assert!(
            !served.is_empty(),
            "the server's own endpoint carries the home fingerprint"
        );
        let (_app, mut cx) =
            cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
        let cx = &mut cx;
        cx.run_until_parked_with_frame();
        assert_eq!(
            endpoints_named_after(&home),
            served,
            "the window opened an endpoint of its own"
        );
        let window = link(&server.endpoint).expect("the window's control link");
        let client_id = window.client_id();

        let listed = performed_by_another_client(cx, &server.endpoint, &client_id, "list_actions")
            .expect("list_actions answers through client.reply");
        let names: Vec<&str> = listed["result"]["actions"]
            .as_array()
            .expect("an action list")
            .iter()
            .filter_map(|action| action["name"].as_str())
            .collect();
        let builtin = crate::keybindings::builtin_actions();
        assert_eq!(names.len(), builtin.len(), "{listed}");
        for action in &builtin {
            assert!(names.contains(&action.name.as_str()), "{listed}");
        }

        let refused =
            performed_by_another_client(cx, &server.endpoint, &client_id, "scroll_replay")
                .expect_err("a replay names its surface");
        assert!(
            refused.message.contains("surface_id"),
            "{}",
            refused.message
        );
        drop(server);
    }

    fn shell() -> CreateSession {
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", vec!["-s".to_string()]);
        CreateSession {
            shell: Some(shell.to_string()),
            args,
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(80),
            rows: Some(24),
            ..CreateSession::default()
        }
    }

    fn over_the_link<T>(link: &Link, what: &str, request: impl FnOnce() -> T) -> T {
        let before = link.requests_sent();
        let answered = request();
        assert!(
            link.requests_sent() > before,
            "{what} sent no request over the control link"
        );
        answered
    }

    #[test]
    fn the_app_runs_terminal_requests_and_reads_over_one_control_link() {
        let server = Server::start();
        let endpoint = &server.endpoint;
        let mut terminals =
            crate::terminal::host_link::connect(endpoint).expect("the app connects");
        let link = link(endpoint).expect("the app's control link");

        let created = over_the_link(&link, "create", || terminals.create(&shell()))
            .expect("the terminal starts");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        let stream = over_the_link(&link, "attach", || {
            crate::terminal::host_link::open_host_stream(endpoint, &session, None)
        })
        .expect("the terminal attaches before claiming its size");
        over_the_link(&link, "resize", || {
            terminals.resize(&session, generation, 100, 30, None)
        })
        .expect("the terminal resizes");
        drop(stream);
        over_the_link(&link, "clear", || {
            terminals.clear_history(&session, generation)
        })
        .expect("the history clears");
        over_the_link(&link, "stop", || terminals.stop(&session, Some(generation)))
            .expect("the terminal stops");
        let restarted = over_the_link(&link, "restart", || terminals.restart(&session, None))
            .expect("the terminal restarts");
        terminals
            .stop(&session, Some(restarted.manifest.generation))
            .expect("the restarted terminal stops");

        over_the_link(&link, "usage", || {
            request(endpoint, "usage.snapshot", json!({}), WAIT)
        })
        .expect("usage answers");
        let (agents, _agent_frames) = over_the_link(&link, "agent activity", || {
            follow(endpoint, "agent.follow", json!({}))
        })
        .expect("agent activity answers");
        assert!(agents["sessions"].is_array(), "{agents}");
        over_the_link(&link, "prompts", || {
            follow(endpoint, "prompt.follow", json!({"kinds": ["input"]}))
        })
        .expect("prompts answer");

        let links_to_this_server = || {
            opened_links()
                .iter()
                .filter(|opened| *opened == endpoint)
                .count()
        };
        assert_eq!(links_to_this_server(), 1);
        let again = crate::terminal::host_link::connect(endpoint).expect("a second request");
        drop(again);
        assert_eq!(
            links_to_this_server(),
            1,
            "every request shares the one control link"
        );
    }

    const SHARED_STREAM: &str = "events.follow";
    const HANDOVER_ROUNDS: usize = 6;
    const HANDOVER_GAP: Duration = Duration::from_millis(50);

    fn reloaded(subscription: &Subscription) -> bool {
        let deadline = Instant::now() + WAIT;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match subscription.recv_timeout(left) {
                Ok(StreamFrame::Frame(frame))
                    if frame["type"] == paneflow_api::methods::config::CONFIG_RELOADED =>
                {
                    return true;
                }
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn a_follower_leaving_while_another_joins_during_a_reconnect_keeps_the_stream_followed() {
        let server = Server::start();
        let endpoint = server.endpoint.clone();
        let link = link(&endpoint).expect("the app's control link");
        let (_, mut held) =
            follow(&endpoint, SHARED_STREAM, json!({})).expect("the first follower");
        for round in 0..HANDOVER_ROUNDS {
            link.drop_connection_for_test();
            let deadline = Instant::now() + WAIT;
            while link.is_connected() {
                assert!(
                    Instant::now() < deadline,
                    "the control link never noticed its dropped connection"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let leaving = std::thread::spawn(move || drop(held));
            std::thread::sleep(HANDOVER_GAP);
            let (_, joined) =
                follow(&endpoint, SHARED_STREAM, json!({})).expect("the next follower");
            leaving.join().expect("the leaving follower");
            held = joined;
            request(&endpoint, "config.reload", json!({}), WAIT)
                .expect("the server reloads init.lua");
            assert!(
                reloaded(&held),
                "round {round}: the server no longer follows {SHARED_STREAM} for the follower that stayed"
            );
        }
    }

    #[test]
    fn client_perform_counters_answers_what_system_counters_answers() {
        let server = Server::start();
        let app = link(&server.endpoint).expect("the app's control link");
        let performed = crate::test_server::call(
            &server.endpoint,
            "client.perform",
            json!({"client_id": app.client_id(), "action": "counters"}),
            WAIT,
        );
        assert_eq!(performed["performed_by"], app.client_id());
        let performed = &performed["result"];
        let local = crate::work_counters::counters();
        let names = |value: &Value| {
            let mut names: Vec<String> = value
                .as_object()
                .map(|fields| fields.keys().cloned().collect())
                .unwrap_or_default();
            names.sort();
            names
        };
        assert!(!names(&local).is_empty());
        assert_eq!(names(performed), names(&local), "{performed}");
        assert_eq!(
            performed["process_identity"]["pid"],
            local["process_identity"]["pid"]
        );
    }

    #[test]
    fn client_list_finds_the_app_link_by_the_actions_it_performs() {
        let server = Server::start();
        let app = link(&server.endpoint).expect("the app's control link");
        let _bystander = paneflow_host::HostClient::connect(
            &server.endpoint,
            &ClientHello::local(crate::terminal::host_link::CLIENT_NAME),
        )
        .expect("another connection of the desktop");
        let listed = crate::test_server::call(
            &server.endpoint,
            "client.list",
            json!({"kinds": [APP_KIND], "performs": "counters"}),
            WAIT,
        );
        let windows = listed["clients"].as_array().expect("a client list");
        assert_eq!(windows.len(), 1, "{listed}");
        assert_eq!(windows[0]["client_id"], app.client_id(), "{listed}");
        assert_eq!(windows[0]["pid"], std::process::id(), "{listed}");
        assert_eq!(
            windows[0]["info"]["actions"],
            json!(
                PERFORM_ACTIONS
                    .iter()
                    .map(|(action, _)| *action)
                    .collect::<Vec<_>>()
            ),
            "{listed}"
        );
    }

    #[test]
    fn client_perform_runs_the_window_actions_through_the_window_dispatcher() {
        let (queue, requests) = smol::channel::bounded::<crate::perform_queue::IpcRequest>(4);
        crate::perform_queue::install_perform_queue_for_test(queue);
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while seen.len() < 3 {
                let Ok(request) = requests.recv_blocking() else {
                    break;
                };
                seen.push((request.method.clone(), request.params.clone()));
                let _ = request
                    .response_tx
                    .send(json!({"answered": request.method}));
            }
            seen
        });
        let replay = perform(&json!({"action": "scroll_replay", "args": {"surface_id": 3}}))
            .expect("scroll_replay answers");
        let actions = perform(&json!({"action": "list_actions"})).expect("list_actions answers");
        let read =
            perform(&json!({"action": "surface_read", "args": {"surface_id": 3, "lines": 24}}))
                .expect("surface_read answers");
        assert_eq!(replay, json!({"answered": "debug.scroll_replay"}));
        assert_eq!(actions, json!({"answered": "client.list_actions"}));
        assert_eq!(read, json!({"answered": "surface.read"}));
        assert_eq!(
            window.join().expect("the window thread"),
            vec![
                ("debug.scroll_replay".to_string(), json!({"surface_id": 3})),
                ("client.list_actions".to_string(), json!({})),
                (
                    "surface.read".to_string(),
                    json!({"surface_id": 3, "lines": 24})
                ),
            ]
        );
        assert!(perform(&json!({"action": "unknown"})).is_err());
    }

    #[test]
    fn a_server_that_hangs_up_on_the_greeting_is_leaving_but_one_that_answers_it_wrong_is_not() {
        let server = Server::start();
        let greeted = |endpoint: paneflow_wire::Endpoint| {
            let hello = LinkHello::new(APP_KIND, "greeted", "test");
            let refused = Link::open(endpoint, hello, |_, _| {}).err();
            refusal(&server.endpoint, refused.expect("the greeting fails"))
        };
        for let_through in [0, 60, 200] {
            let cuts = crate::test_server::AnswerCuts::to_what(|sent| {
                sent.starts_with(b"GET /api/control ")
            });
            cuts.plan(&[let_through]);
            let refused = greeted(cuts.endpoint(&server.endpoint));
            assert!(refused.is_server_leaving(), "{let_through}: {refused:?}");
        }
        let old = |_| Ok(crate::test_server::OldServer::default());
        let refused = greeted(paneflow_wire::Endpoint::remote("old", old).unwrap());
        assert!(
            matches!(refused, HostClientError::Protocol(_)),
            "{refused:?}"
        );
    }
}
