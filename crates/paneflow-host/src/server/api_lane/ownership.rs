use super::*;
use crate::host::{CellSize, HostError, validate_dimensions};
use paneflow_config::schema::{SessionGeneration, SessionId};
use serde_json::json;

pub(super) type Owners = HashMap<SessionId, Surface>;

#[derive(Clone, Copy, serde::Deserialize)]
struct Size {
    cols: u16,
    rows: u16,
    cell: Option<CellSize>,
}

fn invalid(error: impl ToString) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, error.to_string())
}

fn host_error(error: HostError) -> ApiError {
    api_error(&error_to_envelope(&Value::Null, error.into()))
}

impl Size {
    fn parse(value: Value) -> Result<Self, ApiError> {
        let size: Self = serde_json::from_value(value).map_err(invalid)?;
        validate_dimensions(size.cols, size.rows).map_err(invalid)?;
        if let Some(cell) = size.cell {
            cell.validate().map_err(invalid)?;
        }
        Ok(size)
    }

    fn apply(
        self,
        host: &SessionHost,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> Result<(), ApiError> {
        host.resize(session, Some(generation), self.cols, self.rows, self.cell)
            .map_err(host_error)
    }
}

struct Claim {
    alias: Option<u64>,
    client: String,
    principal: Principal,
    scope_session: Option<String>,
    source_generation: Option<u64>,
    take: bool,
    connected: bool,
    size: Option<Size>,
}

impl Claim {
    fn authorized(&self, host: &SessionHost, session: &SessionId) -> bool {
        let source = match &self.principal {
            Principal::Pane { session, .. } => Some(session.as_str()),
            _ => self.scope_session.as_deref(),
        };
        let mut principal = self.principal.clone();
        if let Some(source) = source {
            let Ok(source) = SessionId::parse(source) else {
                return false;
            };
            let Ok(summary) = host.inspect(&source) else {
                return false;
            };
            if let Principal::Pane { workspace, .. } = &mut principal {
                if !summary.live
                    || Some(summary.manifest.generation.get()) != self.source_generation
                {
                    return false;
                }
                *workspace = summary
                    .manifest
                    .workspace
                    .map(|workspace| workspace.to_string());
            }
        }
        authorize_request(
            host,
            &principal,
            &Value::Null,
            "surface.own",
            &mut json!({"session": session, "scope_session": self.scope_session}),
        )
        .is_ok()
    }
}

fn terminal_address(host: &SessionHost, session: &SessionId) -> Option<(u64, u64)> {
    host.worker_lane()?.terminal_address(session.as_str())
}

fn eligible_owner<'a>(
    host: &'a SessionHost,
    session: &'a SessionId,
    generation: SessionGeneration,
    address: Option<(u64, u64)>,
) -> impl Fn(&Claim) -> bool + 'a {
    let shared = host.control_shared();
    move |claim| {
        host.data_source(session, Some(generation)).is_ok()
            && shared.hub.connected_clients().contains(&claim.client)
            && shared.surface_attached(&claim.client, session, generation, address)
            && claim.authorized(host, session)
            && terminal_address(host, session) == address
    }
}

pub(super) struct Surface {
    address: Option<(u64, u64)>,
    generation: SessionGeneration,
    owner: Option<String>,
    restore: Option<String>,
    claims: Vec<Claim>,
}

impl Surface {
    fn new(generation: SessionGeneration, address: Option<(u64, u64)>) -> Self {
        Self {
            address,
            generation,
            owner: None,
            restore: None,
            claims: Vec::new(),
        }
    }

    fn claim(&mut self, mut claim: Claim) {
        let previous = self
            .claims
            .iter()
            .position(|c| c.client == claim.client)
            .map(|i| self.claims.remove(i));
        claim.size = claim.size.or_else(|| previous.and_then(|c| c.size));
        if (claim.take || self.owner.is_none()) && self.owner.as_ref() != Some(&claim.client) {
            self.restore = None;
            self.owner = Some(claim.client.clone());
        }
        self.claims.push(claim);
    }

    fn next_owner(&self, eligible: impl Fn(&Claim) -> bool) -> Option<String> {
        self.claims
            .iter()
            .filter(|claim| claim.connected && eligible(claim))
            .max_by_key(|claim| claim.take)
            .map(|claim| claim.client.clone())
    }

    fn transition(&mut self, client: &str, reason: &str, eligible: impl Fn(&Claim) -> bool) {
        let Some(index) = self.claims.iter().position(|c| c.client == client) else {
            return;
        };
        if reason == "restore" {
            self.claims[index].connected = true;
            if (self.restore.as_deref() == Some(client) || self.owner.is_none())
                && eligible(&self.claims[index])
            {
                self.owner = Some(client.to_owned());
                self.restore = None;
            }
            return;
        }
        if reason == "lost" {
            self.claims[index].connected = false;
        } else {
            self.claims.remove(index);
            if self.restore.as_deref() == Some(client) {
                self.restore = None;
            }
        }
        if self.owner.as_deref() == Some(client) {
            self.restore = (reason == "lost").then(|| client.to_owned());
            self.owner = self.next_owner(eligible);
        }
    }

    fn reconcile_address(
        &mut self,
        host: &SessionHost,
        session: &SessionId,
        address: Option<(u64, u64)>,
    ) {
        if self.address == address {
            return;
        }
        let previous = self.owner.clone();
        self.address = address;
        let shared = host.control_shared();
        let generation = self.generation;
        self.retain_claims(
            |claim| {
                address.is_some()
                    && shared.surface_attached(&claim.client, session, generation, address)
                    && claim.authorized(host, session)
            },
            eligible_owner(host, session, generation, address),
        );
        self.publish(host, session, previous, "detach");
    }

    fn retain_claims(
        &mut self,
        retain: impl Fn(&Claim) -> bool,
        eligible: impl Fn(&Claim) -> bool,
    ) {
        self.claims.retain(retain);
        if self
            .restore
            .as_ref()
            .is_some_and(|client| !self.claims.iter().any(|claim| &claim.client == client))
        {
            self.restore = None;
        }
        if self
            .owner
            .as_ref()
            .is_some_and(|client| !self.claims.iter().any(|claim| &claim.client == client))
        {
            self.restore = None;
            self.owner = self.next_owner(eligible);
        }
    }

    fn publish(
        &self,
        host: &SessionHost,
        session: &SessionId,
        previous: Option<String>,
        reason: &str,
    ) {
        if self.owner == previous {
            return;
        }
        if let Some(size) = self
            .claims
            .iter()
            .find(|c| Some(&c.client) == self.owner.as_ref())
            .and_then(|c| c.size)
            && let Err(error) = size.apply(host, session, self.generation)
        {
            log::warn!("Could not restore the size of {session}: {error:?}");
        }
        let payload = json!({
            "session": session,
            "workspace_id": self.address.map(|a| a.0),
            "surface_id": self.address.map(|a| a.1),
            "owner": self.owner,
            "previous_owner": previous,
            "reason": reason
        });
        let mut recipients = self
            .claims
            .iter()
            .filter(|c| c.connected)
            .map(|c| c.client.clone())
            .collect::<std::collections::HashSet<_>>();
        let shared = host.control_shared();
        for (client, attachment) in shared.attachments().iter() {
            if attachment
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .passes(&payload)
            {
                recipients.insert(client.clone());
            }
        }
        for client in recipients {
            let mut event = payload.clone();
            if self.address.is_none() {
                let alias = self
                    .claims
                    .iter()
                    .find(|c| c.client == client)
                    .and_then(|c| c.alias);
                event["surface_id"] = json!(alias);
            }
            shared.hub.publish(&client, "surface_owner_changed", event);
        }
    }
}

impl ControlShared {
    fn surface_attached(
        &self,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
        address: Option<(u64, u64)>,
    ) -> bool {
        match address {
            Some((workspace, _)) => self.attachments().get(client).is_some_and(|a| {
                a.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contains_workspace(workspace)
            }),
            None => self.data.attached(client, session, generation),
        }
    }

    pub(super) fn terminal_changed(
        &self,
        host: &SessionHost,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
        reason: &str,
    ) {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        let restore = reason == "restore";
        if restore && !self.hub.connected_clients().iter().any(|id| id == client) {
            return;
        }
        if let Some(surface) = owners.get_mut(session)
            && surface.generation == generation
        {
            let address = terminal_address(host, session);
            surface.reconcile_address(host, session, address);
            if address.is_none() && self.data.attached(client, session, generation) == restore {
                let previous = surface.owner.clone();
                surface.transition(
                    client,
                    reason,
                    eligible_owner(host, session, generation, None),
                );
                surface.publish(host, session, previous, reason);
            }
            if surface.claims.is_empty() {
                owners.remove(session);
            }
        }
    }

    pub(in crate::server) fn resize_unowned(
        &self,
        host: &SessionHost,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
    ) -> Result<(), HostError> {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        if owners.get(session).is_some_and(|s| {
            s.owner.is_some() && host.current_generation(session) == Some(s.generation)
        }) {
            return Err(HostError::InvalidRequest(
                "only the surface owner can resize this terminal".into(),
            ));
        }
        host.resize(session, generation, cols, rows, cell)
    }
}

impl HostApi {
    pub(super) fn pointer_grid(
        &self,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> Option<(u16, u16, CellSize)> {
        let owners = self
            .shared
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let surface = owners.get(session)?;
        if surface.generation != generation || surface.owner.as_deref() == Some(client) {
            return None;
        }
        let size = surface
            .claims
            .iter()
            .find(|c| c.connected && c.client == client)?
            .size?;
        Some((size.cols, size.rows, size.cell?))
    }

    pub(super) fn update_claims(&self, client: &str, reason: &str) {
        let mut owners = self
            .shared
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        owners.retain(|session, surface| {
            if self.host.current_generation(session) != Some(surface.generation) {
                return false;
            }
            let address = terminal_address(&self.host, session);
            surface.reconcile_address(&self.host, session, address);
            if surface.address.is_none()
                && (reason == "detach"
                    || (reason == "restore"
                        && !self
                            .shared
                            .data
                            .attached(client, session, surface.generation)))
            {
                return !surface.claims.is_empty();
            }
            let previous = surface.owner.clone();
            surface.transition(
                client,
                reason,
                eligible_owner(&self.host, session, surface.generation, address),
            );
            surface.publish(&self.host, session, previous, reason);
            !surface.claims.is_empty()
        });
    }

    pub(super) fn size_control(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let client = call.client_id;
        let address = params
            .get("workspace_id")
            .filter(|v| !v.is_null())
            .map(|workspace| {
                workspace
                    .as_u64()
                    .zip(params["surface_id"].as_u64())
                    .ok_or_else(|| invalid("workspace_id and surface_id must be unsigned integers"))
            })
            .transpose();
        let resolved = match &address {
            _ if call.method == "session.resize" => super::super::param_session(&params)
                .map_err(|e| api_error(&error_to_envelope(&Value::Null, e))),
            Ok(Some((workspace, surface))) => self
                .host
                .worker_lane()
                .and_then(|lane| lane.surface_session(*workspace, *surface))
                .ok_or_else(|| {
                    ApiError::new(ErrorCode::NotFound, "no such terminal in this workspace")
                }),
            _ => {
                let aliases = self.aliases_of(client);
                crate::control::resolve_session(
                    &aliases.lock().unwrap_or_else(PoisonError::into_inner),
                    &params,
                )
                .map_err(|e| invalid(format!("{e:?}")))
            }
        };
        if let (Ok(session), Some(fields)) = (&resolved, params.as_object_mut()) {
            fields.insert("session".into(), json!(session));
            fields.remove("surface_id");
        }
        let mut owners = self
            .shared
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        authorize_request(
            &self.host,
            &call.principal.principal,
            &Value::Null,
            call.method,
            &mut params,
        )
        .map_err(|e| api_error(&e))?;
        let requested_address = address?;
        let session = resolved?;
        let address = terminal_address(&self.host, &session);
        if call.method != "session.resize"
            && requested_address.is_some()
            && requested_address != address
        {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "no such terminal in this workspace",
            ));
        }
        let requested = super::super::param_generation(&params)
            .map_err(|e| api_error(&error_to_envelope(&Value::Null, e)))?;
        let (generation, _, _) = self
            .host
            .data_source(&session, requested)
            .map_err(host_error)?;
        if owners
            .get(&session)
            .is_some_and(|s| s.generation != generation)
        {
            owners.remove(&session);
        }
        if let Some(surface) = owners.get_mut(&session) {
            surface.reconcile_address(&self.host, &session, address);
        }
        if call.method == "surface.own" {
            if !self
                .shared
                .surface_attached(client, &session, generation, address)
            {
                return Err(invalid(
                    "attach this workspace with workspace.attach or open the standalone terminal stream before claiming it",
                ));
            }
            let mode = params.get("mode").map_or(Some("take"), Value::as_str);
            let Some(mode @ ("take" | "request")) = mode else {
                return Err(invalid("mode must be take or request"));
            };
            let size = params
                .get("preferred_size")
                .cloned()
                .map(Size::parse)
                .transpose()?;
            if !self
                .shared
                .hub
                .connected_clients()
                .iter()
                .any(|id| id == client)
            {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    "ownership requires a live control connection",
                ));
            }
            let alias = self
                .aliases_of(client)
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .alias_of(&session);
            let source_generation = match &call.principal.principal {
                Principal::Pane { session, .. } => self.host.session_generation(session),
                _ => None,
            };
            let claim = Claim {
                alias,
                client: client.to_owned(),
                principal: call.principal.principal.clone(),
                scope_session: params["scope_session"].as_str().map(str::to_owned),
                source_generation,
                take: mode == "take",
                connected: true,
                size,
            };
            if !claim.authorized(&self.host, &session) {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    "the terminal is outside the current ownership scope",
                ));
            }
            let surface = owners
                .entry(session.clone())
                .or_insert_with(|| Surface::new(generation, address));
            let previous = surface.owner.clone();
            surface.claim(claim);
            surface.publish(&self.host, &session, previous, mode);
            return Ok(json!({"owner":surface.owner}));
        }
        let owner = owners.get(&session).and_then(|s| s.owner.as_deref());
        let legacy_unowned = owner.is_none() && call.method == "session.resize";
        if owner != Some(client) && !legacy_unowned {
            return Err(ApiError::new(
                ErrorCode::Refused,
                "only the surface owner can resize this terminal",
            ));
        }
        let size = Size::parse(params)?;
        size.apply(&self.host, &session, generation)?;
        if let Some(claim) = owners
            .get_mut(&session)
            .and_then(|s| s.claims.iter_mut().find(|c| c.client == client))
        {
            claim.size = Some(size);
        }
        Ok(json!({"cols":size.cols, "rows":size.rows}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(client: &str, take: bool) -> Claim {
        Claim {
            alias: None,
            client: client.to_owned(),
            principal: Principal::Window,
            scope_session: None,
            source_generation: None,
            take,
            connected: true,
            size: None,
        }
    }

    #[test]
    fn surface_ownership_prefers_a_take_and_only_restores_after_a_single_transfer() {
        let mut s = Surface::new(SessionGeneration::FIRST, None);
        s.claim(claim("a", true));
        s.claim(claim("b", true));
        s.claim(claim("c", false));
        s.transition("b", "lost", |_| true);
        assert_eq!(s.owner.as_deref(), Some("a"));
        s.transition("a", "disconnect", |_| true);
        s.transition("b", "restore", |_| true);
        assert_eq!(s.owner.as_deref(), Some("c"));
        let mut s = Surface::new(SessionGeneration::FIRST, None);
        s.claim(claim("a", true));
        s.transition("a", "lost", |_| true);
        s.claim(claim("b", false));
        s.transition("a", "restore", |_| true);
        assert_eq!(s.owner.as_deref(), Some("b"));
    }

    #[test]
    fn a_claim_retained_after_moving_keeps_its_grace_period() {
        let mut surface = Surface::new(SessionGeneration::FIRST, Some((1, 2)));
        surface.claim(claim("owner", true));
        surface.claim(claim("waiting", false));

        let eligible = |claim: &Claim| claim.client != "owner";
        surface.retain_claims(|_| true, eligible);
        assert_eq!(surface.owner.as_deref(), Some("owner"));

        surface.transition("owner", "lost", eligible);
        assert_eq!(surface.owner.as_deref(), Some("waiting"));
        surface.transition("owner", "restore", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("owner"));
    }
}
