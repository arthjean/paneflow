#![allow(
    dead_code,
    reason = "each integration binary uses part of the server fixture"
)]
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use paneflow_host::{HostTimings, ServerHandle, SessionHost};
use paneflow_serve::{Launching, WorkerError, worker::RunningWorker};
use paneflow_wire::client::{Control, Opened};
use serde_json::{Value, json};

pub struct Server {
    running: Option<RunningWorker>,
    listener: Option<ServerHandle>,
    host: Option<Arc<SessionHost>>,
}

impl Server {
    pub fn running(worker: RunningWorker) -> Self {
        Self {
            running: Some(worker),
            listener: None,
            host: None,
        }
    }

    pub fn host(&self) -> &Arc<SessionHost> {
        self.host.as_ref().unwrap()
    }

    pub fn worker(&self) -> &Arc<paneflow_serve::server::Worker> {
        self.running.as_ref().unwrap().worker()
    }

    pub fn lane(&self) -> Arc<dyn paneflow_host::worker_lane::WorkerLane> {
        self.running.as_ref().unwrap().control_lane()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    pub fn stop_worker(&mut self) {
        if let Some(worker) = self.running.take() {
            worker.stop();
        }
    }

    pub fn close_connections(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.stop().unwrap();
        }
    }

    fn shutdown(&mut self) {
        self.stop_worker();
        self.close_connections();
        self.host = None;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn open(home: &Path) -> Result<Server, WorkerError> {
    open_with(home, Launching::default())
}

pub fn open_with(home: &Path, launching: Launching) -> Result<Server, WorkerError> {
    open_speaking(home, launching, paneflow_api::history::History::shipped())
}

pub fn open_speaking(
    home: &Path,
    launching: Launching,
    history: paneflow_api::history::History,
) -> Result<Server, WorkerError> {
    let timings = HostTimings {
        owner_lock_wait: WAIT,
        ..HostTimings::DEFAULT
    };
    open_timed(home, launching, history, timings)
}

pub fn open_timed(
    home: &Path,
    launching: Launching,
    history: paneflow_api::history::History,
    timings: HostTimings,
) -> Result<Server, WorkerError> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let host = SessionHost::open(home, &endpoint, timings)
        .map_err(|error| WorkerError::Storage(error.to_string()))?;
    assert!(host.speak(history));
    let mut server = install(&host, launching)?;
    server.host = Some(Arc::clone(&host));
    server.listener = Some(
        ServerHandle::spawn(host, endpoint.clone()).map_err(|source| {
            WorkerError::Storage(format!("cannot serve {}: {source}", endpoint.display()))
        })?,
    );
    Ok(server)
}

pub fn install(host: &Arc<SessionHost>, launching: Launching) -> Result<Server, WorkerError> {
    let worker = paneflow_serve::open_with(host, launching)?;
    assert!(host.serve_worker_lane(worker.control_lane()));
    Ok(Server::running(worker))
}

const WAIT: Duration = Duration::from_secs(30);

pub struct Client(Box<Control>);
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.socket().writer().close(1000, "", WAIT);
    }
}

impl Client {
    pub fn connect(endpoint: &Path, name: &str) -> Result<Self, String> {
        Self::connect_revision(endpoint, name, paneflow_api::history::API_REVISION)
    }
    pub fn connect_revision(endpoint: &Path, name: &str, revision: u32) -> Result<Self, String> {
        Self::open(endpoint, name, "cli", revision)
    }

    pub fn window(endpoint: &Path, name: &str) -> Result<Self, String> {
        Self::open(endpoint, name, "app", paneflow_api::history::API_REVISION)
    }
    fn open(endpoint: &Path, name: &str, kind: &str, revision: u32) -> Result<Self, String> {
        let mut hello =
            paneflow_wire::client::hello(revision, paneflow_api::history::API_MIN_REVISION, None);
        hello["client"]["name"] = json!(name);
        hello["client"]["kind"] = json!(kind);
        match Control::open(endpoint, &hello, WAIT).map_err(|err| err.to_string())? {
            Opened::Welcome(control) => Ok(Self(control)),
            _ => Err("control handshake refused".into()),
        }
    }
    pub fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, Value> {
        self.call_unless_closed(method, params, timeout)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    pub fn call_unless_closed(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::io::Result<Result<Value, Value>> {
        self.0.set_timeout(timeout);
        let mut response = if matches!(method, "prompt.follow" | "agent.follow" | "events.follow") {
            self.0
                .call("client.follow", json!({"method":method,"params":params}))
        } else {
            self.0.call(method, params)
        }?;
        if response["error"].is_object() {
            Ok(Err(response["error"].take()))
        } else {
            assert!(response.get("payload").is_some(), "{response}");
            Ok(Ok(response["payload"].take()))
        }
    }
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with_deadline(method, params, WAIT)
    }

    pub fn request_with_deadline(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.call(method, params, timeout)
            .map_err(|error| error.to_string())
    }

    pub fn send(&mut self, method: &str, params: Value) -> String {
        self.0.send_request(method, params).unwrap()
    }

    pub fn answer(&mut self, id: &str, timeout: Duration) -> Result<Value, Value> {
        self.0.set_timeout(timeout);
        let mut response = self
            .0
            .response(id)
            .unwrap_or_else(|error| panic!("no answer to {id}: {error}"));
        if response["error"].is_object() {
            Err(response["error"].take())
        } else {
            Ok(response["payload"].take())
        }
    }

    pub fn drop_without_close(mut self) {
        self.0.socket().peer().break_off();
    }

    pub fn frame(&mut self, timeout: Duration) -> std::io::Result<Value> {
        self.0.set_timeout(timeout);
        self.0
            .event()
            .map(|mut event| event["payload"]["payload"].take())
    }
}

pub struct LaneClient {
    lane: Arc<dyn paneflow_host::worker_lane::WorkerLane>,
    principal: paneflow_api::Principal,
}

impl LaneClient {
    pub fn historical(server: &Server) -> Self {
        Self {
            lane: server.lane(),
            principal: paneflow_api::Principal::External,
        }
    }
    pub fn window(server: &Server) -> Self {
        Self {
            lane: server.lane(),
            principal: paneflow_api::Principal::Window,
        }
    }
    pub fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        self.lane
            .call(
                &paneflow_host::worker_lane::LaneCaller {
                    client_id: "lane-test",
                    principal: &self.principal,
                    peer: None,
                    user: None,
                },
                method,
                params,
            )
            .map_err(|e| json!({"code":e.code,"message":e.message,"data":e.data}))
    }
    pub fn ok(&self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }
    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call(method, params).map_err(|e| e.to_string())
    }
    pub fn lease(&self) -> u64 {
        self.ok("layout.lease_ids", json!({}))["start"]
            .as_u64()
            .unwrap()
    }
}
impl Drop for LaneClient {
    fn drop(&mut self) {
        self.lane.client_ended("lane-test");
    }
}

pub fn lane_frames(
    worker: &Server,
    method: &str,
    params: Value,
) -> (Value, std::sync::mpsc::Receiver<Value>) {
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    let header = worker
        .lane()
        .follow(
            &paneflow_host::worker_lane::LaneCaller {
                client_id: "frame-probe",
                principal: &paneflow_api::Principal::External,
                peer: None,
                user: None,
            },
            method,
            params,
            Box::new(move |frame| send.send(frame.value).is_ok()),
        )
        .expect("the server starts the follow");
    (header, recv)
}
