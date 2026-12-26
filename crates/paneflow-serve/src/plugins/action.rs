use std::sync::{Arc, Weak};
use std::time::Duration;

use paneflow_api::Principal;
use paneflow_api::methods::config::{InvokeContext, InvokeParams};
use paneflow_host::departure::Departure;
use paneflow_plugin::protocol::{ApiAction, SURFACE_CALLBACK_WAIT};
use paneflow_script::action_lifetime::ActionLifetime;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::authority::SurfaceGrant;
use crate::server::Worker;
use crate::surface_types::{SurfaceCaller, SurfaceHandle};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Invocation {
    pub name: String,
    args: Map<String, Value>,
    wait_ms: u64,
}

impl Invocation {
    pub(super) fn from_action(action: ApiAction) -> Result<Self, String> {
        if action.target.is_some() {
            return Err("a surface action uses the current block".into());
        }
        serde_json::from_value(Value::Object(action.args)).map_err(|error| error.to_string())
    }

    pub(super) fn prepare(
        self,
        handle: &SurfaceHandle,
        caller: &SurfaceCaller,
        departure: Option<Arc<Departure>>,
    ) -> Result<(Arc<Worker>, InvokeParams, SurfaceAction), String> {
        if caller.principal != Principal::Window {
            return Err("only a window can authorize this configured surface action".into());
        }
        let worker = handle
            .event_worker_for(caller)
            .map_err(|error| error.message)?;
        let client = caller
            .client_id
            .as_ref()
            .filter(|client| worker.core.host().client_connected(client))
            .ok_or("the action's window is no longer connected")?;
        crate::authority::refuse_in_sandbox(&worker, &caller.principal, "a configured action")
            .map_err(|error| error.message)?;
        let wait = Duration::from_millis(self.wait_ms);
        if wait.is_zero() || wait > SURFACE_CALLBACK_WAIT {
            return Err("the action must fit within the Lua callback deadline".into());
        }
        let lifetime = Arc::new(ActionLifetime::new(wait));
        let watch = worker.events.watch_surface_action(handle.id(), &lifetime);
        let surface = paneflow_layout::SurfaceId(handle.id());
        let mut context = InvokeContext {
            origin: Some("script".into()),
            surface_id: Some(handle.id()),
            workspace_id: worker
                .layout
                .snapshot()
                .state
                .workspace_of_surface(surface)
                .map(|workspace| workspace.id.get()),
            client_id: caller.client_id.clone(),
            ..InvokeContext::default()
        };
        let grant = worker.acting.start_with_surface_grant(
            caller.principal.clone(),
            Some(caller.connection),
            &mut context,
            Some(SurfaceGrant {
                lifetime: Arc::clone(&lifetime),
                departure,
                host: Arc::downgrade(worker.core.host()),
                client: client.clone(),
            }),
        );
        let operation = SurfaceAction {
            worker: Arc::downgrade(&worker),
            lifetime,
            grant,
            watch,
        };
        handle
            .event_worker_for(caller)
            .map_err(|error| error.message)?;
        Ok((
            worker,
            InvokeParams {
                name: self.name,
                args: Some(self.args),
                ctx: Some(context),
                wait_ms: None,
            },
            operation,
        ))
    }
}

pub(super) struct SurfaceAction {
    worker: Weak<Worker>,
    pub(super) lifetime: Arc<ActionLifetime>,
    grant: String,
    watch: u64,
}

impl Drop for SurfaceAction {
    fn drop(&mut self) {
        self.lifetime.cancel();
        if let Some(worker) = self.worker.upgrade() {
            worker.acting.end(&self.grant);
            worker.events.unwatch_surface_action(self.watch);
        }
    }
}
