use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_api::methods::facts::{SessionLifecycle, exit_closes_surface};
use paneflow_config::schema::{SessionId, TerminalExitPolicy, WorkspaceId};
use paneflow_wire::link::LinkError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CALL_TIMEOUT, ERR_HOST_UNREACHABLE, Far, FarBlock, FarError, FarRequest, Machine, Opening,
    Placement, Remote, Sending, Task, Typed, heard, lock,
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
    owner: Option<String>,
    folder: Option<String>,
    renewed_at: Option<Instant>,
}

impl Place {
    pub(super) fn at(remote: Remote, owner: Option<String>) -> Self {
        Self {
            remote,
            owner,
            folder: None,
            renewed_at: None,
        }
    }
}

impl FarError {
    pub(crate) fn says_it_is_gone(&self) -> bool {
        matches!(
            self.code,
            ERR_NOT_FOUND | ERR_SESSION_NOT_FOUND | ERR_SESSION_NOT_LIVE | ERR_SURFACE_GONE
        )
    }

    pub(super) fn may_pass(self) -> Self {
        if self.says_it_is_gone() {
            self
        } else {
            Self::unreachable(self.message)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fate {
    Kept,
    ClosesItself,
    Gone,
}

pub(super) struct End {
    pub(super) program: u64,
    pub(super) code: u32,
    pub(super) title: String,
    pub(super) screen: Vec<u8>,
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
            self.shows_session(surface, &remote.session, Sending::Within(CALL_TIMEOUT))
                .map_err(|error| FarError::answered(&self.label, error))
        })
    }

    pub(super) fn exit_policy(
        &self,
        request: &FarRequest,
        session: Option<&SessionId>,
    ) -> TerminalExitPolicy {
        let mut policy = request.exit_policy();
        let is_detached = session
            .zip(self.serving_host())
            .and_then(|(session, host)| Some(host.worker_lane()?.is_detached(session)));
        policy.on_completion &= is_detached != Some(true);
        policy
    }

    pub(super) fn fate_of(
        &self,
        remote: &Remote,
        policy: TerminalExitPolicy,
    ) -> Result<Option<Fate>, FarError> {
        let asked = json!({"session": remote.session});
        let known = match self.call_while_it_starts("session.inspect", asked) {
            Err(error) if error.says_it_is_gone() => return Ok(Some(Fate::Gone)),
            known => known?,
        };
        if known["live"] != false {
            return Ok(None);
        }
        let lifecycle = serde_json::from_value::<SessionLifecycle>(known["lifecycle"].clone());
        if lifecycle.as_ref().is_ok_and(SessionLifecycle::is_running) {
            return Ok(None);
        }
        if !matches!(lifecycle, Ok(SessionLifecycle::Exited { .. })) || !self.still_holds(remote)? {
            return Ok(Some(Fate::Gone));
        }
        Ok(Some(if closed_when_it_ended(&known, policy) {
            Fate::ClosesItself
        } else {
            Fate::Kept
        }))
    }

    pub(super) fn end_shown_there(
        &self,
        remote: &Remote,
        policy: TerminalExitPolicy,
    ) -> Result<Option<End>, FarError> {
        if self.fate_of(remote, policy)? != Some(Fate::Kept) {
            return Ok(None);
        }
        let known = self.call("session.inspect", json!({"session": remote.session}))?;
        let code = known["lifecycle"]["code"].as_i64().unwrap_or_default();
        let mut text = String::new();
        let mut from = 0;
        loop {
            let asked = json!({"session": remote.session, "from": from});
            let part = self.call_while_it_starts("session.text", asked)?;
            text.push_str(part["text"].as_str().unwrap_or_default());
            match part["next_offset"].as_u64() {
                Some(next) if next > from => from = next,
                _ => break,
            }
        }
        let drawn = self.last_screen(&remote.session)?;
        Ok(Some(End {
            program: known["generation"].as_u64().unwrap_or_default(),
            code: code as u32,
            title: known["title"].as_str().unwrap_or_default().to_owned(),
            screen: drawn.unwrap_or_else(|| heard::screen(&text)),
        }))
    }

    fn last_screen(&self, session: &str) -> Result<Option<Vec<u8>>, FarError> {
        let drawn = crate::client::last_screen_through(session, |method, asked| {
            self.call_while_it_starts(method, asked)
        });
        match drawn {
            Err(error) if error.code == crate::protocol::ERR_HOST_UNREACHABLE => Err(error),
            drawn => Ok(drawn.ok().flatten().map(String::into_bytes)),
        }
    }

    fn answer_about(
        &self,
        method: &str,
        asked: Value,
        sending: Sending,
    ) -> Result<Option<Value>, LinkError> {
        match self.send(sending, method, asked) {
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
        sending: Sending,
    ) -> Result<bool, LinkError> {
        let Some(identity) = &own.identity else {
            return Ok(false);
        };
        let asked = json!({"workspace_id": own.id});
        let view = self.answer_about("workspace.view", asked, sending)?;
        Ok(view.is_some_and(|view| view["layout"]["extras"]["durable_id"] == identity.as_str()))
    }

    pub(super) fn shows_session(
        &self,
        surface: u64,
        session: &str,
        sending: Sending,
    ) -> Result<bool, LinkError> {
        let asked = json!({"surface_id": surface});
        let described = self.answer_about("surface.describe", asked, sending)?;
        Ok(described.is_some_and(|described| described["surface"]["session"] == session))
    }

    pub(super) fn still_has(&self, own: &OwnWorkspace) -> Result<bool, FarError> {
        self.shows_workspace(own, Sending::Within(CALL_TIMEOUT))
            .map_err(|error| FarError::answered(&self.label, error))
    }

    pub(super) fn still_runs(
        &self,
        surface: u64,
        own: &OwnWorkspace,
        variant: &str,
    ) -> Result<bool, FarError> {
        if !self.still_has(own)? {
            return Ok(false);
        }
        match self.call("surface.describe", json!({"surface_id": surface})) {
            Ok(described) => Ok(described["surface"]["variant"] == variant),
            Err(error) if error.code == ERR_HOST_UNREACHABLE => Err(error),
            Err(error) => Ok(!error.says_it_is_gone()),
        }
    }

    pub(super) fn learn_who_answers(&self) {
        if let Some(id) = self
            .link
            .call("server.status", json!({}), CALL_TIMEOUT)
            .ok()
            .and_then(|status| status["host_id"].as_str().and_then(heard::token))
        {
            *lock(&self.host_id) = Some(id);
        }
    }

    fn find_a_workspace(
        &self,
        held: &mut Option<OwnWorkspace>,
        saved: Option<OwnWorkspace>,
    ) -> Result<(), FarError> {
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

    pub(super) fn create_again_in(
        &self,
        held: &mut Option<OwnWorkspace>,
        request: &FarRequest,
        saved: Option<OwnWorkspace>,
    ) -> Result<Placement, FarError> {
        self.find_a_workspace(held, saved)
            .and_then(|()| self.create_in(held, request, Sending::Within(CALL_TIMEOUT)))
            .map_err(|error| match error.code {
                ERR_HOST_UNREACHABLE => error,
                ERR_BUSY | ERR_LAUNCH_PENDING | ERR_SHUTTING_DOWN => {
                    FarError::unreachable(error.message)
                }
                _ => FarError::new(
                    ERR_SURFACE_GONE,
                    format!(
                        "{} no longer has this surface and cannot create it again: {}",
                        self.label, error.message
                    ),
                ),
            })
    }

    pub(super) fn create_again(
        &self,
        request: &FarRequest,
        saved: Option<OwnWorkspace>,
    ) -> Result<Placement, FarError> {
        self.learn_who_answers();
        self.create_again_in(&mut lock(&self.workspace), request, saved)
    }

    pub(super) fn create_in_place_of(
        &self,
        lost: &Remote,
        request: &FarRequest,
    ) -> Result<Remote, FarError> {
        let remote = match self.create_again(request, lost.workspace.clone())? {
            Placement::Terminal(remote) => remote,
            Placement::Block { surface, workspace } => {
                self.close_block(surface, &workspace, None);
                return Err(FarError::new(
                    ERR_SURFACE_GONE,
                    self.unexpected("surface.create").message,
                ));
            }
        };
        log::info!(
            "paneflow-host: {} no longer has the terminal {}, and has a new one in its place",
            self.label,
            lost.session
        );
        Ok(remote)
    }

    pub(super) fn retire(&self, lost: &Remote) {
        if self
            .call("session.inspect", json!({"session": lost.session}))
            .is_ok()
        {
            self.stop_terminal(lost, false);
        }
    }
}

impl FarBlock {
    pub(super) fn find_again(&self) -> Result<(Arc<Machine>, u64, OwnWorkspace), FarError> {
        let machine = self.machine();
        machine.settle()?;
        let (surface, workspace) = self.place().ok_or_else(|| {
            FarError::new(
                ERR_SURFACE_GONE,
                format!("{} no longer has this surface", machine.label),
            )
        })?;
        Ok((machine, surface, workspace))
    }
}

impl Far {
    pub(super) fn exit_policy(&self) -> TerminalExitPolicy {
        let session = self.shown_by.get().map(|(_, session)| session);
        self.machine().exit_policy(&self.request, session)
    }

    pub(super) fn remote(&self) -> Remote {
        lock(&self.place).remote.clone()
    }

    pub(super) fn owner(&self) -> Option<String> {
        lock(&self.place).owner.clone()
    }

    pub(super) fn runs_on(&self, machine: &Machine) {
        lock(&self.place).owner = machine.host_id();
    }

    pub(super) fn session_meant_by(&self, typed: &Typed) -> Option<String> {
        let place = lock(&self.place);
        let is_for_this_one = typed.program == self.program()
            && place.renewed_at.is_none_or(|renewed| typed.at > renewed);
        is_for_this_one.then(|| place.remote.session.clone())
    }

    pub(super) fn find_again(&self, machine: &Machine) -> Result<bool, FarError> {
        machine.settle()?;
        let remote = self.remote();
        if machine.still_shows(&remote, self.exit_policy())? {
            self.is_found_on(machine);
            return Ok(false);
        }
        let _opening = Opening::on(machine);
        let renewed = machine.create_in_place_of(&remote, &self.request)?;
        if self.moves_to(&remote, renewed, machine) {
            self.is_found_on(machine);
        }
        machine.retire(&remote);
        Ok(true)
    }

    pub(crate) fn folder(&self) -> Option<String> {
        lock(&self.place).folder.clone()
    }

    pub(super) fn moved_to(&self, folder: &str) -> bool {
        let known = &mut lock(&self.place).folder;
        let moved = known.as_deref() != Some(folder);
        if moved {
            *known = Some(folder.to_owned());
        }
        moved
    }

    fn moves_to(&self, lost: &Remote, renewed: Remote, found_on: &Machine) -> bool {
        {
            let machine = self.machine();
            let mut attached = lock(&machine.terminals);
            if let Some(this) = attached.remove(&lost.session) {
                attached.insert(renewed.session.clone(), this);
            }
        }
        let was_closed_before = {
            let outbox = lock(&self.outbox);
            if !outbox.closes_there {
                *lock(&self.place) = Place {
                    remote: renewed.clone(),
                    owner: found_on.host_id(),
                    folder: None,
                    renewed_at: Some(Instant::now()),
                };
            }
            outbox.closes_there
        };
        if was_closed_before {
            found_on.end(&renewed, false);
            return false;
        }
        if let Some(surface) = lost.surface {
            self.machine().runs.forget(surface);
        }
        *lock(&self.foreground) = None;
        *lock(&self.foreground_runtime) = None;
        *lock(&self.ports) = None;
        self.lose_input_of(self.program(), false);
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
        {
            self.keep_record(host.home(), session);
        }
        self.ask(Task::Renewed);
        true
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
