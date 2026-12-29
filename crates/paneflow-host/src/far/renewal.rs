use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use paneflow_api::methods::facts::{SessionLifecycle, exit_closes_surface};
use paneflow_config::schema::{SessionId, TerminalExitPolicy, WorkspaceId};
use paneflow_wire::link::LinkError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CALL_TIMEOUT, Far, FarBlock, FarError, FarRequest, Machine, Placement, Remote, Task, Typed,
    heard, lock,
};
use crate::protocol::{
    ERR_BUSY, ERR_LAUNCH_PENDING, ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN,
    ERR_SURFACE_GONE,
};
use crate::worker_lane::ERR_NOT_FOUND;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedWorkspace")]
pub(super) struct OwnWorkspace {
    pub(super) id: u64,
    pub(super) identity: Option<WorkspaceId>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedWorkspace {
    Known {
        id: u64,
        identity: Option<WorkspaceId>,
    },
    Number(u64),
}

impl From<SavedWorkspace> for OwnWorkspace {
    fn from(saved: SavedWorkspace) -> Self {
        match saved {
            SavedWorkspace::Known { id, identity } => Self { id, identity },
            SavedWorkspace::Number(id) => Self { id, identity: None },
        }
    }
}

pub(super) struct Place {
    remote: Remote,
    renewed_at: Option<Instant>,
}

impl Place {
    pub(super) fn at(remote: Remote) -> Self {
        Self {
            remote,
            renewed_at: None,
        }
    }
}

impl FarError {
    pub(super) fn says_it_is_gone(&self) -> bool {
        matches!(
            self.code,
            ERR_NOT_FOUND | ERR_SESSION_NOT_FOUND | ERR_SESSION_NOT_LIVE | ERR_SURFACE_GONE
        )
    }
}

impl FarRequest {
    fn exit_policy(&self) -> TerminalExitPolicy {
        self.options
            .get("exit")
            .and_then(|exit| serde_json::from_value(exit.clone()).ok())
            .unwrap_or_default()
    }
}

fn closed_when_it_ended(known: &Value, policy: TerminalExitPolicy) -> bool {
    let Ok(SessionLifecycle::Exited { code, signal }) =
        serde_json::from_value(known["lifecycle"].clone())
    else {
        return false;
    };
    let at = |name: &str| known[name].as_u64().unwrap_or_default();
    let ran = at("updated_at_ms").saturating_sub(at("generation_started_at_ms"));
    exit_closes_surface(
        Duration::from_millis(ran),
        code,
        signal.as_deref(),
        policy.on_completion,
        policy.quick_exit_threshold_ms,
    )
}

impl Machine {
    pub(super) fn host_id(&self) -> Option<String> {
        lock(&self.host_id).clone()
    }

    fn still_shows(&self, remote: &Remote, policy: TerminalExitPolicy) -> Result<bool, FarError> {
        let asked = json!({"session": remote.session});
        let known = match self.call_while_it_starts("session.inspect", asked) {
            Err(error) if error.says_it_is_gone() => return Ok(false),
            known => known?,
        };
        if known["live"] != false {
            return Ok(true);
        }
        match self.ticket(&remote.session) {
            Err(error) if error.says_it_is_gone() => {
                Ok(!closed_when_it_ended(&known, policy) && self.still_holds(remote)?)
            }
            answered => answered.map(|_| true),
        }
    }

    fn still_holds(&self, remote: &Remote) -> Result<bool, FarError> {
        remote.surface.map_or(Ok(true), |surface| {
            self.shows_session(surface, &remote.session, CALL_TIMEOUT)
                .map_err(|error| FarError::answered(&self.label, error))
        })
    }

    pub(super) fn keeps_the_end_of(
        &self,
        remote: &Remote,
        request: &FarRequest,
    ) -> Result<bool, FarError> {
        let asked = json!({"session": remote.session});
        let known = match self.call_while_it_starts("session.inspect", asked) {
            Err(error) if error.says_it_is_gone() => return Ok(false),
            known => known?,
        };
        let has_ended = matches!(
            serde_json::from_value(known["lifecycle"].clone()),
            Ok(SessionLifecycle::Exited { .. })
        );
        Ok(has_ended
            && !closed_when_it_ended(&known, request.exit_policy())
            && self.still_holds(remote)?)
    }

    fn answer_about(
        &self,
        method: &str,
        asked: Value,
        patience: Duration,
    ) -> Result<Option<Value>, LinkError> {
        match self.link.call(method, asked, patience) {
            Ok(answer) => Ok(Some(answer)),
            Err(error)
                if matches!(
                    crate::client::legacy_code(&error),
                    ERR_NOT_FOUND | ERR_SURFACE_GONE
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn shows_workspace(
        &self,
        own: &OwnWorkspace,
        patience: Duration,
    ) -> Result<bool, LinkError> {
        let Some(identity) = &own.identity else {
            return Ok(false);
        };
        let asked = json!({"workspace_id": own.id});
        let view = self.answer_about("workspace.view", asked, patience)?;
        Ok(view.is_some_and(|view| view["layout"]["extras"]["durable_id"] == identity.as_str()))
    }

    pub(super) fn shows_session(
        &self,
        surface: u64,
        session: &str,
        patience: Duration,
    ) -> Result<bool, LinkError> {
        let asked = json!({"surface_id": surface});
        let described = self.answer_about("surface.describe", asked, patience)?;
        Ok(described.is_some_and(|described| described["surface"]["session"] == session))
    }

    pub(super) fn still_has(&self, own: &OwnWorkspace) -> Result<bool, FarError> {
        self.shows_workspace(own, CALL_TIMEOUT)
            .map_err(|error| FarError::answered(&self.label, error))
    }

    pub(super) fn prepare_a_renewal(&self, saved: Option<OwnWorkspace>) -> Result<(), FarError> {
        if let Some(id) = self
            .link
            .call("server.status", json!({}), CALL_TIMEOUT)
            .ok()
            .and_then(|status| status["host_id"].as_str().and_then(heard::token))
        {
            *lock(&self.host_id) = Some(id);
        }
        let mut held = lock(&self.workspace);
        let mut found = None;
        for known in [held.clone(), saved].into_iter().flatten() {
            if self.still_has(&known)? {
                self.call("workspace.attach", json!({"workspace_id": known.id}))?;
                found = Some(known);
                break;
            }
        }
        *held = found;
        Ok(())
    }

    pub(super) fn create_again(&self, request: &FarRequest) -> Result<Placement, FarError> {
        self.create(request).map_err(|error| match error.code {
            ERR_BUSY | ERR_LAUNCH_PENDING | ERR_SHUTTING_DOWN => {
                FarError::unreachable(error.message)
            }
            _ => error,
        })
    }

    pub(super) fn create_in_place_of(
        &self,
        lost: &Remote,
        request: &FarRequest,
    ) -> Result<Remote, FarError> {
        self.prepare_a_renewal(lost.workspace.clone())?;
        let remote = match self.create_again(request)? {
            Placement::Terminal(remote) => remote,
            Placement::Block { surface, workspace } => {
                self.close_block(surface, &workspace, None);
                return Err(self.unexpected("surface.create"));
            }
        };
        log::info!(
            "paneflow-host: {} no longer has the terminal {}, and has a new one in its place",
            self.label,
            lost.session
        );
        if self
            .call("session.inspect", json!({"session": lost.session}))
            .is_ok()
        {
            self.stop_terminal(lost, false);
        }
        Ok(remote)
    }
}

impl FarBlock {
    pub(super) fn find_again(&self) -> Result<(), FarError> {
        let connection = self.machine.link.connections();
        if self.found_on.load(Ordering::Acquire) == connection {
            return Ok(());
        }
        if !self.machine.still_has(&self.workspace)? {
            return Err(FarError::new(
                ERR_SURFACE_GONE,
                format!("{} no longer has this surface", self.machine.label),
            ));
        }
        self.found_on.store(connection, Ordering::Release);
        Ok(())
    }
}

impl Far {
    pub(super) fn is_still_listed(&self) -> bool {
        let host = self.shown_by.get().and_then(|(host, _)| host.upgrade());
        !host.is_some_and(|host| {
            matches!(
                host.known_server(&self.machine.record),
                Err(error) if error.code == paneflow_wire::ErrorCode::NotFound
            )
        })
    }

    pub(super) fn remote(&self) -> Remote {
        lock(&self.place).remote.clone()
    }

    pub(super) fn session_meant_by(&self, typed: &Typed) -> Option<String> {
        let place = lock(&self.place);
        let is_for_this_one = typed.program == self.program()
            && place.renewed_at.is_none_or(|renewed| typed.at > renewed);
        is_for_this_one.then(|| place.remote.session.clone())
    }

    pub(super) fn find_again(&self) -> Result<bool, FarError> {
        let remote = self.remote();
        if self
            .machine
            .still_shows(&remote, self.request.exit_policy())?
        {
            return Ok(false);
        }
        let renewed = self.machine.create_in_place_of(&remote, &self.request)?;
        self.moves_to(&remote, renewed);
        Ok(true)
    }

    fn moves_to(&self, lost: &Remote, renewed: Remote) {
        {
            let mut attached = lock(&self.machine.terminals);
            if let Some(this) = attached.remove(&lost.session) {
                attached.insert(renewed.session.clone(), this);
            }
        }
        *lock(&self.place) = Place {
            remote: renewed.clone(),
            renewed_at: Some(Instant::now()),
        };
        if let Some(surface) = lost.surface {
            self.machine.runs.forget(surface);
        }
        *lock(&self.foreground) = None;
        *lock(&self.foreground_runtime) = None;
        *lock(&self.ports) = None;
        self.lose_input_of(self.program(), false);
        if lock(&self.outbox).closes_there {
            self.machine.stop_terminal(&renewed, false);
            return;
        }
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
        {
            self.keep_record(host.home(), session);
        }
        self.ask(Task::Renewed);
    }

    fn keep_record(&self, home: &std::path::Path, session: &SessionId) {
        if let Err(error) = self.save_record(home, session) {
            log::warn!("paneflow-host: cannot record the new remote terminal {session}: {error}");
        }
        if lock(&self.outbox).closes_there {
            self.record_closing();
        }
    }
}
