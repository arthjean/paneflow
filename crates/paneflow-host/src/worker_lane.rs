use std::collections::BTreeMap;

use paneflow_api::Principal;
use paneflow_api::client_key::ClientKey;
use paneflow_api::history::Layouts;
use paneflow_api::methods::clients::{ClientScriptSource, ScriptSet};
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::SurfaceTypeList;
use paneflow_peer::PeerIdentity;
use paneflow_wire::bytes::{ByteStream, StreamLink};
use serde_json::Value;

use crate::client_key::Chord;

pub const ATTACH_INSTEAD: &str = "workspace.attach";
pub const DATA_INSTEAD: &str = "data.connect";
pub const ERR_STREAM_ON_CONTROL: i64 = -32095;
pub const ERR_NOT_FOUND: i64 = -32096;

pub struct LaneCaller<'a> {
    pub client_id: &'a str,
    pub principal: &'a Principal,
    pub peer: Option<&'a PeerIdentity>,
    pub user: Option<String>,
}

type TicketRequest = dyn Fn(&str, Option<&str>) -> Result<Value, String> + Send + Sync;

#[derive(Clone)]
pub struct SurfaceTicketIssuer(std::sync::Arc<TicketRequest>);

impl SurfaceTicketIssuer {
    pub(crate) fn new(
        request: impl Fn(&str, Option<&str>) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Self {
        Self(std::sync::Arc::new(request))
    }

    pub fn issue(&self, reference: &str, subprotocol: Option<&str>) -> Result<Value, String> {
        (self.0)(reference, subprotocol)
    }
}

impl std::fmt::Debug for SurfaceTicketIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurfaceTicketIssuer")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaneError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl LaneError {
    #[must_use]
    pub fn of_action(self) -> Self {
        Self {
            data: Some(paneflow_api::client_key::mark_action_failed(self.data)),
            ..self
        }
    }
}

pub struct TeamSplit<'a> {
    pub leader: &'a Principal,
    pub anchor: u64,
    pub side_by_side: bool,
    pub command: String,
    pub env: BTreeMap<String, String>,
    pub name: Option<String>,
    pub cwd: Option<String>,
}

pub struct Frame {
    pub value: Value,
    pub layouts: Option<Layouts>,
}

impl From<Value> for Frame {
    fn from(value: Value) -> Self {
        Self {
            value,
            layouts: None,
        }
    }
}

pub type FrameSink = Box<dyn FnMut(Frame) -> bool + Send>;

#[derive(Debug, PartialEq)]
pub enum BindingOutcome {
    Unbound,
    Handled,
    Returned(Value),
    Session(&'static str),
    Client {
        action: String,
        args: Option<serde_json::Map<String, Value>>,
    },
    Shown {
        surface: u64,
    },
}

#[derive(Debug, Clone, Default)]
pub struct KeyRequest {
    pub prefix: Vec<Chord>,
    pub chords: Vec<Chord>,
    pub binding: Option<String>,
    pub event: Option<ClientKey>,
}

pub enum BindingRequest<'a> {
    Key(KeyRequest),
    Action(&'a paneflow_api::methods::host::ClientActionParams),
}

pub type Voice = std::sync::Arc<dyn Fn(&str, Value) -> Result<Value, LaneError> + Send + Sync>;

pub type ScriptStopped = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub struct SurfaceStream {
    pub reference: String,
    pub subprotocol: String,
    pub client_id: String,
    pub nonce: u64,
    pub bytes: ByteStream,
}

pub enum PluginNotice {
    ClientConnected {
        workspace: Option<u64>,
        client_id: String,
    },
    ClientConnectionChanged {
        workspace: Option<u64>,
        client_id: String,
        state: paneflow_api::methods::clients::ConnectionState,
    },
    ClientDisconnected {
        workspace: Option<u64>,
        client_id: String,
    },
    OwnerChanged {
        surface: u64,
        owner: Option<String>,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum LostRemote<'a> {
    Session(&'a paneflow_config::schema::SessionId),
    Surface(u64),
}

pub trait WorkerLane: Send + Sync {
    fn plugin_notice(&self, _notice: PluginNotice) {}

    fn layout_status(&self) -> Value;

    fn layout_limits(&self) -> Option<paneflow_api::methods::host::LayoutLimits>;

    fn note_layout_notices_shown(&self);

    fn layouts(&self) -> Layouts;

    fn terminal_address(&self, session: &str) -> Option<(u64, u64)>;

    fn remote_availability(
        &self,
        _session: &paneflow_config::schema::SessionId,
        _availability: Option<paneflow_api::methods::availability::Availability>,
    ) {
    }

    fn is_detached(&self, _session: &paneflow_config::schema::SessionId) -> bool {
        false
    }

    fn remote_is_lost(&self, _shown: LostRemote<'_>) {}

    fn remote_starts_again(&self, _session: &paneflow_config::schema::SessionId) {}

    fn handle_binding(
        &self,
        caller: &LaneCaller<'_>,
        workspace: u64,
        surface: u64,
        request: BindingRequest<'_>,
    ) -> Result<BindingOutcome, LaneError>;

    fn surface_session(
        &self,
        workspace: u64,
        surface: u64,
    ) -> Option<paneflow_config::schema::SessionId>;

    fn a_window_draws_the_document(&self, surface: u64) -> bool;

    fn workspace_terminals(
        &self,
        workspace: u64,
    ) -> Option<Vec<(u64, paneflow_config::schema::SessionId)>>;

    fn detached_sessions(&self) -> std::collections::HashSet<paneflow_config::schema::SessionId>;

    fn owners_changed(&self, changes: Vec<(paneflow_config::schema::SessionId, Option<String>)>);

    fn drawing_of(
        &self,
        session: &paneflow_config::schema::SessionId,
    ) -> Option<crate::drawn::DrawnProgram>;

    fn shell_to_reopen(
        &self,
        session: &paneflow_config::schema::SessionId,
        ran: &crate::manifest::SessionLaunch,
    ) -> Option<crate::manifest::SessionLaunch>;

    fn target_places(&self) -> paneflow_api::targets::LayoutPlaces;

    fn surface_types(&self) -> SurfaceTypeList;

    fn surface_api_call(&self, params: &Value) -> Option<(&'static str, Value)>;

    fn surface_event(
        &self,
        client: &str,
        workspace: u64,
        surface: u64,
        event: &SurfaceEvent,
        run: Option<&str>,
    ) -> Option<Result<bool, LaneError>>;

    fn streaming_workspace(&self, surface: u64) -> Result<Option<u64>, LaneError>;

    fn serve_stream(&self, surface: u64, link: StreamLink, stream: SurfaceStream);

    fn surface_in_front(&self, workspace: u64) -> Option<u64>;

    fn start_in_surface(
        &self,
        surface: u64,
        session: &paneflow_config::schema::SessionId,
        start: &mut dyn FnMut() -> Result<crate::SessionSummary, crate::HostError>,
    ) -> Result<crate::SessionSummary, crate::HostError>;

    fn why_not_known_yet(
        &self,
        session: &paneflow_config::schema::SessionId,
    ) -> Option<crate::HostError>;

    fn work_counters(&self) -> Option<Value>;

    fn server_build_id(&self) -> &str;

    fn plugins(&self) -> (u64, Vec<paneflow_api::methods::host::ServerPluginStatus>) {
        (0, Vec::new())
    }

    fn network_plugins_changed(
        &self,
        _plugins: Vec<paneflow_api::methods::host::NetworkPluginStatus>,
    ) {
    }

    fn tailscale_status_changed(&self, _status: paneflow_api::methods::tailscale::Status) {}

    fn restart_plugin(&self, _name: &str) -> Result<(), paneflow_wire::ApiError> {
        Err(paneflow_wire::ApiError::new(
            paneflow_wire::ErrorCode::NotFound,
            "No plugin is loaded.",
        ))
    }

    fn loaded_config(&self) -> paneflow_api::methods::server::LoadedConfig;

    fn follow(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        sink: FrameSink,
    ) -> Result<Value, LaneError>;

    fn team_split(&self, split: TeamSplit<'_>) -> Result<u64, LaneError>;

    fn team_rename(&self, surface: u64, name: &str) -> Result<(), LaneError>;

    fn team_close(&self, surface: u64) -> Result<(), LaneError>;

    fn call(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
    ) -> Result<Value, LaneError>;

    fn call_with_launch_output(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        _output: std::sync::Arc<crate::stream::LaunchOutput>,
    ) -> Result<Value, LaneError> {
        self.call(caller, method, params)
    }

    fn call_with_tickets(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        _issuer: SurfaceTicketIssuer,
    ) -> Result<Value, LaneError> {
        self.call(caller, method, params)
    }

    fn set_script(
        &self,
        caller: &LaneCaller<'_>,
        scripts: Vec<ClientScriptSource>,
        voice: Voice,
        stopped: ScriptStopped,
    ) -> Result<ScriptSet, LaneError>;

    fn script_event(&self, client_id: &str, frame: &Value) -> Option<String>;

    fn client_interrupted(&self, client_id: &str);

    fn client_ended(&self, client_id: &str);
}
