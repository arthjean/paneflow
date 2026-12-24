use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Weak};
use std::time::Duration;

use paneflow_api::Principal;
use paneflow_api::methods::events::StreamEnd;
use paneflow_host::worker_lane::{Frame, FrameSink};
use serde_json::{Value, json};

use crate::event_log::{Delivery, Filter, Logged};
use crate::layout_authority::ConnectionId;
use crate::prompts::Caller;
use crate::protocol::{END_WORKER_STOPPING, ERR_EVICTED};
use crate::registry::{ServeError, registry};
use crate::server::Worker;

const LIVENESS_CHECK: Duration = Duration::from_secs(1);

fn keepalive() -> Value {
    json!({"type": "keepalive"})
}

fn end(reason: &str) -> Value {
    json!(StreamEnd::because(reason))
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), ServeError> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(run)
        .map(drop)
        .map_err(|error| ServeError {
            code: crate::protocol::ERR_INTERNAL,
            message: format!("the follow could not start: {error}"),
            data: None,
        })
}

pub fn follow(
    worker: &Arc<Worker>,
    method: &str,
    params: &Value,
    caller: &Caller<'_>,
    sink: FrameSink,
) -> Result<Value, ServeError> {
    let (params, authority) =
        registry()?.authorize_stream(worker, method, params, caller.principal)?;
    match method {
        "agent.follow" => follow_agents(worker, sink),
        "events.follow" => follow_events(worker, &params, sink),
        "prompt.follow" => follow_prompts(
            worker,
            &params,
            authority.principal,
            caller.connection,
            sink,
        ),
        _ => Err(ServeError::invalid_params(format!(
            "{method} cannot be followed on a control connection"
        ))),
    }
}

fn follow_agents(worker: &Arc<Worker>, mut sink: FrameSink) -> Result<Value, ServeError> {
    let subscription = worker.bus.subscribe();
    let mut header = worker.snapshot_frame();
    if let Some(map) = header.as_object_mut() {
        map.insert("following".to_string(), Value::Bool(true));
    }
    let weak = Arc::downgrade(worker);
    let shutdown = Arc::clone(&worker.shutdown);
    let period = worker.follow_keepalive;
    spawn("paneflow-follow-agents", move || {
        let reason = loop {
            if shutdown.load(Ordering::Acquire) {
                break Some(END_WORKER_STOPPING);
            }
            let received = subscription.frames.recv_timeout(period);
            if shutdown.load(Ordering::Acquire) {
                break Some(END_WORKER_STOPPING);
            }
            let frame = match received {
                Ok(frame) => frame,
                Err(RecvTimeoutError::Timeout) => keepalive(),
                Err(RecvTimeoutError::Disconnected) => break Some("the stream was dropped"),
            };
            if !sink(frame.into()) {
                break None;
            }
        };
        if let Some(worker) = weak.upgrade() {
            worker.bus.unsubscribe(subscription.id);
        }
        if let Some(reason) = reason {
            sink(end(reason).into());
        }
    })?;
    Ok(header)
}

fn follow_events(
    worker: &Arc<Worker>,
    params: &Value,
    mut sink: FrameSink,
) -> Result<Value, ServeError> {
    let params: paneflow_api::methods::events::FollowParams =
        serde_json::from_value(params.clone()).map_err(|error| {
            ServeError::invalid_params(format!("invalid events.follow params: {error}"))
        })?;
    let filter = Filter::new(params.types.as_deref(), params.workspace_id)
        .map_err(ServeError::invalid_params)?;
    let subscription = worker
        .events
        .follow(params.since, params.epoch.as_deref(), filter)
        .map_err(|evicted| ServeError {
            code: ERR_EVICTED,
            message: format!(
                "evicted: the events after seq {} are no longer in the log; resume from seq {} of epoch {}",
                params.since.unwrap_or_default(),
                evicted.seq,
                evicted.epoch
            ),
            data: Some(json!({"reason": "evicted", "seq": evicted.seq, "epoch": evicted.epoch})),
        })?;
    let header = json!({
        "type": "following",
        "seq": subscription.seq,
        "epoch": subscription.epoch,
    });
    let weak = Arc::downgrade(worker);
    let shutdown = Arc::clone(&worker.shutdown);
    spawn("paneflow-follow-events", move || {
        let frame = |logged: &Logged| Frame {
            value: serde_json::from_str(&logged.line).unwrap_or(Value::Null),
            layouts: Some(logged.layouts.clone()),
        };
        let unfollow = |weak: &Weak<Worker>| {
            if let Some(worker) = weak.upgrade() {
                worker.events.unfollow(subscription.id);
            }
        };
        for logged in &subscription.replay {
            if !sink(frame(logged)) {
                return unfollow(&weak);
            }
        }
        loop {
            if shutdown.load(Ordering::Acquire) {
                return unfollow(&weak);
            }
            let alive = match subscription.next(LIVENESS_CHECK) {
                Delivery::Event(logged) => sink(frame(&logged)),
                Delivery::Quiet => sink(keepalive().into()),
                Delivery::Overflowed => {
                    sink(
                        end(
                            "the follower fell more than 8 MiB behind the event log; follow again with since",
                        )
                        .into(),
                    );
                    false
                }
                Delivery::Closed => {
                    if !shutdown.load(Ordering::Acquire) {
                        sink(end("the stream was dropped").into());
                    }
                    false
                }
            };
            if !alive {
                return unfollow(&weak);
            }
        }
    })?;
    Ok(header)
}

fn follow_prompts(
    worker: &Arc<Worker>,
    params: &Value,
    principal: Principal,
    connection: ConnectionId,
    mut sink: FrameSink,
) -> Result<Value, ServeError> {
    use paneflow_api::methods::prompt::{FollowHeader, FollowParams, FollowingKind};
    let params: FollowParams = serde_json::from_value(params.clone()).map_err(|error| {
        ServeError::invalid_params(format!("invalid prompt.follow params: {error}"))
    })?;
    if params.kinds.is_empty() {
        return Err(ServeError::invalid_params(
            "'kinds' must name at least one of input, pick and secret",
        ));
    }
    let feed = worker
        .prompts
        .follow(params.kinds.clone(), principal, connection);
    let header = serde_json::to_value(FollowHeader {
        kind: FollowingKind::Following,
        kinds: params.kinds,
        pending: feed.pending.len(),
    })
    .unwrap_or(Value::Null);
    let weak = Arc::downgrade(worker);
    let shutdown: Arc<AtomicBool> = Arc::clone(&worker.shutdown);
    spawn("paneflow-follow-prompts", move || {
        let unfollow = |weak: &Weak<Worker>| {
            if let Some(worker) = weak.upgrade() {
                worker.prompts.unfollow(feed.id);
            }
        };
        for frame in &feed.pending {
            if !sink(frame.clone().into()) {
                return unfollow(&weak);
            }
        }
        loop {
            if shutdown.load(Ordering::Acquire) {
                return unfollow(&weak);
            }
            let alive = match feed.frames.recv_timeout(LIVENESS_CHECK) {
                Ok(frame) => sink(frame.into()),
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(worker) = weak.upgrade() {
                        worker.prompts.sweep();
                    }
                    sink(keepalive().into())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if !shutdown.load(Ordering::Acquire) {
                        sink(end("the stream was dropped").into());
                    }
                    false
                }
            };
            if !alive {
                return unfollow(&weak);
            }
        }
    })?;
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_follow_stopping_during_delivery_ends_before_the_next_keepalive() {
        let home = tempfile::tempdir().unwrap();
        let running = crate::test_host::open_worker(
            home.path(),
            crate::Launching {
                follow_keepalive: Duration::ZERO,
                ..Default::default()
            },
        );
        let (send, frames) = std::sync::mpsc::channel();
        let worker = Arc::clone(running.worker());
        follow(
            running.worker(),
            "agent.follow",
            &json!({}),
            &Caller {
                principal: &Principal::External,
                connection: ConnectionId::INTERNAL,
            },
            Box::new(move |frame| {
                let frame = frame.value;
                match frame["type"].as_str() {
                    Some("keepalive") => worker.request_shutdown(),
                    Some("end") => {}
                    _ => return true,
                }
                send.send(frame).is_ok()
            }),
        )
        .unwrap();
        let next = || frames.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), json!({"type": "keepalive"}));
        assert_eq!(
            next(),
            json!({"type": "end", "reason": "the worker is stopping"})
        );
        running.stop();
    }
}
