use std::sync::{Arc, Weak};
use std::time::Duration;

use paneflow_api::Principal;
use paneflow_api::methods::config::{InvokeContext, InvokeParams};
use paneflow_host::departure::Departure;
use paneflow_plugin::protocol::{ApiAction, SURFACE_CALLBACK_WAIT};
use paneflow_script::action_lifetime::ActionLifetime;
use serde::Deserialize;
use serde_json::{Map, Value, json};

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

pub(super) enum CreatorTarget {
    Action,
    Method,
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
        let (worker, client) = action_caller(handle, caller)?;
        let mut operation =
            SurfaceAction::watch(&worker, handle.id(), Duration::from_millis(self.wait_ms))?;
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
        operation.grant = Some(worker.acting.start_with_surface_grant(
            caller.principal.clone(),
            Some(caller.connection),
            &mut context,
            Some(SurfaceGrant {
                lifetime: Arc::clone(&operation.lifetime),
                departure,
                host: Arc::downgrade(worker.core.host()),
                client: client.to_owned(),
            }),
        ));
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

    pub(super) fn resolve_creator(
        self,
        handle: &SurfaceHandle,
        caller: &SurfaceCaller,
        target: CreatorTarget,
    ) -> Result<(Value, SurfaceAction), String> {
        let (worker, _) = action_caller(handle, caller)?;
        let operation =
            SurfaceAction::watch(&worker, handle.id(), Duration::from_millis(self.wait_ms))?;
        let described = handle.surface_type();
        let (creator, name) = self
            .name
            .split_once('.')
            .ok_or("expected a qualified creator name")?;
        if creator != described.name {
            return Err("the action or method must belong to this block's creator".into());
        }
        let mut matches = described.api.methods.iter().flat_map(|(method, info)| {
            info.actions
                .iter()
                .filter(move |action| action.name == name)
                .map(move |action| (method, info, action))
        });
        let (method, info, params) = match target {
            CreatorTarget::Action => {
                let (method, info, action) = matches
                    .next()
                    .ok_or("unknown action for this block's creator")?;
                if matches.next().is_some() {
                    return Err("the creator action name matches more than one declaration".into());
                }
                if !self.args.is_empty() {
                    return Err("this creator action takes only its fixed arguments".into());
                }
                (
                    method.as_str(),
                    info,
                    Value::Object(action.args.clone().unwrap_or_default()),
                )
            }
            CreatorTarget::Method => {
                if matches.next().is_some() {
                    return Err("a named creator action already uses this method name".into());
                }
                if matches!(name, "drag" | "drop") {
                    return Err("drag and drop use the surface's data transfer calls".into());
                }
                let info = described
                    .api
                    .methods
                    .get(name)
                    .ok_or("unknown method for this block's creator")?;
                (name, info, Value::Object(self.args))
            }
        };
        paneflow_api::schema::validate(&info.input_schema, &params)
            .map_err(|error| format!("{method}: {error}"))?;
        action_caller(handle, caller)?;
        Ok((
            json!({"creator_action":{"method":method,"args":params}}),
            operation,
        ))
    }
}

fn action_caller<'a>(
    handle: &SurfaceHandle,
    caller: &'a SurfaceCaller,
) -> Result<(Arc<Worker>, &'a str), String> {
    if caller.principal != Principal::Window {
        return Err("only a window can authorize this surface action".into());
    }
    let worker = handle
        .event_worker_for(caller)
        .map_err(|error| error.message)?;
    let client = caller
        .client_id
        .as_deref()
        .filter(|client| worker.core.host().client_connected(client))
        .ok_or("the action's window is no longer connected")?;
    crate::authority::refuse_in_sandbox(&worker, &caller.principal, "a surface action")
        .map_err(|error| error.message)?;
    Ok((worker, client))
}

pub(super) struct SurfaceAction {
    worker: Weak<Worker>,
    pub(super) lifetime: Arc<ActionLifetime>,
    grant: Option<String>,
    watch: u64,
}

impl SurfaceAction {
    pub(super) fn watch(
        worker: &Arc<Worker>,
        surface: u64,
        wait: Duration,
    ) -> Result<Self, String> {
        if wait.is_zero() || wait > SURFACE_CALLBACK_WAIT {
            return Err("the action must fit within the Lua callback deadline".into());
        }
        let lifetime = Arc::new(ActionLifetime::new(wait));
        let watch = worker.events.watch_surface_action(surface, &lifetime);
        Ok(Self {
            worker: Arc::downgrade(worker),
            lifetime,
            grant: None,
            watch,
        })
    }
}

impl Drop for SurfaceAction {
    fn drop(&mut self) {
        self.lifetime.cancel();
        if let Some(worker) = self.worker.upgrade() {
            if let Some(grant) = &self.grant {
                worker.acting.end(grant);
            }
            worker.events.unwatch_surface_action(self.watch);
        }
    }
}
