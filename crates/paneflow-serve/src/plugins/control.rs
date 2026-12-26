use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use paneflow_process::{PipedSession, StdioSession};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::registry::ServeError;
use crate::surface_types::SurfaceHandle;

pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(8);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_GRACE: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 1024 * 1024;
const MAX_PENDING: usize = 32;
const API_MIN: u64 = 1;
const API_MAX: u64 = 2;

#[derive(Deserialize)]
pub(super) struct Welcome {
    pub api_revision: u64,
    pub creators: Vec<super::Creator>,
    #[serde(rename = "version")]
    _version: Option<String>,
}

#[derive(Default)]
struct State {
    pending: HashMap<u64, SyncSender<Result<Value, String>>>,
    welcome: Option<SyncSender<Result<Value, String>>>,
    surfaces: BTreeMap<String, Tracked>,
    closed: Option<String>,
}

struct Tracked {
    handle: SurfaceHandle,
    sent: u64,
    seen: u64,
}

pub(super) struct Connection {
    pub name: String,
    next: AtomicU64,
    out: SyncSender<Vec<u8>>,
    state: Mutex<State>,
    session: Mutex<Option<StdioSession>>,
    _scratch: tempfile::TempDir,
}

impl Connection {
    pub fn open(
        name: String,
        pipes: PipedSession,
        mut hello: Value,
        scratch: tempfile::TempDir,
        starting: impl FnOnce(&Arc<Self>) -> Result<(), String>,
    ) -> Result<(Arc<Self>, Welcome), String> {
        let PipedSession {
            session,
            stdout,
            stdin,
        } = pipes;
        let (out, frames) = mpsc::sync_channel(MAX_PENDING);
        let (first, welcome) = mpsc::sync_channel(1);
        let link = Arc::new(Self {
            name,
            next: AtomicU64::new(1),
            out,
            state: Mutex::new(State {
                welcome: Some(first),
                ..State::default()
            }),
            session: Mutex::new(Some(session)),
            _scratch: scratch,
        });
        starting(&link)?;
        let owner = Arc::downgrade(&link);
        std::thread::Builder::new()
            .name("paneflow-plugin-writer".into())
            .spawn(move || {
                if let Err(error) = write_frames(stdin, &frames)
                    && let Some(link) = owner.upgrade()
                {
                    link.fail(error.to_string());
                }
            })
            .map_err(|error| error.to_string())?;
        let owner = Arc::downgrade(&link);
        std::thread::Builder::new()
            .name("paneflow-plugin-reader".into())
            .spawn(move || read_frames(stdout, &owner))
            .map_err(|error| error.to_string())?;
        hello["type"] = json!("hello");
        hello["api_min_revision"] = json!(API_MIN);
        hello["api_revision"] = json!(API_MAX);
        link.send(&hello)?;
        let frame = welcome
            .recv_timeout(START_TIMEOUT)
            .map_err(|_| "the plugin did not answer hello".to_string())??;
        if frame["type"] != "welcome" {
            return Err("the plugin's first message must be welcome".into());
        }
        let welcome: Welcome = serde_json::from_value(frame)
            .map_err(|_| "the plugin sent an invalid welcome".to_string())?;
        if !(API_MIN..=API_MAX).contains(&welcome.api_revision) {
            return Err(format!(
                "the plugin chose API revision {}, outside the server's range {API_MIN} through {API_MAX}",
                welcome.api_revision
            ));
        }
        Ok((link, welcome))
    }

    fn send(&self, frame: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec(frame).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_FRAME {
            return Err("the plugin message is too large".into());
        }
        self.out.try_send(bytes).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => "the plugin's send queue is full".to_string(),
            mpsc::TrySendError::Disconnected(_) => "the plugin stopped reading".to_string(),
        })
    }

    pub fn request(&self, mut frame: Value, timeout: Duration) -> Result<Value, ServeError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (ready, reply) = mpsc::sync_channel(1);
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(reason) = &state.closed {
                return Err(ServeError::internal(reason.clone()));
            }
            if state.pending.len() >= MAX_PENDING {
                return Err(ServeError::internal("too many plugin requests are pending"));
            }
            state.pending.insert(id, ready);
        }
        frame["id"] = json!(id);
        frame["timeout_ms"] = json!(timeout.as_millis());
        let reply = self
            .send(&frame)
            .and_then(|()| match reply.recv_timeout(timeout) {
                Ok(reply) => reply,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err("the plugin stopped".into()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = self.send(&json!({"type": "cancel", "id": id, "cause": "abandoned"}));
                    Err("the plugin did not answer before the deadline".into())
                }
            });
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .remove(&id);
        reply.map_err(ServeError::internal)
    }

    pub fn track(&self, id: String, handle: SurfaceHandle) -> Result<(), ServeError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = &state.closed {
            return Err(ServeError::internal(reason.clone()));
        }
        let std::collections::btree_map::Entry::Vacant(slot) = state.surfaces.entry(id) else {
            return Err(ServeError::internal("this block is already running"));
        };
        slot.insert(Tracked {
            handle,
            sent: 0,
            seen: 0,
        });
        Ok(())
    }

    pub fn forget(&self, id: &str) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .surfaces
            .remove(id);
    }

    pub fn event(&self, id: &str, body: Value) -> Result<(), ServeError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = &state.closed {
            return Err(ServeError::internal(reason.clone()));
        }
        let surface = state
            .surfaces
            .get_mut(id)
            .ok_or_else(|| ServeError::internal("the plugin block is no longer running"))?;
        let seq = surface.sent + 1;
        self.send(&json!({"type": "block.event", "block_id": id, "seq": seq, "event": body}))
            .map_err(ServeError::internal)?;
        surface.sent = seq;
        Ok(())
    }

    fn action(&self, frame: &Value) -> Result<(), String> {
        let id = frame
            .get("block_id")
            .and_then(Value::as_str)
            .ok_or("action has no block ID")?;
        let seq = frame
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or("action has no sequence")?;
        let handle = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(surface) = state.surfaces.get_mut(id) else {
                return Ok(());
            };
            if seq > surface.seen {
                surface.seen = seq;
                Some(surface.handle.clone())
            } else {
                None
            }
        };
        if let Some(handle) = handle {
            let action = &frame["action"];
            let body = &action["payload"];
            match action["type"].as_str() {
                Some("event") => {
                    if let Some(name) = body["name"].as_str() {
                        let _ = handle.emit(name, body["payload"].clone());
                    }
                }
                Some("checkpoint") => handle.changed(),
                Some("api") => {
                    if let Some(request) = body["id"].as_u64().filter(|id| *id != 0) {
                        let _ = self.event(id, json!({
                            "type": "api_response",
                            "payload": {"id": request, "result": null, "error": "this plugin connection grants no server API permissions"}
                        }));
                    }
                }
                _ => {}
            }
        }
        self.send(&json!({"type": "ack", "block_id": id, "seq": seq}))
    }

    fn receive(&self, frame: Value) -> Result<(), String> {
        match frame.get("type").and_then(Value::as_str) {
            Some("reply") => {
                let id = frame
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or("reply has no request ID")?;
                let ready = self
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pending
                    .remove(&id);
                if let Some(ready) = ready {
                    let result =
                        if let Some(error) = frame.get("error").filter(|error| !error.is_null()) {
                            let code = error["code"].as_str().unwrap_or("error");
                            let message = error["message"]
                                .as_str()
                                .unwrap_or("the plugin refused the request");
                            Err(format!("{code}: {message}"))
                        } else {
                            Ok(frame.get("result").cloned().unwrap_or(Value::Null))
                        };
                    let _ = ready.send(result);
                }
            }
            Some("block.action") => self.action(&frame)?,
            Some("block.fault") => {
                let id = frame
                    .get("block_id")
                    .and_then(Value::as_str)
                    .ok_or("fault has no block ID")?;
                let message = frame
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the block faulted");
                log::warn!("paneflow-serve: plugin {} block {id}: {message}", self.name);
            }
            Some("ack" | "stopping") => {}
            Some("bye") => {
                return Err(frame["reason"]
                    .as_str()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or("the plugin stopped")
                    .to_string());
            }
            Some(_) => {
                if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                    self.send(&json!({"type": "reply", "id": id, "error": {
                        "code": "permission_denied",
                        "message": "this plugin connection grants no server API permissions"
                    }}))?;
                }
            }
            None => return Err("a plugin frame has no type".into()),
        }
        Ok(())
    }

    fn welcome(&self, frame: Result<Value, String>) -> bool {
        let reply = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .welcome
            .take();
        reply.is_some_and(|reply| reply.send(frame).is_ok())
    }

    fn closed(&self, reason: String) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed.is_some() {
            return;
        }
        if let Some(welcome) = state.welcome.take() {
            let _ = welcome.send(Err(reason.clone()));
        }
        for (_, pending) in state.pending.drain() {
            let _ = pending.send(Err(reason.clone()));
        }
        state.closed = Some(reason);
    }

    fn fail(&self, reason: String) {
        self.closed(reason);
        if let Some(mut session) = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            session.kill();
        }
    }

    pub fn cancel_start(&self) {
        self.fail("the server stopped while the plugin started".into());
    }

    pub fn stop(&self) {
        let session = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut session) = session {
            let _ = self.send(&json!({"type": "shutdown", "grace_ms": EXIT_GRACE.as_millis()}));
            let _ = session.wait_for_exit(EXIT_GRACE);
            session.kill();
        }
        self.closed("the server stopped the plugin".into());
    }
}

fn write_frames(mut stdin: impl Write, frames: &Receiver<Vec<u8>>) -> std::io::Result<()> {
    for frame in frames {
        stdin.write_all(&frame)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
    }
    Ok(())
}

fn read_frame(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<Value, String> {
    buffer.clear();
    let bytes = reader
        .take(MAX_FRAME as u64 + 2)
        .read_until(b'\n', buffer)
        .map_err(|error| error.to_string())?;
    if bytes == 0 {
        return Err("the plugin closed its output".into());
    }
    if bytes > MAX_FRAME + 1 || buffer.last() != Some(&b'\n') {
        return Err("the plugin sent an incomplete or oversized frame".into());
    }
    serde_json::from_slice(buffer).map_err(|_| "the plugin sent invalid JSON".into())
}

fn read_frames(stdout: impl Read, owner: &Weak<Connection>) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let welcome = read_frame(&mut reader, &mut buffer);
    if !owner.upgrade().is_some_and(|link| link.welcome(welcome)) {
        return;
    }
    loop {
        let frame = read_frame(&mut reader, &mut buffer);
        let Some(link) = owner.upgrade() else { return };
        if let Err(error) = frame.and_then(|frame| link.receive(frame)) {
            link.fail(error);
            return;
        }
    }
}

pub(super) fn fields(kind: &str, id: &str) -> Map<String, Value> {
    Map::from_iter([("type".into(), json!(kind)), ("block_id".into(), json!(id))])
}
