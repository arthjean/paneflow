use super::*;
use crate::host::{CellSize, HostError, SessionAppearance, SizeCause, validate_dimensions};
use paneflow_api::Method as _;
use paneflow_api::methods::events::{SURFACE_OWNER_CHANGED, SurfaceOwnerChanged};
use paneflow_api::methods::session::{DisownParams, SurfaceDisown, SurfaceOwner, SurfaceOwners};
use paneflow_config::schema::{SessionGeneration, SessionId};
use serde_json::json;

type Resolved<T> = Result<T, ApiError>;

#[derive(Default)]
pub(super) struct Owners {
    held: HashMap<SessionId, Surface>,
    told: HashMap<SessionId, String>,
}

pub(super) struct OwnersLock<'a> {
    host: &'a SessionHost,
    owners: std::sync::MutexGuard<'a, Owners>,
}

impl std::ops::Deref for OwnersLock<'_> {
    type Target = HashMap<SessionId, Surface>;

    fn deref(&self) -> &Self::Target {
        &self.owners.held
    }
}

impl std::ops::DerefMut for OwnersLock<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.owners.held
    }
}

impl Owners {
    fn untold(&mut self) -> Vec<(SessionId, Option<String>)> {
        let Self { held, told } = self;
        let owner_now = |session: &SessionId| held.get(session)?.owner.as_ref();
        let mut changes: Vec<(SessionId, Option<String>)> = told
            .keys()
            .filter(|session| owner_now(session).is_none())
            .map(|session| (session.clone(), None))
            .collect();
        changes.extend(held.iter().filter_map(|(session, surface)| {
            let owner = surface.owner.as_ref()?;
            (told.get(session) != Some(owner)).then(|| (session.clone(), Some(owner.clone())))
        }));
        for (session, owner) in &changes {
            match owner {
                Some(owner) => told.insert(session.clone(), owner.clone()),
                None => told.remove(session),
            };
        }
        changes
    }
}

impl Drop for OwnersLock<'_> {
    fn drop(&mut self) {
        let changes = self.owners.untold();
        if !changes.is_empty()
            && let Some(lane) = self.host.worker_lane()
        {
            lane.owners_changed(changes);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub(super) struct Size {
    pub(super) cols: u16,
    pub(super) rows: u16,
    pub(super) cell: Option<CellSize>,
}

const DISOWN: &str = "disown";

fn acting_client<'a>(call: &Call<'a, Caller>) -> &'a str {
    call.forwarded
        .map_or(call.client_id, |forwarded| forwarded.client())
}

fn not_attached() -> ApiError {
    invalid(
        "attach this workspace with workspace.attach or open the standalone terminal stream before claiming it",
    )
}

pub(super) fn invalid(error: impl ToString) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, error.to_string())
}

pub(super) fn no_such_terminal() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such terminal in this workspace")
}

pub(super) fn host_error(error: HostError) -> ApiError {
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

    fn keeping_cell_of(self, previous: Option<Self>) -> Self {
        Self {
            cell: self.cell.or(previous.and_then(|size| size.cell)),
            ..self
        }
    }

    fn apply(
        self,
        host: &SessionHost,
        session: &SessionId,
        generation: SessionGeneration,
        cause: SizeCause,
    ) -> Result<(), ApiError> {
        host.resize_for(
            session,
            Some(generation),
            (self.cols, self.rows, self.cell),
            cause,
        )
        .map_err(host_error)
    }
}

#[derive(Clone)]
pub(super) struct Claim {
    alias: Option<u64>,
    pub(super) client: String,
    via: Option<String>,
    principal: Principal,
    source_generation: Option<u64>,
    take: bool,
    pub(super) connected: bool,
}

pub(super) struct Remembered<T> {
    pub(super) by: Claim,
    pub(super) value: T,
    pub(super) updated_at_ms: u64,
}

fn remember_for<T>(held: &mut Vec<Remembered<T>>, by: Claim, value: impl FnOnce(Option<T>) -> T) {
    let previous = held
        .iter()
        .position(|r| r.by.client == by.client)
        .map(|index| held.remove(index).value);
    held.push(Remembered {
        by: Claim {
            take: false,
            connected: true,
            ..by
        },
        value: value(previous),
        updated_at_ms: crate::manifest::now_ms(),
    });
}

fn remembered_follow<T>(held: &mut Vec<Remembered<T>>, client: &str, reason: &str) {
    match reason {
        "lost" | "restore" => {
            for remembered in held.iter_mut().filter(|r| r.by.connection() == client) {
                remembered.by.connected = reason == "restore";
            }
        }
        _ => held.retain(|r| r.by.connection() != client),
    }
}

impl Claim {
    fn connection(&self) -> &str {
        self.via.as_deref().unwrap_or(&self.client)
    }

    fn authorized(&self, host: &SessionHost, session: &SessionId) -> bool {
        if let Principal::Pane {
            session: source, ..
        } = &self.principal
        {
            let Ok(source) = SessionId::parse(source) else {
                return false;
            };
            let Ok(summary) = host.inspect(&source) else {
                return false;
            };
            if !summary.live || Some(summary.manifest.generation.get()) != self.source_generation {
                return false;
            }
        }
        authorize_request(
            host,
            &self.principal,
            &Value::Null,
            "surface.own",
            &mut json!({"session": session}),
        )
        .is_ok()
    }
}

pub(super) fn terminal_address(host: &SessionHost, session: &SessionId) -> Option<(u64, u64)> {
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
            && shared
                .hub
                .connected_clients()
                .iter()
                .any(|client| client == claim.connection())
            && shared.surface_attached(claim.connection(), session, generation, address)
            && claim.authorized(host, session)
            && terminal_address(host, session) == address
    }
}

pub(super) struct Surface {
    address: Option<(u64, u64)>,
    generation: SessionGeneration,
    pub(super) owner: Option<String>,
    restore: Option<String>,
    claims: Vec<Claim>,
    pub(super) sizes: Vec<Remembered<Size>>,
    looks: Vec<Remembered<SessionAppearance>>,
    applied: Option<Size>,
}

impl Surface {
    fn new(generation: SessionGeneration, address: Option<(u64, u64)>) -> Self {
        Self {
            address,
            generation,
            owner: None,
            restore: None,
            claims: Vec::new(),
            sizes: Vec::new(),
            looks: Vec::new(),
            applied: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.claims.is_empty() && self.sizes.is_empty() && self.looks.is_empty()
    }

    fn claim(&mut self, claim: Claim, size: Option<Size>) {
        self.claims.retain(|c| c.client != claim.client);
        if let Some(size) = size {
            self.remember(claim.clone(), size);
        }
        if claim.take {
            self.restore = None;
        }
        if (claim.take || self.owner.is_none()) && self.owner.as_ref() != Some(&claim.client) {
            self.restore = None;
            self.owner = Some(claim.client.clone());
        }
        self.claims.push(claim);
    }

    fn remember(&mut self, by: Claim, size: Size) {
        remember_for(&mut self.sizes, by, |previous| {
            size.keeping_cell_of(previous)
        });
    }

    fn size_of(&self, client: &str) -> Option<Size> {
        self.sizes
            .iter()
            .find(|r| r.by.client == client)
            .map(|r| r.value)
    }

    fn take_look_of_owner(&self, host: &SessionHost, session: &SessionId) {
        let Some(look) = self.owner.as_ref().and_then(|owner| {
            let held = self.looks.iter().find(|r| &r.by.client == owner)?;
            Some(&held.value)
        }) else {
            return;
        };
        if host.appearance_of(session).as_ref() == Some(look) {
            return;
        }
        if let Err(error) = host.set_appearance(session, Some(self.generation), look.clone()) {
            log::warn!("Could not give {session} the colors of its owner: {error}");
        }
    }

    fn unowned_size(&self, eligible: impl Fn(&Claim) -> bool) -> Option<Size> {
        self.sizes
            .iter()
            .rev()
            .find(|r| r.by.connected && eligible(&r.by))
            .map(|r| r.value)
    }

    fn next_owner(&self, eligible: impl Fn(&Claim) -> bool) -> Option<String> {
        self.claims
            .iter()
            .filter(|claim| claim.connected && claim.via.is_none() && eligible(claim))
            .max_by_key(|claim| claim.take)
            .map(|claim| claim.client.clone())
    }

    fn transition(&mut self, client: &str, reason: &str, eligible: impl Fn(&Claim) -> bool) {
        if reason == DISOWN {
            self.change_claim(client, reason, eligible);
            return;
        }
        remembered_follow(&mut self.sizes, client, reason);
        remembered_follow(&mut self.looks, client, reason);
        let made_through: Vec<String> = self
            .claims
            .iter()
            .filter(|claim| claim.connection() == client)
            .map(|claim| claim.client.clone())
            .collect();
        for client in made_through {
            self.change_claim(&client, reason, &eligible);
        }
    }

    fn claims_through(&self, client: &str, connection: &str) -> bool {
        self.claims
            .iter()
            .any(|claim| claim.client == client && claim.connection() == connection)
    }

    fn change_claim(&mut self, client: &str, reason: &str, eligible: impl Fn(&Claim) -> bool) {
        let Some(index) = self.claims.iter().position(|c| c.client == client) else {
            return;
        };
        if self.claims[index].via.is_some() && matches!(reason, "lost" | "restore") {
            self.claims[index].connected = reason == "restore";
            return;
        }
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
        if self.address != address {
            self.address = address;
            self.recheck_claims(host, session);
        }
    }

    fn carries_to(
        &mut self,
        host: &SessionHost,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> bool {
        if self.generation != generation {
            if self.address.is_none() {
                return false;
            }
            self.generation = generation;
            self.applied = None;
            self.recheck_claims(host, session);
        }
        true
    }

    fn followers(&self) -> Vec<Claim> {
        self.claims
            .iter()
            .chain(self.sizes.iter().map(|r| &r.by))
            .chain(self.looks.iter().map(|r| &r.by))
            .filter(|claim| claim.connected)
            .cloned()
            .collect()
    }

    fn recheck_claims(&mut self, host: &SessionHost, session: &SessionId) {
        let address = self.address;
        let told = self.followers();
        let previous = self.owner.clone();
        let shared = host.control_shared();
        let generation = self.generation;
        self.retain_claims(
            |claim| {
                address.is_some()
                    && shared.surface_attached(claim.connection(), session, generation, address)
                    && claim.authorized(host, session)
            },
            eligible_owner(host, session, generation, address),
        );
        self.publish_to(host, session, previous, "detach", &told);
    }

    fn retain_claims(
        &mut self,
        retain: impl Fn(&Claim) -> bool,
        eligible: impl Fn(&Claim) -> bool,
    ) {
        self.claims.retain(&retain);
        self.sizes.retain(|r| retain(&r.by));
        self.looks.retain(|r| retain(&r.by));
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
        &mut self,
        host: &SessionHost,
        session: &SessionId,
        previous: Option<String>,
        reason: &str,
    ) {
        let told = self.followers();
        self.publish_to(host, session, previous, reason, &told);
    }

    fn publish_to(
        &mut self,
        host: &SessionHost,
        session: &SessionId,
        previous: Option<String>,
        reason: &str,
        told: &[Claim],
    ) {
        if self.owner == previous {
            return;
        }
        host.note_far_owner(session, self.owner.as_deref());
        let size = match &self.owner {
            Some(owner) => self.size_of(owner),
            None => self.unowned_size(eligible_owner(host, session, self.generation, self.address)),
        };
        if let Some(size) = size {
            let cause = SizeCause {
                owner: self.owner.clone(),
                client: self
                    .owner
                    .clone()
                    .filter(|_| matches!(reason, "take" | "request")),
            };
            match size.apply(host, session, self.generation, cause) {
                Ok(()) => self.applied = Some(size),
                Err(error) => {
                    self.applied = None;
                    log::warn!("Could not restore the size of {session}: {error:?}");
                }
            }
        }
        self.take_look_of_owner(host, session);
        let payload = self.owner_payload(session, previous, reason);
        if let Some(surface) = payload.surface_id
            && let Some(lane) = host.worker_lane()
        {
            lane.plugin_notice(crate::worker_lane::PluginNotice::OwnerChanged {
                surface,
                owner: payload.owner.clone(),
                reason: payload.reason.clone(),
            });
        }
        let mut recipients = told
            .iter()
            .map(|c| c.connection().to_owned())
            .collect::<std::collections::HashSet<_>>();
        let shared = host.control_shared();
        for (client, attachment) in shared.attachments().iter() {
            if attachment
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .passes(&json!(payload))
            {
                recipients.insert(client.clone());
            }
        }
        self.send_owner(host, &payload, recipients, told);
    }

    fn remind(&self, host: &SessionHost, session: &SessionId, client: &str) {
        let told = self.followers();
        if told.iter().any(|c| c.connection() == client) {
            let payload = self.owner_payload(session, self.owner.clone(), "restore");
            self.send_owner(host, &payload, [client.to_owned()], &told);
        }
    }

    fn owner_payload(
        &self,
        session: &SessionId,
        previous: Option<String>,
        reason: &str,
    ) -> SurfaceOwnerChanged {
        SurfaceOwnerChanged {
            session: session.to_string(),
            workspace_id: self.address.map(|a| a.0),
            surface_id: self.address.map(|a| a.1),
            owner: self.owner.clone(),
            previous_owner: previous,
            reason: reason.to_string(),
        }
    }

    fn send_owner(
        &self,
        host: &SessionHost,
        payload: &SurfaceOwnerChanged,
        recipients: impl IntoIterator<Item = String>,
        told: &[Claim],
    ) {
        let shared = host.control_shared();
        for client in recipients {
            let mut event = payload.clone();
            if self.address.is_none() {
                let alias = told
                    .iter()
                    .find(|c| c.connection() == client)
                    .and_then(|c| c.alias);
                event.surface_id = alias;
            }
            shared
                .hub
                .publish(&client, SURFACE_OWNER_CHANGED, json!(event));
        }
    }
}

impl ControlShared {
    pub(super) fn owners<'a>(&'a self, host: &'a SessionHost) -> OwnersLock<'a> {
        OwnersLock {
            host,
            owners: self.owners.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }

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

    pub(crate) fn terminals_moved(&self, host: &SessionHost) {
        let mut owners = self.owners(host);
        owners.retain(|session, surface| {
            if let Some(current) = host.current_generation(session)
                && !surface.carries_to(host, session, current)
            {
                return false;
            }
            let address = terminal_address(host, session);
            surface.reconcile_address(host, session, address);
            !surface.is_empty()
        });
    }

    pub(crate) fn own_reopened(
        &self,
        host: &SessionHost,
        client: &str,
        principal: &Principal,
        sessions: &[SessionId],
    ) {
        self.take_for(host, client, principal, sessions, "undo");
    }

    pub(crate) fn own_transferred(
        &self,
        host: &SessionHost,
        mover: Option<(&str, &Principal)>,
        sessions: &[SessionId],
    ) {
        if let Some((client, principal)) = mover {
            self.take_for(host, client, principal, sessions, "take");
        }
        let mover = mover.map(|(client, _)| client);
        let mut owners = self.owners(host);
        for session in sessions {
            let Some(surface) = owners.get_mut(session) else {
                continue;
            };
            let address = terminal_address(host, session);
            surface.reconcile_address(host, session, address);
            if mover.is_some() && surface.owner.as_deref() == mover {
                continue;
            }
            let told = surface.followers();
            let previous = surface.owner.clone();
            let generation = surface.generation;
            surface.retain_claims(
                |claim| !claim.take,
                eligible_owner(host, session, generation, address),
            );
            surface.publish_to(host, session, previous, "detach", &told);
        }
    }

    fn take_for(
        &self,
        host: &SessionHost,
        client: &str,
        principal: &Principal,
        sessions: &[SessionId],
        reason: &str,
    ) {
        let mut owners = self.owners(host);
        if !self.hub.connected_clients().iter().any(|id| id == client) {
            return;
        }
        let source_generation = match principal {
            Principal::Pane { session, .. } => host.session_generation(session),
            _ => None,
        };
        for session in sessions {
            let address = terminal_address(host, session);
            let Some(generation) = host.current_generation(session) else {
                continue;
            };
            let claim = Claim {
                alias: None,
                via: None,
                client: client.to_owned(),
                principal: principal.clone(),
                source_generation,
                take: true,
                connected: true,
            };
            if address.is_none()
                || !self.surface_attached(client, session, generation, address)
                || !claim.authorized(host, session)
            {
                continue;
            }
            let surface = owners
                .entry(session.clone())
                .or_insert_with(|| Surface::new(generation, address));
            surface.reconcile_address(host, session, address);
            let previous = surface.owner.clone();
            surface.claim(claim, None);
            surface.publish(host, session, previous, reason);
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
        let mut owners = self.owners(host);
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
                let unchanged = surface.owner == previous;
                surface.publish(host, session, previous, reason);
                if restore && unchanged {
                    surface.remind(host, session, client);
                }
            }
            if surface.is_empty() {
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
        let mut owners = self.owners(host);
        if owners.get(session).is_some_and(|s| {
            s.owner.is_some()
                && (s.address.is_some() || host.current_generation(session) == Some(s.generation))
        }) {
            return Err(HostError::InvalidRequest(
                "only the surface owner can resize this terminal".into(),
            ));
        }
        if let Some(surface) = owners.get_mut(session) {
            surface.applied = None;
        }
        host.resize(session, generation, cols, rows, cell)
    }

    pub(in crate::server) fn recolor_unowned(
        &self,
        host: &SessionHost,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        appearance: SessionAppearance,
    ) -> Result<(), HostError> {
        let owners = self.owners(host);
        if owners.get(session).is_some_and(|s| s.owner.is_some()) {
            return Err(HostError::InvalidRequest(
                "only the surface owner can set the colors of this terminal".into(),
            ));
        }
        host.set_appearance(session, generation, appearance)
    }
}

impl HostApi {
    pub(super) fn owner_of(&self, session: &SessionId) -> Option<String> {
        self.shared
            .owners(&self.host)
            .get(session)
            .and_then(|surface| surface.owner.clone())
    }

    pub(super) fn pointer_grid(
        &self,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> Option<(u16, u16, CellSize)> {
        let owners = self.shared.owners(&self.host);
        let surface = owners.get(session)?;
        if surface.generation != generation || surface.owner.as_deref() == Some(client) {
            return None;
        }
        let size = surface
            .sizes
            .iter()
            .find(|r| r.by.connected && r.by.client == client)?
            .value;
        Some((size.cols, size.rows, size.cell?))
    }

    pub(super) fn update_claims(&self, client: &str, reason: &str) {
        let mut owners = self.shared.owners(&self.host);
        owners.retain(|session, surface| {
            let current = self.host.current_generation(session);
            if !current.is_some_and(|current| surface.carries_to(&self.host, session, current)) {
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
                return !surface.is_empty();
            }
            let previous = surface.owner.clone();
            surface.transition(
                client,
                reason,
                eligible_owner(&self.host, session, surface.generation, address),
            );
            let unchanged = surface.owner == previous;
            surface.publish(&self.host, session, previous, reason);
            if reason == "restore" && unchanged {
                surface.remind(&self.host, session, client);
            }
            !surface.is_empty()
        });
    }

    pub(super) fn leave_workspace(&self, client: &str, workspace: u64) {
        let mut owners = self.shared.owners(&self.host);
        owners.retain(|session, surface| {
            if surface
                .address
                .is_none_or(|(held_in, _)| held_in != workspace)
            {
                return true;
            }
            let previous = surface.owner.clone();
            surface.transition(
                client,
                "detach",
                eligible_owner(&self.host, session, surface.generation, surface.address),
            );
            surface.publish(&self.host, session, previous, "detach");
            !surface.is_empty()
        });
    }

    pub(super) fn own_created(&self, call: &Call<'_, Caller>, session: &SessionId) {
        let mut owners = self.shared.owners(&self.host);
        let Ok((generation, _, _)) = self.host.data_source(session, None) else {
            return;
        };
        let address = terminal_address(&self.host, session);
        let Some(claim) = self.claim_of(call, session, true).ok().filter(|claim| {
            self.shared
                .surface_attached(&claim.client, session, generation, address)
        }) else {
            return;
        };
        let surface = owners
            .entry(session.clone())
            .or_insert_with(|| Surface::new(generation, address));
        let previous = surface.owner.clone();
        surface.claim(claim, None);
        surface.publish(&self.host, session, previous, "create");
    }

    fn named_terminals(
        &self,
        client: &str,
        asked: &DisownParams,
    ) -> Result<Vec<SessionId>, ApiError> {
        if asked.surface_id.is_some() && asked.surface_ids.is_some() {
            return Err(invalid("give surface_id or surface_ids, not both"));
        }
        let ids: Vec<u64> = match (&asked.surface_ids, asked.surface_id) {
            (Some(ids), _) => ids.clone(),
            (None, Some(id)) => vec![id],
            (None, None) => Vec::new(),
        };
        if asked.workspace_id.is_some() && asked.session.is_some() {
            return Err(invalid("give session or workspace_id, not both"));
        }
        let mut named = Vec::new();
        if let Some(workspace) = asked.workspace_id {
            let held = self
                .host
                .worker_lane()
                .and_then(|lane| lane.workspace_terminals(workspace))
                .ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::NotFound,
                        format!("workspace {workspace} not found"),
                    )
                })?;
            if ids.is_empty() {
                let attached = self.shared.attachments().get(client).is_some_and(|a| {
                    a.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .contains_workspace(workspace)
                });
                if !attached {
                    return Err(not_attached());
                }
                return Ok(held
                    .into_iter()
                    .map(|(_, session)| session)
                    .filter(|session| self.host.data_source(session, None).is_ok())
                    .collect());
            }
            for id in ids {
                let (_, session) = held.iter().find(|(held, _)| *held == id).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::NotFound,
                        format!("no terminal {id} in workspace {workspace}"),
                    )
                })?;
                named.push(session.clone());
            }
        } else {
            let aliases = self.aliases_of(client);
            let aliases = aliases.lock().unwrap_or_else(PoisonError::into_inner);
            let resolve = |params: Value| {
                crate::control::resolve_session(&aliases, &params)
                    .map_err(|e| invalid(format!("{e:?}")))
            };
            if ids.is_empty() || asked.session.is_some() {
                let mut params = json!({});
                if let Some(session) = &asked.session {
                    params["session"] = json!(session);
                }
                named.push(resolve(params)?);
            } else {
                for id in ids {
                    named.push(resolve(json!({"surface_id": id}))?);
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        named.retain(|session| seen.insert(session.clone()));
        Ok(named)
    }

    pub(super) fn change_owner(
        &self,
        call: &Call<'_, Caller>,
        params: Value,
    ) -> Result<Value, ApiError> {
        let connection = call.client_id;
        let client = acting_client(call);
        let authorize = |mut params: Value| {
            authorize_request(
                &self.host,
                &call.principal.principal,
                &Value::Null,
                call.method,
                &mut params,
            )
            .map_err(|e| api_error(&e))
        };
        authorize(json!({}))?;
        let requested = super::super::param_generation(&params)
            .map_err(|e| api_error(&error_to_envelope(&Value::Null, e)))?;
        let mode = params.get("mode").filter(|mode| !mode.is_null()).cloned();
        let size = params
            .get("preferred_size")
            .filter(|size| !size.is_null())
            .cloned();
        let asked: DisownParams = serde_json::from_value(params).map_err(invalid)?;
        let mut owners = self.shared.owners(&self.host);
        let sessions = self.named_terminals(connection, &asked)?;
        let takes = match mode.as_ref().map_or(Some("take"), Value::as_str) {
            Some("take") => true,
            Some("request") => false,
            _ => return Err(invalid("mode must be take or request")),
        };
        if sessions.len() != 1 && (size.is_some() || requested.is_some()) {
            return Err(invalid(
                "generation and preferred_size go with one terminal",
            ));
        }
        let size = size.map(Size::parse).transpose()?;
        let mut targets = Vec::with_capacity(sessions.len());
        for session in sessions {
            authorize(json!({"session": session}))?;
            let address = terminal_address(&self.host, &session);
            let (generation, _, _) = self
                .host
                .data_source(&session, requested)
                .map_err(host_error)?;
            self.follow_terminal(&mut owners, &session, generation, address);
            if !self
                .shared
                .surface_attached(connection, &session, generation, address)
            {
                return Err(not_attached());
            }
            let claim = (call.method != SurfaceDisown::SPEC.name)
                .then(|| self.claim_of(call, &session, takes))
                .transpose()?;
            targets.push((session, generation, address, claim));
        }
        let mut surfaces = Vec::with_capacity(targets.len());
        for (session, generation, address, claim) in targets {
            let owner = match claim {
                Some(claim) => {
                    let surface = owners
                        .entry(session.clone())
                        .or_insert_with(|| Surface::new(generation, address));
                    let previous = surface.owner.clone();
                    surface.claim(claim, size);
                    if surface.owner == previous
                        && surface.owner.as_deref() == Some(client)
                        && let Some(size) = size.and(surface.size_of(client))
                        && Some(size) != surface.applied
                    {
                        surface.applied = None;
                        let cause = SizeCause {
                            owner: surface.owner.clone(),
                            client: Some(client.to_owned()),
                        };
                        size.apply(&self.host, &session, generation, cause)?;
                        surface.applied = Some(size);
                    }
                    let reason = if takes { "take" } else { "request" };
                    surface.publish(&self.host, &session, previous, reason);
                    surface.owner.clone()
                }
                None => {
                    let owner = owners.get_mut(&session).and_then(|surface| {
                        let previous = surface.owner.clone();
                        if call.forwarded.is_some() && !surface.claims_through(client, connection) {
                            return previous;
                        }
                        surface.transition(
                            client,
                            DISOWN,
                            eligible_owner(&self.host, &session, generation, address),
                        );
                        surface.publish(&self.host, &session, previous, DISOWN);
                        surface.owner.clone()
                    });
                    if owners.get(&session).is_some_and(Surface::is_empty) {
                        owners.remove(&session);
                    }
                    owner
                }
            };
            let alias = || {
                self.aliases_of(connection)
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alias_of(&session)
            };
            surfaces.push(SurfaceOwner {
                surface_id: address.map(|(_, surface)| surface).or_else(alias),
                session: session.to_string(),
                owner,
            });
        }
        Ok(json!(SurfaceOwners {
            owner: surfaces.first().and_then(|first| first.owner.clone()),
            surfaces,
        }))
    }

    fn follow_terminal(
        &self,
        owners: &mut OwnersLock<'_>,
        session: &SessionId,
        generation: SessionGeneration,
        address: Option<(u64, u64)>,
    ) {
        if owners
            .get_mut(session)
            .is_some_and(|s| !s.carries_to(&self.host, session, generation))
        {
            owners.remove(session);
        }
        if let Some(surface) = owners.get_mut(session) {
            surface.reconcile_address(&self.host, session, address);
        }
    }

    pub(super) fn look_control(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let client = call.client_id;
        authorize_request(
            &self.host,
            &call.principal.principal,
            &Value::Null,
            call.method,
            &mut params,
        )
        .map_err(|e| api_error(&e))?;
        let refused = |error| api_error(&error_to_envelope(&Value::Null, error));
        let session = super::super::param_session(&params).map_err(refused)?;
        let requested = super::super::param_generation(&params).map_err(refused)?;
        let look = super::super::param_appearance(&params).map_err(refused)?;
        look.validate().map_err(host_error)?;
        let mut owners = self.shared.owners(&self.host);
        let address = terminal_address(&self.host, &session);
        let (generation, _, _) = self
            .host
            .data_source(&session, requested)
            .map_err(host_error)?;
        self.follow_terminal(&mut owners, &session, generation, address);
        let owner = owners.get(&session).and_then(|s| s.owner.clone());
        let attached = self
            .shared
            .surface_attached(client, &session, generation, address);
        let applies = owner
            .as_deref()
            .is_none_or(|owner| owner == acting_client(call));
        if !applies && !attached {
            return Err(ApiError::new(
                ErrorCode::Refused,
                "attach this terminal before giving it your colors",
            ));
        }
        if applies {
            self.host
                .set_appearance(&session, Some(generation), look.clone())
                .map_err(host_error)?;
        }
        if attached {
            let claim = self.claim_of(call, &session, false)?;
            let surface = owners
                .entry(session)
                .or_insert_with(|| Surface::new(generation, address));
            remember_for(&mut surface.looks, claim, |_| look);
        }
        Ok(json!({}))
    }

    pub(super) fn named_terminal(
        &self,
        client: &str,
        method: &str,
        params: &mut Value,
    ) -> (Resolved<Option<(u64, u64)>>, Resolved<SessionId>) {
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
            _ if method == "session.resize" => super::super::param_session(params)
                .map_err(|e| api_error(&error_to_envelope(&Value::Null, e))),
            Ok(Some((workspace, surface))) => self
                .host
                .worker_lane()
                .and_then(|lane| lane.surface_session(*workspace, *surface))
                .ok_or_else(no_such_terminal),
            _ => {
                let aliases = self.aliases_of(client);
                crate::control::resolve_session(
                    &aliases.lock().unwrap_or_else(PoisonError::into_inner),
                    params,
                )
                .map_err(|e| invalid(format!("{e:?}")))
            }
        };
        if let (Ok(session), Some(fields)) = (&resolved, params.as_object_mut()) {
            fields.insert("session".into(), json!(session));
            fields.remove("surface_id");
        }
        (address, resolved)
    }

    pub(super) fn size_control(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let connection = call.client_id;
        let client = acting_client(call);
        let (address, resolved) = self.named_terminal(connection, call.method, &mut params);
        let mut owners = self.shared.owners(&self.host);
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
            return Err(no_such_terminal());
        }
        let requested = super::super::param_generation(&params)
            .map_err(|e| api_error(&error_to_envelope(&Value::Null, e)))?;
        let (generation, _, _) = self
            .host
            .data_source(&session, requested)
            .map_err(host_error)?;
        self.follow_terminal(&mut owners, &session, generation, address);
        let owner = owners.get(&session).and_then(|s| s.owner.clone());
        let owns = owner.as_deref() == Some(client);
        let cause = SizeCause {
            owner: owner.clone(),
            client: Some(client.to_owned()),
        };
        if call.method == "session.resize" {
            if owner.is_some() && !owns {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    "only the surface owner can resize this terminal",
                ));
            }
            let size = Size::parse(params)?;
            if let Some(surface) = owners.get_mut(&session) {
                surface.applied = None;
            }
            size.apply(&self.host, &session, generation, cause)?;
            if let Some(surface) = owners.get_mut(&session)
                && let Some(known) = surface.sizes.iter().find(|r| r.by.client == client)
            {
                let by = Claim {
                    connected: known.by.connected,
                    ..known.by.clone()
                };
                surface.remember(by, size);
            }
            return Ok(json!({"cols":size.cols, "rows":size.rows}));
        }
        let size = Size::parse(params.clone())?;
        if !owns
            && !self
                .shared
                .surface_attached(connection, &session, generation, address)
        {
            return Err(ApiError::new(
                ErrorCode::Refused,
                "attach this terminal before resizing it",
            ));
        }
        let claim = self.claim_of(call, &session, false)?;
        let applies = owner.is_none() || owns;
        if applies {
            if let Some(surface) = owners.get_mut(&session) {
                surface.applied = None;
            }
            size.apply(&self.host, &session, generation, cause)?;
        }
        let surface = owners
            .entry(session.clone())
            .or_insert_with(|| Surface::new(generation, address));
        surface.remember(claim, size);
        if applies {
            surface.applied = surface.size_of(client);
        }
        let mut reply = json!({"cols":size.cols, "rows":size.rows});
        if let Some(owner) = &surface.owner {
            reply["owner"] = json!(owner);
        }
        Ok(reply)
    }

    fn claim_of(
        &self,
        call: &Call<'_, Caller>,
        session: &SessionId,
        take: bool,
    ) -> Result<Claim, ApiError> {
        let client = call.client_id;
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
            )
            .with_data(Some(
                json!({"reason": paneflow_wire::control::REASON_CONTROL_PENDING}),
            )));
        }
        let alias = self
            .aliases_of(client)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .alias_of(session);
        let source_generation = match &call.principal.principal {
            Principal::Pane { session, .. } => self.host.session_generation(session),
            _ => None,
        };
        let claim = Claim {
            alias,
            client: acting_client(call).to_owned(),
            via: call.forwarded.map(|_| client.to_owned()),
            principal: call.principal.principal.clone(),
            source_generation,
            take,
            connected: true,
        };
        if !claim.authorized(&self.host, session) {
            return Err(ApiError::new(
                ErrorCode::Refused,
                "the calling pane has ended, so it can no longer own a terminal",
            ));
        }
        Ok(claim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(client: &str, take: bool) -> Claim {
        Claim {
            alias: None,
            client: client.to_owned(),
            via: None,
            principal: Principal::Window,
            source_generation: None,
            take,
            connected: true,
        }
    }

    #[test]
    fn surface_ownership_prefers_a_take_and_only_restores_after_a_single_transfer() {
        let mut s = Surface::new(SessionGeneration::FIRST, None);
        s.claim(claim("a", true), None);
        s.claim(claim("b", true), None);
        s.claim(claim("c", false), None);
        s.transition("b", "lost", |_| true);
        assert_eq!(s.owner.as_deref(), Some("a"));
        s.transition("a", "disconnect", |_| true);
        s.transition("b", "restore", |_| true);
        assert_eq!(s.owner.as_deref(), Some("c"));
        let mut s = Surface::new(SessionGeneration::FIRST, None);
        s.claim(claim("a", true), None);
        s.transition("a", "lost", |_| true);
        s.claim(claim("b", false), None);
        s.transition("a", "restore", |_| true);
        assert_eq!(s.owner.as_deref(), Some("b"));
    }

    #[test]
    fn a_client_another_server_names_owns_until_it_is_taken_or_disowned() {
        let through = |client: &str, connection: &str| Claim {
            via: Some(connection.to_owned()),
            ..claim(client, true)
        };
        let mut surface = Surface::new(SessionGeneration::FIRST, None);
        surface.claim(claim("here", false), None);
        surface.claim(through("far-a", "relay"), None);
        surface.transition("relay", "lost", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("far-a"));
        surface.transition("relay", "restore", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("far-a"));
        surface.claim(through("far-b", "relay"), None);
        surface.transition("far-b", DISOWN, |_| true);
        assert_eq!(
            surface.owner.as_deref(),
            Some("here"),
            "a client that is not one of the session never inherits"
        );
        surface.claim(through("far-a", "relay"), None);
        surface.transition("far-a", "disconnect", |_| true);
        assert_eq!(
            surface.owner.as_deref(),
            Some("far-a"),
            "only the connection that made the claim ends it"
        );
        surface.transition("relay", "disconnect", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("here"));
    }

    #[test]
    fn a_client_that_only_resized_keeps_its_size_but_never_owns_the_terminal() {
        let size = |cols, cell| Size {
            cols,
            rows: 24,
            cell,
        };
        let mut surface = Surface::new(SessionGeneration::FIRST, None);
        let cell = CellSize {
            width: 9,
            height: 17,
        };
        surface.remember(claim("viewer", true), size(90, Some(cell)));
        assert_eq!(surface.owner, None, "a resize never claims the terminal");
        surface.claim(claim("owner", true), None);
        surface.remember(claim("viewer", true), size(100, None));
        surface.remember(claim("later", false), size(70, None));
        assert_eq!(surface.owner.as_deref(), Some("owner"));
        let viewer = surface.size_of("viewer").expect("the viewer's size");
        assert_eq!((viewer.cols, viewer.cell), (100, Some(cell)));
        surface.claim(claim("waiting", false), None);
        surface.transition("owner", "disconnect", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("waiting"));
        surface.transition("waiting", "disconnect", |_| true);
        assert_eq!(surface.owner, None, "only a client that claimed inherits");
        assert_eq!(surface.unowned_size(|_| true).map(|s| s.cols), Some(70));
        assert_eq!(
            surface
                .unowned_size(|claim| claim.client != "later")
                .map(|s| s.cols),
            Some(100),
            "the newest size of a client that may still own it applies"
        );
        surface.transition("viewer", "lost", |_| true);
        surface.transition("viewer", "restore", |_| true);
        assert_eq!(
            surface.owner, None,
            "a resize-only client that comes back does not own"
        );
        surface.transition("later", "detach", |_| true);
        surface.transition("viewer", "disconnect", |_| true);
        assert!(surface.is_empty(), "a departing client's size is forgotten");
    }

    #[test]
    fn a_claim_retained_after_moving_keeps_its_grace_period() {
        let mut surface = Surface::new(SessionGeneration::FIRST, Some((1, 2)));
        surface.claim(claim("owner", true), None);
        surface.claim(claim("waiting", false), None);

        let eligible = |claim: &Claim| claim.client != "owner";
        surface.retain_claims(|_| true, eligible);
        assert_eq!(surface.owner.as_deref(), Some("owner"));

        surface.transition("owner", "lost", eligible);
        assert_eq!(surface.owner.as_deref(), Some("waiting"));
        surface.transition("owner", "restore", |_| true);
        assert_eq!(surface.owner.as_deref(), Some("owner"));
    }
}
