use std::borrow::Cow;
use std::collections::BTreeMap;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::descriptor::{Descriptor, Owner};

macro_rules! method {
    (
        $ty:ident {
            name: $name:literal,
            summary: $summary:literal,
            owner: $owner:expr,
            fallback: $fallback:expr,
            audience: $audience:expr,
            $(scope: $scope:expr,)?
            reply: $reply:expr,
            $(capabilities: $capabilities:expr,)?
            $(ordered: $ordered:expr,)?
            $(local: $local:expr,)?
            $(notes: $notes:expr,)?
            params: $params:ty,
            result: $result:ty,
            examples: [$(($example_params:tt => $example_result:tt)),+ $(,)?] $(,)?
        }
    ) => {
        pub struct $ty;

        impl $crate::descriptor::Method for $ty {
            type Params = $params;
            type Result = $result;
            const SPEC: $crate::descriptor::Spec = $crate::descriptor::Spec {
                name: $name,
                summary: $summary,
                owner: $owner,
                fallback: $fallback,
                audience: $audience,
                scope: method!(@scope $($scope)?),
                reply: $reply,
                capabilities: method!(@capabilities $($capabilities)?),
                ordered: method!(@ordered $($ordered)?),
                local: method!(@local $($local)?),
                notes: method!(@notes $($notes)?),
            };

            fn examples() -> Vec<$crate::descriptor::Example> {
                vec![$($crate::descriptor::Example {
                    params: serde_json::json!($example_params),
                    result: serde_json::json!($example_result),
                }),+]
            }
        }
    };
    (@scope) => {
        $crate::descriptor::ScopeRule::Unscoped
    };
    (@scope $scope:expr) => {
        $scope
    };
    (@capabilities) => {
        false
    };
    (@capabilities $capabilities:expr) => {
        $capabilities
    };
    (@ordered) => {
        false
    };
    (@ordered $ordered:expr) => {
        $ordered
    };
    (@local) => {
        false
    };
    (@local $local:expr) => {
        $local
    };
    (@notes) => {
        &[]
    };
    (@notes $notes:expr) => {
        $notes
    };
}

pub mod announcements;
pub mod apple_privacy;
pub mod availability;
pub mod clients;
pub mod closing;
pub mod config;
#[cfg(debug_assertions)]
pub mod debug;
pub mod events;
pub mod facts;
pub mod files;
pub mod host;
pub mod hosts;
pub mod layout;
pub mod navigation;
pub mod ports;
pub mod program_records;
pub mod prompt;
pub mod selection;
pub mod server;
pub mod session;
pub mod surface;
pub mod surface_type;
pub mod system;
pub mod tailscale;
pub mod target;
pub mod terminal;
pub mod terminal_files;
pub mod tmux;
pub mod worker;
pub mod workspace;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpaceRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutDocument(pub Map<String, Value>);

impl JsonSchema for LayoutDocument {
    fn schema_name() -> Cow<'static, str> {
        "LayoutDocument".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "A layout node as workspace files declare it: {\"type\": \"pane\", \"surfaces\": [...]} or {\"type\": \"split\", \"direction\": \"horizontal\"|\"vertical\", \"ratios\": [...], \"children\": [...]}"
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceProfile {
    Normal,
    Agent,
    Cached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteScope {
    Workspace,
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ManagedWorktreeSpec {
    pub path: Option<String>,
    pub repo_root: Option<String>,
    pub branch: Option<String>,
    pub teardown: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRequestSpec {
    #[schemars(
        description = "Branch to check out in a Paneflow worktree of the repository that holds cwd; the branch is created when it does not exist, and a worktree Paneflow already owns for it is reused"
    )]
    pub branch: String,
    #[schemars(description = "Commit or branch a new branch starts from")]
    pub from: Option<String>,
    #[schemars(
        description = "Copy the files .worktreeinclude names into a new worktree",
        extend("default" = true)
    )]
    pub copy_env: Option<bool>,
    #[schemars(
        description = "Shell command run once in a new worktree before its terminal starts"
    )]
    pub setup: Option<String>,
    #[schemars(description = "Seconds the setup may run", extend("default" = 300))]
    pub setup_timeout_secs: Option<u64>,
    #[schemars(
        description = "auto removes the worktree with its workspace, keep leaves it",
        extend("default" = "auto")
    )]
    pub teardown: Option<String>,
}

pub type EnvMap = BTreeMap<String, String>;

pub const DEBUG_ONLY_PREFIX: &str = "debug.";

pub(crate) const WINDOW: Owner = Owner::Window;
pub(crate) const HOST_FALLBACK: Option<Owner> = Some(Owner::Host);
pub(crate) const NO_FALLBACK: Option<Owner> = None;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateMethod(pub &'static str);

impl std::fmt::Display for DuplicateMethod {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "the method {} is declared twice", self.0)
    }
}

impl std::error::Error for DuplicateMethod {}

#[derive(Debug, Clone)]
pub struct Catalog {
    descriptors: Vec<Descriptor>,
}

impl Catalog {
    pub fn build(descriptors: Vec<Descriptor>) -> Result<Self, DuplicateMethod> {
        let mut seen = std::collections::HashSet::new();
        for descriptor in &descriptors {
            if !seen.insert(descriptor.name()) {
                return Err(DuplicateMethod(descriptor.name()));
            }
        }
        Ok(Self { descriptors })
    }

    pub fn get(&self, name: &str) -> Option<&Descriptor> {
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.name() == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Descriptor> {
        self.descriptors.iter()
    }

    pub fn owned_by(&self, owner: Owner) -> impl Iterator<Item = &Descriptor> {
        self.descriptors
            .iter()
            .filter(move |descriptor| descriptor.spec.owner == owner)
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.descriptors.iter().map(Descriptor::name).collect()
    }
}

pub fn window_declarations() -> Vec<Descriptor> {
    let descriptors = vec![
        Descriptor::of::<system::Ping>(),
        Descriptor::of::<system::Capabilities>(),
        Descriptor::of::<system::Identify>(),
        Descriptor::of::<system::Counters>(),
        Descriptor::of::<workspace::List>(),
        Descriptor::of::<workspace::Create>(),
        Descriptor::of::<workspace::Select>(),
        Descriptor::of::<workspace::Close>(),
        Descriptor::of::<workspace::Current>(),
        Descriptor::of::<workspace::RestoreLayout>(),
        Descriptor::of::<workspace::Up>(),
        Descriptor::of::<workspace::View>(),
        Descriptor::of::<workspace::Attach>(),
        Descriptor::of::<workspace::AttachAll>(),
        Descriptor::of::<workspace::Detach>(),
        Descriptor::of::<workspace::ClientBootstrap>(),
        Descriptor::of::<surface::List>(),
        Descriptor::of::<surface::Read>(),
        Descriptor::of::<surface::Search>(),
        Descriptor::of::<surface::Rename>(),
        Descriptor::of::<surface::SendText>(),
        Descriptor::of::<surface::SendKeystroke>(),
        Descriptor::of::<surface::Split>(),
        Descriptor::of::<surface::Focus>(),
        Descriptor::of::<surface::Status>(),
        Descriptor::of::<surface::FleetList>(),
        Descriptor::of::<tmux::Compat>(),
        Descriptor::of::<config::ListBuiltinActions>(),
        Descriptor::of::<config::DispatchAction>(),
        Descriptor::of::<system::Describe>(),
        Descriptor::of::<system::WhoAmI>(),
    ];
    #[cfg(debug_assertions)]
    let descriptors = descriptors
        .into_iter()
        .chain(debug::declarations())
        .collect();
    descriptors
}

pub fn host_declarations() -> Vec<Descriptor> {
    vec![
        Descriptor::of::<host::PaneWrite>(),
        Descriptor::of::<host::PeerClassify>(),
        Descriptor::of::<ports::Ports>(),
        Descriptor::of::<announcements::Announcements>(),
        Descriptor::of::<host::ClientListing>(),
        Descriptor::of::<clients::ClientInspect>(),
        Descriptor::of::<clients::ClientSetLabel>(),
        Descriptor::of::<clients::ClientSetScript>(),
        Descriptor::of::<clients::WorkspaceListClients>(),
        Descriptor::of::<host::ClientPerform>(),
        Descriptor::of::<host::ClientReply>(),
        Descriptor::of::<host::ClientKey>(),
        Descriptor::of::<host::ClientKeys>(),
        Descriptor::of::<host::ClientAction>(),
        Descriptor::of::<host::ClientFollow>(),
        Descriptor::of::<host::ClientUnfollow>(),
        Descriptor::of::<hosts::HostsList>(),
        Descriptor::of::<hosts::HostsPut>(),
        Descriptor::of::<hosts::HostsPatch>(),
        Descriptor::of::<hosts::HostsRemove>(),
        Descriptor::of::<apple_privacy::GrantFileAccess>(),
        Descriptor::of::<apple_privacy::ReadPrivacyStatus>(),
        Descriptor::of::<host::DataConnect>(),
        Descriptor::of::<surface::Event>(),
        Descriptor::of::<session::SurfaceOwn>(),
        Descriptor::of::<session::SurfaceDisown>(),
        Descriptor::of::<session::TerminalResize>(),
        Descriptor::of::<terminal::Format>(),
        Descriptor::of::<terminal::BlobRead>(),
        Descriptor::of::<terminal::Modes>(),
        Descriptor::of::<terminal::GetInputMode>(),
        Descriptor::of::<terminal::GetSize>(),
        Descriptor::of::<terminal::GetTitle>(),
        Descriptor::of::<terminal::GetCwd>(),
        Descriptor::of::<terminal::GetProcess>(),
        Descriptor::of::<terminal::SendInput>(),
        Descriptor::of::<target::Resolve>(),
        Descriptor::of::<target::Complete>(),
        Descriptor::of::<terminal_files::ListDir>(),
        Descriptor::of::<terminal_files::ClipboardRead>(),
        Descriptor::of::<terminal_files::Upload>(),
        Descriptor::of::<terminal_files::Download>(),
        Descriptor::of::<terminal_files::Drop>(),
        Descriptor::of::<host::PairingConfirm>(),
        Descriptor::of::<host::PairingReject>(),
        Descriptor::of::<host::PairingClose>(),
        Descriptor::of::<host::PairingSetRelay>(),
        Descriptor::of::<host::PairingRemove>(),
        Descriptor::of::<host::PairingList>(),
        Descriptor::of::<host::PairingOpen>(),
        Descriptor::of::<host::ServerStatus>(),
        Descriptor::of::<host::ServerPluginRestart>(),
        Descriptor::of::<tailscale::Enable>(),
        Descriptor::of::<tailscale::Disable>(),
        Descriptor::of::<tailscale::Login>(),
        Descriptor::of::<tailscale::Logout>(),
        Descriptor::of::<tailscale::Rename>(),
        Descriptor::of::<server::ServerStop>(),
        Descriptor::of::<server::ServerVersion>(),
    ]
}

pub fn host_protocol_declarations() -> Vec<Descriptor> {
    vec![
        Descriptor::of::<session::HostHello>(),
        Descriptor::of::<session::HostStatus>(),
        Descriptor::of::<session::HostShutdown>(),
        Descriptor::of::<session::SessionList>(),
        Descriptor::of::<session::SessionCreate>(),
        Descriptor::of::<session::SessionInspect>(),
        Descriptor::of::<session::SessionStop>(),
        Descriptor::of::<session::SessionRestart>(),
        Descriptor::of::<session::SessionPrepareResume>(),
        Descriptor::of::<session::SessionDiscardResume>(),
        Descriptor::of::<session::SessionResumeRecords>(),
        Descriptor::of::<session::SessionProgramRecords>(),
        Descriptor::of::<session::SessionResumeAttempt>(),
        Descriptor::of::<session::SessionRemove>(),
        Descriptor::of::<session::SessionInput>(),
        Descriptor::of::<session::SessionRuntimeBind>(),
        Descriptor::of::<session::SessionResize>(),
        Descriptor::of::<session::SessionAppearance>(),
        Descriptor::of::<session::SessionWorkspace>(),
        Descriptor::of::<session::SessionClearHistory>(),
        Descriptor::of::<session::SessionReset>(),
        Descriptor::of::<session::SessionText>(),
        Descriptor::of::<session::SessionAttach>(),
        Descriptor::of::<session::SessionOutput>(),
        Descriptor::of::<session::SandboxTrustFolder>(),
        Descriptor::of::<session::AgentEvent>(),
    ]
}

pub fn worker_declarations() -> Vec<Descriptor> {
    vec![
        Descriptor::of::<worker::Hello>(),
        Descriptor::of::<worker::Status>(),
        Descriptor::of::<worker::Shutdown>(),
        Descriptor::of::<worker::Snapshot>(),
        Descriptor::of::<worker::Follow>(),
        Descriptor::of::<worker::ActivityLogMethod>(),
        Descriptor::of::<worker::UsageSnapshotMethod>(),
        Descriptor::of::<worker::UsageRefresh>(),
        Descriptor::of::<worker::UsageImport>(),
        Descriptor::of::<events::Follow>(),
        Descriptor::of::<config::Status>(),
        Descriptor::of::<config::Reload>(),
        Descriptor::of::<config::ListActions>(),
        Descriptor::of::<config::InvokeAction>(),
        Descriptor::of::<config::WaitAction>(),
        Descriptor::of::<config::GetClientKeymap>(),
        Descriptor::of::<config::ListKeymap>(),
        Descriptor::of::<session::Reconnect>(),
        Descriptor::of::<prompt::Request>(),
        Descriptor::of::<prompt::Wait>(),
        Descriptor::of::<prompt::ReplyTo>(),
        Descriptor::of::<prompt::Follow>(),
        Descriptor::of::<prompt::ResolveAgentPrompt>(),
        Descriptor::of::<surface_type::ListTypes>(),
        Descriptor::of::<surface_type::OpenItems>(),
        Descriptor::of::<surface_type::Create>(),
        Descriptor::of::<surface_type::CallSurface>(),
        Descriptor::of::<surface_type::DescribeSurface>(),
        Descriptor::of::<surface_type::ListSurfaceActions>(),
        Descriptor::of::<surface_type::DetachSurface>(),
        Descriptor::of::<surface_type::PlaceSurface>(),
        Descriptor::of::<surface_type::ListWorkspaceSurfaces>(),
        Descriptor::of::<closing::CloseSurface>(),
        Descriptor::of::<closing::UndoClose>(),
        Descriptor::of::<navigation::Reverse>(),
        Descriptor::of::<navigation::FocusToward>(),
        Descriptor::of::<navigation::FocusNextPane>(),
        Descriptor::of::<navigation::FocusPreviousPane>(),
        Descriptor::of::<navigation::FocusNextTab>(),
        Descriptor::of::<navigation::FocusPreviousTab>(),
        Descriptor::of::<navigation::FocusTab>(),
        Descriptor::of::<layout::ViewMethod>(),
        Descriptor::of::<layout::Attach>(),
        Descriptor::of::<layout::LeaseIds>(),
        Descriptor::of::<layout::Apply>(),
        Descriptor::of::<layout::Adopt>(),
        Descriptor::of::<layout::Launch>(),
        Descriptor::of::<layout::Sweep>(),
        Descriptor::of::<layout::HoldUnsaved>(),
        Descriptor::of::<layout::HoldLayer>(),
    ]
}

pub fn declarations() -> Vec<Descriptor> {
    let mut all = window_declarations();
    all.extend(host_declarations());
    all.extend(worker_declarations());
    all
}

pub fn catalog() -> Result<Catalog, DuplicateMethod> {
    Catalog::build(declarations())
}

pub fn host_catalog() -> Result<Catalog, DuplicateMethod> {
    let mut all = declarations();
    all.extend(host_protocol_declarations());
    Catalog::build(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{META_SCHEMA, unsupported_keywords, validate};

    #[test]
    fn two_declarations_with_one_name_are_refused() {
        let mut descriptors = declarations();
        descriptors.push(Descriptor::of::<system::Ping>());
        let error = Catalog::build(descriptors).expect_err("a second system.ping is refused");
        assert_eq!(error, DuplicateMethod("system.ping"));
    }

    #[test]
    fn every_schema_is_draft_2020_12_and_uses_keywords_the_validator_reads() {
        for descriptor in declarations() {
            for schema in [descriptor.params_schema(), descriptor.result_schema()] {
                assert_eq!(schema["$schema"], META_SCHEMA, "{}", descriptor.name());
                assert_eq!(
                    unsupported_keywords(&schema),
                    Vec::<String>::new(),
                    "{}",
                    descriptor.name()
                );
            }
        }
    }

    #[test]
    fn every_method_validates_its_own_examples() {
        for descriptor in declarations() {
            let examples = descriptor.examples();
            assert!(!examples.is_empty(), "{} has no example", descriptor.name());
            for example in examples {
                let params = validate(&descriptor.params_schema(), &example.params);
                assert_eq!(params, Ok(()), "{} example params", descriptor.name());
                let result = validate(&descriptor.result_schema(), &example.result);
                assert_eq!(result, Ok(()), "{} example result", descriptor.name());
            }
        }
    }
}
