#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::Listener as _;
use interprocess::local_socket::{GenericFilePath, ListenerOptions, Stream, ToFsName};
use paneflow_api::history::History;
use paneflow_wire::control::REASON_BUSY;
use paneflow_wire::{
    Api, ApiError, Call, ClientInfo, ControlLimits, ErrorCode, FrontDoor, FrontDoorLimits, Hub,
    MemoryLimits, Peer, Service,
};
use serde_json::{Value, json};

pub const TIMEOUT: Duration = Duration::from_secs(20);

pub struct Endpoint {
    pub path: PathBuf,
    _dir: Option<tempfile::TempDir>,
}

pub fn endpoint() -> Endpoint {
    let unique = format!(
        "paneflow-wire-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    if cfg!(windows) {
        Endpoint {
            path: PathBuf::from(format!(r"\\.\pipe\{unique}")),
            _dir: None,
        }
    } else {
        let dir = tempfile::tempdir().expect("socket directory");
        Endpoint {
            path: dir.path().join("wire.sock"),
            _dir: Some(dir),
        }
    }
}

pub fn listen<F>(endpoint: &Path, serve: F)
where
    F: Fn(Stream) + Send + Sync + 'static,
{
    let name = endpoint
        .to_fs_name::<GenericFilePath>()
        .expect("endpoint name");
    let listener = ListenerOptions::new()
        .name(name)
        .create_sync()
        .expect("bind the test endpoint");
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        loop {
            let Ok(stream) = listener.accept() else {
                continue;
            };
            let serve = Arc::clone(&serve);
            std::thread::spawn(move || serve(stream));
        }
    });
}

pub fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !ready() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    signal: Condvar,
}

#[derive(Default)]
pub struct Probe {
    gates: Mutex<HashMap<String, Arc<Gate>>>,
    pub running: AtomicUsize,
    pub most_running: AtomicUsize,
    pub ordered_running: AtomicUsize,
    pub ordered_most_running: AtomicUsize,
    pub ordered_started: AtomicUsize,
    pub big_answered: AtomicUsize,
    pub refused_once: AtomicBool,
    pub crowded: AtomicBool,
    pub created: AtomicUsize,
    pub log: Mutex<Vec<String>>,
    pub seen_payloads: Mutex<Vec<Value>>,
    pub ended: Mutex<Vec<String>>,
}

impl Probe {
    fn gate(&self, name: &str) -> Arc<Gate> {
        Arc::clone(
            self.gates
                .lock()
                .expect("gates")
                .entry(name.to_string())
                .or_default(),
        )
    }

    pub fn open(&self, name: &str) {
        let gate = self.gate(name);
        *gate.open.lock().expect("gate") = true;
        gate.signal.notify_all();
    }

    fn pass(&self, name: &str) {
        let gate = self.gate(name);
        let mut open = gate.open.lock().expect("gate");
        while !*open {
            open = gate.signal.wait(open).expect("gate");
        }
    }

    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }
}

pub struct TestService {
    pub hub: Arc<Hub>,
    pub probe: Arc<Probe>,
}

pub struct TestPrincipal {
    pub name: String,
}

fn enter(running: &AtomicUsize, most: &AtomicUsize) {
    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
    most.fetch_max(now, Ordering::SeqCst);
}

impl Service for TestService {
    type Principal = TestPrincipal;

    fn admit(&self, _peer: &Peer, client: Option<&ClientInfo>) -> TestPrincipal {
        TestPrincipal {
            name: client
                .and_then(|client| client.name.clone())
                .unwrap_or_else(|| "anonymous".into()),
        }
    }

    fn caller_key(&self, _principal: &TestPrincipal) -> String {
        "same-user".into()
    }

    fn ordered(&self, method: &str) -> bool {
        method.starts_with("ordered.")
    }

    fn call(&self, call: Call<'_, TestPrincipal>) -> Result<Value, ApiError> {
        if call.payload.get("fill").is_none() {
            self.probe
                .seen_payloads
                .lock()
                .expect("payloads")
                .push(call.payload.clone());
        }
        let text = |field: &str| {
            call.payload
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        match call.method {
            "echo" | "prompt.wait" | "prompt.reply" | "prompt.request" | "client.reply" => {
                Ok(call.payload)
            }
            "crowded" if self.probe.crowded.load(Ordering::SeqCst) => {
                Err(ApiError::new(ErrorCode::Refused, "no room yet")
                    .with_data(Some(json!({"reason": REASON_BUSY}))))
            }
            "crowded" => Ok(call.payload),
            "workspace.create" => {
                let created = self.probe.created.fetch_add(1, Ordering::SeqCst) + 1;
                let gate = text("name");
                if !gate.is_empty() {
                    self.probe.pass(&gate);
                }
                let data = match call.payload["space"].as_str() {
                    None => return Ok(json!({"index": created})),
                    Some("nothing_created") => json!({"attempt": created}),
                    Some(_) => json!({"attempt": created, "surface_ids": [created]}),
                };
                Err(ApiError::new(ErrorCode::Conflict, "it failed").with_data(Some(data)))
            }
            "whoami" => Ok(json!({"name": call.principal.name, "client": call.client_id})),
            "fail" => Err(ApiError::new(ErrorCode::Conflict, "this call always fails")),
            "refuse" => Err(ApiError::new(
                ErrorCode::Refused,
                "this caller may not call it",
            )),
            "emit" => {
                let count = call.payload["count"].as_u64().unwrap_or(1);
                let size = call.payload["size"].as_u64().unwrap_or(0) as usize;
                let mut seqs = Vec::new();
                for index in 0..count {
                    let delivery = self.hub.publish(
                        call.client_id,
                        "test.tick",
                        json!({"index": index, "session": "s1", "fill": "x".repeat(size)}),
                    );
                    seqs.push(format!("{delivery:?}"));
                }
                Ok(json!({"deliveries": seqs}))
            }
            "big" => {
                let size = call.payload["size"].as_u64().unwrap_or(0) as usize;
                let fill = json!({"fill": "x".repeat(size)});
                self.probe.big_answered.fetch_add(1, Ordering::SeqCst);
                Ok(fill)
            }
            "refuse.once" if !self.probe.refused_once.swap(true, Ordering::SeqCst) => {
                Err(ApiError::new(ErrorCode::Refused, "no room yet")
                    .with_data(Some(json!({"reason": REASON_BUSY}))))
            }
            "block" | "refuse.once" | "client.perform" => {
                enter(&self.probe.running, &self.probe.most_running);
                self.probe.pass(&text("gate"));
                self.probe.running.fetch_sub(1, Ordering::SeqCst);
                Ok(json!({"gate": text("gate")}))
            }
            "ordered.append" => {
                enter(
                    &self.probe.ordered_running,
                    &self.probe.ordered_most_running,
                );
                self.probe.ordered_started.fetch_add(1, Ordering::SeqCst);
                let gate = text("gate");
                if !gate.is_empty() {
                    self.probe.pass(&gate);
                }
                self.probe.log.lock().expect("log").push(text("value"));
                self.probe.ordered_running.fetch_sub(1, Ordering::SeqCst);
                Ok(json!({"value": text("value")}))
            }
            "ordered.fail" => Err(ApiError::new(ErrorCode::BadRequest, "ordered failure")),
            "ordered.panic" => {
                self.probe.ordered_started.fetch_add(1, Ordering::SeqCst);
                self.probe.pass(&text("gate"));
                panic!("the ordered method panicked on purpose")
            }
            "panic" => panic!("the method panicked on purpose"),
            "demo.rename" => Ok(json!({"name": text("name"), "seen": call.payload})),
            "demo.newer" => Ok(json!({"ok": true})),
            "demo.notify" => {
                self.hub.publish(
                    call.client_id,
                    "demo.renamed",
                    json!({"name": text("name")}),
                );
                Ok(json!({}))
            }
            other => Err(ApiError::new(
                ErrorCode::MethodNotFound,
                format!("no method {other}"),
            )),
        }
    }

    fn client_ended(&self, client_id: &str) {
        self.probe
            .ended
            .lock()
            .expect("ended")
            .push(client_id.to_string());
    }
}

pub struct Server {
    pub endpoint: Endpoint,
    pub api: Arc<Api<TestService>>,
    pub probe: Arc<Probe>,
}

impl Server {
    pub fn path(&self) -> &Path {
        &self.endpoint.path
    }

    pub fn hub(&self) -> &Arc<Hub> {
        self.api.hub()
    }
}

pub fn serve_api(limits: ControlLimits, history: History) -> Server {
    serve_api_with(limits, history, FrontDoorLimits::default())
}

pub fn serve_api_with(limits: ControlLimits, history: History, door: FrontDoorLimits) -> Server {
    serve_hub(Hub::new(history, |_, _| Ok(())), limits, door)
}

pub fn serve_api_holding(memory: MemoryLimits) -> Server {
    serve_hub(
        Hub::holding_at_most(memory, History::shipped(), |_, _| Ok(())),
        ControlLimits::default(),
        FrontDoorLimits::default(),
    )
}

fn serve_hub(hub: Arc<Hub>, limits: ControlLimits, door: FrontDoorLimits) -> Server {
    let endpoint = endpoint();
    let probe = Arc::new(Probe::default());
    let service = Arc::new(TestService {
        hub: Arc::clone(&hub),
        probe: Arc::clone(&probe),
    });
    let api = Api::new(service, hub, limits);
    let front_door: FrontDoor = api.front_door(door);
    listen(&endpoint.path, move |stream| {
        if let Ok(duplex) = paneflow_wire::Duplex::accepted(stream, Vec::new()) {
            front_door.serve(duplex);
        }
    });
    Server {
        endpoint,
        api,
        probe,
    }
}

pub fn default_server() -> Server {
    serve_api(ControlLimits::default(), History::shipped())
}
