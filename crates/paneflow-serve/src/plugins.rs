mod action;
mod control;
mod data;
mod lifecycle;
mod output;
mod projection;
pub(crate) use lifecycle::Plugins;

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{
    OpenFormat, OpenRank, SurfaceAction, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_host::drawn::Screen;
use paneflow_plugin::protocol::{API_MAX, API_MIN, BlockNotice, Creator, Hello, OpenClaim};
use paneflow_process::ProcError;
use paneflow_script::plugins::Declaration;
use serde_json::{Map, Value, json};

use crate::registry::ServeError;
use crate::server::Worker;
use crate::surface_states::NotSaved;
use crate::surface_types::{RunningSurface, Starting, SurfaceCaller, SurfaceDriver, SurfaceStream};

use control::{CALL_TIMEOUT, Connection, StartFailure, fields};
use output::Output;

const CREATE_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

fn open_format(claim: OpenClaim) -> Option<OpenFormat> {
    let mut extensions = BTreeSet::new();
    for kind in claim.types {
        if !kind.is_empty() && kind.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            extensions.insert(kind.to_ascii_lowercase());
        } else if let Some(known) = mime_guess::get_mime_extensions_str(&kind) {
            extensions.extend(known.iter().map(|extension| extension.to_string()));
        }
    }
    let rank = if claim.rank == "fallback" {
        OpenRank::Fallback
    } else {
        OpenRank::Default
    };
    let format = OpenFormat {
        types: extensions.into_iter().collect(),
        rank,
        many: claim.many,
    };
    (!format.types.is_empty()).then_some(format)
}

fn describe(creator: Creator, plugin: &str) -> Result<SurfaceType, String> {
    let mut names = BTreeSet::new();
    let name = creator.name;
    let variants = creator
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
                open: flavor.open.into_iter().filter_map(open_format).collect(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SurfaceType {
        name,
        title: creator.title,
        description: creator.description,
        variants,
        plugin: Some(plugin.to_string()),
        features: if creator.data_streams {
            vec!["data_streams".into()]
        } else {
            Vec::new()
        },
        api: SurfaceApi {
            methods: creator
                .api
                .methods
                .into_iter()
                .map(|(name, method)| {
                    let actions = method
                        .actions
                        .into_iter()
                        .map(serde_json::from_value::<SurfaceAction>)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    Ok((
                        name,
                        SurfaceMethod {
                            description: method.description,
                            input_schema: method.input_schema,
                            output_schema: method.output_schema,
                            actions,
                        },
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, String>>()?,
            events: creator.api.events,
        },
        ..SurfaceType::default()
    })
}

fn launch(
    worker: &Arc<Worker>,
    declaration: &Declaration,
    starting: impl FnOnce(&Arc<Connection>) -> Result<(), String>,
    blocked: Arc<Mutex<BTreeSet<String>>>,
) -> Result<Loaded, StartFailure> {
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
    let pipes = paneflow_process::spawn_with_supervised_pipes(command).map_err(not_run)?;
    let mut output = Output::of(&declaration.name, |line| log::info!("{line}"));
    pipes
        .session
        .stderr_tail()
        .follow(move |printed| output.take(printed, Instant::now()));
    let hello = Hello {
        api_revision: API_MAX,
        api_min_revision: API_MIN,
        name: declaration.name.clone(),
        paneflow_version: env!("CARGO_PKG_VERSION").into(),
        state_dir: state,
        scratch_dir: scratch.path().to_path_buf(),
        host_id: paneflow_host::machine::host_id().map(str::to_string),
        sessions_saved: true,
        settings: declaration.settings.clone(),
        data_endpoint: None,
    };
    let (connection, welcome) = Connection::open(pipes, hello, scratch, declaration, starting)?;
    let drivers = welcome
        .creators
        .into_iter()
        .map(|mut creator| {
            creator.data_streams &= connection.supports_data_protocol();
            let described = describe(creator, &declaration.name)?;
            Ok(Arc::new(Driver {
                described,
                connection: Arc::clone(&connection),
                blocked: Arc::clone(&blocked),
            }) as Arc<dyn SurfaceDriver>)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let version = welcome.version.as_deref().and_then(plugin_text);
    Ok(Loaded {
        connection,
        drivers,
        version,
    })
}

fn not_run(error: ProcError) -> StartFailure {
    let detail = error.to_string();
    match error {
        ProcError::NotFound(_) => StartFailure::Missing(detail),
        ProcError::Spawn(cause) if cause.kind() == std::io::ErrorKind::NotFound => {
            StartFailure::Missing(detail)
        }
        _ => StartFailure::NotRun(detail),
    }
}

fn plugin_text(text: &str) -> Option<String> {
    let line: String = text
        .chars()
        .take(256)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let line = line[..line.floor_char_boundary(256)].trim();
    (!line.is_empty()).then(|| line.to_string())
}

struct Loaded {
    connection: Arc<Connection>,
    drivers: Vec<Arc<dyn SurfaceDriver>>,
    version: Option<String>,
}

struct Driver {
    described: SurfaceType,
    connection: Arc<Connection>,
    blocked: Arc<Mutex<BTreeSet<String>>>,
}

impl SurfaceDriver for Driver {
    fn describe(&self) -> SurfaceType {
        self.described.clone()
    }

    fn deadline(&self) -> Duration {
        CREATE_TIMEOUT + Duration::from_secs(1)
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let workspace = starting
            .workspace
            .ok_or_else(|| ServeError::internal("the surface has no workspace"))?;
        let id = starting.surface.to_string();
        if self
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
        {
            let availability = paneflow_api::methods::availability::Availability::unavailable(
                "plugin_block_failed",
                "The plugin stopped this surface. Restart the plugin to try again.",
            );
            return Err(crate::surface_types::availability::unavailable(
                "the surface",
                &availability,
            ));
        }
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
            frame.insert(
                "caller".into(),
                protocol_caller(&caller, self.connection.supports_delegation()),
            );
        }
        let block = Arc::new(Block {
            connection: Arc::clone(&self.connection),
            id,
            serves_data: self
                .described
                .features
                .iter()
                .any(|name| name == "data_streams"),
        });
        self.connection.track(block.id.clone(), starting.handle)?;
        if let Err(error) = self.connection.request(frame.into(), CREATE_TIMEOUT) {
            self.connection.forget(&block.id);
            return Err(error);
        }
        for notice in [
            BlockNotice::BlockCreated {
                block_id: block.id.clone(),
            },
            BlockNotice::SessionAttached {
                block_id: block.id.clone(),
                session_id: workspace.to_string(),
            },
        ] {
            self.connection.notice(&block.id, &notice);
        }
        self.connection.ready(&block.id);
        Ok(block)
    }
}

struct Block {
    connection: Arc<Connection>,
    id: String,
    serves_data: bool,
}

fn protocol_caller(caller: &SurfaceCaller, delegation: bool) -> Value {
    let mut supplied = json!({
        "client_id": caller.client_id.as_deref().unwrap_or_default(),
        "principal": {"kind": caller.principal.kind()},
    });
    if delegation && let paneflow_api::Principal::Pane { session, workspace } = &caller.principal {
        supplied["principal"]["session"] = json!(session);
        if let Some(workspace) = workspace {
            supplied["principal"]["workspace"] = json!(workspace);
        }
    }
    supplied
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
            frame["caller"] = protocol_caller(caller, self.connection.supports_delegation());
        }
        self.connection
            .request_with_caller(frame, CALL_TIMEOUT, caller)
    }

    fn event(&self, event: &SurfaceEvent) -> Result<bool, ServeError> {
        let body =
            serde_json::to_value(event).map_err(|error| ServeError::internal(error.to_string()))?;
        self.connection.event(&self.id, body)?;
        Ok(true)
    }

    fn save(&self, folder: &paneflow_home::held::Folder) -> Result<bool, NotSaved> {
        self.connection.save(
            json!({
                "type": "block.snapshot",
                "block_id": self.id,
                "dir": folder.path(),
            }),
            CALL_TIMEOUT,
        )?;
        Ok(!folder.names()?.is_empty())
    }

    fn stream(&self, stream: SurfaceStream) {
        if self.serves_data {
            data::surface(&self.connection, &self.id, stream);
        } else {
            stream.bytes.end(paneflow_wire::bytes::EndCode::RefNotFound);
        }
    }

    fn draw(&self, screen: Screen) -> Result<(), String> {
        if self.connection.supports_data_protocol() {
            data::terminal(&self.connection, &self.id, screen)
        } else {
            Err("this surface draws nothing".into())
        }
    }

    fn stop(&self) {
        self.connection.notice(
            &self.id,
            &BlockNotice::BlockClosed {
                block_id: self.id.clone(),
            },
        );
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
