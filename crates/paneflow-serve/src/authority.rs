use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use paneflow_api::authorize::{
    refusal_data, scope_refusal_message, source_mismatch_message, unverified_message,
};
use paneflow_api::methods::config::InvokeContext;
use paneflow_api::methods::layout::{ERR_LAYOUT_REFUSED, NOT_ATTACHED};
use paneflow_api::principal::ERR_PRINCIPAL_REFUSED;
use paneflow_api::{Decision, Descriptor, Gates, Principal, Refusal};
use serde_json::Value;

use crate::protocol::{ERR_INVALID_PARAMS, ERR_METHOD_NOT_FOUND};
use crate::registry::ServeError;
use crate::server::Worker;

const ACTING_PREFIX: &str = "acting:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Authority {
    pub(crate) principal: Principal,
    pub(crate) gates: Gates,
    pub(crate) switches: Gates,
}

impl Authority {
    pub(crate) const fn may_spawn(&self) -> bool {
        self.gates.orchestration
    }

    pub(crate) const fn spawns_in_own_workspace_only(&self) -> bool {
        self.gates.spawn_confined
    }

    pub(crate) const fn switch_open_for_variables(&self) -> bool {
        self.switches.orchestration
    }
}

fn switches_for(policy: &paneflow_api::Policy, principal: &Principal, gates: Gates) -> Gates {
    match principal {
        Principal::Window | Principal::Worker => policy.gates_for(&Principal::External),
        _ => gates,
    }
}

pub(crate) fn refusal_error(method: &str, principal: &Principal, refusal: Refusal) -> ServeError {
    let data = Some(refusal_data(principal, refusal));
    match refusal {
        Refusal::PrincipalRefused
            if *principal == Principal::External
                && matches!(method, "layout.launch" | "layout.sweep") =>
        {
            ServeError {
                code: ERR_LAYOUT_REFUSED,
                message: format!("{method} needs a connection attached with layout.attach"),
                data: Some(serde_json::json!({
                    "reason": NOT_ATTACHED,
                    "principal": principal.kind(),
                })),
            }
        }
        Refusal::PrincipalRefused => {
            let (code, message, _) = principal.refusal(method);
            ServeError {
                code: if method.starts_with("layout.") {
                    ERR_LAYOUT_REFUSED
                } else {
                    code
                },
                message,
                data,
            }
        }
        Refusal::UnverifiedCaller => ServeError {
            code: ERR_PRINCIPAL_REFUSED,
            message: unverified_message(method, principal),
            data,
        },
        Refusal::GateClosed { refusal } => ServeError {
            code: ERR_METHOD_NOT_FOUND,
            message: refusal.to_string(),
            data,
        },
        Refusal::SourceMismatch => ServeError {
            code: ERR_INVALID_PARAMS,
            message: source_mismatch_message(method),
            data,
        },
        Refusal::GrantsUnsynced => ServeError {
            code: ERR_METHOD_NOT_FOUND,
            message: paneflow_api::grants::GRANTS_UNSYNCED_MESSAGE.to_string(),
            data,
        },
        Refusal::ScopeRefused => ServeError {
            code: ERR_INVALID_PARAMS,
            message: scope_refusal_message(method, "?", None),
            data,
        },
    }
}

pub const REFUSED_IN_SANDBOX: &[&str] = &["layout.apply", "layout.adopt", "action.invoke"];

fn refused_in_sandbox(worker: &Worker, principal: &Principal, method: &str) -> Option<ServeError> {
    let Principal::Pane { session, .. } = principal else {
        return None;
    };
    if !REFUSED_IN_SANDBOX.contains(&method) {
        return None;
    }
    worker.lock_state().sandbox_request_of(session)?;
    Some(ServeError {
        code: ERR_PRINCIPAL_REFUSED,
        message: format!(
            "{method} is not available to a sandboxed pane: Paneflow cannot keep what it starts in the sandbox"
        ),
        data: Some(serde_json::json!({
            "reason": paneflow_api::principal::REASON_PRINCIPAL_REFUSED,
            "principal": principal.kind(),
        })),
    })
}

pub(crate) fn authorize_call(
    worker: &Worker,
    principal: &Principal,
    descriptor: &Descriptor,
    params: &mut Value,
) -> Result<Authority, ServeError> {
    if let Some(refused) = refused_in_sandbox(worker, principal, descriptor.name()) {
        return Err(refused);
    }
    let policy = worker.policy.current();
    let (grants, generation) = worker.caller_grants(principal);
    let view = paneflow_api::grants::GrantView {
        grants: &grants,
        now_ms: crate::state::now_ms(),
        generation,
        synced: true,
    };
    match paneflow_api::authorize_with(principal, descriptor, params, &policy, &view) {
        Decision::Refused { reason } => Err(refusal_error(descriptor.name(), principal, reason)),
        Decision::Allowed { scope, gates } => {
            if let Some(notice) = paneflow_api::policy::deprecation_notice(&policy, &gates) {
                log::warn!("paneflow-serve: {notice}");
            }
            scope.bind(principal, params);
            Ok(Authority {
                principal: principal.clone(),
                gates,
                switches: switches_for(&policy, principal, gates),
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Acting {
    pub(crate) principal: Principal,
    pub(crate) client: Option<String>,
}

impl Acting {
    fn alone(principal: Principal) -> Self {
        Self {
            principal,
            client: None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ActingRuns {
    runs: Mutex<HashMap<String, Acting>>,
}

pub(crate) struct ActingRun<'a> {
    runs: &'a ActingRuns,
    token: String,
}

impl Drop for ActingRun<'_> {
    fn drop(&mut self) {
        self.runs
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.token);
    }
}

fn fresh_token() -> String {
    paneflow_config::schema::SessionId::new().to_string()
}

impl ActingRuns {
    pub(crate) fn start(&self, principal: Principal, context: &mut InvokeContext) -> ActingRun<'_> {
        let token = self.start_detached(principal, context);
        ActingRun { runs: self, token }
    }

    pub(crate) fn start_detached(
        &self,
        principal: Principal,
        context: &mut InvokeContext,
    ) -> String {
        let token = fresh_token();
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                token.clone(),
                Acting {
                    principal,
                    client: context.client_id.clone(),
                },
            );
        context.grant = Some(format!("{ACTING_PREFIX}{token}"));
        token
    }

    pub(crate) fn end(&self, token: &str) {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(token);
    }

    pub(crate) fn resolve(&self, grant: Option<&str>) -> Acting {
        let Some(token) = grant.and_then(|grant| grant.strip_prefix(ACTING_PREFIX)) else {
            return Acting::alone(Principal::Worker);
        };
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(token)
            .cloned()
            .unwrap_or_else(|| {
                Acting::alone(Principal::Unverified {
                    reason: "the action that started this call has ended".into(),
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Principal {
        Principal::Pane {
            session: "s-1".into(),
            workspace: Some("w-1".into()),
        }
    }

    #[test]
    fn a_run_token_names_its_principal_and_launching_client_until_the_run_ends() {
        let runs = ActingRuns::default();
        let mut ctx = InvokeContext {
            grant: Some("acting:forged".into()),
            client_id: Some("app-3".into()),
            ..InvokeContext::default()
        };
        let grant = {
            let _run = runs.start(pane(), &mut ctx);
            let grant = ctx.grant.clone().expect("the run carries a token");
            assert_ne!(grant, "acting:forged", "the worker replaces a sent grant");
            assert_eq!(
                runs.resolve(Some(&grant)),
                Acting {
                    principal: pane(),
                    client: Some("app-3".into())
                }
            );
            grant
        };
        assert!(matches!(
            runs.resolve(Some(&grant)).principal,
            Principal::Unverified { .. }
        ));
        assert_eq!(runs.resolve(Some(&grant)).client, None);
        assert_eq!(runs.resolve(None), Acting::alone(Principal::Worker));
        assert_eq!(
            runs.resolve(Some("g-window")),
            Acting::alone(Principal::Worker)
        );
        assert!(matches!(
            runs.resolve(Some("acting:forged")).principal,
            Principal::Unverified { .. }
        ));
    }
}
