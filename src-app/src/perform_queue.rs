use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub struct IpcRequest {
    pub method: String,
    pub params: Value,
    pub response_tx: mpsc::Sender<Value>,
    pub state: Arc<RequestState>,
    pub caller_pid: Option<i64>,
    pub caller: paneflow_api::Principal,
    pub gates: paneflow_api::Gates,
}

const REQUEST_QUEUED: u8 = 0;
const REQUEST_STARTED: u8 = 1;
const REQUEST_CANCELLED: u8 = 2;

#[derive(Debug, Default)]
pub struct RequestState(AtomicU8);

impl RequestState {
    fn transition(&self, to: u8) -> bool {
        self.0
            .compare_exchange(REQUEST_QUEUED, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn try_start(&self) -> bool {
        self.transition(REQUEST_STARTED)
    }

    pub fn try_cancel(&self) -> bool {
        self.transition(REQUEST_CANCELLED)
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == REQUEST_CANCELLED
    }

    fn is_started(&self) -> bool {
        self.0.load(Ordering::Acquire) == REQUEST_STARTED
    }
}

pub(crate) const IPC_REQUEST_QUEUE_CAPACITY: usize = 256;

pub(crate) const IPC_DRAIN_MAX_PER_TICK: usize = 64;

pub(crate) const IPC_DRAIN_MAX_DEQUEUES_PER_TICK: usize = IPC_DRAIN_MAX_PER_TICK * 2;

const IPC_DISPATCH_TIMEOUT: Duration = Duration::from_secs(5);

const IPC_STARTED_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn start() -> smol::channel::Receiver<IpcRequest> {
    let (tx, rx) = smol::channel::bounded(IPC_REQUEST_QUEUE_CAPACITY);
    let _ = PERFORM_QUEUE.set(tx);
    rx
}

static PERFORM_QUEUE: std::sync::OnceLock<smol::channel::Sender<IpcRequest>> =
    std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) fn install_perform_queue_for_test(queue: smol::channel::Sender<IpcRequest>) -> bool {
    PERFORM_QUEUE.set(queue).is_ok()
}

pub(crate) fn perform_on_window(method: &str, params: Value) -> Result<Value, String> {
    let queue = PERFORM_QUEUE
        .get()
        .ok_or_else(|| "this Paneflow process runs no window".to_string())?;
    let principal = paneflow_api::Principal::Window;
    let gates = window_policy().current().gates_for(&principal);
    let envelope = dispatch_to_gpui(
        queue,
        method.to_string(),
        params,
        json!(method),
        Caller {
            pid: None,
            principal,
        },
        gates,
    );
    match envelope.get("error") {
        Some(error) if !error.is_null() => Err(error["message"]
            .as_str()
            .unwrap_or("the window refused the action")
            .to_string()),
        _ => Ok(envelope.get("result").cloned().unwrap_or(Value::Null)),
    }
}

fn dispatch_to_gpui(
    request_tx: &smol::channel::Sender<IpcRequest>,
    method: String,
    params: Value,
    id: Value,
    caller: Caller,
    gates: paneflow_api::Gates,
) -> Value {
    let (resp_tx, resp_rx) = mpsc::channel();
    let state = Arc::new(RequestState::default());
    let started_reply_timeout = IPC_STARTED_REPLY_TIMEOUT;
    let ipc_req = IpcRequest {
        method,
        params,
        response_tx: resp_tx,
        state: Arc::clone(&state),
        caller_pid: caller.pid,
        caller: caller.principal,
        gates,
    };

    match request_tx.try_send(ipc_req) {
        Ok(()) => {}
        Err(smol::channel::TrySendError::Full(_)) => {
            return json!({"jsonrpc": "2.0", "error": {"code": -32000, "message": "Paneflow is busy; retry shortly"}, "id": id});
        }
        Err(smol::channel::TrySendError::Closed(_)) => {
            return json!({"jsonrpc": "2.0", "error": {"code": -32000, "message": "App shutting down"}, "id": id});
        }
    }

    await_or_cancel(
        &resp_rx,
        &state,
        IPC_DISPATCH_TIMEOUT,
        started_reply_timeout,
        id,
    )
}

struct Caller {
    pid: Option<i64>,
    principal: paneflow_api::Principal,
}

fn await_or_cancel(
    resp_rx: &mpsc::Receiver<Value>,
    state: &RequestState,
    timeout: Duration,
    started_reply_timeout: Duration,
    id: Value,
) -> Value {
    let queued_at = Instant::now();
    let mut started_at: Option<Instant> = None;
    loop {
        if started_at.is_none() && state.is_started() {
            started_at = Some(Instant::now());
        }
        let deadline = match started_at {
            Some(started) => started + started_reply_timeout,
            None => queued_at + timeout,
        };
        let wait_for = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        match resp_rx.recv_timeout(wait_for) {
            Ok(result) => return crate::app::ipc_handler::promote_response(result, id),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() < deadline {
                    continue;
                }
                if started_at.is_some() {
                    return json!({"jsonrpc": "2.0", "error": {"code": -32002, "message": "Request started but did not answer in time"}, "id": id});
                }
                if state.try_cancel() {
                    return json!({"jsonrpc": "2.0", "error": {"code": -32002, "message": "Request dispatch timeout"}, "id": id});
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return json!({"jsonrpc": "2.0", "error": {"code": -32000, "message": "App shutting down"}, "id": id});
            }
        }
    }
}

fn window_policy() -> paneflow_host::policy::PolicySource {
    paneflow_host::policy::PolicySource::new(
        paneflow_home::config_path().unwrap_or_default(),
        paneflow_api::policy::Switches::from_environment(),
    )
}

#[cfg(test)]
mod dispatch_tests {
    use super::{Caller, IpcRequest, RequestState, await_or_cancel, dispatch_to_gpui};
    use serde_json::json;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    const STARTED_REPLY: Duration = Duration::from_secs(5);

    fn test_ipc_request() -> IpcRequest {
        let (response_tx, _response_rx) = mpsc::channel();
        IpcRequest {
            method: "surface.read".to_string(),
            params: json!({}),
            response_tx,
            state: Arc::new(RequestState::default()),
            caller_pid: None,
            caller: paneflow_api::Principal::External,
            gates: paneflow_api::Gates::CLOSED,
        }
    }

    #[test]
    fn dispatch_to_gpui_returns_overload_when_request_queue_full() {
        let (tx, _rx) = smol::channel::bounded(1);
        tx.try_send(test_ipc_request()).unwrap();

        let resp = dispatch_to_gpui(
            &tx,
            "surface.read".to_string(),
            json!({ "surface_id": 1 }),
            json!("req-overload"),
            Caller {
                pid: None,
                principal: paneflow_api::Principal::External,
            },
            paneflow_api::Gates::CLOSED,
        );

        assert_eq!(resp["error"]["code"], -32000);
        assert_eq!(resp["error"]["message"], "Paneflow is busy; retry shortly");
        assert_eq!(resp["id"], "req-overload");
    }

    #[test]
    fn dispatch_to_gpui_returns_shutdown_when_receiver_dropped() {
        let (tx, rx) = smol::channel::bounded::<IpcRequest>(1);
        drop(rx);

        let resp = dispatch_to_gpui(
            &tx,
            "surface.read".to_string(),
            json!({ "surface_id": 1 }),
            json!("req-closed"),
            Caller {
                pid: None,
                principal: paneflow_api::Principal::External,
            },
            paneflow_api::Gates::CLOSED,
        );

        assert_eq!(resp["error"]["code"], -32000);
        assert_eq!(resp["error"]["message"], "App shutting down");
        assert_eq!(resp["id"], "req-closed");
    }

    #[test]
    fn a_timed_out_request_can_never_start_afterwards() {
        let (_tx, rx) = mpsc::channel::<serde_json::Value>();
        let state = RequestState::default();

        let resp = await_or_cancel(
            &rx,
            &state,
            Duration::from_millis(20),
            STARTED_REPLY,
            json!(7),
        );

        assert_eq!(resp["error"]["code"], -32002);
        assert_eq!(resp["id"], 7);
        assert!(state.is_cancelled());
        assert!(
            !state.try_start(),
            "the GPUI side must not run a request the client was told timed out"
        );
    }

    #[test]
    fn a_request_racing_its_deadline_either_runs_or_times_out_never_both() {
        type Race = (
            Arc<RequestState>,
            mpsc::Sender<serde_json::Value>,
            mpsc::Sender<bool>,
        );
        let (races, raced) = mpsc::channel::<Race>();
        let gpui = std::thread::spawn(move || {
            for (gpui_state, tx, ran) in raced {
                std::thread::sleep(Duration::from_micros(200));
                let started = gpui_state.try_start();
                if started {
                    tx.send(json!({"mutated": true})).unwrap();
                }
                ran.send(started).unwrap();
            }
        });
        for _ in 0..200 {
            let (tx, rx) = mpsc::channel::<serde_json::Value>();
            let state = Arc::new(RequestState::default());
            let (ran_tx, ran_rx) = mpsc::channel();
            races.send((Arc::clone(&state), tx, ran_tx)).unwrap();

            let resp = await_or_cancel(
                &rx,
                &state,
                Duration::from_micros(200),
                STARTED_REPLY,
                json!(1),
            );
            let ran = ran_rx.recv().unwrap();

            if ran {
                assert_eq!(
                    resp["result"]["mutated"], true,
                    "a started request is awaited"
                );
            } else {
                assert_eq!(resp["error"]["code"], -32002);
            }
        }
        drop(races);
        gpui.join().unwrap();
    }

    #[test]
    fn await_or_cancel_waits_for_started_handler_instead_of_cancelling() {
        let (tx, rx) = mpsc::channel::<serde_json::Value>();
        let state = Arc::new(RequestState::default());
        assert!(state.try_start());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            tx.send(json!({"status": "ok"})).unwrap();
        });

        let resp = await_or_cancel(
            &rx,
            &state,
            Duration::from_millis(5),
            STARTED_REPLY,
            json!(9),
        );

        assert!(
            !state.is_cancelled(),
            "started handlers must not be cancelled behind the client"
        );
        assert_eq!(resp["result"]["status"], "ok");
        assert_eq!(resp["id"], 9);
    }

    #[test]
    fn the_wait_after_start_is_bounded() {
        let (_tx, rx) = mpsc::channel::<serde_json::Value>();
        let state = RequestState::default();
        assert!(state.try_start());

        let resp = await_or_cancel(
            &rx,
            &state,
            Duration::from_millis(5),
            Duration::from_millis(80),
            json!(4),
        );

        assert_eq!(resp["error"]["code"], -32002);
    }

    #[test]
    fn await_or_cancel_passes_through_response_without_cancelling() {
        let (tx, rx) = mpsc::channel::<serde_json::Value>();
        tx.send(json!({"status": "ok"})).unwrap();
        let state = RequestState::default();
        let resp = await_or_cancel(&rx, &state, Duration::from_secs(5), STARTED_REPLY, json!(3));

        assert!(
            !state.is_cancelled(),
            "a timely response must not set the cancel flag"
        );
        assert_eq!(resp["result"]["status"], "ok");
        assert_eq!(resp["id"], 3);
    }
}
