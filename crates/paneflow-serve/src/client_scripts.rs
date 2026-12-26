use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use paneflow_api::methods::clients::{
    ClientScriptSource, MAX_SCRIPT_BYTES, MAX_SCRIPT_NAME_BYTES, MAX_SCRIPTS, SCRIPT_REFUSED,
    ScriptSet,
};
use paneflow_api::methods::config::{
    BindingTarget, ClientKeymapParams, ConfigProblem, InvokeContext, Keymap, Severity,
};
use paneflow_api::methods::host::PERFORM_ACTIONS;
use paneflow_api::methods::prompt::Request;
use paneflow_api::{Method, Principal};
use paneflow_host::departure::Departure;
use paneflow_host::worker_lane::{ScriptStopped, Voice};
use paneflow_script::config::{KeyPress, problem_from_message};
use paneflow_script::{CallError, QueueTarget, Queued, SessionIds, isolated};
use serde_json::{Value, json};

use crate::layout_authority::ConnectionId;
use crate::registry::ServeError;
use crate::server::Worker;
use messages::Asked;
use process::ScriptProcess;

mod messages;
mod process;
mod runner;

pub use process::{MEMORY_LIMIT, OUT_OF_MEMORY, SCRIPT_SUBCOMMAND, run_scripts_in_this_program};
pub use runner::run_scripts;

const RUNTIMES_PER_CALLER: usize = 8;
const RUNTIMES: usize = 32;
const MAX_DIAGNOSTICS: usize = 100;
const WHOAMI: &str = "system.whoami";
const DISPATCH_ACTION: &str = "client.dispatch_action";

pub(crate) struct Script {
    serial: u64,
    pub(crate) keymap: Keymap,
    process: Arc<ScriptProcess>,
    departure: Arc<Departure>,
}

impl Script {
    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    fn end(&self) {
        self.process.end("the script was removed");
        self.departure.leave();
    }
}

#[derive(Default)]
struct Desks {
    scripts: HashMap<ConnectionId, Arc<Script>>,
    layers: HashMap<ConnectionId, (u64, Arc<ClientKeymapParams>)>,
}

#[derive(Default)]
pub struct ClientScripts {
    desks: Mutex<Desks>,
    slots: Arc<Mutex<HashMap<String, usize>>>,
    serial: AtomicU64,
}

struct SlotHeld {
    slots: Arc<Mutex<HashMap<String, usize>>>,
    caller: String,
}

impl Drop for SlotHeld {
    fn drop(&mut self) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = slots.get_mut(&self.caller) {
            *held -= 1;
            if *held == 0 {
                slots.remove(&self.caller);
            }
        }
    }
}

fn refused(message: impl Into<String>, mut problems: Vec<ConfigProblem>) -> ServeError {
    let message = message.into();
    if problems.is_empty() {
        problems.push(problem_from_message(Severity::Error, &message));
    }
    ServeError {
        code: crate::protocol::ERR_INVALID_PARAMS,
        message: isolated::clipped(&message),
        data: Some(json!({
            "reason": SCRIPT_REFUSED,
            "diagnostics": told(problems),
        })),
    }
}

fn told(problems: Vec<ConfigProblem>) -> Vec<ConfigProblem> {
    problems
        .into_iter()
        .take(MAX_DIAGNOSTICS)
        .map(|problem| ConfigProblem {
            message: isolated::clipped(&problem.message),
            ..problem
        })
        .collect()
}

fn check(sources: &[ClientScriptSource]) -> Result<(), String> {
    if sources.len() > MAX_SCRIPTS {
        return Err(format!("a client gives at most {MAX_SCRIPTS} scripts"));
    }
    let bytes: usize = sources.iter().map(|script| script.source.len()).sum();
    if bytes > MAX_SCRIPT_BYTES {
        return Err(format!(
            "the scripts are {bytes} bytes, and the limit is {MAX_SCRIPT_BYTES}"
        ));
    }
    for name in sources.iter().filter_map(|script| script.name.as_deref()) {
        if name.is_empty() || name.len() > MAX_SCRIPT_NAME_BYTES || name.contains(char::is_control)
        {
            return Err(format!(
                "a script name is 1 to {MAX_SCRIPT_NAME_BYTES} bytes without control characters"
            ));
        }
    }
    Ok(())
}

impl ClientScripts {
    fn lock(&self) -> MutexGuard<'_, Desks> {
        self.desks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn of(&self, connection: ConnectionId) -> Option<Arc<Script>> {
        self.lock().scripts.get(&connection).cloned()
    }

    pub(crate) fn layers_of(
        &self,
        connection: ConnectionId,
    ) -> Option<(u64, Arc<ClientKeymapParams>)> {
        self.lock().layers.get(&connection).cloned()
    }

    pub(crate) fn keep_layers(
        &self,
        worker: &Worker,
        connection: ConnectionId,
        layers: &ClientKeymapParams,
    ) {
        let serial = self.serial.fetch_add(1, Ordering::Relaxed);
        let mut desks = self.lock();
        if worker.control_client_of(connection).is_some() {
            desks
                .layers
                .insert(connection, (serial, Arc::new(layers.clone())));
        }
    }

    fn take_slot(&self, principal: &Principal) -> Result<SlotHeld, ServeError> {
        let caller = principal.whoami_value().to_string();
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let own = slots.get(&caller).copied().unwrap_or_default();
        if own >= RUNTIMES_PER_CALLER || slots.values().sum::<usize>() >= RUNTIMES {
            return Err(refused(
                "too many clients have scripts; remove the scripts of another client",
                Vec::new(),
            ));
        }
        slots.insert(caller.clone(), own + 1);
        drop(slots);
        Ok(SlotHeld {
            slots: Arc::clone(&self.slots),
            caller,
        })
    }

    pub(crate) fn set(
        &self,
        worker: &Arc<Worker>,
        connection: ConnectionId,
        client_id: &str,
        sources: Vec<ClientScriptSource>,
        voice: Voice,
        stopped: ScriptStopped,
    ) -> Result<ScriptSet, ServeError> {
        check(&sources).map_err(|message| refused(message, Vec::new()))?;
        if sources.is_empty() {
            let removed = self.lock().scripts.remove(&connection);
            if let Some(removed) = removed {
                removed.end();
            }
            return Ok(ScriptSet::default());
        }
        let slot = self.take_slot(&worker.principal_of(connection))?;
        let departure = Arc::new(Departure::default());
        let backend = Arc::new(ScriptBackend {
            worker: Arc::downgrade(worker),
            voice,
            stopped,
            client_id: client_id.to_string(),
            connection,
            departure: Arc::clone(&departure),
        });
        let (process, mut loaded) =
            ScriptProcess::load(slot, backend, sources).map_err(|message| {
                departure.leave();
                refused(message, Vec::new())
            })?;
        if !loaded.ok {
            departure.leave();
            return Err(refused(loaded.error.unwrap_or_default(), loaded.problems));
        }
        let keymap = loaded.keymap();
        let bindings = keymap
            .bindings
            .iter()
            .filter(|row| row.target == BindingTarget::Function)
            .cloned()
            .collect();
        let script = Arc::new(Script {
            serial: self.serial.fetch_add(1, Ordering::Relaxed),
            keymap,
            process,
            departure,
        });
        let replaced = {
            let mut desks = self.lock();
            if worker.control_client_of(connection).is_none() {
                Err("the client left while its script loaded".to_string())
            } else if let Some(reason) = script.process.ended() {
                Err(reason)
            } else {
                Ok(desks.scripts.insert(connection, Arc::clone(&script)))
            }
        };
        match replaced {
            Ok(earlier) => {
                if let Some(earlier) = earlier {
                    earlier.end();
                }
            }
            Err(reason) => {
                script.end();
                return Err(refused(reason, Vec::new()));
            }
        }
        Ok(ScriptSet {
            bindings,
            all_keys: None,
            diagnostics: told(loaded.problems),
        })
    }

    pub(crate) fn forget(&self, connection: ConnectionId) {
        let ended = {
            let mut desks = self.lock();
            desks.layers.remove(&connection);
            desks.scripts.remove(&connection)
        };
        if let Some(ended) = ended {
            ended.end();
        }
    }

    fn remove_stopped(&self, connection: ConnectionId, process: &Arc<ScriptProcess>) -> bool {
        let mut desks = self.lock();
        let is_its_script = desks
            .scripts
            .get(&connection)
            .is_some_and(|script| Arc::ptr_eq(&script.process, process));
        if is_its_script {
            desks.scripts.remove(&connection);
        }
        is_its_script
    }

    pub(crate) fn end_all(&self) {
        let ended = std::mem::take(&mut *self.lock());
        for script in ended.scripts.into_values() {
            script.end();
        }
    }

    pub fn running(&self) -> usize {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .sum()
    }

    pub(crate) fn hear(&self, connection: ConnectionId, frame: &Value) -> Option<String> {
        self.of(connection)?.process.hear(frame)
    }

    pub(crate) fn call_function(
        &self,
        script: &Script,
        index: usize,
        press: KeyPress,
        context: InvokeContext,
    ) -> Result<bool, ServeError> {
        match script.process.call_function(index, press, context) {
            Some(Ok(taken)) => Ok(taken),
            Some(Err(mut failure)) => {
                failure.message = isolated::clipped(&failure.message);
                Err(crate::config_runtime::action_error(failure))
            }
            None => Ok(false),
        }
    }
}

struct ScriptBackend {
    worker: Weak<Worker>,
    voice: Voice,
    stopped: ScriptStopped,
    client_id: String,
    connection: ConnectionId,
    departure: Arc<Departure>,
}

impl ScriptBackend {
    fn say(&self, method: &str, params: Value) -> Result<Value, CallError> {
        if method == paneflow_api::methods::host::ServerPluginRestart::SPEC.name {
            return Err(CallError::new(
                "a client script cannot restart a server plugin",
                paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
            ));
        }
        let say = |params| {
            self.speak(|| {
                (self.voice)(method, params)
                    .map_err(|error| CallError::new(error.message, error.code))
            })
        };
        match self.worker.upgrade() {
            Some(worker) => crate::script_surfaces::ask_the_host(&worker, method, params, say),
            None => say(params),
        }
    }

    fn speak(&self, ask: impl FnOnce() -> Result<Value, CallError>) -> Result<Value, CallError> {
        if self.departure.has_left() {
            return Err(CallError::new(
                "the client of this script left",
                CallError::UNAVAILABLE,
            ));
        }
        self.departure.while_answering(ask)
    }

    fn perform(&self, action: &str, args: Value) -> Result<Value, CallError> {
        self.say(
            "client.perform",
            json!({"client_id": self.client_id, "action": action, "args": args}),
        )
        .map(|mut performed| performed["result"].take())
    }

    fn process_ended(&self, process: &Arc<ScriptProcess>, reason: &str) {
        self.departure.leave();
        let was_in_force = self.worker.upgrade().is_some_and(|worker| {
            worker
                .config
                .scripts
                .remove_stopped(self.connection, process)
        });
        if was_in_force {
            (self.stopped)(reason);
        }
    }

    fn log(&self, level: &str, message: &str) {
        log::debug!(
            "script of {} [{}]: {}",
            self.client_id,
            level.escape_debug(),
            message.escape_debug()
        );
    }

    fn report(&self, message: &str) {
        log::info!("script of {}: {}", self.client_id, message.escape_debug());
    }

    fn answer(&self, asked: Asked) -> Result<Value, CallError> {
        match asked {
            Asked::Call { method, params } => self.call(&method, params),
            Asked::Prompt {
                method,
                params,
                grant,
            } => self.ask(&method, params, grant.as_deref()),
            Asked::Queue(queued) => self.queue(queued).map(|()| Value::Null),
            Asked::CheckQueue(queued) => self
                .check_queue(&queued)
                .map(|()| Value::Null)
                .map_err(|message| CallError::new(message, CallError::UNAVAILABLE)),
            Asked::Session(session) => Ok(json!(self.resolve_session(&session))),
            Asked::WindowAttached => Ok(Value::Bool(self.window_attached())),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let performed = PERFORM_ACTIONS
            .iter()
            .find(|(_, performed)| *performed == method);
        match performed {
            Some((action, _)) => self.perform(action, params),
            None => self.say(method, params),
        }
    }

    fn ask(&self, method: &str, params: Value, grant: Option<&str>) -> Result<Value, CallError> {
        let Some(worker) = self.worker.upgrade() else {
            return self.say(method, params);
        };
        worker.acting.release_order(grant);
        if method != Request::SPEC.name {
            return self.say(method, params);
        }
        let params = serde_json::from_value(params)
            .map_err(|error| CallError::new(error.to_string(), CallError::INVALID_PARAMS))?;
        self.say(WHOAMI, json!({}))?;
        self.speak(|| {
            worker
                .request_prompt_for(
                    Some(self.connection),
                    params,
                    &worker.principal_of(self.connection),
                    self.connection,
                )
                .and_then(crate::server::to_value)
                .map_err(|error| CallError::new(error.message, error.code))
        })
    }

    fn check_queue(&self, queued: &Queued) -> Result<(), String> {
        let own = match &queued.target {
            QueueTarget::Asker => true,
            QueueTarget::Client(client) => *client == self.client_id,
            QueueTarget::Workspace(_) | QueueTarget::Surface(_) => false,
        };
        if own {
            Ok(())
        } else {
            Err("a client script queues actions for its own client only".to_string())
        }
    }

    fn queue(&self, queued: Queued) -> Result<(), CallError> {
        self.check_queue(&queued)
            .map_err(|message| CallError::new(message, CallError::UNAVAILABLE))?;
        if queued.args.is_none() {
            return self
                .call(DISPATCH_ACTION, json!({"name": queued.name}))
                .map(drop);
        }
        let Some(worker) = self.worker.upgrade() else {
            return Err(CallError::new(
                "the server is stopping",
                CallError::UNAVAILABLE,
            ));
        };
        worker
            .core
            .host()
            .queue_on_client(&self.client_id, &queued.name, queued.args)
            .map_err(|message| CallError::new(message, CallError::UNAVAILABLE))
    }

    fn resolve_session(&self, session: &str) -> Option<SessionIds> {
        let worker = self.worker.upgrade()?;
        let (workspace, surface) = worker.layout.terminal_address(session)?;
        Some(SessionIds {
            surface_id: Some(surface),
            workspace_id: Some(workspace),
            ..SessionIds::default()
        })
    }

    fn window_attached(&self) -> bool {
        self.worker
            .upgrade()
            .is_some_and(|worker| worker.core.host().client_connected(&self.client_id))
    }
}
