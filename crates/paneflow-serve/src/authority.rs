use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use paneflow_api::authorize::{refusal_data, source_mismatch_message, unverified_message};
use paneflow_api::methods::config::InvokeContext;
use paneflow_api::methods::layout::ERR_LAYOUT_REFUSED;
use paneflow_api::principal::ERR_PRINCIPAL_REFUSED;
use paneflow_api::{Decision, Descriptor, Principal, Refusal};
use paneflow_host::host::InheritedSandbox;
use serde_json::Value;

use crate::protocol::ERR_INVALID_PARAMS;
use crate::registry::ServeError;
use crate::server::Worker;

const ACTING_PREFIX: &str = "acting:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Authority {
    pub(crate) principal: Principal,
    pub(crate) sandbox: Option<InheritedSandbox>,
}

impl Authority {
    pub(crate) fn refuse_in_sandbox(&self, what: &str) -> Result<(), ServeError> {
        refuse_from(self.sandbox.as_ref(), &self.principal, what)
    }
}

pub(crate) fn refusal_error(method: &str, principal: &Principal, refusal: Refusal) -> ServeError {
    let data = Some(refusal_data(principal, refusal));
    match refusal {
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
        Refusal::SourceMismatch => ServeError {
            code: ERR_INVALID_PARAMS,
            message: source_mismatch_message(method),
            data,
        },
    }
}

pub const REFUSED_IN_SANDBOX: &[&str] = &["layout.adopt", "usage.refresh", "usage.import"];

const OPS_THAT_LAUNCH_NOTHING: &[&str] = &[
    "apply_preset",
    "close_layer",
    "close_pane",
    "close_surface",
    "close_tab",
    "close_workspace",
    "dock_pane",
    "equalize",
    "float_pane",
    "focus_pane",
    "lower_layer",
    "minimize_layer",
    "move_pane",
    "move_pane_to_new_tab",
    "move_surface",
    "move_tab",
    "place_layer",
    "raise_layer",
    "rename_surface",
    "rename_tab",
    "rename_workspace",
    "reorder_pane",
    "reorder_tab",
    "reorder_workspace",
    "resize_pane",
    "select_surface",
    "select_tab",
    "select_workspace",
    "set_ratios",
    "set_zoom",
    "show_layer",
    "swap_panes",
    "undo_close",
    "zoom_pane",
];

impl Authority {
    pub(crate) fn refuse_launching_op(&self, op: &Value) -> Result<(), ServeError> {
        let name = op["op"].as_str().unwrap_or("?");
        if OPS_THAT_LAUNCH_NOTHING.contains(&name) {
            return Ok(());
        }
        self.refuse_in_sandbox(&format!("the layout op {name}"))
    }
}

pub(crate) fn refuse_in_sandbox(
    worker: &Worker,
    principal: &Principal,
    what: &str,
) -> Result<(), ServeError> {
    let sandbox = worker.core.host().sandbox_inherited_from(principal);
    refuse_from(sandbox.as_ref(), principal, what)
}

fn refuse_from(
    sandbox: Option<&InheritedSandbox>,
    principal: &Principal,
    what: &str,
) -> Result<(), ServeError> {
    if sandbox.is_none() {
        return Ok(());
    }
    Err(ServeError {
        code: ERR_PRINCIPAL_REFUSED,
        message: format!(
            "{what} is not available to a sandboxed pane: Paneflow cannot keep what it starts in the sandbox"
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
    let sandbox = worker.core.host().sandbox_inherited_from(principal);
    if REFUSED_IN_SANDBOX.contains(&descriptor.name()) {
        refuse_from(sandbox.as_ref(), principal, descriptor.name())?;
    }
    match paneflow_api::authorize(principal, descriptor, params) {
        Decision::Refused { reason } => Err(refusal_error(descriptor.name(), principal, reason)),
        Decision::Allowed { scope } => {
            scope.bind(principal, params);
            Ok(Authority {
                principal: principal.clone(),
                sandbox,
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
