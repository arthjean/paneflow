use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::protocol::{
    ApiAction, ApiResponse, CONTROL_PENDING_EVENTS, CONTROL_PENDING_REQUESTS, HostFrame,
    SCOPED_REPLY_SEQ,
};
use crate::runtime::{Context, lock, read_frame};

const MAILBOX: usize = CONTROL_PENDING_EVENTS + CONTROL_PENDING_REQUESTS + 3;

type Reply = Result<Value, String>;
type Frame = io::Result<Option<HostFrame>>;

struct Pending {
    block: String,
    id: u64,
    sender: SyncSender<Reply>,
}

#[derive(Default)]
pub(crate) struct Delegation {
    sequence: AtomicU64,
    pending: Mutex<Option<Pending>>,
}

impl Delegation {
    pub(crate) fn read(self: &Arc<Self>) -> io::Result<Receiver<Frame>> {
        let delegation = Arc::clone(self);
        let (sender, receiver) = mpsc::sync_channel(MAILBOX);
        std::thread::Builder::new()
            .name("paneflow-plugin-control".into())
            .spawn(move || {
                let mut input = io::stdin().lock();
                let mut buffer = Vec::new();
                loop {
                    let frame = read_frame(&mut input, &mut buffer);
                    match &frame {
                        Ok(Some(HostFrame::Event {
                            block_id,
                            seq: SCOPED_REPLY_SEQ,
                            event,
                        })) if event["type"] == "api_response" => {
                            delegation.deliver(block_id, &event["payload"]);
                            continue;
                        }
                        Ok(Some(
                            HostFrame::Ack { .. }
                            | HostFrame::Cancel { .. }
                            | HostFrame::Reply { .. },
                        )) => continue,
                        _ => {}
                    }
                    let done = !matches!(frame, Ok(Some(_)));
                    if sender.send(frame).is_err() || done {
                        break;
                    }
                }
            })?;
        Ok(receiver)
    }

    fn deliver(&self, block: &str, body: &Value) {
        let Ok(reply) = serde_json::from_value::<ApiResponse>(body.clone()) else {
            return;
        };
        let mut pending = lock(&self.pending);
        if pending
            .as_ref()
            .is_some_and(|request| request.id == reply.id && request.block == block)
            && let Some(request) = pending.take()
        {
            let result = match reply.error {
                Some(error) => Err(error),
                None => reply
                    .result
                    .ok_or_else(|| "missing surface description".to_string()),
            };
            let _ = request.sender.send(result);
        }
    }

    fn request(&self, context: &Context, mut action: ApiAction, remaining: Duration) -> Reply {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, reply) = mpsc::sync_channel(1);
        {
            let mut pending = lock(&self.pending);
            if pending.is_some() {
                return Err("a surface description is already pending".into());
            }
            *pending = Some(Pending {
                block: context.block_id().into(),
                id,
                sender,
            });
        }
        action.id = id;
        let result = context
            .action(json!({"type": "api", "payload": action}))
            .map_err(|error| error.to_string())
            .and_then(|()| {
                reply
                    .recv_timeout(remaining)
                    .map_err(|_| "the server did not return a surface description".to_string())?
            });
        lock(&self.pending).take();
        result
    }
}

pub struct CallScope {
    pub(crate) id: u64,
    pub(crate) block: String,
    pub(crate) delegation: Arc<Delegation>,
}

impl CallScope {
    pub fn describe(&self, context: &Context, remaining: Duration) -> Result<Value, String> {
        self.request(context, "surface.describe", Default::default(), remaining)
    }

    pub fn wait_for_surface_rename(
        &self,
        context: &Context,
        wait_ms: u64,
        remaining: Duration,
    ) -> Result<Value, String> {
        self.request(
            context,
            "events.follow",
            serde_json::Map::from_iter([
                ("type".into(), json!("surface.renamed")),
                ("wait_ms".into(), json!(wait_ms)),
            ]),
            remaining,
        )
    }

    pub fn invoke_action(
        &self,
        context: &Context,
        name: String,
        args: serde_json::Map<String, Value>,
        remaining: Duration,
    ) -> Result<Value, String> {
        let wait_ms = u64::try_from(remaining.as_millis()).map_err(|error| error.to_string())?;
        self.request(
            context,
            "action.invoke",
            serde_json::Map::from_iter([
                ("name".into(), json!(name)),
                ("args".into(), Value::Object(args)),
                ("wait_ms".into(), json!(wait_ms)),
            ]),
            remaining,
        )
    }

    fn request(
        &self,
        context: &Context,
        method: &str,
        args: serde_json::Map<String, Value>,
        remaining: Duration,
    ) -> Result<Value, String> {
        if context.block_id() != self.block {
            return Err("the call belongs to a different surface".into());
        }
        self.delegation.request(
            context,
            ApiAction {
                id: 0,
                call_id: self.id,
                target: None,
                method: method.into(),
                args,
            },
            remaining,
        )
    }
}
