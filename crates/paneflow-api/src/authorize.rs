use serde_json::Value;

use crate::descriptor::{Audience, Descriptor, Method, ScopeRule};
use crate::methods::session::AgentEvent;
use crate::principal::Principal;

pub const REASON_DEVICE_NOT_PAIRED: &str = "device_not_paired";
pub const REASON_UNVERIFIED_CALLER: &str = "unverified_caller";
pub const PLACED_AGAIN_ON_THE_NEXT_CALL: &str = "placed_again_on_the_next_call";
pub const REASON_SOURCE_MISMATCH: &str = "source_mismatch";

pub const UNVERIFIED_ANSWERS: [&str; 3] =
    ["system.whoami", "system.capabilities", "system.describe"];

const SCOPE_SESSION: &str = "scope_session";
const AGENT_EVENT: &str = <AgentEvent as Method>::SPEC.name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Instance,
    Claimed {
        session: String,
    },
    Pane {
        session: String,
        workspace: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    PrincipalRefused,
    UnverifiedCaller,
    SourceMismatch,
}

impl Refusal {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::PrincipalRefused => crate::principal::REASON_PRINCIPAL_REFUSED,
            Self::UnverifiedCaller => REASON_UNVERIFIED_CALLER,
            Self::SourceMismatch => REASON_SOURCE_MISMATCH,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allowed { scope: Scope },
    Refused { reason: Refusal },
}

impl Decision {
    pub fn label(&self) -> String {
        match self {
            Self::Allowed { scope } => format!(
                "allowed:{}",
                match scope {
                    Scope::Instance => "instance",
                    Scope::Claimed { .. } => "claimed",
                    Scope::Pane { .. } => "pane",
                }
            ),
            Self::Refused { reason } => format!("refused:{}", reason.reason()),
        }
    }
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn admits_audience(principal: &Principal, audience: Audience) -> bool {
    match audience {
        Audience::Anyone => true,
        Audience::NotPane => !principal.is_pane(),
        Audience::PaneOnly => principal.is_pane(),
        Audience::PaneflowOnly => matches!(principal, Principal::Window | Principal::Worker),
        Audience::WindowOnly => matches!(principal, Principal::Window),
    }
}

fn pane_scope(rule: ScopeRule, params: &Value, own: Scope) -> Scope {
    match rule {
        ScopeRule::WorkspaceUnlessAll if param_str(params, "scope") != Some("all") => own,
        ScopeRule::Unscoped | ScopeRule::WorkspaceUnlessAll => Scope::Instance,
    }
}

pub fn authorize(principal: &Principal, descriptor: &Descriptor, params: &Value) -> Decision {
    let spec = &descriptor.spec;
    if let Principal::Unverified { .. } = principal {
        return if UNVERIFIED_ANSWERS.contains(&spec.name) {
            Decision::Allowed {
                scope: Scope::Instance,
            }
        } else {
            Decision::Refused {
                reason: Refusal::UnverifiedCaller,
            }
        };
    }
    if !admits_audience(principal, spec.audience) {
        return Decision::Refused {
            reason: Refusal::PrincipalRefused,
        };
    }
    let scope = match principal {
        Principal::Pane { session, workspace } => {
            if spec.name == AGENT_EVENT
                && param_str(params, "session").is_some_and(|source| source != session)
            {
                return Decision::Refused {
                    reason: Refusal::SourceMismatch,
                };
            }
            let own = Scope::Pane {
                session: session.clone(),
                workspace: workspace.clone(),
            };
            pane_scope(spec.scope, params, own)
        }
        _ => match param_str(params, SCOPE_SESSION) {
            Some(session) if spec.scope != ScopeRule::Unscoped => Scope::Claimed {
                session: session.to_string(),
            },
            _ => Scope::Instance,
        },
    };
    Decision::Allowed { scope }
}

impl Scope {
    pub fn admits(&self, session: &str, workspace: Option<&str>) -> bool {
        match self {
            Self::Instance | Self::Claimed { .. } => true,
            Self::Pane {
                workspace: Some(own),
                ..
            } => workspace == Some(own.as_str()),
            Self::Pane {
                session: own,
                workspace: None,
            } => session == own,
        }
    }

    pub fn bind(&self, principal: &Principal, params: &mut Value) {
        if !principal.is_pane() {
            return;
        }
        let Some(fields) = params.as_object_mut() else {
            return;
        };
        match self {
            Self::Pane { session, .. } => {
                fields.insert(SCOPE_SESSION.into(), Value::String(session.clone()));
            }
            Self::Instance | Self::Claimed { .. } => {
                fields.remove(SCOPE_SESSION);
            }
        }
    }
}

pub fn refusal_data(principal: &Principal, refusal: Refusal) -> Value {
    serde_json::json!({"reason": refusal.reason(), "principal": principal.kind()})
}

pub fn unverified_message(method: &str, principal: &Principal) -> String {
    match principal {
        Principal::Unverified { reason } => format!(
            "Paneflow could not identify the calling process: {reason}; {method} needs an identified caller"
        ),
        _ => format!("{method} needs an identified caller"),
    }
}

pub fn source_mismatch_message(method: &str) -> String {
    format!("{method} refused: session must be the calling pane's own session")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::{session, surface};
    use serde_json::json;

    fn pane() -> Principal {
        Principal::Pane {
            session: "s-1".into(),
            workspace: Some("w-1".into()),
        }
    }

    #[test]
    fn the_authorize_module_reads_no_file_socket_or_environment() {
        let source = include_str!("authorize.rs");
        let body = source.split("#[cfg(test)]").next().expect("a body");
        for banned in [
            "std::fs",
            "std::env",
            "std::net",
            "UnixStream",
            "File::",
            "env::var",
        ] {
            assert!(!body.contains(banned), "{banned}");
        }
    }

    #[test]
    fn a_pane_claiming_another_scope_session_is_scoped_to_its_own_workspace() {
        let read = Descriptor::of::<surface::Read>();
        let params = json!({"scope_session": "s-other"});
        let decision = authorize(&pane(), &read, &params);
        let Decision::Allowed { scope } = decision else {
            panic!("a read is allowed");
        };
        assert_eq!(
            scope,
            Scope::Pane {
                session: "s-1".into(),
                workspace: Some("w-1".into())
            }
        );
        let mut bound = params.clone();
        scope.bind(&pane(), &mut bound);
        assert_eq!(bound, json!({"scope_session": "s-1"}));
    }

    #[test]
    fn a_pane_acts_on_any_session_and_lists_its_own_workspace_first() {
        for (descriptor, target) in [
            (Descriptor::of::<session::SessionStop>(), "s-2"),
            (Descriptor::of::<session::SessionInput>(), "s-2"),
            (Descriptor::of::<surface::SendText>(), "s-2"),
        ] {
            assert_eq!(
                authorize(&pane(), &descriptor, &json!({"session": target})),
                Decision::Allowed {
                    scope: Scope::Instance
                },
                "{}",
                descriptor.name()
            );
        }
        let list = Descriptor::of::<surface::List>();
        let listed = |params: Value| authorize(&pane(), &list, &params).label();
        assert_eq!(listed(json!({})), "allowed:pane");
        assert_eq!(listed(json!({"scope": "all"})), "allowed:instance");
    }

    #[test]
    fn an_external_scope_session_is_honored_as_it_is_sent() {
        let list = Descriptor::of::<surface::List>();
        let mut params = json!({"scope_session": "s-claimed"});
        let Decision::Allowed { scope } = authorize(&Principal::External, &list, &params) else {
            panic!("a listing is allowed");
        };
        assert_eq!(
            scope,
            Scope::Claimed {
                session: "s-claimed".into()
            }
        );
        scope.bind(&Principal::External, &mut params);
        assert_eq!(params["scope_session"], "s-claimed");
    }

    #[test]
    fn every_introspection_method_an_unverified_caller_reaches_exists() {
        assert!(
            UNVERIFIED_ANSWERS
                .iter()
                .all(|name| crate::catalog().unwrap().get(name).is_some())
        );
    }

    #[test]
    fn a_pane_announces_only_the_agent_events_of_its_own_session() {
        let event = Descriptor::of::<session::AgentEvent>();
        let announced = |principal: &Principal, session: &str| {
            authorize(
                principal,
                &event,
                &json!({"session": session, "kind": "ai.stop"}),
            )
            .label()
        };
        assert_eq!(announced(&pane(), "s-2"), "refused:source_mismatch");
        assert_eq!(announced(&pane(), "s-1"), "allowed:instance");
        assert_eq!(announced(&Principal::External, "s-2"), "allowed:instance");
    }
}
