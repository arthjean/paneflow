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
    take: bool,
    connected: bool,
    size: Option<Size>,
}

pub(super) struct Surface {
    address: Option<(u64, u64)>,
    generation: SessionGeneration,
    owner: Option<String>,
    restore: Option<String>,
    claims: Vec<Claim>,
}

impl Surface {
    fn new(generation: SessionGeneration) -> Self {
        Self {
            address: None,
            generation,
            owner: None,
            restore: None,
            claims: Vec::new(),
        }
    }

    fn claim(&mut self, client: &str, take: bool, size: Option<Size>, address: Option<(u64, u64)>) {
        self.address = address.or(self.address);
        let previous = self
            .claims
            .iter()
            .position(|c| c.client == client)
            .map(|i| self.claims.remove(i));
        self.claims.push(Claim {
            alias: None,
            client: client.to_owned(),
            take,
            connected: true,
            size: size.or_else(|| previous.and_then(|c| c.size)),
        });
        if (take || self.owner.is_none()) && self.owner.as_deref() != Some(client) {
            self.restore = None;
            self.owner = Some(client.to_owned());
        }
    }

    fn transition(&mut self, client: &str, reason: &str) {
        let Some(index) = self.claims.iter().position(|c| c.client == client) else {
            return;
        };
        if reason == "restore" {
            self.claims[index].connected = true;
            if self.restore.as_deref() == Some(client) || self.owner.is_none() {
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
            self.owner = self
                .claims
                .iter()
                .filter(|c| c.connected)
                .max_by_key(|c| c.take)
                .map(|c| c.client.clone());
        }
    }

    fn reconcile_address(
        &mut self,
        api: &HostApi,
        session: &SessionId,
        address: Option<(u64, u64)>,
    ) {
        if self.address == address {
            return;
        }
        let previous = self.owner.clone();
        self.address = address;
        let stale: Vec<_> = {
            let attachments = api.shared.attachments();
            self.claims
                .iter()
                .filter(|claim| {
                    !address.is_some_and(|(workspace, _)| {
                        attachments.get(&claim.client).is_some_and(|a| {
                            a.lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .contains_workspace(workspace)
                        })
                    })
                })
                .map(|claim| claim.client.clone())
                .collect()
        };
        for client in stale {
            self.transition(&client, "detach");
        }
        self.publish(&api.host, session, previous, "detach");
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
            && surface.address.is_none()
            && self.data.attached(client, session, generation) == restore
        {
            let previous = surface.owner.clone();
            surface.transition(client, reason);
            surface.publish(host, session, previous, reason);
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
            if let Some(lane) = self.host.worker_lane() {
                surface.reconcile_address(self, session, lane.terminal_address(session.as_str()));
            }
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
            surface.transition(client, reason);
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
        authorize_request(
            &self.host,
            &call.principal.principal,
            &Value::Null,
            call.method,
            &mut params,
        )
        .map_err(|e| api_error(&e))?;
        let address = address?;
        let session = resolved?;
        let address = address.or_else(|| {
            self.host
                .worker_lane()
                .and_then(|lane| lane.terminal_address(session.as_str()))
        });
        let requested = super::super::param_generation(&params)
            .map_err(|e| api_error(&error_to_envelope(&Value::Null, e)))?;
        let mut owners = self
            .shared
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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
            surface.reconcile_address(self, &session, address);
        }
        if call.method == "surface.own" {
            let attached = match address {
                Some((workspace, _)) => self.shared.attachments().get(client).is_some_and(|a| {
                    a.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .contains_workspace(workspace)
                }),
                None => self.shared.data.attached(client, &session, generation),
            };
            if !attached {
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
            let surface = owners
                .entry(session.clone())
                .or_insert_with(|| Surface::new(generation));
            let previous = surface.owner.clone();
            surface.claim(client, mode == "take", size, address);
            if let Some(claim) = surface.claims.last_mut() {
                claim.alias = self
                    .aliases_of(client)
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alias_of(&session);
            }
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

    #[test]
    fn surface_ownership_prefers_a_take_and_only_restores_after_a_single_transfer() {
        let mut s = Surface::new(SessionGeneration::FIRST);
        s.claim("a", true, None, None);
        s.claim("b", true, None, None);
        s.claim("c", false, None, None);
        s.transition("b", "lost");
        assert_eq!(s.owner.as_deref(), Some("a"));
        s.transition("a", "disconnect");
        s.transition("b", "restore");
        assert_eq!(s.owner.as_deref(), Some("c"));
        let mut s = Surface::new(SessionGeneration::FIRST);
        s.claim("a", true, None, None);
        s.transition("a", "lost");
        s.claim("b", false, None, None);
        s.transition("a", "restore");
        assert_eq!(s.owner.as_deref(), Some("b"));
    }
}
