use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Status {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet_name: Option<String>,
    #[serde(default)]
    pub allow_tailnet_members: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outbound: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub https: Option<Https>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Status {
    pub fn starting() -> Self {
        Self {
            state: "starting".into(),
            dns_name: None,
            auth_url: None,
            account: None,
            tailnet_name: None,
            allow_tailnet_members: false,
            outbound: false,
            tags: Vec::new(),
            https: None,
            control_url: None,
            error: None,
        }
    }

    pub fn disabled(error: Option<String>) -> Self {
        Self {
            state: "disabled".into(),
            error,
            ..Self::starting()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Account {
    pub login_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Https {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnableParams {
    pub hostname: Option<String>,
    #[serde(default)]
    pub allow_tailnet_members: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_key: Option<String>,
    #[serde(default)]
    pub advertise_tags: Vec<String>,
    pub control_url: Option<String>,
    #[serde(default)]
    pub outbound: bool,
}

impl std::fmt::Debug for EnableParams {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("EnableParams")
            .field("hostname", &self.hostname)
            .field("allow_tailnet_members", &self.allow_tailnet_members)
            .field("advertise_tags", &self.advertise_tags)
            .field("control_url", &self.control_url)
            .field("outbound", &self.outbound)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameParams {
    pub hostname: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Result {
    pub tailscale: Status,
}

method! {
    Enable {
        name: "server.tailscale.enable",
        summary: "Start the built-in Tailscale node or update its connection policy. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: EnableParams,
        result: Result,
        examples: [({"hostname":"studio"} => {"tailscale":{"state":"starting","allow_tailnet_members":false}})],
    }
}
method! {
    Disable {
        name: "server.tailscale.disable",
        summary: "Stop the built-in Tailscale node and keep its sign-in. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: NoParams,
        result: Result,
        examples: [({} => {"tailscale":{"state":"disabled","allow_tailnet_members":false}})],
    }
}
method! {
    Login {
        name: "server.tailscale.login",
        summary: "Request a fresh sign-in link for the built-in Tailscale node. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: NoParams,
        result: Result,
        examples: [({} => {"tailscale":{"state":"needs_login","allow_tailnet_members":false}})],
    }
}
method! {
    Logout {
        name: "server.tailscale.logout",
        summary: "Sign the built-in Tailscale node out and stop it. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: NoParams,
        result: Result,
        examples: [({} => {"tailscale":{"state":"disabled","allow_tailnet_members":false}})],
    }
}
method! {
    Rename {
        name: "server.tailscale.rename",
        summary: "Rename the built-in Tailscale device. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: RenameParams,
        result: Result,
        examples: [({"hostname":"studio"} => {"tailscale":{"state":"running","allow_tailnet_members":false}})],
    }
}
