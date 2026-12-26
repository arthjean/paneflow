use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use paneflow_api::authorize::{refusal_data, source_mismatch_message, unverified_message};
use paneflow_api::methods::config::InvokeContext;
use paneflow_api::methods::layout::ERR_LAYOUT_REFUSED;
use paneflow_api::principal::ERR_PRINCIPAL_REFUSED;
use paneflow_api::{Decision, Descriptor, Principal, Refusal};
use paneflow_host::SessionHost;
use paneflow_host::departure::Departure;
use paneflow_host::host::InheritedSandbox;
use paneflow_host::worker_lane::SurfaceTicketIssuer;
use paneflow_script::action_lifetime::ActionLifetime;
use paneflow_wire::OrderHold;
use serde_json::Value;

use crate::layout_authority::ConnectionId;
use crate::protocol::ERR_INVALID_PARAMS;
use crate::registry::ServeError;
use crate::server::Worker;

const ACTING_PREFIX: &str = "acting:";

#[derive(Debug, Clone)]
pub(crate) struct Authority {
    pub(crate) principal: Principal,
    pub(crate) sandbox: Option<InheritedSandbox>,
    pub(crate) client: Option<ConnectionId>,
    pub(crate) ticket_issuer: Option<SurfaceTicketIssuer>,
    pub(crate) launch_output: Option<std::sync::Arc<paneflow_host::stream::LaunchOutput>>,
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
    "detach_surface",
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
    "place_surface",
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
    "show_pane",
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
                client: None,
                ticket_issuer: None,
                launch_output: None,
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

struct ActingRun {
    acting: Acting,
    asker: Option<ConnectionId>,
    order: Option<OrderHold>,
    surface: Option<SurfaceGrant>,
}

#[derive(Clone)]
pub(crate) struct SurfaceGrant {
    pub(crate) lifetime: Arc<ActionLifetime>,
    pub(crate) departure: Option<Arc<Departure>>,
    pub(crate) host: Weak<SessionHost>,
    pub(crate) client: String,
}

impl SurfaceGrant {
    fn active(&self) -> bool {
        self.departure
            .as_ref()
            .is_none_or(|departure| !departure.has_left())
            && self.lifetime.active()
            && self
                .host
                .upgrade()
                .is_some_and(|host| host.client_connected(&self.client))
    }
}

#[derive(Default)]
pub(crate) struct ActingRuns {
    runs: Mutex<HashMap<String, ActingRun>>,
}

fn fresh_token() -> String {
    paneflow_config::schema::SessionId::new().to_string()
}

impl ActingRuns {
    pub(crate) fn start(
        &self,
        principal: Principal,
        asker: Option<ConnectionId>,
        context: &mut InvokeContext,
    ) -> String {
        self.start_with_surface_grant(principal, asker, context, None)
    }

    pub(crate) fn start_with_surface_grant(
        &self,
        principal: Principal,
        asker: Option<ConnectionId>,
        context: &mut InvokeContext,
        surface: Option<SurfaceGrant>,
    ) -> String {
        let token = fresh_token();
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                token.clone(),
                ActingRun {
                    acting: Acting {
                        principal,
                        client: context.client_id.clone(),
                    },
                    asker,
                    order: OrderHold::current(),
                    surface,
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

    pub(crate) fn end_surface_actions(&self, connection: ConnectionId) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        runs.retain(|_, run| {
            if run.asker == Some(connection)
                && let Some(surface) = &run.surface
            {
                surface.lifetime.cancel();
                return false;
            }
            true
        });
    }

    fn read<T>(
        &self,
        grant: Option<&str>,
        read: impl FnOnce(&ActingRun) -> Option<T>,
    ) -> Option<T> {
        let token = grant?.strip_prefix(ACTING_PREFIX)?;
        let (value, surface) = {
            let runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            let run = runs.get(token)?;
            (read(run)?, run.surface.clone())
        };
        surface
            .as_ref()
            .is_none_or(SurfaceGrant::active)
            .then_some(value)
    }

    pub(crate) fn release_order(&self, grant: Option<&str>) {
        if let Some(order) = self.read(grant, |run| run.order.clone()) {
            order.release();
        }
    }

    pub(crate) fn asker_of(&self, grant: Option<&str>) -> Option<ConnectionId> {
        self.read(grant, |run| run.asker)
    }

    pub(crate) fn resolve(&self, grant: Option<&str>) -> Acting {
        let Some(grant) = grant.filter(|grant| grant.starts_with(ACTING_PREFIX)) else {
            return Acting::alone(Principal::Worker);
        };
        self.read(Some(grant), |run| Some(run.acting.clone()))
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
        let run = runs.start(pane(), None, &mut ctx);
        let grant = ctx.grant.clone().expect("the run carries a token");
        assert_ne!(grant, "acting:forged", "the worker replaces a sent grant");
        assert_eq!(
            runs.resolve(Some(&grant)),
            Acting {
                principal: pane(),
                client: Some("app-3".into())
            }
        );
        runs.end(&run);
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
