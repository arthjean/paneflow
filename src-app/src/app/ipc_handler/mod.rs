use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Focusable};
use paneflow_api::Method;
use paneflow_config::schema::{LayoutNode, PaneFlowConfig, TabTitleSource, TerminalSurfaceProfile};
use paneflow_ipc_client::ai_hook::{
    AiToolName, LifecycleEventSource, METHOD_PROMPT_SUBMIT, METHOD_SESSION_START, METHOD_STOP,
    SessionPid, SurfaceId,
};

use crate::agent_launcher::TerminalAgent;
use crate::agents::notifications::{self as desktop_notifications, DesktopNotification};
use crate::ai_types::AgentSession;
pub(crate) use crate::app::notifications::{
    fire_agent_exit_notification, fire_worker_notification,
};
use crate::layout::LayoutTree;
use crate::layout::{MAX_PANES, SplitDirection};
use crate::pane::Pane;
use crate::terminal::TerminalView;
use crate::workspace::{Tab, Workspace, next_workspace_id_in};
use crate::{PaneFlowApp, ai_types};

mod agent_frames;
mod browser_methods;
#[cfg(test)]
mod conformance;
mod gates;
mod jsonrpc;
mod params;
mod registry;
#[cfg(debug_assertions)]
mod scroll_replay;
mod split;
use split::{PATH_PROBE_TIMEOUT, probe_off_thread, unresolved_path_error};
mod surface_methods;
mod tmux_compat;
mod transcript;
mod workspace_methods;
mod worktree_requests;

pub(crate) use browser_methods::workspace_agent_sessions;
use gates::*;
pub(crate) use jsonrpc::*;
use params::*;
#[cfg(all(test, unix))]
pub(crate) use registry::gate_refusal;
pub(crate) use registry::{Admission, Call, Route, admit_with, registry};
use registry::{RegistryBuilder, spawn_gate_open, spawn_gate_refusal};
pub(crate) use surface_methods::*;
use transcript::*;
pub(crate) use workspace_methods::*;

pub(crate) type IpcJob = Box<dyn FnOnce() -> serde_json::Value + Send>;

pub(crate) enum IpcReply {
    Ready(serde_json::Value),
    Deferred(IpcJob),
    Async(gpui::Task<serde_json::Value>),
}

pub(crate) fn answer_off_thread(
    job: IpcJob,
    response_tx: std::sync::mpsc::Sender<serde_json::Value>,
) -> smol::Task<()> {
    smol::unblock(move || {
        let _ = response_tx.send(job());
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IpcServeEnd {
    Closed,
    AppGone,
}

pub(crate) async fn serve_ipc_requests(
    rx: &smol::channel::Receiver<crate::ipc::IpcRequest>,
    mut handle: impl FnMut(Vec<crate::ipc::IpcRequest>) -> bool,
) -> IpcServeEnd {
    while let Ok(first) = rx.recv().await {
        let batch = drain_ipc_requests(rx, Some(first));
        if !batch.is_empty() && !handle(batch) {
            return IpcServeEnd::AppGone;
        }
        smol::future::yield_now().await;
    }
    IpcServeEnd::Closed
}

fn drain_ipc_requests(
    rx: &smol::channel::Receiver<crate::ipc::IpcRequest>,
    first: Option<crate::ipc::IpcRequest>,
) -> Vec<crate::ipc::IpcRequest> {
    let mut ready = Vec::with_capacity(crate::ipc::IPC_DRAIN_MAX_PER_TICK);
    let mut dequeued = 0usize;
    let mut next = first;

    loop {
        let req = match next.take() {
            Some(req) => req,
            None if ready.len() < crate::ipc::IPC_DRAIN_MAX_PER_TICK
                && dequeued < crate::ipc::IPC_DRAIN_MAX_DEQUEUES_PER_TICK =>
            {
                let Ok(req) = rx.try_recv() else {
                    break;
                };
                req
            }
            None => break,
        };
        dequeued += 1;

        if req.state.is_cancelled() {
            continue;
        }

        ready.push(req);
    }

    ready
}

impl PaneFlowApp {
    pub(crate) fn process_ipc_requests(
        &mut self,
        batch: Vec<crate::ipc::IpcRequest>,
        cx: &mut Context<Self>,
    ) {
        for req in batch {
            if !req.state.try_start() {
                continue;
            }
            let granted = req
                .grant
                .as_deref()
                .is_some_and(|grant| self.lua_config.grants.admits(grant, Instant::now()));
            let gates = paneflow_api::Gates {
                scripting: req.gates.scripting || granted,
                ..req.gates
            };
            let result = match self.handle_ipc_as(
                &req.caller,
                &req.method,
                &req.params,
                req.caller_pid,
                gates,
                cx,
            ) {
                IpcReply::Ready(result) => result,
                IpcReply::Deferred(job) => {
                    answer_off_thread(job, req.response_tx).detach();
                    continue;
                }
                IpcReply::Async(task) => {
                    let response_tx = req.response_tx;
                    cx.spawn(async move |_, _| {
                        let _ = response_tx.send(task.await);
                    })
                    .detach();
                    continue;
                }
            };
            let _ = req.response_tx.send(result);
        }
    }

    pub(crate) fn broadcast_surface_changes(&mut self, cx: &mut Context<Self>) {
        if !self.event_bus.has_subscribers() {
            return;
        }
        let current = self.collect_surface_generations(cx);
        let mut seen: HashSet<u64> = HashSet::with_capacity(current.len());
        for (sid, generation) in &current {
            seen.insert(*sid);
            if self.last_broadcast_gen.get(sid).copied() != Some(*generation) {
                self.last_broadcast_gen.insert(*sid, *generation);
                let event = serde_json::json!({
                    "type": "surface_changed",
                    "surface_id": sid,
                    "output_generation": generation,
                    "ts": crate::ipc_events::now_ms(),
                });
                self.event_bus
                    .broadcast("surface_changed", Some(*sid), &event);
            }
        }
        self.last_broadcast_gen.retain(|k, _| seen.contains(k));
    }

    pub(crate) fn handle_ipc(
        &mut self,
        method: &str,
        params: &serde_json::Value,
        caller_pid: Option<i64>,
        caller: &paneflow_api::Principal,
        gates: paneflow_api::Gates,
        cx: &mut Context<Self>,
    ) -> IpcReply {
        registry().serve(self, method, params, (caller_pid, caller), gates, cx)
    }

    pub(crate) fn handle_ipc_as(
        &mut self,
        caller: &paneflow_api::Principal,
        method: &str,
        params: &serde_json::Value,
        caller_pid: Option<i64>,
        gates: paneflow_api::Gates,
        cx: &mut Context<Self>,
    ) -> IpcReply {
        let outer = std::mem::replace(&mut self.ipc_caller, caller.clone());
        let reply = self.handle_ipc(method, params, caller_pid, caller, gates, cx);
        self.ipc_caller = outer;
        reply
    }

    pub(crate) fn ipc_caller_session(&self) -> Option<&str> {
        match &self.ipc_caller {
            paneflow_api::Principal::Pane { session, .. } => Some(session.as_str()),
            _ => None,
        }
    }
}

fn identity() -> serde_json::Value {
    serde_json::json!({
        "name": "PaneFlow",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": "jsonrpc-2.0"
    })
}

fn register_methods(builder: RegistryBuilder) -> RegistryBuilder {
    use paneflow_api::methods::{browser, config, events, surface, system, tmux, workspace};

    let builder = builder
        .inline::<system::Ping>(|_| serde_json::json!({"pong": true}))
        .inline::<system::Identify>(|_| identity())
        .inline::<system::Counters>(|_| crate::work_counters::counters())
        .ready::<system::Capabilities>(|app, _, _| {
            capabilities_value(app.ipc_gates.scripting, app.ipc_gates.orchestration)
        })
        .ready::<workspace::List>(PaneFlowApp::workspace_list)
        .asynchronous::<workspace::Create>(|app, call, cx| app.workspace_create_reply(call.raw, cx))
        .ready::<workspace::Select>(PaneFlowApp::workspace_select)
        .ready::<workspace::Close>(PaneFlowApp::workspace_close)
        .ready::<workspace::Current>(PaneFlowApp::workspace_current)
        .ready::<workspace::RestoreLayout>(PaneFlowApp::workspace_restore_layout)
        .asynchronous::<workspace::Up>(|app, call, cx| app.workspace_up_reply(call.raw, cx))
        .ready::<surface::List>(PaneFlowApp::surface_list)
        .deferred::<surface::Read>(|app, call, cx| app.surface_read_reply(call.raw, cx))
        .deferred::<surface::Search>(|app, call, cx| app.surface_search_reply(call.raw, cx))
        .ready::<surface::Rename>(PaneFlowApp::surface_rename)
        .ready::<surface::SendText>(PaneFlowApp::surface_send_text)
        .ready::<surface::SendKeystroke>(PaneFlowApp::surface_send_keystroke)
        .asynchronous::<surface::Split>(|app, call, cx| app.surface_split_reply(call.raw, cx))
        .ready::<surface::Focus>(PaneFlowApp::surface_focus)
        .ready::<surface::Status>(PaneFlowApp::surface_status)
        .ready::<surface::FleetList>(PaneFlowApp::fleet_list)
        .stream::<events::Subscribe>()
        .asynchronous::<tmux::Compat>(|app, call, cx| {
            app.tmux_compat_reply(call.raw, call.caller_pid, call.caller, cx)
        })
        .inline::<config::ListBuiltinActions>(
            |_| serde_json::json!({"actions": crate::keybindings::builtin_actions()}),
        )
        .asynchronous::<config::DispatchAction>(|app, call, cx| {
            app.client_dispatch_action_reply(call.params.name, cx)
        })
        .inline::<system::Describe>(|call| registry().describe(call.params.method.as_deref()))
        .inline_for_caller::<system::WhoAmI>(paneflow_api::Principal::whoami_value)
        .deferred::<browser::Status>(PaneFlowApp::browser_reply::<browser::Status>)
        .deferred::<browser::Install>(PaneFlowApp::browser_reply::<browser::Install>)
        .deferred::<browser::Open>(PaneFlowApp::browser_reply::<browser::Open>)
        .deferred::<browser::List>(PaneFlowApp::browser_reply::<browser::List>)
        .deferred::<browser::Claim>(PaneFlowApp::browser_reply::<browser::Claim>)
        .deferred::<browser::Close>(PaneFlowApp::browser_reply::<browser::Close>)
        .deferred::<browser::Navigate>(PaneFlowApp::browser_reply::<browser::Navigate>)
        .deferred::<browser::Reload>(PaneFlowApp::browser_reply::<browser::Reload>)
        .deferred::<browser::Back>(PaneFlowApp::browser_reply::<browser::Back>)
        .deferred::<browser::Forward>(PaneFlowApp::browser_reply::<browser::Forward>)
        .deferred::<browser::SnapshotMethod>(PaneFlowApp::browser_reply::<browser::SnapshotMethod>)
        .deferred::<browser::Act>(PaneFlowApp::browser_reply::<browser::Act>)
        .deferred::<browser::WaitFor>(PaneFlowApp::browser_reply::<browser::WaitFor>)
        .deferred::<browser::Console>(PaneFlowApp::browser_reply::<browser::Console>)
        .deferred::<browser::Network>(PaneFlowApp::browser_reply::<browser::Network>)
        .deferred::<browser::ScreenshotMethod>(
            PaneFlowApp::browser_reply::<browser::ScreenshotMethod>,
        )
        .deferred::<browser::Evaluate>(PaneFlowApp::browser_reply::<browser::Evaluate>);
    #[cfg(debug_assertions)]
    let builder = builder.asynchronous::<paneflow_api::methods::debug::ScrollReplay>(
        PaneFlowApp::debug_scroll_replay_reply,
    );
    builder
}

impl PaneFlowApp {
    fn client_dispatch_action_reply(&mut self, name: String, cx: &mut Context<Self>) -> IpcReply {
        if !crate::keybindings::is_builtin_action(&name) {
            return IpcReply::Ready(
                JsonRpcError::invalid_params(format!(
                    "no built-in action named '{name}'; client.list_actions lists them"
                ))
                .into_value(),
            );
        }
        IpcReply::Async(cx.spawn(async move |_, cx: &mut gpui::AsyncApp| {
            let dispatched = cx.update(|cx| {
                let mut dispatched = false;
                for handle in cx.windows() {
                    let Some(main) = handle.downcast::<PaneFlowApp>() else {
                        continue;
                    };
                    let Some(action) = crate::keybindings::action_for_name(&name) else {
                        continue;
                    };
                    dispatched |= main
                        .update(cx, |_, window, cx| window.dispatch_action(action, cx))
                        .is_ok();
                    if dispatched {
                        break;
                    }
                }
                dispatched
            });
            serde_json::json!({"dispatched": dispatched, "name": name})
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    fn test_ipc_request(method: &str, cancelled: bool) -> crate::ipc::IpcRequest {
        let (response_tx, _response_rx) = mpsc::channel();
        crate::ipc::IpcRequest {
            method: method.to_string(),
            params: serde_json::json!({}),
            response_tx,
            state: {
                let state = Arc::new(crate::ipc::RequestState::default());
                if cancelled {
                    state.try_cancel();
                }
                state
            },
            caller_pid: None,
            caller: paneflow_api::Principal::External,
            grant: None,
            gates: paneflow_api::Gates::CLOSED,
        }
    }

    #[test]
    fn ipc_drain_caps_live_requests_per_tick() {
        let (tx, rx) = smol::channel::unbounded();
        for _ in 0..=crate::ipc::IPC_DRAIN_MAX_PER_TICK {
            tx.try_send(test_ipc_request("surface.read", false))
                .expect("queue test request");
        }

        let ready = drain_ipc_requests(&rx, None);

        assert_eq!(ready.len(), crate::ipc::IPC_DRAIN_MAX_PER_TICK);
        assert!(
            rx.try_recv().is_ok(),
            "requests beyond the per-tick budget stay pending"
        );
    }

    #[test]
    fn ipc_drain_skips_cancelled_without_spending_live_budget() {
        let (tx, rx) = smol::channel::unbounded();
        tx.try_send(test_ipc_request("surface.split", true))
            .expect("queue cancelled request");
        for _ in 0..crate::ipc::IPC_DRAIN_MAX_PER_TICK {
            tx.try_send(test_ipc_request("surface.read", false))
                .expect("queue live request");
        }

        let ready = drain_ipc_requests(&rx, None);

        assert_eq!(ready.len(), crate::ipc::IPC_DRAIN_MAX_PER_TICK);
        assert!(
            rx.try_recv().is_err(),
            "cancelled request did not consume live handler budget"
        );
    }

    #[test]
    fn ipc_drain_caps_cancelled_dequeues_per_tick() {
        let (tx, rx) = smol::channel::unbounded();
        for _ in 0..=crate::ipc::IPC_DRAIN_MAX_DEQUEUES_PER_TICK {
            tx.try_send(test_ipc_request("surface.split", true))
                .expect("queue cancelled request");
        }

        let ready = drain_ipc_requests(&rx, None);

        assert!(ready.is_empty());
        assert!(
            rx.try_recv().is_ok(),
            "cancelled backlog drain is also bounded per tick"
        );
    }

    #[test]
    fn a_pushed_request_is_served_as_it_arrives() {
        const REQUESTS: usize = 1_000;
        let (tx, rx) = smol::channel::bounded(crate::ipc::IPC_REQUEST_QUEUE_CAPACITY);
        let origin = Instant::now();
        let sender = std::thread::spawn(move || {
            for sequence in 0..REQUESTS {
                let mut request = test_ipc_request("surface.read", false);
                request.params = serde_json::json!({
                    "sent_ns": origin.elapsed().as_nanos() as u64,
                    "sequence": sequence,
                });
                tx.try_send(request).expect("the queue has room");
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        });
        let mut delays = Vec::with_capacity(REQUESTS);
        let end = smol::block_on(serve_ipc_requests(&rx, |batch| {
            let started = origin.elapsed().as_nanos() as u64;
            for request in batch {
                let sent = request.params["sent_ns"].as_u64().unwrap();
                delays.push(std::time::Duration::from_nanos(started - sent));
            }
            true
        }));
        sender.join().unwrap();
        assert_eq!(
            end,
            IpcServeEnd::Closed,
            "the loop ends once every sender is gone"
        );
        assert_eq!(delays.len(), REQUESTS);
        delays.sort();
        let p95 = delays[REQUESTS * 95 / 100 - 1];
        eprintln!(
            "ipc push: {REQUESTS} requests, p95 {p95:?}, max {:?}",
            delays[REQUESTS - 1]
        );
        assert!(
            p95 < std::time::Duration::from_secs(1),
            "pushed requests wait for no poll tick, p95 {p95:?}"
        );
    }

    #[test]
    fn a_request_flood_yields_the_thread_between_batches() {
        let (tx, rx) = smol::channel::unbounded();
        for _ in 0..crate::ipc::IPC_DRAIN_MAX_PER_TICK * 2 {
            tx.try_send(test_ipc_request("surface.read", false))
                .expect("queue flood request");
        }
        drop(tx);
        let other_task_ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut seen_by_batch = Vec::new();
        let executor = smol::LocalExecutor::new();
        let flag = std::rc::Rc::clone(&other_task_ran);
        let serving = executor.spawn(async move {
            serve_ipc_requests(&rx, |_| {
                seen_by_batch.push(flag.get());
                true
            })
            .await;
            seen_by_batch
        });
        let flag = std::rc::Rc::clone(&other_task_ran);
        executor.spawn(async move { flag.set(true) }).detach();
        let seen_by_batch = smol::block_on(executor.run(serving));
        assert_eq!(seen_by_batch, vec![false, true]);
    }

    #[test]
    fn a_closed_request_channel_ends_the_loop_instead_of_spinning() {
        let (tx, rx) = smol::channel::bounded::<crate::ipc::IpcRequest>(1);
        drop(tx);
        let mut handled = 0usize;
        let started = Instant::now();
        let end = smol::block_on(serve_ipc_requests(&rx, |_| {
            handled += 1;
            true
        }));
        assert_eq!(end, IpcServeEnd::Closed);
        assert_eq!(handled, 0);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
