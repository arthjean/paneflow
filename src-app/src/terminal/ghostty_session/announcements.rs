use std::sync::{MutexGuard, PoisonError, Weak};

use paneflow_api::methods::announcements::{
    DesktopNotification, ProgressReport, ProgressState, TerminalAnnouncements,
};
use paneflow_api::methods::events::SURFACE_EVENT;
use paneflow_wire::link::{Link, LinkError, News, Watch};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;
use crate::terminal::host_link::HostRoute;

const ANNOUNCEMENTS: &str = "surface.announcements";
const CLIPBOARD_WRITTEN: &str = "terminal.clipboard_written";
const DESKTOP_NOTIFICATION: &str = "terminal.desktop_notification";
const PROGRESS_REPORT: &str = "terminal.progress_report";
const ASK_DEADLINE: Duration = Duration::from_secs(10);
const LINK_RETRY: Duration = Duration::from_millis(500);
const ANOTHER_CLIENT_SHOWS_WITHIN: Duration = Duration::from_secs(1);
const GIVE_BACK_PATIENCE: Duration = Duration::from_secs(60);
const ENDS_SHOWING_WITHIN: Duration = Duration::from_secs(5);
const LAST_WORDS: Duration = Duration::from_secs(2);
const OWNER_GOES_FIRST: Duration = Duration::from_millis(750);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

static FOLLOWED: Mutex<Vec<Weak<Signal>>> = Mutex::new(Vec::new());

pub(super) fn ask_for_every_terminal() {
    lock(&FOLLOWED).retain(|signal| {
        signal
            .upgrade()
            .inspect(|signal| signal.raise(|due| due.ask = true))
            .is_some()
    });
}

#[derive(Debug, Default)]
struct Due {
    ask: bool,
    showing: Vec<u64>,
    shown: Vec<u64>,
    gave_back: bool,
    link_changed: bool,
    ended_at: Option<Instant>,
    closed: bool,
}

struct Asked {
    ask: bool,
    shown: Vec<u64>,
    ended_for: Option<Duration>,
}

#[derive(Debug, Default)]
struct Signal {
    due: Mutex<Due>,
    changed: Condvar,
}

impl Signal {
    fn lock(&self) -> MutexGuard<'_, Due> {
        lock(&self.due)
    }

    fn raise(&self, change: impl FnOnce(&mut Due)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    fn next(&self, patience: Option<Duration>, shows_some: bool) -> Option<Asked> {
        let idle =
            |due: &mut Due| !due.closed && !due.ask && !due.link_changed && due.shown.is_empty();
        let due = self.lock();
        let last_words = due
            .ended_at
            .map(|ended_at| LAST_WORDS.saturating_sub(ended_at.elapsed()))
            .filter(|left| !(shows_some && left.is_zero()));
        let mut due = match last_words.or(patience) {
            Some(patience) => {
                self.changed
                    .wait_timeout_while(due, patience, idle)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .changed
                .wait_while(due, idle)
                .unwrap_or_else(PoisonError::into_inner),
        };
        due.link_changed = false;
        let ended_for = due.ended_at.map(|ended_at| ended_at.elapsed());
        let is_over = due.closed
            || (!due.ask && !shows_some && ended_for.is_some_and(|elapsed| elapsed >= LAST_WORDS));
        (!is_over).then(|| Asked {
            ask: std::mem::take(&mut due.ask),
            shown: std::mem::take(&mut due.shown),
            ended_for,
        })
    }

    fn shown_before_giving_back(&self) -> Vec<u64> {
        self.lock().gave_back = true;
        let (mut due, _) = self
            .changed
            .wait_timeout_while(self.lock(), ENDS_SHOWING_WITHIN, |due| {
                !due.showing.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut due.shown)
    }

    fn pause(&self, delay: Duration) -> bool {
        let (due, _) = self
            .changed
            .wait_timeout_while(self.lock(), delay, |due| !due.closed)
            .unwrap_or_else(PoisonError::into_inner);
        !due.closed
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ShownReceipt {
    id: u64,
    signal: Arc<Signal>,
}

impl ShownReceipt {
    pub(crate) fn show(receipt: Option<&Self>, show: impl FnOnce()) {
        let Some(Self { id, signal }) = receipt else {
            return show();
        };
        {
            let mut due = signal.lock();
            if due.gave_back {
                return;
            }
            due.showing.push(*id);
        }
        show();
        signal.raise(|due| {
            due.showing.retain(|showing| showing != id);
            due.shown.push(*id);
        });
    }
}

pub(super) struct FollowedAnnouncements(Arc<Signal>);

impl FollowedAnnouncements {
    pub(super) fn end(&self) {
        self.0.raise(|due| {
            due.ended_at.get_or_insert_with(Instant::now);
            due.ask = true;
        });
    }
}

impl Drop for FollowedAnnouncements {
    fn drop(&mut self) {
        self.0.raise(|due| due.closed = true);
    }
}

struct Follower {
    inner: Weak<SessionInner>,
    route: HostRoute,
    session: String,
    signal: Arc<Signal>,
    newest_progress: Arc<Mutex<u64>>,
    last_copy: u64,
    last_read_asked_at: Option<Instant>,
    unanswered_take: Option<String>,
    hold: String,
    held: Vec<u64>,
    shown: Vec<u64>,
    hold_is_unanswered: bool,
    others_hold_some: bool,
}

fn read_of(session: &str) -> Value {
    json!({"session": session, "take": false})
}

fn held_take_of(session: &str, hold: &str) -> Value {
    json!({"session": session, "take": true, "hold": hold, "pid": std::process::id()})
}

fn take_of(session: &str, id: &str) -> Value {
    json!({"session": session, "take": true, "take_id": id})
}

pub(super) fn follow_announcements(
    inner: &Arc<SessionInner>,
    attachment: &HostAttachment,
) -> Option<FollowedAnnouncements> {
    let link = attachment.route.link().ok()?;
    if !link.supports(ANNOUNCEMENTS, &json!({})) {
        return None;
    }
    let signal = Arc::new(Signal::default());
    signal.lock().ask = true;
    let follower = Follower {
        inner: Arc::downgrade(inner),
        route: attachment.route.clone(),
        session: attachment.session.to_string(),
        signal: Arc::clone(&signal),
        newest_progress: Arc::default(),
        last_copy: 0,
        last_read_asked_at: None,
        unanswered_take: None,
        hold: uuid::Uuid::new_v4().to_string(),
        held: Vec::new(),
        shown: Vec::new(),
        hold_is_unanswered: false,
        others_hold_some: false,
    };
    let watch = follower.watch(&link);
    std::thread::Builder::new()
        .name("paneflow-announcements".into())
        .spawn(move || follower.run(link, watch))
        .inspect_err(|error| {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "could not follow what programs announce: {error}"
            );
        })
        .ok()?;
    inner
        .server_tells_announcements
        .store(true, Ordering::Release);
    lock(&FOLLOWED).push(Arc::downgrade(&signal));
    Some(FollowedAnnouncements(signal))
}

fn show_progress(
    inner: &SessionInner,
    newest: &Mutex<u64>,
    report: ProgressReport,
    reported_at: Instant,
) {
    let mut newest = lock(newest);
    if report.id < *newest {
        return;
    }
    *newest = report.id;
    let state = match report.state {
        ProgressState::Set => ghostty::ProgressState::Set,
        ProgressState::Indeterminate => ghostty::ProgressState::Indeterminate,
        ProgressState::Pause => ghostty::ProgressState::Pause,
        ProgressState::Error => ghostty::ProgressState::Error,
        ProgressState::Remove => ghostty::ProgressState::Remove,
    };
    queue_progress(
        inner,
        ghostty::ProgressReport {
            state,
            percent: report.progress,
        },
        reported_at,
    );
}

impl Follower {
    fn watch(&self, link: &Link) -> Watch {
        let inner = Weak::clone(&self.inner);
        let signal = Arc::clone(&self.signal);
        let newest = Arc::clone(&self.newest_progress);
        link.watch_with(
            SURFACE_EVENT,
            "session",
            json!(self.session),
            move |news| match news {
                News::Event(event) => match event["type"].as_str() {
                    Some(CLIPBOARD_WRITTEN | DESKTOP_NOTIFICATION) => {
                        signal.raise(|due| due.ask = true);
                    }
                    Some(PROGRESS_REPORT) => {
                        if let Some(inner) = inner.upgrade()
                            && let Ok(report) = ProgressReport::deserialize(&event["payload"])
                        {
                            show_progress(&inner, &newest, report, Instant::now());
                        }
                    }
                    _ => {}
                },
                News::Connected => signal.raise(|due| due.ask = true),
                News::Lost => signal.raise(|due| due.link_changed = true),
            },
        )
    }

    fn run(mut self, mut link: Link, mut watch: Watch) {
        let mut unanswered = false;
        loop {
            let patience = if unanswered || link.is_closed() {
                Some(LINK_RETRY)
            } else {
                self.others_hold_some.then_some(ANOTHER_CLIENT_SHOWS_WITHIN)
            };
            let Some(asked) = self.signal.next(patience, !self.held.is_empty()) else {
                drop(watch);
                self.leave(&link);
                return;
            };
            self.shown.extend(asked.shown);
            unanswered |= asked.ask || !self.shown.is_empty() || self.others_hold_some;
            if link.is_closed() {
                if asked.ended_for.is_some() {
                    return;
                }
                match self.route.link() {
                    Ok(next) if !next.is_closed() => {
                        watch = self.watch(&next);
                        link = next;
                        unanswered = true;
                    }
                    _ => continue,
                }
            }
            if unanswered && link.is_connected() {
                unanswered = match self.catch_up(&link) {
                    Err(error) if error.is_transport() => true,
                    Err(error) => {
                        log::debug!(
                            target: "paneflow::terminal::ghostty",
                            "{ANNOUNCEMENTS} was refused: {error}"
                        );
                        false
                    }
                    Ok(()) => false,
                };
            }
        }
    }

    fn ask(&self, link: &Link, params: Value) -> Result<TerminalAnnouncements, LinkError> {
        let answer = link.call(ANNOUNCEMENTS, params, ASK_DEADLINE)?;
        serde_json::from_value(answer).map_err(|error| {
            LinkError::of_response(&Value::from_iter([("message", error.to_string())]))
        })
    }

    fn take(&mut self, link: &Link) -> Result<Vec<DesktopNotification>, LinkError> {
        let id = self
            .unanswered_take
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        let mut params = take_of(&self.session, id);
        if !link.supports(ANNOUNCEMENTS, &params)
            && let Some(fields) = params.as_object_mut()
        {
            fields.remove("take_id");
        }
        let taken = self.ask(link, params)?.notifications;
        self.unanswered_take = None;
        Ok(taken)
    }

    fn is_held(&self, link: &Link) -> bool {
        link.supports(ANNOUNCEMENTS, &held_take_of(&self.session, &self.hold))
    }

    fn settle(&mut self, link: &Link, release: bool) -> Result<TerminalAnnouncements, LinkError> {
        if release {
            self.shown
                .append(&mut self.signal.shown_before_giving_back());
        }
        let mut params = read_of(&self.session);
        if self.is_held(link)
            && let Some(fields) = params.as_object_mut()
        {
            fields.insert("hold".into(), json!(self.hold));
            if !self.shown.is_empty() {
                fields.insert("shown".into(), json!(self.shown));
            }
            if release {
                fields.insert("release".into(), json!(true));
            }
        }
        let told = self.ask(link, params)?;
        let shown = std::mem::take(&mut self.shown);
        self.held.retain(|id| !release && !shown.contains(id));
        Ok(told)
    }

    fn leave(mut self, link: &Link) {
        let until = Instant::now() + GIVE_BACK_PATIENCE;
        while !(self.held.is_empty() && self.shown.is_empty() && !self.hold_is_unanswered)
            && !link.is_closed()
            && Instant::now() < until
        {
            match self.settle(link, true) {
                Err(error) if error.is_transport() => std::thread::sleep(LINK_RETRY),
                _ => return,
            }
        }
    }

    fn take_and_show(&mut self, link: &Link, inner: &SessionInner) -> Result<(), LinkError> {
        if !self.is_held(link) {
            for asked in self.take(link)? {
                queue_notification(inner, sanitized_notification(asked.title, asked.body));
            }
            return Ok(());
        }
        self.hold_is_unanswered = true;
        let given = self.ask(link, held_take_of(&self.session, &self.hold))?;
        self.hold_is_unanswered = false;
        self.others_hold_some = given.held;
        let closes = inner.shutdown_sent.load(Ordering::Acquire);
        for asked in given.notifications {
            if self.held.contains(&asked.id) {
                continue;
            }
            self.held.push(asked.id);
            if !closes {
                let receipt = ShownReceipt {
                    id: asked.id,
                    signal: Arc::clone(&self.signal),
                };
                let notification = ProgramNotification {
                    receipt: Some(receipt),
                    ..sanitized_notification(asked.title, asked.body)
                };
                queue_notification(inner, notification);
            }
        }
        if closes {
            self.settle(link, true)?;
        }
        Ok(())
    }

    fn catch_up(&mut self, link: &Link) -> Result<(), LinkError> {
        if self.unanswered_take.is_some()
            && let Some(inner) = self.inner.upgrade()
        {
            for asked in self.take(link)? {
                queue_notification(&inner, sanitized_notification(asked.title, asked.body));
            }
        }
        let newest_before = *lock(&self.newest_progress);
        let asked_at = Instant::now();
        let told = self.settle(link, false)?;
        self.others_hold_some = told.held;
        let answered_at = Instant::now();
        let previous_read_asked_at = self.last_read_asked_at.replace(asked_at);
        let Some(inner) = self.inner.upgrade() else {
            return Ok(());
        };
        let since = |age_ms: u64| asked_at.checked_sub(Duration::from_millis(age_ms));
        if let Some(progress) = told.progress
            && let Some(reported_at) = since(progress.age_ms)
        {
            show_progress(&inner, &self.newest_progress, progress.report, reported_at);
        }
        if told.progress.is_none() {
            let newest = lock(&self.newest_progress);
            if *newest == newest_before {
                queue_progress(&inner, NO_PROGRESS, asked_at);
            }
        }
        if let Some(copy) = told.copy
            && copy.id > self.last_copy
        {
            self.last_copy = copy.id;
            let latest =
                answered_at.checked_sub(Duration::from_millis(copy.age_ms.saturating_sub(1)));
            let earliest = since(copy.age_ms).max(previous_read_asked_at);
            if let (Some(earliest), Some(latest)) = (earliest, latest) {
                queue_clipboard(&inner, copy.text, Some(earliest..=latest));
            }
        }
        if told.notifications.is_empty() && !self.hold_is_unanswered {
            return Ok(());
        }
        let owned_elsewhere =
            !self.hold_is_unanswered && told.owner.is_some_and(|owner| owner != link.client_id());
        if owned_elsewhere && !self.signal.pause(OWNER_GOES_FIRST) {
            return Ok(());
        }
        if inner.shutdown_sent.load(Ordering::Acquire) {
            return Ok(());
        }
        self.take_and_show(link, &inner)
    }
}

#[cfg(test)]
mod tests {
    use gpui::Platform as _;
    use gpui::TestBackgroundExecutorExt as _;
    use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
    use paneflow_config::schema::{Osc52ClipboardConfig, SessionId};
    use paneflow_wire::link::LinkHello;
    use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::terminal::{TerminalEvent, TerminalView};
    use crate::test_server::TestServer;

    const PATIENCE: Duration = Duration::from_secs(30);
    const LONGER_THAN_BETWEEN_TWO_COPIES: Duration = Duration::from_secs(1);
    const LONGER_THAN_A_PROGRAM_TAKES_TO_COPY: Duration = Duration::from_secs(2);
    const LONGER_THAN_THE_OWNER_WAIT: Duration = Duration::from_secs(3);

    struct Announcer {
        home: tempfile::TempDir,
        server: TestServer,
        workspace: u64,
        surface: u64,
        session: SessionId,
        link: Link,
    }

    impl Announcer {
        fn start() -> Self {
            Self::start_with(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" })
        }

        fn start_with(shell: &str) -> Self {
            let home = tempfile::tempdir().unwrap();
            std::fs::write(
                home.path().join("paneflow.json"),
                json!({"default_shell": shell, "shell_integration": false}).to_string(),
            )
            .unwrap();
            let server = TestServer::start(home.path());
            let link = window_link(&server);
            let call = |method, params| link.call(method, params, PATIENCE).unwrap();
            call(
                "workspace.create",
                json!({"name": "announcer", "cwd": home.path()}),
            );
            let workspace = call("workspace.list", json!({}))["workspaces"][0]["workspace_id"]
                .as_u64()
                .unwrap();
            let deadline = Instant::now() + PATIENCE;
            let surface = loop {
                let view = call("workspace.view", json!({"workspace_id": workspace}));
                let surface = &view["tabs"][0]["panes"][0]["surface"];
                if surface["session"].is_string() {
                    break surface.clone();
                }
                assert!(Instant::now() < deadline, "{view}");
                std::thread::sleep(Duration::from_millis(25));
            };
            Self {
                workspace,
                surface: surface["surface_id"].as_u64().unwrap(),
                session: serde_json::from_value(surface["session"].clone()).unwrap(),
                home,
                server,
                link,
            }
        }

        fn announces(&self, name: &str, output: &str) {
            let marker = format!("{name}_PRINTED");
            std::fs::write(self.home.path().join(name), format!("{output}{marker}\r\n")).unwrap();
            let print = if cfg!(windows) { "type" } else { "cat" };
            self.server
                .host()
                .input(
                    &self.session,
                    None,
                    format!("{print} {name}\r").into_bytes(),
                )
                .unwrap();
            let deadline = Instant::now() + PATIENCE;
            while !self
                .server
                .host()
                .text(&self.session)
                .unwrap()
                .text
                .contains(&marker)
            {
                assert!(Instant::now() < deadline, "{name} was never printed");
                std::thread::sleep(Duration::from_millis(25));
            }
        }

        fn window(
            &self,
            cx: &mut TestAppContext,
        ) -> (
            Entity<TerminalView>,
            Rc<RefCell<Vec<String>>>,
            VisualTestContext,
        ) {
            self.window_over(window_link(&self.server), cx)
        }

        fn window_over(
            &self,
            link: Link,
            cx: &mut TestAppContext,
        ) -> (
            Entity<TerminalView>,
            Rc<RefCell<Vec<String>>>,
            VisualTestContext,
        ) {
            self.window_that(true, link, cx)
        }

        fn is_waiting(&self) -> bool {
            let read = json!({"session": self.session, "take": false});
            let told = self.link.call(ANNOUNCEMENTS, read, PATIENCE).unwrap();
            !told["notifications"].as_array().unwrap().is_empty()
        }

        fn is_held(&self) -> bool {
            let read = json!({"session": self.session, "take": false});
            self.link.call(ANNOUNCEMENTS, read, PATIENCE).unwrap()["held"] == true
        }

        fn window_that(
            &self,
            shows_what_it_takes: bool,
            link: Link,
            cx: &mut TestAppContext,
        ) -> (
            Entity<TerminalView>,
            Rc<RefCell<Vec<String>>>,
            VisualTestContext,
        ) {
            let (workspace, surface, session) =
                (self.workspace, self.surface, self.session.clone());
            let notified = Rc::new(RefCell::new(Vec::new()));
            let heard = Rc::clone(&notified);
            let (view, mut cx) = cx.add_window_view(|_, cx| {
                cx.subscribe_self(move |_, event: &TerminalEvent, _| {
                    if let TerminalEvent::ProgramNotification { body, receipt, .. } = event {
                        if shows_what_it_takes {
                            ShownReceipt::show(receipt.as_ref(), || {
                                heard.borrow_mut().push(body.clone());
                            });
                        } else {
                            heard.borrow_mut().push(body.clone());
                        }
                    }
                })
                .detach();
                TerminalView::attach_existing(
                    workspace,
                    None,
                    None,
                    session,
                    Some((surface, link)),
                    cx,
                )
            });
            until("the window never attached", &mut cx, |cx| {
                view.read_with(cx, |view, _| {
                    view.terminal.host_link == HostLinkState::Attached
                })
            });
            (view, notified, cx)
        }
    }

    struct Tunnel {
        peer: paneflow_wire::Peer,
        reader: Mutex<RecvHalf>,
        writer: Mutex<SendHalf>,
        slow: Arc<Slow>,
    }

    #[derive(Default)]
    struct Slow {
        sends: AtomicBool,
        reads: AtomicBool,
        holds_takes: AtomicBool,
        has_a_take: AtomicBool,
    }

    fn takes(sent: &[u8]) -> bool {
        let (_, content) = crate::test_server::frame_content(sent);
        String::from_utf8_lossy(&content).contains(r#""take":true"#)
    }

    impl RemoteStream for Tunnel {
        fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            let read = lock(&self.reader).recv(buffer, Instant::now() + timeout);
            if self.slow.reads.load(Ordering::Acquire) && read.is_ok() {
                std::thread::sleep(LONGER_THAN_A_PROGRAM_TAKES_TO_COPY);
            }
            read
        }

        fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
            if self.slow.sends.load(Ordering::Acquire) {
                std::thread::sleep(LONGER_THAN_A_PROGRAM_TAKES_TO_COPY);
            }
            while self.slow.holds_takes.load(Ordering::Acquire) && takes(payload) {
                self.slow.has_a_take.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(5));
            }
            lock(&self.writer).send_all(payload, timeout)
        }

        fn break_off(&self) {
            self.peer.break_off();
        }
    }

    fn cuttable_endpoint(server: &TestServer, cut: &Arc<AtomicBool>) -> paneflow_wire::Endpoint {
        tunnel_endpoint(server, cut, &Arc::default())
    }

    fn tunnel_endpoint(
        server: &TestServer,
        cut: &Arc<AtomicBool>,
        slow: &Arc<Slow>,
    ) -> paneflow_wire::Endpoint {
        let (path, cut) = (server.endpoint.clone(), Arc::clone(cut));
        let slow = Arc::clone(slow);
        paneflow_wire::Endpoint::remote("lab", move |timeout| {
            if cut.load(Ordering::Acquire) {
                return Err(std::io::ErrorKind::ConnectionRefused.into());
            }
            let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Tunnel {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                slow: Arc::clone(&slow),
            })
        })
        .unwrap()
    }

    fn clipboard(cx: &mut VisualTestContext) -> String {
        cx.platform()
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
            .unwrap_or_default()
    }

    fn focus(view: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&view.focus_handle(cx), cx);
        });
        cx.run_until_parked_with_frame();
    }

    fn window_link(server: &TestServer) -> Link {
        window_link_through(server.endpoint.as_path().into())
    }

    fn window_link_through(endpoint: paneflow_wire::Endpoint) -> Link {
        let hello = LinkHello::new(
            "app",
            crate::terminal::host_link::CLIENT_NAME,
            env!("CARGO_PKG_VERSION"),
        );
        let link = Link::open(endpoint, hello, |_, _| {}).unwrap();
        link.call(
            "workspace.attach_all",
            json!({"event_scope": "all"}),
            PATIENCE,
        )
        .unwrap();
        link
    }

    fn until(
        what: &str,
        cx: &mut VisualTestContext,
        mut done: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.run_until_parked_with_frame();
            if done(cx) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn keep_running(cx: &mut VisualTestContext, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            cx.run_until_parked_with_frame();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn percent(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<u8> {
        view.read_with(cx, |view, _| {
            view.terminal.progress.and_then(|report| report.percent)
        })
    }

    #[gpui::test]
    fn two_windows_show_one_notification_and_a_reopened_one_catches_up_once(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut second_cx = cx.clone();
        let mut third_cx = cx.clone();
        let mut last_cx = cx.clone();
        let (first, first_heard, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        let (second, second_heard, mut second_cx) = announcer.window(&mut second_cx);
        let second_cx = &mut second_cx;

        announcer.announces("both", "\x1b]9;built\x07\x1b]9;4;1;40\x07");
        until("both windows show the progress", cx, |cx| {
            percent(&first, cx) == Some(40) && percent(&second, second_cx) == Some(40)
        });
        until("no window notified", cx, |_| {
            !first_heard.borrow().is_empty() || !second_heard.borrow().is_empty()
        });
        keep_running(cx, LONGER_THAN_THE_OWNER_WAIT);
        let heard = [first_heard.borrow().clone(), second_heard.borrow().clone()].concat();
        assert_eq!(heard, ["built"]);

        let held = [&first, &second].map(|view| {
            view.read_with(cx, |view, _| {
                let session = view.terminal.ghostty_session();
                let held = session.hold_runtime_for_test();
                session.shutdown();
                held
            })
        });
        announcer.announces("alone", "\x1b]9;missed\x07\x1b]9;4;1;70\x07");
        let (reopened, reopened_heard, mut third_cx) = announcer.window(&mut third_cx);
        let third_cx = &mut third_cx;
        until("the reopened window never caught up", third_cx, |cx| {
            !reopened_heard.borrow().is_empty() && percent(&reopened, cx) == Some(70)
        });
        drop(held);
        let (again, again_heard, mut last_cx) = announcer.window(&mut last_cx);
        let last_cx = &mut last_cx;
        keep_running(last_cx, LONGER_THAN_THE_OWNER_WAIT);
        assert_eq!(*reopened_heard.borrow(), ["missed"]);
        assert!(again_heard.borrow().is_empty());
        for view in [&reopened, &again] {
            view.read_with(last_cx, |view, _| {
                view.terminal.ghostty_session().shutdown()
            });
        }
        announcer.link.close();
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[gpui::test]
    fn a_notification_a_closing_window_took_is_shown_once_by_the_next_one(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut next_cx = cx.clone();
        let mut last_cx = cx.clone();
        let (closing, closing_heard, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        announcer.announces("taken", "\x1b]9;taken\x07");
        wait_for("the window never took it", || !announcer.is_waiting());
        assert!(closing_heard.borrow().is_empty());
        closing.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());

        let (next, next_heard, mut next_cx) = announcer.window(&mut next_cx);
        let next_cx = &mut next_cx;
        until("the notification was lost", next_cx, |_| {
            !next_heard.borrow().is_empty()
        });
        wait_for("it was never settled", || !announcer.is_held());
        let (last, last_heard, mut last_cx) = announcer.window(&mut last_cx);
        let last_cx = &mut last_cx;
        keep_running(last_cx, LONGER_THAN_THE_OWNER_WAIT);
        next_cx.run_until_parked_with_frame();
        assert_eq!(*next_heard.borrow(), ["taken"]);
        assert!(last_heard.borrow().is_empty());
        for view in [&next, &last] {
            view.read_with(last_cx, |view, _| {
                view.terminal.ghostty_session().shutdown()
            });
        }
        announcer.link.close();
    }

    #[gpui::test]
    fn what_a_window_shows_while_its_next_take_waits_is_not_shown_again_once_it_closes(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut next_cx = cx.clone();
        let slow = Arc::new(Slow::default());
        let endpoint = tunnel_endpoint(&announcer.server, &Arc::default(), &slow);
        let (closing, closing_heard, mut cx) =
            announcer.window_over(window_link_through(endpoint), cx);
        let cx = &mut cx;
        announcer.announces("first", "\x1b]9;first\x07");
        wait_for("the first was never taken", || !announcer.is_waiting());
        slow.holds_takes.store(true, Ordering::Release);
        announcer.announces("second", "\x1b]9;second\x07");
        wait_for("the second take never left", || {
            slow.has_a_take.load(Ordering::Acquire)
        });
        until("the first was never shown", cx, |_| {
            !closing_heard.borrow().is_empty()
        });
        closing.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        slow.holds_takes.store(false, Ordering::Release);

        let (next, next_heard, mut next_cx) = announcer.window(&mut next_cx);
        let next_cx = &mut next_cx;
        until("the second was lost", next_cx, |_| {
            next_heard.borrow().iter().any(|body| body == "second")
        });
        keep_running(next_cx, LONGER_THAN_THE_OWNER_WAIT);
        cx.run_until_parked_with_frame();
        assert_eq!(*closing_heard.borrow(), ["first"]);
        assert_eq!(*next_heard.borrow(), ["second"]);
        next.read_with(next_cx, |view, _| {
            view.terminal.ghostty_session().shutdown()
        });
        announcer.link.close();
    }

    #[test]
    fn a_window_gives_back_nothing_it_shows_and_shows_nothing_it_gave_back() {
        let signal = Arc::new(Signal::default());
        let receipt = |id| ShownReceipt {
            id,
            signal: Arc::clone(&signal),
        };
        let mut gives_back = None;
        ShownReceipt::show(Some(&receipt(1)), || {
            let given_back = Arc::clone(&signal);
            gives_back = Some(std::thread::spawn(move || {
                given_back.shown_before_giving_back()
            }));
            wait_for("nothing was given back", || signal.lock().gave_back);
        });
        assert_eq!(gives_back.unwrap().join().unwrap(), [1]);
        ShownReceipt::show(Some(&receipt(2)), || {
            panic!("a notification given back was shown")
        });
        assert!(signal.lock().shown.is_empty());
    }

    #[gpui::test]
    fn a_window_already_open_shows_what_another_took_and_left_without_showing(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut other_cx = cx.clone();
        let link = window_link(&announcer.server);
        let (_leaving, leaving_heard, mut cx) = announcer.window_that(false, link.clone(), cx);
        let cx = &mut cx;
        announcer.announces("taken", "\x1b]9;taken\x07");
        until("the window never took it", cx, |_| {
            !leaving_heard.borrow().is_empty()
        });
        let (other, other_heard, mut other_cx) = announcer.window(&mut other_cx);
        let other_cx = &mut other_cx;
        keep_running(other_cx, LONGER_THAN_THE_OWNER_WAIT);
        assert!(other_heard.borrow().is_empty(), "both windows showed it");
        link.close();
        until("the notification was lost", other_cx, |_| {
            !other_heard.borrow().is_empty()
        });
        keep_running(other_cx, LONGER_THAN_THE_OWNER_WAIT);
        assert_eq!(*other_heard.borrow(), ["taken"]);
        other.read_with(other_cx, |view, _| {
            view.terminal.ghostty_session().shutdown()
        });
        announcer.link.close();
    }

    #[gpui::test]
    fn a_window_of_an_older_server_still_shows_each_notification_once(cx: &mut TestAppContext) {
        use paneflow_api::history::{API_REVISION, History, Revision};

        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut hello = LinkHello::new(
            "app",
            crate::terminal::host_link::CLIENT_NAME,
            env!("CARGO_PKG_VERSION"),
        );
        hello.history = History::new(
            1,
            API_REVISION,
            vec![Revision {
                requires: |_, params| !params["hold"].is_null(),
                ..Revision::new(API_REVISION + 1)
            }],
        )
        .unwrap();
        let link = Link::open(announcer.server.endpoint.as_path(), hello, |_, _| {}).unwrap();
        link.call(
            "workspace.attach_all",
            json!({"event_scope": "all"}),
            PATIENCE,
        )
        .unwrap();
        let (view, heard, mut cx) = announcer.window_over(link, cx);
        let cx = &mut cx;
        for name in ["one", "two"] {
            announcer.announces(name, &format!("\x1b]9;{name}\x07"));
            until(name, cx, |_| {
                heard.borrow().last().is_some_and(|body| body == name)
            });
        }
        keep_running(cx, LONGER_THAN_THE_OWNER_WAIT);
        assert_eq!(*heard.borrow(), ["one", "two"]);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_notification_shown_as_the_link_is_cut_is_not_shown_again(cx: &mut TestAppContext) {
        fn settles(sent: &[u8]) -> bool {
            let (_, content) = crate::test_server::frame_content(sent);
            String::from_utf8_lossy(&content).contains(r#""shown":["#)
        }
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let mut other_cx = cx.clone();
        let cuts = crate::test_server::AnswerCuts::to_what(settles);
        let link = window_link_through(cuts.endpoint(&announcer.server.endpoint));
        let (view, heard, mut cx) = announcer.window_over(link, cx);
        let cx = &mut cx;
        cuts.plan(&[0, 1, 40]);
        announcer.announces("shown", "\x1b]9;shown\x07");
        until("the window never showed it", cx, |_| {
            !heard.borrow().is_empty()
        });
        wait_for("no answer was cut", || cuts.made() == 3);
        wait_for("it was never settled", || !announcer.is_held());
        let (other, other_heard, mut other_cx) = announcer.window(&mut other_cx);
        let other_cx = &mut other_cx;
        keep_running(other_cx, LONGER_THAN_THE_OWNER_WAIT);
        cx.run_until_parked_with_frame();
        assert_eq!(*heard.borrow(), ["shown"]);
        assert!(other_heard.borrow().is_empty());
        for view in [&view, &other] {
            view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        }
        announcer.link.close();
    }

    #[gpui::test]
    fn a_copy_the_server_tells_reaches_the_clipboard_only_with_the_focus_and_the_policy(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let (view, notified, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            gpui::ClipboardItem::new_string("mine".into()),
        );
        let copy = "\x1b]52;c;Y29waWVk\x07";
        let copies = |name: &str, cx: &mut VisualTestContext| {
            announcer.announces(name, &format!("{copy}\x1b]9;{name}\x07"));
            until(name, cx, |_| {
                notified.borrow().last().is_some_and(|body| body == name)
            });
            keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
        };

        copies("unfocused", cx);
        assert_eq!(clipboard(cx), "mine");

        focus(&view, cx);
        view.update(cx, |view, _| {
            view.terminal.osc52_policy = Osc52ClipboardConfig::Off;
            view.terminal.promote();
        });
        copies("forbidden", cx);
        assert_eq!(clipboard(cx), "mine");

        view.update(cx, |view, _| {
            view.terminal.osc52_policy = Osc52ClipboardConfig::Copy;
            view.terminal.promote();
        });
        copies("allowed", cx);
        until("the copy never came", cx, |cx| clipboard(cx) == "copied");
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_copy_read_after_a_cut_never_replaces_a_later_copy_of_the_user(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let cut = Arc::new(AtomicBool::new(false));
        let link = window_link_through(cuttable_endpoint(&announcer.server, &cut));
        let (view, notified, mut cx) = announcer.window_over(link.clone(), cx);
        let cx = &mut cx;
        focus(&view, cx);
        view.update(cx, |view, _| {
            view.terminal.focused_since = Instant::now().checked_sub(PATIENCE);
        });
        let missed = |name: &str, copy: &str, user: Option<&str>, cx: &mut VisualTestContext| {
            cut.store(true, Ordering::Release);
            link.drop_connection_for_test();
            until("the link was never cut", cx, |_| !link.is_connected());
            announcer.announces(name, &format!("\x1b]52;c;{copy}\x07\x1b]9;{name}\x07"));
            keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
            if let Some(user) = user {
                let item = gpui::ClipboardItem::new_string(user.into());
                cx.update(|_, cx| crate::user_clipboard::copy(cx, item));
            }
            cut.store(false, Ordering::Release);
            until(name, cx, |_| {
                notified.borrow().last().is_some_and(|body| body == name)
            });
            keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
        };

        missed("alone", "Zmlyc3Q=", None, cx);
        assert_eq!(clipboard(cx), "first");
        missed("overtaken", "c2Vjb25k", Some("mine"), cx);
        assert_eq!(clipboard(cx), "mine");
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_notification_is_shown_once_when_its_answer_is_cut_at_any_of_its_first_bytes(
        cx: &mut TestAppContext,
    ) {
        for start in [0, 24, 48] {
            cut_at_every_byte_from(start, cx);
        }
    }

    fn cut_at_every_byte_from(start: usize, cx: &mut TestAppContext) {
        const IN_A_ROW: usize = 8;
        const NOTIFICATIONS_IN_A_MINUTE: usize = 3;
        let cx = &mut cx.clone();
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let cuts = crate::test_server::AnswerCuts::to_what(takes);
        let link = window_link_through(cuts.endpoint(&announcer.server.endpoint));
        let (view, notified, mut cx) = announcer.window_over(link, cx);
        let cx = &mut cx;
        focus(&view, cx);
        let mut told = Vec::new();
        for turn in 0..NOTIFICATIONS_IN_A_MINUTE {
            let at = start + turn * IN_A_ROW;
            cuts.plan(&(at..at + IN_A_ROW).collect::<Vec<_>>());
            let body = format!("cut at {at}");
            let text = format!("copy {at}");
            let copy = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, &text);
            announcer.announces(
                &body.replace(' ', "_"),
                &format!("\x1b]52;c;{copy}\x07\x1b]9;{body}\x07"),
            );
            until(&body, cx, |cx| {
                notified.borrow().last() == Some(&body) && clipboard(cx) == text
            });
            told.push(body);
            assert!(
                cuts.made() >= (turn + 1) * IN_A_ROW,
                "no answer is so short"
            );
        }
        keep_running(cx, LONGER_THAN_THE_OWNER_WAIT);
        assert_eq!(*notified.borrow(), told);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_copy_already_shown_is_not_written_again_at_the_next_notification(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let (view, notified, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        announcer.announces("ready", "\x1b]9;ready\x07");
        until("the pane never read its announcements", cx, |_| {
            !notified.borrow().is_empty()
        });
        focus(&view, cx);
        announcer.announces("copy", "\x1b]52;c;Y29waWVk\x07");
        until("the copy never came", cx, |cx| clipboard(cx) == "copied");
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            gpui::ClipboardItem::new_string("another app".into()),
        );
        announcer.announces("later", "\x1b]9;later\x07");
        until("the notification never came", cx, |_| {
            notified.borrow().last().is_some_and(|body| body == "later")
        });
        keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
        assert_eq!(clipboard(cx), "another app");
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_copy_made_right_after_the_focus_arrives_over_a_slow_link(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let slow = Arc::new(Slow::default());
        let endpoint = tunnel_endpoint(&announcer.server, &Arc::default(), &slow);
        let (view, notified, mut cx) = announcer.window_over(window_link_through(endpoint), cx);
        let cx = &mut cx;
        announcer.announces("ready", "\x1b]9;ready\x07");
        until("the pane never read its announcements", cx, |_| {
            !notified.borrow().is_empty()
        });
        slow.sends.store(true, Ordering::Release);
        focus(&view, cx);
        announcer.announces("copy", "\x1b]52;c;Y29waWVk\x07");
        until("the copy never came", cx, |cx| clipboard(cx) == "copied");
        slow.sends.store(false, Ordering::Release);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_copy_made_before_the_focus_never_replaces_what_another_app_copied_since(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let slow = Arc::new(Slow::default());
        let endpoint = tunnel_endpoint(&announcer.server, &Arc::default(), &slow);
        let (view, notified, mut cx) = announcer.window_over(window_link_through(endpoint), cx);
        let cx = &mut cx;
        slow.reads.store(true, Ordering::Release);
        announcer.announces("older", "\x1b]52;c;Y29waWVk\x07\x1b]9;older\x07");
        cx.update(|_, cx| crate::user_clipboard::copied_in_another_app(cx, "theirs"));
        focus(&view, cx);
        until("the answer never came", cx, |_| {
            !notified.borrow().is_empty()
        });
        keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
        assert_eq!(clipboard(cx), "theirs");
        slow.reads.store(false, Ordering::Release);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn a_pane_whose_program_left_another_behind_shows_the_exit_once_that_one_ends(
        cx: &mut TestAppContext,
    ) {
        use crate::terminal::host_link::{HostLinkEndKind, HostLinkState};

        cx.executor().allow_parking();
        let announcer = Announcer::start_with(if cfg!(windows) {
            "powershell.exe"
        } else {
            "/bin/sh"
        });
        let (view, _, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        let shown = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| match &view.terminal.host_link {
                HostLinkState::Ended(end) => Some(end.kind.clone()),
                _ => None,
            })
        };
        let home = announcer.home.path();
        let leaves_one = if cfg!(windows) {
            std::fs::write(
                home.join("waits.cmd"),
                "@echo off\r\n:next\r\nif exist go exit\r\nping -n 1 127.0.0.1 >nul\r\ngoto next\r\n",
            )
            .unwrap();
            "Start-Process -WindowStyle Hidden cmd '/c .\\waits.cmd'; exit 3\r"
        } else {
            "(trap '' HUP; while [ ! -e go ]; do sleep 0.05; done) & exit 3\r"
        };
        announcer
            .server
            .host()
            .input(&announcer.session, None, leaves_one.into())
            .unwrap();
        until("the pane never showed what is unresolved", cx, |cx| {
            shown(cx) == Some(HostLinkEndKind::Unverified)
        });
        keep_running(cx, LONGER_THAN_BETWEEN_TWO_COPIES);
        std::fs::write(home.join("go"), "").unwrap();
        until("the pane never showed the exit", cx, |cx| {
            shown(cx)
                == Some(HostLinkEndKind::Exited {
                    code: 3,
                    signal: None,
                })
        });
        announcer.link.close();
    }

    #[gpui::test]
    fn a_window_leaves_the_notification_to_the_client_that_has_the_terminal(
        cx: &mut TestAppContext,
    ) {
        const TRIES: usize = 3;
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let (view, notified, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        let owner = &announcer.link;
        let route = HostRoute::Remote(owner.clone());
        let _stream = route.open_stream(&announcer.session).unwrap();
        let mut client = route
            .client(&paneflow_host::ClientHello::local("paneflow-desktop-test"))
            .unwrap();
        let generation = client
            .inspect(&announcer.session)
            .unwrap()
            .manifest
            .generation;
        assert!(
            client
                .take_ownership(&announcer.session, generation, 90, 27, None)
                .unwrap()
        );
        let read = |take: bool| {
            let params = json!({"session": announcer.session, "take": take});
            owner.call(ANNOUNCEMENTS, params, PATIENCE).unwrap()
        };
        assert_eq!(read(false)["owner"], owner.client_id());
        let left_to_the_owner = (0..TRIES).any(|turn| {
            let name = format!("turn{turn}");
            announcer.announces(&name, &format!("\x1b]9;{name}\x07"));
            keep_running(cx, OWNER_GOES_FIRST / 3);
            read(true)["notifications"][0]["body"] == name
        });
        assert!(left_to_the_owner, "the window took {:?}", notified.borrow());
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }

    #[gpui::test]
    fn the_last_words_of_a_program_that_ends_at_once_are_still_notified(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let announcer = Announcer::start();
        let (view, notified, mut cx) = announcer.window(cx);
        let cx = &mut cx;
        std::fs::write(announcer.home.path().join("last"), "\x1b]9;goodbye\x07").unwrap();
        let print = if cfg!(windows) {
            "type last& exit\r"
        } else {
            "cat last; exit\r"
        };
        announcer
            .server
            .host()
            .input(&announcer.session, None, print.as_bytes().to_vec())
            .unwrap();
        until("the last words were lost", cx, |_| {
            !notified.borrow().is_empty()
        });
        assert_eq!(*notified.borrow(), ["goodbye"]);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
        announcer.link.close();
    }
}
