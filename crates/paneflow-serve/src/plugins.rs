mod control;

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use paneflow_api::methods::config::{ConfigProblem, Severity};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{
    SurfaceAction, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_script::plugins::Declaration;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::registry::ServeError;
use crate::server::Worker;
use crate::surface_types::{RunningSurface, Starting, SurfaceCaller, SurfaceDriver};

use control::{CALL_TIMEOUT, Connection, fields};

const CREATE_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
struct Creator {
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    flavors: Vec<Flavor>,
    #[serde(default)]
    api: CreatorApi,
}

#[derive(Default, Deserialize)]
struct CreatorApi {
    #[serde(default)]
    methods: BTreeMap<String, Method>,
    #[serde(default)]
    events: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Method {
    #[serde(default)]
    description: String,
    #[serde(default = "any_schema")]
    input_schema: Value,
    #[serde(default = "any_schema")]
    output_schema: Value,
    #[serde(default)]
    actions: Vec<SurfaceAction>,
}

fn any_schema() -> Value {
    Value::Bool(true)
}

#[derive(Deserialize)]
struct Flavor {
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    options_schema: Option<Value>,
    #[serde(default)]
    ui: Vec<String>,
    #[serde(default)]
    drag: bool,
    #[serde(default)]
    drop: Vec<String>,
}

impl Creator {
    fn describe(self, plugin: &str) -> Result<SurfaceType, String> {
        let mut names = BTreeSet::new();
        let name = self.name;
        let variants = self
            .flavors
            .into_iter()
            .map(|flavor| {
                if flavor.name.is_empty()
                    || flavor.name.contains('.')
                    || !names.insert(flavor.name.clone())
                {
                    return Err(format!(
                        "invalid or repeated variant name {:?}",
                        flavor.name
                    ));
                }
                Ok(SurfaceVariant {
                    variant: format!("{name}.{}", flavor.name),
                    name: flavor.name,
                    title: flavor.title,
                    description: flavor.description,
                    options_schema: flavor.options_schema,
                    ui: flavor.ui,
                    drag: if flavor.drag {
                        vec!["file".into()]
                    } else {
                        Vec::new()
                    },
                    drop: flavor.drop,
                    ..SurfaceVariant::default()
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(SurfaceType {
            name,
            title: self.title,
            description: self.description,
            variants,
            plugin: Some(plugin.to_string()),
            api: SurfaceApi {
                methods: self
                    .api
                    .methods
                    .into_iter()
                    .map(|(name, method)| {
                        (
                            name,
                            SurfaceMethod {
                                description: method.description,
                                input_schema: method.input_schema,
                                output_schema: method.output_schema,
                                actions: method.actions,
                            },
                        )
                    })
                    .collect(),
                events: self.api.events,
            },
            ..SurfaceType::default()
        })
    }
}

struct Held {
    connection: Arc<Connection>,
    ready: bool,
}

#[derive(Default)]
pub(crate) struct Plugins {
    held: Mutex<BTreeMap<String, Held>>,
}

impl Plugins {
    pub fn declare(
        &self,
        worker: &Arc<Worker>,
        declarations: Vec<Declaration>,
    ) -> Vec<ConfigProblem> {
        let mut problems = Vec::new();
        for declaration in declarations {
            if worker.shutdown.load(Ordering::Acquire) {
                break;
            }
            if !declaration.enabled
                || self
                    .held
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contains_key(&declaration.name)
            {
                continue;
            }
            let started = launch(worker, &declaration, |connection| {
                let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
                if worker.shutdown.load(Ordering::Acquire) {
                    return Err("the server stopped while the plugin started".into());
                }
                held.insert(
                    declaration.name.clone(),
                    Held {
                        connection: Arc::clone(connection),
                        ready: false,
                    },
                );
                Ok(())
            })
            .and_then(|drivers| {
                let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
                let plugin = held
                    .get_mut(&declaration.name)
                    .ok_or("the server stopped while the plugin started")?;
                if worker.shutdown.load(Ordering::Acquire) {
                    return Err("the server stopped while the plugin started".into());
                }
                worker.register_plugin_surface_types(drivers)?;
                plugin.ready = true;
                Ok(())
            });
            if let Err(error) = started {
                if let Some(plugin) = self
                    .held
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&declaration.name)
                {
                    plugin.connection.cancel_start();
                }
                let source = &declaration.source;
                let message = format!("{source}: plugin {}: {error}", declaration.name);
                problems.push(paneflow_script::config::problem_from_message(
                    Severity::Warning,
                    &message,
                ));
            }
        }
        problems
    }

    pub fn stop(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap_or_else(PoisonError::into_inner));
        std::thread::scope(|scope| {
            for (_, plugin) in held {
                if plugin.ready {
                    scope.spawn(move || plugin.connection.stop());
                } else {
                    plugin.connection.cancel_start();
                }
            }
        });
    }
}

fn launch(
    worker: &Arc<Worker>,
    declaration: &Declaration,
    starting: impl FnOnce(&Arc<Connection>) -> Result<(), String>,
) -> Result<Vec<Arc<dyn SurfaceDriver>>, String> {
    let owned = worker.home.join("plugins").join(&declaration.name);
    let state = owned.join("state");
    std::fs::create_dir_all(&state).map_err(|error| error.to_string())?;
    let scratch = tempfile::Builder::new()
        .prefix("scratch-")
        .tempdir_in(&owned)
        .map_err(|error| error.to_string())?;
    let mut command = Command::new(&declaration.program);
    for (key, _) in std::env::vars_os() {
        if !cfg!(windows) || !key.eq_ignore_ascii_case("SystemRoot") {
            command.env_remove(key);
        }
    }
    command
        .args(&declaration.args)
        .envs(&declaration.env)
        .current_dir(scratch.path());
    let pipes = paneflow_process::spawn_with_supervised_pipes(command)
        .map_err(|error| error.to_string())?;
    let mut hello = json!({
        "name": declaration.name,
        "state_dir": state,
        "scratch_dir": scratch.path(),
        "paneflow_version": env!("CARGO_PKG_VERSION"),
        "sessions_saved": true,
    });
    if let Some(host_id) = paneflow_host::machine::host_id() {
        hello["host_id"] = json!(host_id);
    }
    if let Some(settings) = &declaration.settings {
        hello["settings"] = settings.clone();
    }
    let (connection, welcome) =
        Connection::open(declaration.name.clone(), pipes, hello, scratch, starting)?;
    welcome
        .creators
        .into_iter()
        .map(|creator| {
            let described = creator.describe(&declaration.name)?;
            Ok(Arc::new(Driver {
                described,
                connection: Arc::clone(&connection),
            }) as Arc<dyn SurfaceDriver>)
        })
        .collect()
}

struct Driver {
    described: SurfaceType,
    connection: Arc<Connection>,
}

impl SurfaceDriver for Driver {
    fn describe(&self) -> SurfaceType {
        self.described.clone()
    }

    fn deadline(&self) -> Duration {
        CREATE_TIMEOUT + Duration::from_secs(1)
    }

    fn answers_a_sandboxed_pane(&self) -> bool {
        false
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let workspace = starting
            .workspace
            .ok_or_else(|| ServeError::internal("the surface has no workspace"))?;
        let id = starting.surface.to_string();
        let kind = if starting.saved.is_some() {
            "block.restore"
        } else {
            "block.create"
        };
        let mut frame = fields(kind, &id);
        frame.insert("session_id".into(), json!(workspace.to_string()));
        frame.insert("creator".into(), json!(self.described.name));
        frame.insert("flavor".into(), json!(starting.definition.variant));
        if let Some(options) = starting.definition.options {
            frame.insert("options".into(), json!(options));
        }
        if let Some(saved) = &starting.saved {
            frame.insert("dir".into(), json!(saved.path()));
        }
        if starting.saved.is_none()
            && let Some(caller) = starting.caller
        {
            frame.insert("caller".into(), protocol_caller(&caller));
        }
        let block = Arc::new(Block {
            connection: Arc::clone(&self.connection),
            id,
        });
        self.connection.track(block.id.clone(), starting.handle)?;
        if let Err(error) = self.connection.request(frame.into(), CREATE_TIMEOUT) {
            self.connection.forget(&block.id);
            return Err(error);
        }
        Ok(block)
    }
}

struct Block {
    connection: Arc<Connection>,
    id: String,
}

fn protocol_caller(caller: &SurfaceCaller) -> Value {
    json!({
        "client_id": caller.client_id.as_deref().unwrap_or_default(),
        "principal": {"kind": caller.principal.kind()},
    })
}

impl RunningSurface for Block {
    fn call_with_caller(
        &self,
        method: &str,
        args: Map<String, Value>,
        caller: Option<SurfaceCaller>,
    ) -> Result<Value, ServeError> {
        let mut frame = json!({
            "type": "block.call",
            "block_id": self.id,
            "method": method,
            "args": args,
        });
        if let Some(caller) = &caller {
            frame["caller"] = protocol_caller(caller);
        }
        self.connection.request(frame, CALL_TIMEOUT)
    }

    fn event(&self, event: &SurfaceEvent) -> Result<bool, ServeError> {
        let body =
            serde_json::to_value(event).map_err(|error| ServeError::internal(error.to_string()))?;
        self.connection.event(&self.id, body)?;
        Ok(true)
    }

    fn save(&self, folder: &paneflow_home::held::Folder) -> Result<bool, ServeError> {
        self.connection.request(
            json!({
                "type": "block.snapshot",
                "block_id": self.id,
                "dir": folder.path(),
            }),
            CALL_TIMEOUT,
        )?;
        folder
            .names()
            .map(|names| !names.is_empty())
            .map_err(|error| ServeError::internal(error.to_string()))
    }

    fn stop(&self) {
        self.connection.forget(&self.id);
        let _ = self.connection.request(
            json!({
                "type": "block.close",
                "block_id": self.id,
            }),
            CLOSE_TIMEOUT,
        );
    }
}
