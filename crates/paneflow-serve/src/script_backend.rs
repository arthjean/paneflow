use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use paneflow_api::methods::host::PERFORM_ACTIONS;
use paneflow_api::methods::prompt::Request;
use paneflow_api::methods::surface_type::CallSurface;
use paneflow_api::{Catalog, Method, Owner, Principal};
use paneflow_ipc_client::IpcTransport;
use paneflow_script::{
    Backend, CallError, Discovery, EventFeed, FeedFrame, PaneContext, QueueTarget, Queued,
    SessionIds,
};
use serde_json::{Value, json};

use crate::authority::Acting;
use crate::event_log::{Delivery, Filter, Subscription};
use crate::layout_authority::ConnectionId;
use crate::server::Worker;

const DISPATCH_ACTION: &str = "client.dispatch_action";

pub struct WorkerBackend {
    worker: Weak<Worker>,
    catalog: Option<Catalog>,
    callable: Option<Catalog>,
    sessions: Mutex<HashMap<String, SessionIds>>,
}

impl WorkerBackend {
    pub fn new(worker: &Arc<Worker>) -> Self {
        Self {
            worker: Arc::downgrade(worker),
            catalog: paneflow_api::catalog().ok(),
            callable: paneflow_api::host_catalog().ok(),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn worker(&self) -> Result<Arc<Worker>, CallError> {
        self.worker.upgrade().ok_or_else(|| {
            CallError::new("the Paneflow worker is stopping", CallError::UNAVAILABLE)
        })
    }

    fn call_client(
        &self,
        method: &str,
        params: Value,
        fallback: bool,
        acting: &Acting,
    ) -> Result<Value, CallError> {
        let performed = PERFORM_ACTIONS
            .iter()
            .find(|(_, performed)| *performed == method)
            .map(|(action, _)| *action);
        if crate::control_lane::WORKSPACE_READS.contains(&method) {
            let worker = self.worker()?;
            return crate::control_lane::read_workspaces(&worker, &acting.principal, method)
                .map_err(|error| CallError::new(error.message, error.code));
        }
        match (performed, acting.client.as_deref()) {
            (Some(action), Some(client)) => self
                .worker()?
                .core
                .host()
                .perform_on_client(&acting.principal, client, action, params)
                .map_err(|message| CallError::new(message, CallError::UNAVAILABLE)),
            _ if fallback => self.call_host(method, params),
            (Some(_), None) => Err(CallError::new(
                format!(
                    "{method} runs in a Paneflow window, and no window client started this run"
                ),
                CallError::UNAVAILABLE,
            )),
            (None, _) => Err(CallError::new(
                format!(
                    "{method} is answered by a Paneflow window, which the server does not reach; use a server method instead"
                ),
                CallError::UNAVAILABLE,
            )),
        }
    }

    fn call_host(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.worker()?
            .core
            .transport()
            .call(method, params)
            .map_err(|message| wire_error(&message))
    }

    fn call_worker(
        &self,
        method: &str,
        params: &Value,
        acting: &Acting,
    ) -> Result<Value, CallError> {
        let worker = self.worker()?;
        let client = acting
            .client
            .as_deref()
            .and_then(|client| worker.connection_of_client(client));
        let registry = crate::registry::registry()
            .map_err(|error| CallError::new(error.message, error.code))?;
        registry
            .call(&worker, method, params, &acting.principal, client)
            .map_err(|error| CallError::new(error.message, error.code))
    }

    fn acting(&self, grant: Option<&str>) -> Result<Acting, CallError> {
        Ok(self.worker()?.acting.resolve(grant))
    }

    fn authorize_forward(
        &self,
        descriptor: &paneflow_api::Descriptor,
        acting: &Principal,
        params: &mut Value,
    ) -> Result<(), CallError> {
        if matches!(acting, Principal::Worker) {
            return Ok(());
        }
        let worker = self.worker()?;
        crate::authority::authorize_call(&worker, acting, descriptor, params)
            .map(drop)
            .map_err(|error| CallError::new(error.message, error.code))
    }

    fn learn(&self) {
        let Ok(listed) = self.call_host("surface.list", json!({})) else {
            return;
        };
        for row in listed["surfaces"].as_array().into_iter().flatten() {
            let Some(surface) = row["surface_id"].as_u64() else {
                continue;
            };
            let Ok(status) = self.call_host("surface.status", json!({"surface_id": surface}))
            else {
                continue;
            };
            if let Some(session) = status["session"].as_str() {
                self.sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(
                        session.to_string(),
                        SessionIds {
                            surface_id: Some(surface),
                            pane_id: None,
                            tab_id: row["tab_id"].as_u64(),
                            workspace_id: row["workspace_id"].as_u64(),
                        },
                    );
            }
        }
    }
}

pub fn wire_error(message: &str) -> CallError {
    let code = message
        .split("paneflow error ")
        .nth(1)
        .and_then(|rest| rest.split(':').next())
        .and_then(|code| code.trim().parse().ok())
        .unwrap_or(CallError::UNAVAILABLE);
    CallError::new(message, code)
}

impl WorkerBackend {
    fn queue_client(&self, target: &QueueTarget, grant: Option<&str>) -> Result<String, String> {
        let worker = self.worker().map_err(|error| error.message)?;
        let host = worker.core.host();
        let in_workspace = |workspace: u64| {
            host.app_attached_to(workspace)
                .ok_or_else(|| format!("no window is attached to workspace {workspace}"))
        };
        match target {
            QueueTarget::Asker => self
                .acting(grant)
                .map_err(|error| error.message)?
                .client
                .ok_or_else(|| "no client asked for this work: pass client_id".to_string()),
            QueueTarget::Client(client) if host.client_connected(client) => Ok(client.clone()),
            QueueTarget::Client(client) => Err(format!("no connected client has the id {client}")),
            QueueTarget::Workspace(workspace) => in_workspace(*workspace),
            QueueTarget::Surface(surface) => worker
                .layout
                .surface_ids(paneflow_layout::SurfaceId(*surface))
                .and_then(|ids| ids.workspace_id)
                .ok_or_else(|| format!("no workspace holds surface {surface}"))
                .and_then(in_workspace),
        }
    }
}

impl Backend for WorkerBackend {
    fn discover(&self) -> Discovery {
        Discovery {
            methods: self
                .catalog
                .iter()
                .flat_map(Catalog::iter)
                .map(|descriptor| descriptor.describe_from(true))
                .collect(),
            unavailable: None,
            context: PaneContext::default(),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.call_granted(method, params, None)
    }

    fn call_granted(
        &self,
        method: &str,
        params: Value,
        grant: Option<&str>,
    ) -> Result<Value, CallError> {
        let Some(descriptor) = self
            .callable
            .as_ref()
            .and_then(|catalog| catalog.get(method))
        else {
            return Err(CallError::new(
                format!("Method not found: {method}"),
                CallError::METHOD_NOT_FOUND,
            ));
        };
        let mut acting = self.acting(grant)?;
        if method == paneflow_api::methods::host::ServerPluginRestart::SPEC.name {
            if acting.principal != Principal::Worker {
                return Err(CallError::new(
                    "a delegated script action cannot restart a server plugin",
                    paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
                ));
            }
            let asked: paneflow_api::methods::host::ServerPluginRestartParams =
                serde_json::from_value(params).map_err(|error| {
                    CallError::new(error.to_string(), CallError::INVALID_PARAMS)
                })?;
            let worker = self.worker()?;
            worker
                .plugins
                .restart(&worker, &asked.name)
                .map_err(|error| CallError::new(error.message, CallError::UNAVAILABLE))?;
            return Ok(json!({}));
        }
        if method == CallSurface::SPEC.name
            && let Some((method, mut routed)) =
                crate::surface_types::methods::api_call(&self.worker()?, &params)
            && let Some(descriptor) = self
                .callable
                .as_ref()
                .and_then(|catalog| catalog.get(method))
        {
            self.authorize_forward(descriptor, &acting.principal, &mut routed)?;
            return self.call_host(method, routed).map(|answer| {
                paneflow_host::control::answer_about_surface(answer, params["surface_id"].clone())
            });
        }
        if crate::surface_types::methods::waits_for_a_host(method, &params) {
            self.worker()?.acting.release_order(grant);
        }
        if descriptor.spec.owner == Owner::Worker {
            return self.call_worker(method, &params, &acting);
        }
        if descriptor.spec.owner == Owner::Window && acting.principal == Principal::Worker {
            acting.principal = Principal::External;
        }
        let mut params = params;
        self.authorize_forward(descriptor, &acting.principal, &mut params)?;
        match descriptor.spec.owner {
            Owner::Window => self.call_client(
                method,
                params,
                descriptor.spec.fallback == Some(Owner::Host),
                &acting,
            ),
            Owner::Host | Owner::Worker => self.call_host(method, params),
        }
    }

    fn ask(&self, method: &str, params: Value, grant: Option<&str>) -> Result<Value, CallError> {
        let worker = self.worker()?;
        worker.acting.release_order(grant);
        if method != Request::SPEC.name {
            return self.call(method, params);
        }
        let params = serde_json::from_value(params)
            .map_err(|error| CallError::new(error.to_string(), CallError::INVALID_PARAMS))?;
        worker
            .request_prompt_for(
                worker.acting.asker_of(grant),
                params,
                &Principal::Worker,
                ConnectionId::INTERNAL,
            )
            .and_then(crate::server::to_value)
            .map_err(|error| CallError::new(error.message, error.code))
    }

    fn check_queue(&self, queued: &Queued, grant: Option<&str>) -> Result<(), String> {
        if queued.is_plain() {
            return Ok(());
        }
        self.queue_client(&queued.target, grant).map(drop)
    }

    fn queue(&self, queued: Queued, grant: Option<&str>) -> Result<(), CallError> {
        if queued.is_plain() {
            return self
                .call_granted(DISPATCH_ACTION, json!({"name": queued.name}), grant)
                .map(drop);
        }
        self.queue_client(&queued.target, grant)
            .and_then(|client| {
                self.worker()
                    .map_err(|error| error.message)?
                    .core
                    .host()
                    .queue_on_client(&client, &queued.name, queued.args)
            })
            .map_err(|message| CallError::new(message, CallError::UNAVAILABLE))
    }

    fn call_server(
        &self,
        client_id: &str,
        server: &str,
        method: &str,
        args: Value,
    ) -> Result<Value, CallError> {
        self.worker()?
            .core
            .host()
            .call_through_client(client_id, server, method, args)
            .map_err(|message| CallError::new(message, CallError::UNAVAILABLE))
    }

    fn follow(&self) -> Result<Box<dyn EventFeed>, CallError> {
        let worker = self.worker()?;
        let subscription = subscribe(&worker)?;
        Ok(Box::new(LogFeed {
            worker: self.worker.clone(),
            subscription: Some(subscription),
        }))
    }

    fn resolve_session(&self, session: &str) -> Option<SessionIds> {
        let cached = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned();
        if cached.is_some() {
            return cached;
        }
        self.learn();
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned()
    }

    fn window_attached(&self, grant: Option<&str>) -> bool {
        let (Ok(acting), Ok(worker)) = (self.acting(grant), self.worker()) else {
            return false;
        };
        acting
            .client
            .is_some_and(|client| worker.core.host().client_connected(&client))
    }
}

fn subscribe(worker: &Worker) -> Result<Subscription, CallError> {
    let filter = Filter::new(None, None).map_err(|message| CallError::new(message, -32602))?;
    worker.events.follow(None, None, filter).map_err(|evicted| {
        CallError::new(
            format!("the event log refused the follower at seq {}", evicted.seq),
            CallError::UNAVAILABLE,
        )
    })
}

struct LogFeed {
    worker: Weak<Worker>,
    subscription: Option<Subscription>,
}

impl EventFeed for LogFeed {
    fn next(&mut self, timeout: Duration) -> FeedFrame {
        let Some(subscription) = self.subscription.as_ref() else {
            std::thread::sleep(timeout);
            return FeedFrame::Idle;
        };
        match subscription.next(timeout) {
            Delivery::Event(logged) => match serde_json::from_str(&logged.line) {
                Ok(value) => FeedFrame::Event(value),
                Err(_) => FeedFrame::Idle,
            },
            Delivery::Quiet => FeedFrame::Idle,
            Delivery::Overflowed => {
                let renewed = self.worker.upgrade().and_then(|worker| {
                    worker.events.unfollow(subscription.id);
                    subscribe(&worker).ok()
                });
                self.subscription = renewed;
                FeedFrame::Resync
            }
            Delivery::Closed => {
                self.subscription = None;
                FeedFrame::Disconnected("the worker closed its event log".to_string())
            }
        }
    }
}

impl Drop for LogFeed {
    fn drop(&mut self) {
        if let (Some(worker), Some(subscription)) = (self.worker.upgrade(), &self.subscription) {
            worker.events.unfollow(subscription.id);
        }
    }
}
