use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use paneflow_host::SessionHost;
use serde_json::Value;

const FRAME_QUEUE_SLOTS: usize = 1024;
const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreRetry {
    pub reconnect: Duration,
}

impl Default for CoreRetry {
    fn default() -> Self {
        Self {
            reconnect: Duration::from_millis(250),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreFrame {
    Snapshot(Vec<Value>),
    Session(Box<Value>),
    SessionRemoved(String),
    ProgramNews(Box<Value>),
    Event(Box<Value>),
    PlanLimits(Box<Value>),
    Ports(Box<Value>),
    PortsSnapshot(Vec<Value>),
    Disconnected(String),
    Wake,
}

pub struct CoreLink {
    frames: Receiver<CoreFrame>,
    wake: SyncSender<CoreFrame>,
    reader: Arc<Reader>,
}

#[derive(Default)]
struct Reader {
    gone: AtomicBool,
    following: Mutex<Option<(Weak<SessionHost>, u64)>>,
}

impl Reader {
    fn following(&self, host: &Arc<SessionHost>, id: u64) -> bool {
        *self
            .following
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((Arc::downgrade(host), id));
        !self.gone.load(Ordering::Acquire)
    }

    fn done(&self) {
        self.following
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

impl Drop for CoreLink {
    fn drop(&mut self) {
        self.reader.gone.store(true, Ordering::Release);
        let following = self
            .reader
            .following
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((host, id)) = following
            && let Some(host) = host.upgrade()
        {
            host.unsubscribe_agents(id);
        }
    }
}

pub struct CoreWaker(SyncSender<CoreFrame>);

impl CoreWaker {
    pub fn wake(&self) {
        let _ = self.0.try_send(CoreFrame::Wake);
    }
}

impl CoreLink {
    pub fn follow(core: &crate::core::Core, retry: CoreRetry) -> std::io::Result<Self> {
        let host = Arc::clone(core.host());
        Self::spawn(retry, move |tx, reader| follow_in_server(&host, tx, reader))
    }

    fn spawn(
        retry: CoreRetry,
        mut follow: impl FnMut(&SyncSender<CoreFrame>, &Reader) -> String + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, frames) = sync_channel(FRAME_QUEUE_SLOTS);
        let wake = tx.clone();
        let reader = Arc::new(Reader::default());
        let followed = Arc::clone(&reader);
        std::thread::Builder::new()
            .name("paneflow-serve-core".into())
            .spawn(move || {
                loop {
                    if followed.gone.load(Ordering::Acquire) {
                        return;
                    }
                    let frame = CoreFrame::Disconnected(follow(&tx, &followed));
                    if tx.send(frame).is_err() {
                        return;
                    }
                    std::thread::sleep(retry.reconnect);
                }
            })?;
        Ok(Self {
            frames,
            wake,
            reader,
        })
    }

    pub fn waker(&self) -> CoreWaker {
        CoreWaker(self.wake.clone())
    }

    pub fn drain(&self, max: usize) -> Vec<CoreFrame> {
        let mut pending = Vec::new();
        while pending.len() < max {
            match self.frames.try_recv() {
                Ok(frame) => pending.push(frame),
                Err(_) => break,
            }
        }
        pending
    }

    pub fn wait(&self, timeout: Duration) -> Option<CoreFrame> {
        self.frames.recv_timeout(timeout).ok()
    }
}

fn follow_in_server(
    host: &Arc<SessionHost>,
    tx: &SyncSender<CoreFrame>,
    reader: &Reader,
) -> String {
    let subscription = host.follow_agents();
    if !reader.following(host, subscription.id) {
        reader.done();
        host.unsubscribe_agents(subscription.id);
        return "the worker stopped reading".to_string();
    }
    let mut announced = host.announced_ports();
    let (sessions, streamed) = snapshot_beside(host, &subscription.frames);
    leave_streamed_ports_to_the_stream(&mut announced, &streamed);
    let ended = send(tx, CoreFrame::Snapshot(sessions)).and_then(|()| {
        send(tx, CoreFrame::PortsSnapshot(announced))?;
        for frame in streamed {
            forward(tx, frame)?;
        }
        loop {
            match subscription.frames.recv_timeout(STREAM_READ_TIMEOUT) {
                Ok(frame) => forward(tx, frame)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("the server dropped the agent stream".to_string());
                }
            }
        }
    });
    reader.done();
    host.unsubscribe_agents(subscription.id);
    match ended {
        Ok(()) => "the server ended the agent stream".to_string(),
        Err(reason) => reason,
    }
}

fn snapshot_beside(host: &SessionHost, stream: &Receiver<Value>) -> (Vec<Value>, Vec<Value>) {
    let mut sessions: Vec<Value> = host
        .agent_snapshot()
        .into_iter()
        .filter_map(|entry| serde_json::to_value(entry).ok())
        .collect();
    let streamed: Vec<Value> = stream.try_iter().collect();
    for row in &mut sessions {
        leave_streamed_events_to_the_stream(row, &streamed);
    }
    (sessions, streamed)
}

fn leave_streamed_events_to_the_stream(row: &mut Value, streamed: &[Value]) {
    let Some(first_streamed) = streamed
        .iter()
        .filter(|frame| frame["type"] == "event" && frame["session"] == row["session"])
        .find_map(|frame| frame["revision"].as_u64())
    else {
        return;
    };
    let Some(hook) = row["last_hook"].as_object_mut() else {
        return;
    };
    for field in ["activity_event", "event"] {
        if hook
            .get(field)
            .and_then(|event| event["revision"].as_u64())
            .is_some_and(|revision| revision >= first_streamed)
        {
            hook.remove(field);
        }
    }
}

fn leave_streamed_ports_to_the_stream(announced: &mut Vec<Value>, streamed: &[Value]) {
    for frame in streamed
        .iter()
        .filter(|frame| frame["type"] == paneflow_host::port_watch::PORTS_FRAME)
    {
        announced.retain(|held| held["session"] != frame["session"]);
        announced.push(serde_json::json!({"session": frame["session"]}));
    }
}

fn forward(tx: &SyncSender<CoreFrame>, value: Value) -> Result<(), String> {
    match value["type"].as_str() {
        Some("event") => send(tx, CoreFrame::Event(Box::new(value))),
        Some(paneflow_host::host::PLAN_LIMITS_FRAME) => {
            send(tx, CoreFrame::PlanLimits(Box::new(value)))
        }
        Some(paneflow_host::port_watch::PORTS_FRAME) => send(tx, CoreFrame::Ports(Box::new(value))),
        Some("session") => send(tx, CoreFrame::Session(Box::new(value["entry"].clone()))),
        Some(paneflow_host::host::PROGRAM_NEWS_FRAME) => {
            send(tx, CoreFrame::ProgramNews(Box::new(value)))
        }
        Some("session_removed") => match value["session"].as_str() {
            Some(session) => send(tx, CoreFrame::SessionRemoved(session.to_string())),
            None => Ok(()),
        },
        Some("end") => Err(value["reason"]
            .as_str()
            .unwrap_or("the core ended the agent stream")
            .to_string()),
        _ => Ok(()),
    }
}

fn send(tx: &SyncSender<CoreFrame>, frame: CoreFrame) -> Result<(), String> {
    match tx.try_send(frame) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => {
            Err("the worker fell behind and needs a fresh snapshot".to_string())
        }
        Err(TrySendError::Disconnected(_)) => Err("the worker stopped reading".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_core_retry_reconnects_after_250_ms() {
        assert_eq!(
            CoreRetry::default(),
            CoreRetry {
                reconnect: Duration::from_millis(250),
            }
        );
    }

    #[test]
    fn a_dropped_stream_resubscribes_within_a_second() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&attempts);
        let link = CoreLink::spawn(CoreRetry::default(), move |_, _| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            "the core closed the agent stream".to_string()
        })
        .unwrap();
        let started = std::time::Instant::now();
        while attempts.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            assert!(link.wait(Duration::from_secs(1)).is_some());
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn dropping_an_in_server_link_ends_its_follower_and_releases_the_host() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("core-link-release"),
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let link = CoreLink::follow(
            &crate::core::Core::new(Arc::clone(&host)),
            CoreRetry::default(),
        )
        .unwrap();
        assert!(matches!(
            link.wait(Duration::from_secs(30)),
            Some(CoreFrame::Snapshot(_))
        ));
        drop(link);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while Arc::strong_count(&host) > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            Arc::strong_count(&host),
            1,
            "the follower thread still holds the host after its reader left"
        );
    }

    #[test]
    fn hook_events_accepted_while_the_link_opens_are_left_to_the_stream_in_order() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::test_host::host(home.path());
        let session = crate::test_host::live_shell(&host, home.path());
        crate::test_host::report_hook(&host, &session, "ai.prompt_submit", "before the link");
        let subscription = host.follow_agents();
        for marker in ["first", "second", "third"] {
            crate::test_host::report_hook(&host, &session, "ai.notification", marker);
        }

        let (sessions, streamed) = snapshot_beside(&host, &subscription.frames);
        let mut state = crate::state::WorkerState::new(home.path());
        let mut announced = state.apply_core_snapshot(&sessions);
        announced.extend(
            streamed
                .iter()
                .filter_map(|frame| state.apply_core_event(frame)),
        );

        let markers: Vec<&str> = announced
            .iter()
            .filter_map(|projection| {
                projection.hook_event.as_ref()?["hook_payload"]["marker"].as_str()
            })
            .collect();
        assert_eq!(markers, ["first", "second", "third"]);
        host.stop(&session, None).unwrap();
    }

    #[test]
    fn a_full_worker_queue_reconnects_instead_of_silently_losing_an_accepted_event() {
        let (tx, rx) = sync_channel(1);
        send(&tx, CoreFrame::Snapshot(Vec::new())).unwrap();
        assert!(
            send(
                &tx,
                CoreFrame::Event(Box::new(serde_json::json!({"revision": 2})))
            )
            .is_err()
        );
        assert!(matches!(rx.recv().unwrap(), CoreFrame::Snapshot(_)));
    }
}
