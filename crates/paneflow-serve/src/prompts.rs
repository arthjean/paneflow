use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::Principal;
use paneflow_api::methods::prompt::{
    ERR_NOT_PENDING, EndReason, EndedFrame, FrameKind, MAX_PENDING, MAX_WAIT_MS, NOT_PENDING,
    PromptAccess, PromptAnswer, PromptAsker, PromptKind, PromptOrigin, PromptOutcome, PromptSpec,
    PromptStatus, Replied, ReplyParams, RequestParams, RequestedFrame, check_spec,
    normalize_answer, prompt_access,
};
use serde_json::{Value, json};

use crate::handles::{fresh_secret, same_secret};
use crate::layout_authority::ConnectionId;
use crate::registry::ServeError;

pub const ASKER_GRACE_MS: u64 = 15_000;
pub const ENDED_RETENTION_MS: u64 = 120_000;
pub const MAX_ENDED: usize = 256;
pub const WORKER_STOPPED: &str = "the Paneflow worker stopped before the prompt was answered";
pub const ASKER_GONE: &str = "the asker stopped waiting for the answer";

struct Open {
    spec: PromptSpec,
    origin: Option<PromptOrigin>,
    requested_by: Principal,
    requester: ConnectionId,
    asker: PromptAsker,
    only: Option<ConnectionId>,
    asked_by: Option<ConnectionId>,
    tokens: BTreeMap<u64, String>,
    unable: BTreeSet<u64>,
    requested_at_ms: u64,
    expires_at_ms: u64,
    waiting: usize,
    idle_since_ms: u64,
}

impl Open {
    fn names_session(&self, session: &str) -> bool {
        self.origin
            .as_ref()
            .and_then(|origin| origin.session.as_deref())
            == Some(session)
    }

    fn took(&self, offered: Option<&str>) -> bool {
        offered.is_some_and(|offered| {
            self.tokens
                .values()
                .any(|token| same_secret(token, offered))
        })
    }
}

struct Ended {
    outcome: PromptOutcome,
    requested_by: Principal,
    requester: ConnectionId,
    only: Option<ConnectionId>,
    at_ms: u64,
}

fn may_wait(caller: &Principal, requested_by: &Principal) -> bool {
    match (caller, requested_by) {
        (Principal::Pane { session, .. }, Principal::Pane { session: asker, .. }) => {
            session == asker
        }
        _ => caller.is_outside_every_pane(),
    }
}

pub struct Asking<'a> {
    pub connection: ConnectionId,
    pub is_here: Box<dyn Fn() -> bool + 'a>,
}

pub struct Caller<'a> {
    pub principal: &'a Principal,
    pub connection: ConnectionId,
}

impl Caller<'_> {
    fn owns(&self, only: ConnectionId) -> bool {
        self.connection == only
            && only != ConnectionId::INTERNAL
            && !matches!(self.principal, Principal::Unverified { .. })
    }
}

struct Follower {
    kinds: Vec<PromptKind>,
    principal: Principal,
    connection: ConnectionId,
    frames: Sender<Value>,
}

impl Follower {
    fn reaches(&self, asker: PromptAsker, only: Option<ConnectionId>) -> bool {
        match only {
            Some(only) => Caller {
                principal: &self.principal,
                connection: self.connection,
            }
            .owns(only),
            None => prompt_access(&self.principal, asker).shows(),
        }
    }

    fn shows(&self, kind: PromptKind, asker: PromptAsker, only: Option<ConnectionId>) -> bool {
        self.kinds.contains(&kind) && self.reaches(asker, only)
    }

    fn shows_open(&self, open: &Open) -> bool {
        self.shows(open.spec.kind, open.asker, open.only)
    }
}

pub struct FollowerFeed {
    pub id: u64,
    pub pending: Vec<Value>,
    pub frames: Receiver<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Open,
    Ended(PromptOutcome),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    Invalid(String),
    NotPending(u64),
}

impl From<ReplyError> for ServeError {
    fn from(error: ReplyError) -> Self {
        match error {
            ReplyError::Invalid(message) => ServeError::invalid_params(message),
            ReplyError::NotPending(id) => ServeError {
                code: ERR_NOT_PENDING,
                message: format!("{NOT_PENDING}: prompt {id} is no longer pending"),
                data: Some(json!({"reason": NOT_PENDING, "id": id})),
            },
        }
    }
}

#[derive(Default)]
pub struct BrokerState {
    next_id: u64,
    open: BTreeMap<u64, Open>,
    ended: BTreeMap<u64, Ended>,
    followers: BTreeMap<u64, Follower>,
    next_follower: u64,
    closed: bool,
}

fn requested_frame(id: u64, open: &Open, token: &str, now_ms: u64) -> Value {
    serde_json::to_value(RequestedFrame {
        kind: FrameKind::Requested,
        id,
        spec: open.spec.clone(),
        origin: open.origin.clone(),
        requested_at_ms: open.requested_at_ms,
        remaining_ms: open.expires_at_ms.saturating_sub(now_ms),
        token: Some(token.to_string()),
    })
    .unwrap_or(Value::Null)
}

fn ended_frame(id: u64, reason: EndReason) -> Value {
    serde_json::to_value(EndedFrame {
        kind: FrameKind::Ended,
        id,
        reason,
    })
    .unwrap_or(Value::Null)
}

impl BrokerState {
    pub fn pending(&self) -> usize {
        self.open.len()
    }

    pub fn followers(&self) -> usize {
        self.followers.len()
    }

    pub fn request(
        &mut self,
        params: &RequestParams,
        requested_by: &Caller<'_>,
        now_ms: u64,
    ) -> Result<PromptOutcome, String> {
        let spec = params.spec();
        check_spec(&spec)?;
        if params.wait_ms.is_some_and(|wait| wait > MAX_WAIT_MS) {
            return Err(format!("'wait_ms' is at most {MAX_WAIT_MS}"));
        }
        if self.closed {
            return Ok(PromptOutcome::failed(None, WORKER_STOPPED));
        }
        let asker = PromptAsker::of(params.origin.as_ref());
        let only = params.is_private().then_some(requested_by.connection);
        let able: Vec<u64> = self
            .followers
            .iter()
            .filter(|(_, follower)| follower.shows(spec.kind, asker, only))
            .map(|(id, _)| *id)
            .collect();
        if able.is_empty() {
            let reachable = self
                .followers
                .values()
                .any(|follower| follower.reaches(asker, only));
            let status = if reachable {
                PromptStatus::Unsupported
            } else {
                PromptStatus::NoClient
            };
            return Ok(PromptOutcome::ended(status, None));
        }
        if self.open.len() >= MAX_PENDING {
            return Ok(PromptOutcome::ended(PromptStatus::Busy, None));
        }
        let mut tokens = BTreeMap::new();
        for follower in &able {
            match fresh_secret() {
                Ok(token) => {
                    tokens.insert(*follower, token);
                }
                Err(detail) => return Ok(PromptOutcome::failed(None, detail)),
            }
        }
        self.next_id += 1;
        let id = self.next_id;
        let open = Open {
            expires_at_ms: now_ms.saturating_add(spec.timeout_ms()),
            spec,
            origin: params.origin.clone(),
            requested_by: requested_by.principal.clone(),
            requester: requested_by.connection,
            asker,
            only,
            asked_by: None,
            tokens,
            unable: BTreeSet::new(),
            requested_at_ms: now_ms,
            waiting: 0,
            idle_since_ms: now_ms,
        };
        for (follower, token) in &open.tokens {
            if let Some(follower) = self.followers.get(follower) {
                let _ = follower
                    .frames
                    .send(requested_frame(id, &open, token, now_ms));
            }
        }
        self.open.insert(id, open);
        Ok(PromptOutcome::ended(PromptStatus::Pending, Some(id)))
    }

    fn belongs_to(&mut self, id: u64, connection: ConnectionId) {
        if let Some(open) = self.open.get_mut(&id) {
            open.asked_by = Some(connection);
        }
    }

    fn lookup(&mut self, id: u64, caller: &Caller<'_>) -> Lookup {
        if self.open.contains_key(&id) {
            return Lookup::Open;
        }
        match self.ended.remove(&id) {
            Some(ended) => {
                let mut outcome = ended.outcome;
                if !caller.owns(ended.requester) {
                    outcome.answered_by = None;
                }
                Lookup::Ended(outcome)
            }
            None => Lookup::Unknown,
        }
    }

    pub fn begin_wait(&mut self, id: u64) {
        if let Some(open) = self.open.get_mut(&id) {
            open.waiting += 1;
        }
    }

    pub fn end_wait(&mut self, id: u64, now_ms: u64) {
        if let Some(open) = self.open.get_mut(&id) {
            open.waiting = open.waiting.saturating_sub(1);
            open.idle_since_ms = now_ms;
        }
    }

    fn end(&mut self, id: u64, reason: EndReason, outcome: PromptOutcome, now_ms: u64) {
        let Some(open) = self.open.remove(&id) else {
            return;
        };
        let frame = ended_frame(id, reason);
        for follower in open
            .tokens
            .keys()
            .chain(&open.unable)
            .filter_map(|follower| self.followers.get(follower))
        {
            let _ = follower.frames.send(frame.clone());
        }
        self.ended.insert(
            id,
            Ended {
                outcome,
                requested_by: open.requested_by,
                requester: open.requester,
                only: open.only,
                at_ms: now_ms,
            },
        );
        while self.ended.len() > MAX_ENDED {
            self.ended.pop_first();
        }
    }

    pub fn reply(
        &mut self,
        params: ReplyParams,
        caller: &Caller<'_>,
        now_ms: u64,
    ) -> Result<Replied, ReplyError> {
        if params.not_supported == Some(true) {
            return self.cannot_show(&params, caller, now_ms);
        }
        let cancel = params.cancel.unwrap_or(false);
        let answer = match (params.answer, cancel) {
            (Some(_), true) => {
                return Err(ReplyError::Invalid(
                    "'cancel' cannot be combined with 'answer'".to_string(),
                ));
            }
            (None, false) => {
                return Err(ReplyError::Invalid(
                    "missing 'answer' parameter; send cancel = true to dismiss the prompt"
                        .to_string(),
                ));
            }
            (answer, _) => answer,
        };
        let Some(open) = self.open.get(&params.id) else {
            return Err(ReplyError::NotPending(params.id));
        };
        let admitted = match open.only {
            Some(only) => {
                caller.owns(only) && (answer.is_none() || open.took(params.token.as_deref()))
            }
            None => match prompt_access(caller.principal, open.asker) {
                PromptAccess::Answers => true,
                PromptAccess::AnswersWithItsToken => open.took(params.token.as_deref()),
                PromptAccess::Hidden => false,
            },
        };
        if !admitted {
            return Err(ReplyError::NotPending(params.id));
        }
        let (reason, outcome) = match answer {
            None => (
                EndReason::Cancelled,
                PromptOutcome::ended(PromptStatus::Cancelled, Some(params.id)),
            ),
            Some(answer) => {
                let answer: PromptAnswer =
                    normalize_answer(&open.spec, answer).map_err(ReplyError::Invalid)?;
                (
                    EndReason::Answered,
                    PromptOutcome {
                        status: PromptStatus::Answered,
                        id: Some(params.id),
                        answer: Some(answer),
                        answered_by: None,
                        detail: None,
                    },
                )
            }
        };
        self.end(params.id, reason, outcome, now_ms);
        Ok(Replied {
            id: params.id,
            reason,
        })
    }

    fn cannot_show(
        &mut self,
        params: &ReplyParams,
        caller: &Caller<'_>,
        now_ms: u64,
    ) -> Result<Replied, ReplyError> {
        if params.answer.is_some() || params.cancel == Some(true) {
            return Err(ReplyError::Invalid(
                "'not_supported' cannot be combined with 'answer' or 'cancel'".to_string(),
            ));
        }
        let id = params.id;
        let offered = params.token.as_deref();
        let open = self
            .open
            .get_mut(&id)
            .filter(|open| open.only.is_none_or(|only| caller.owns(only)))
            .ok_or(ReplyError::NotPending(id))?;
        let follower = open
            .tokens
            .iter()
            .find(|(_, token)| offered.is_some_and(|offered| same_secret(token, offered)))
            .map(|(follower, _)| *follower)
            .ok_or(ReplyError::NotPending(id))?;
        open.tokens.remove(&follower);
        open.unable.insert(follower);
        if open.tokens.is_empty() {
            self.end(
                id,
                EndReason::Unsupported,
                PromptOutcome::ended(PromptStatus::Unsupported, Some(id)),
                now_ms,
            );
        }
        Ok(Replied {
            id,
            reason: EndReason::Unsupported,
        })
    }

    pub fn withdraw(&mut self, id: u64, now_ms: u64) -> bool {
        if !self.open.contains_key(&id) {
            return false;
        }
        self.end(
            id,
            EndReason::Cancelled,
            PromptOutcome::ended(PromptStatus::Cancelled, Some(id)),
            now_ms,
        );
        true
    }

    pub fn follow(
        &mut self,
        kinds: Vec<PromptKind>,
        principal: Principal,
        connection: ConnectionId,
        now_ms: u64,
    ) -> FollowerFeed {
        let (sender, frames) = channel();
        self.next_follower += 1;
        let id = self.next_follower;
        let follower = Follower {
            kinds,
            principal,
            connection,
            frames: sender,
        };
        let mut pending = Vec::new();
        if !self.closed {
            for (prompt, open) in &mut self.open {
                if !follower.shows_open(open) {
                    continue;
                }
                let Ok(token) = fresh_secret() else {
                    continue;
                };
                pending.push(requested_frame(*prompt, open, &token, now_ms));
                open.tokens.insert(id, token);
            }
            self.followers.insert(id, follower);
        }
        FollowerFeed {
            id,
            pending,
            frames,
        }
    }

    pub fn unfollow(&mut self, follower: u64, now_ms: u64) {
        if self.followers.remove(&follower).is_none() {
            return;
        }
        for open in self.open.values_mut() {
            open.tokens.remove(&follower);
        }
        let orphaned: Vec<u64> =
            self.open
                .iter()
                .filter(|(_, open)| {
                    !self.followers.iter().any(|(id, follower)| {
                        !open.unable.contains(id) && follower.shows_open(open)
                    })
                })
                .map(|(id, _)| *id)
                .collect();
        for id in orphaned {
            self.end(
                id,
                EndReason::NoClient,
                PromptOutcome::ended(PromptStatus::NoClient, Some(id)),
                now_ms,
            );
        }
    }

    pub fn sweep(&mut self, now_ms: u64) -> bool {
        let expired: Vec<(u64, EndReason, PromptOutcome)> = self
            .open
            .iter()
            .filter_map(|(id, open)| {
                if now_ms >= open.expires_at_ms {
                    Some((
                        *id,
                        EndReason::Timeout,
                        PromptOutcome::ended(PromptStatus::Timeout, Some(*id)),
                    ))
                } else if open.waiting == 0
                    && now_ms.saturating_sub(open.idle_since_ms) >= ASKER_GRACE_MS
                {
                    Some((
                        *id,
                        EndReason::Failed,
                        PromptOutcome::failed(Some(*id), ASKER_GONE),
                    ))
                } else {
                    None
                }
            })
            .collect();
        let changed = !expired.is_empty();
        for (id, reason, outcome) in expired {
            self.end(id, reason, outcome, now_ms);
        }
        self.ended.retain(|_, ended| {
            let kept_for = match ended.only {
                Some(_) => ASKER_GRACE_MS,
                None => ENDED_RETENTION_MS,
            };
            now_ms.saturating_sub(ended.at_ms) < kept_for
        });
        changed
    }

    pub fn waitable_by(&self, id: u64, caller: &Caller<'_>) -> bool {
        self.open
            .get(&id)
            .map(|open| (&open.requested_by, open.only))
            .or_else(|| {
                self.ended
                    .get(&id)
                    .map(|ended| (&ended.requested_by, ended.only))
            })
            .is_some_and(|(requested_by, only)| match only {
                Some(only) => caller.owns(only),
                None => may_wait(caller.principal, requested_by),
            })
    }

    pub fn forget_connection(&mut self, connection: ConnectionId, now_ms: u64) -> bool {
        let asked: Vec<u64> = self
            .open
            .iter()
            .filter(|(_, open)| open.only == Some(connection))
            .map(|(id, _)| *id)
            .collect();
        for id in &asked {
            self.end(
                *id,
                EndReason::NoClient,
                PromptOutcome::ended(PromptStatus::NoClient, Some(*id)),
                now_ms,
            );
        }
        self.ended.retain(|_, ended| ended.only != Some(connection));
        let left: Vec<u64> = self
            .open
            .iter()
            .filter(|(_, open)| open.asked_by == Some(connection))
            .map(|(id, _)| *id)
            .collect();
        for id in &left {
            self.end(
                *id,
                EndReason::Cancelled,
                PromptOutcome::ended(PromptStatus::Cancelled, Some(*id)),
                now_ms,
            );
        }
        !asked.is_empty() || !left.is_empty()
    }

    pub fn cancel_naming(&mut self, session: &str, now_ms: u64) -> bool {
        let asked: Vec<u64> = self
            .open
            .iter()
            .filter(|(_, open)| open.names_session(session))
            .map(|(id, _)| *id)
            .collect();
        for id in &asked {
            self.end(
                *id,
                EndReason::Cancelled,
                PromptOutcome::ended(PromptStatus::Cancelled, Some(*id)),
                now_ms,
            );
        }
        !asked.is_empty()
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        let kept_answers = self
            .ended
            .values()
            .filter(|ended| ended.only.is_some())
            .map(|ended| ended.at_ms.saturating_add(ASKER_GRACE_MS));
        self.open
            .values()
            .map(|open| {
                if open.waiting == 0 {
                    open.expires_at_ms
                        .min(open.idle_since_ms.saturating_add(ASKER_GRACE_MS))
                } else {
                    open.expires_at_ms
                }
            })
            .chain(kept_answers)
            .min()
    }

    pub fn close(&mut self, now_ms: u64) {
        self.closed = true;
        let ids: Vec<u64> = self.open.keys().copied().collect();
        for id in ids {
            self.end(
                id,
                EndReason::Failed,
                PromptOutcome::failed(Some(id), WORKER_STOPPED),
                now_ms,
            );
        }
        self.followers.clear();
    }
}

#[derive(Default)]
pub struct PromptBroker {
    state: Arc<Mutex<BrokerState>>,
    changed: Arc<Condvar>,
}

impl PromptBroker {
    fn lock(&self) -> MutexGuard<'_, BrokerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now() -> u64 {
        crate::state::now_ms()
    }

    pub fn request(
        &self,
        params: &RequestParams,
        requested_by: &Caller<'_>,
    ) -> Result<PromptOutcome, ServeError> {
        self.request_for(None, params, requested_by)
    }

    pub fn request_for(
        &self,
        asking: Option<Asking<'_>>,
        params: &RequestParams,
        requested_by: &Caller<'_>,
    ) -> Result<PromptOutcome, ServeError> {
        let outcome = {
            let mut state = self.lock();
            if asking.as_ref().is_some_and(|asking| !(asking.is_here)()) {
                return Ok(PromptOutcome::ended(PromptStatus::Cancelled, None));
            }
            let outcome = state
                .request(params, requested_by, Self::now())
                .map_err(ServeError::invalid_params)?;
            if let (Some(asking), Some(id)) = (&asking, outcome.id) {
                state.belongs_to(id, asking.connection);
            }
            outcome
        };
        match (outcome.status, outcome.id) {
            (PromptStatus::Pending, Some(id)) => {
                Ok(self.wait_for(id, params.wait_ms.unwrap_or(0), requested_by))
            }
            _ => Ok(outcome),
        }
    }

    pub fn wait(
        &self,
        id: u64,
        wait_ms: Option<u64>,
        caller: &Caller<'_>,
    ) -> Result<PromptOutcome, ServeError> {
        let wait_ms = wait_ms.unwrap_or(0);
        if wait_ms > MAX_WAIT_MS {
            return Err(ServeError::invalid_params(format!(
                "'wait_ms' is at most {MAX_WAIT_MS}"
            )));
        }
        let mut state = self.lock();
        state.sweep(Self::now());
        if !state.waitable_by(id, caller) {
            return Err(unknown_prompt(id));
        }
        match state.lookup(id, caller) {
            Lookup::Unknown => Err(unknown_prompt(id)),
            Lookup::Ended(outcome) => Ok(outcome),
            Lookup::Open => {
                drop(state);
                Ok(self.wait_for(id, wait_ms, caller))
            }
        }
    }

    fn wait_for(&self, id: u64, wait_ms: u64, caller: &Caller<'_>) -> PromptOutcome {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let _watch = crate::departure::ring_when_the_caller_leaves(&self.state, &self.changed);
        let mut state = self.lock();
        state.begin_wait(id);
        loop {
            let now = Self::now();
            if state.sweep(now) {
                self.changed.notify_all();
            }
            match state.lookup(id, caller) {
                Lookup::Ended(outcome) => return outcome,
                Lookup::Unknown => {
                    return PromptOutcome::failed(Some(id), "the prompt's outcome was lost");
                }
                Lookup::Open => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || paneflow_host::departure::caller_left() {
                state.end_wait(id, now);
                return PromptOutcome::ended(PromptStatus::Pending, Some(id));
            }
            let until_sweep = state.next_deadline_ms().map_or(left, |at| {
                Duration::from_millis(at.saturating_sub(now).max(1))
            });
            state = self
                .changed
                .wait_timeout(state, left.min(until_sweep))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn reply(
        &self,
        params: ReplyParams,
        caller: &Caller<'_>,
        answering_client: Option<String>,
    ) -> Result<Replied, ServeError> {
        let mut state = self.lock();
        let answering_client = answering_client.filter(|_| {
            *caller.principal == Principal::Window
                && params.token.as_deref().is_some_and(|offered| {
                    state.open.get(&params.id).is_some_and(|open| {
                        open.tokens.iter().any(|(id, token)| {
                            state.followers.get(id).is_some_and(|follower| {
                                follower.connection == caller.connection
                                    && same_secret(token, offered)
                            })
                        })
                    })
                })
        });
        let replied = state.reply(params, caller, Self::now())?;
        if replied.reason == EndReason::Answered
            && let Some(ended) = state.ended.get_mut(&replied.id)
        {
            ended.outcome.answered_by = answering_client;
        }
        self.changed.notify_all();
        Ok(replied)
    }

    pub fn withdraw(&self, id: u64) {
        if self.lock().withdraw(id, Self::now()) {
            self.changed.notify_all();
        }
    }

    pub fn follow(
        &self,
        kinds: Vec<PromptKind>,
        principal: Principal,
        connection: ConnectionId,
    ) -> FollowerFeed {
        self.lock()
            .follow(kinds, principal, connection, Self::now())
    }

    pub fn forget_connection(&self, connection: ConnectionId) {
        if self.lock().forget_connection(connection, Self::now()) {
            self.changed.notify_all();
        }
    }

    pub fn unfollow(&self, follower: u64) {
        self.lock().unfollow(follower, Self::now());
        self.changed.notify_all();
    }

    pub fn followers(&self) -> usize {
        self.lock().followers()
    }

    pub fn cancel_naming(&self, session: &str) {
        if self.lock().cancel_naming(session, Self::now()) {
            self.changed.notify_all();
        }
    }

    pub fn sweep(&self) {
        if self.lock().sweep(Self::now()) {
            self.changed.notify_all();
        }
    }

    pub fn close(&self) {
        self.lock().close(Self::now());
        self.changed.notify_all();
    }
}

pub fn unknown_prompt(id: u64) -> ServeError {
    ServeError::invalid_params(format!(
        "no prompt with id {id}; its outcome was already returned or it never existed"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::prompt::OriginKind;

    const OUTSIDE: Caller<'static> = Caller {
        principal: &Principal::External,
        connection: ConnectionId(7),
    };

    fn by(principal: &Principal) -> Caller<'_> {
        Caller {
            principal,
            connection: ConnectionId(7),
        }
    }

    fn input(title: &str) -> RequestParams {
        serde_json::from_value(json!({"kind": "input", "title": title})).unwrap()
    }

    fn pick(ids: &[&str]) -> RequestParams {
        serde_json::from_value(json!({"kind": "pick", "title": "Choose", "items": ids})).unwrap()
    }

    fn frames(feed: &FollowerFeed) -> Vec<Value> {
        feed.frames.try_iter().collect()
    }

    fn pending_id(outcome: &PromptOutcome) -> u64 {
        assert_eq!(outcome.status, PromptStatus::Pending, "{outcome:?}");
        outcome.id.unwrap()
    }

    fn answer(id: u64, text: &str) -> ReplyParams {
        ReplyParams {
            id,
            answer: Some(PromptAnswer::Text(text.into())),
            cancel: None,
            token: None,
            not_supported: None,
        }
    }

    #[test]
    fn with_no_follower_a_prompt_is_no_client_and_with_none_able_to_show_it_unsupported() {
        let mut state = BrokerState::default();
        let outcome = state.request(&input("Name"), &OUTSIDE, 0).unwrap();
        assert_eq!(outcome, PromptOutcome::ended(PromptStatus::NoClient, None));
        let _feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let outcome = state.request(&pick(&["a"]), &OUTSIDE, 0).unwrap();
        assert_eq!(
            outcome,
            PromptOutcome::ended(PromptStatus::Unsupported, None)
        );
        assert_eq!(state.pending(), 0, "nothing is queued");
    }

    #[test]
    fn the_first_reply_wins_every_follower_hears_ended_and_a_second_is_not_pending() {
        let mut state = BrokerState::default();
        let first = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let second = state.follow(
            vec![PromptKind::Input, PromptKind::Pick],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 10).unwrap());
        let requested = frames(&first);
        assert_eq!(requested[0]["type"], "requested");
        assert_eq!(requested[0]["id"], id);
        assert_eq!(requested[0]["spec"]["title"], "Name");
        assert_eq!(requested[0]["remaining_ms"], 300_000);
        assert_eq!(frames(&second).len(), 1);
        assert_eq!(
            state.reply(answer(id, "  a b "), &OUTSIDE, 20),
            Ok(Replied {
                id,
                reason: EndReason::Answered
            })
        );
        for feed in [&first, &second] {
            assert_eq!(
                frames(feed),
                vec![json!({"type": "ended", "id": id, "reason": "answered"})]
            );
        }
        assert_eq!(
            state.reply(answer(id, "late"), &OUTSIDE, 30),
            Err(ReplyError::NotPending(id))
        );
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome {
                status: PromptStatus::Answered,
                id: Some(id),
                answer: Some(PromptAnswer::Text("  a b ".into())),
                answered_by: None,
                detail: None,
            })
        );
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Unknown,
            "the outcome is taken once"
        );
    }

    #[test]
    fn a_cancel_reaches_the_asker_and_closes_the_prompt_on_the_followers() {
        let mut state = BrokerState::default();
        let feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        state
            .reply(
                ReplyParams {
                    id,
                    answer: None,
                    cancel: Some(true),
                    token: None,
                    not_supported: None,
                },
                &OUTSIDE,
                1,
            )
            .unwrap();
        assert_eq!(frames(&feed)[1]["reason"], "cancelled");
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome::ended(PromptStatus::Cancelled, Some(id)))
        );
    }

    #[test]
    fn the_timeout_defaults_to_300_seconds_and_ends_the_prompt_for_everyone() {
        let mut state = BrokerState::default();
        let feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 1_000).unwrap());
        state.begin_wait(id);
        assert!(!state.sweep(300_999));
        assert!(state.sweep(301_000));
        assert_eq!(frames(&feed)[1]["reason"], "timeout");
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome::ended(PromptStatus::Timeout, Some(id)))
        );
        let mut short = input("Quick");
        short.timeout = Some(2.0);
        let id = pending_id(&state.request(&short, &OUTSIDE, 0).unwrap());
        state.begin_wait(id);
        assert!(state.sweep(2_000));
    }

    #[test]
    fn the_seventeenth_pending_prompt_is_busy() {
        let mut state = BrokerState::default();
        let _feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        for _ in 0..MAX_PENDING {
            pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        }
        assert_eq!(
            state.request(&input("One more"), &OUTSIDE, 0).unwrap(),
            PromptOutcome::ended(PromptStatus::Busy, None)
        );
    }

    #[test]
    fn a_follower_leaving_keeps_the_prompt_while_another_can_show_it_and_the_last_ends_it() {
        let mut state = BrokerState::default();
        let first = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let second = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        state.unfollow(first.id, 1);
        assert_eq!(state.pending(), 1);
        state.unfollow(second.id, 2);
        assert_eq!(state.pending(), 0);
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome::ended(PromptStatus::NoClient, Some(id)))
        );
    }

    #[test]
    fn a_late_follower_receives_the_pending_prompts_oldest_first() {
        let mut state = BrokerState::default();
        let _early = state.follow(
            vec![PromptKind::Input, PromptKind::Pick],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let ids: Vec<u64> = [input("a"), pick(&["x"]), input("c")]
            .iter()
            .map(|params| pending_id(&state.request(params, &OUTSIDE, 0).unwrap()))
            .collect();
        let late = state.follow(
            vec![PromptKind::Input, PromptKind::Pick],
            Principal::External,
            ConnectionId(7),
            5_000,
        );
        let listed: Vec<u64> = late
            .pending
            .iter()
            .map(|frame| frame["id"].as_u64().unwrap())
            .collect();
        assert_eq!(listed, ids);
        assert_eq!(late.pending[0]["remaining_ms"], 295_000);
        let inputs_only = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        assert_eq!(inputs_only.pending.len(), 2);
    }

    #[test]
    fn a_reply_must_match_the_prompt_kind_and_items() {
        let mut state = BrokerState::default();
        let _feed = state.follow(
            vec![PromptKind::Pick],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&pick(&["a", "b"]), &OUTSIDE, 0).unwrap());
        assert!(matches!(
            state.reply(answer(id, "z"), &OUTSIDE, 1),
            Err(ReplyError::Invalid(_))
        ));
        assert_eq!(
            state.pending(),
            1,
            "a refused answer leaves the prompt open"
        );
        assert!(matches!(
            state.reply(
                ReplyParams {
                    id,
                    answer: None,
                    cancel: None,
                    token: None,
                    not_supported: None,
                },
                &OUTSIDE,
                1
            ),
            Err(ReplyError::Invalid(_))
        ));
        state.reply(answer(id, "b"), &OUTSIDE, 1).unwrap();
    }

    #[test]
    fn a_shutdown_fails_every_pending_prompt_saying_the_worker_stopped() {
        let mut state = BrokerState::default();
        let feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        state.close(1);
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome::failed(Some(id), WORKER_STOPPED))
        );
        assert_eq!(frames(&feed)[1]["reason"], "failed");
        assert!(
            feed.frames.recv().is_err(),
            "the follower's stream is dropped"
        );
        assert_eq!(
            state.request(&input("After"), &OUTSIDE, 2).unwrap().status,
            PromptStatus::Failed
        );
    }

    #[test]
    fn an_asker_that_stopped_waiting_abandons_its_prompt_after_the_grace() {
        let mut state = BrokerState::default();
        let _feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let id = pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        state.begin_wait(id);
        assert!(!state.sweep(ASKER_GRACE_MS * 4), "a waiting asker keeps it");
        state.end_wait(id, ASKER_GRACE_MS * 4);
        assert!(!state.sweep(ASKER_GRACE_MS * 5 - 1));
        assert!(state.sweep(ASKER_GRACE_MS * 5));
        assert_eq!(
            state.lookup(id, &OUTSIDE),
            Lookup::Ended(PromptOutcome::failed(Some(id), ASKER_GONE))
        );
    }

    #[test]
    fn a_bad_pick_is_refused_naming_the_field_and_queues_nothing() {
        let mut state = BrokerState::default();
        let _feed = state.follow(
            vec![PromptKind::Pick],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let mut both = pick(&["a"]);
        both.multiple = Some(true);
        both.allow_other = Some(true);
        assert!(
            state
                .request(&both, &OUTSIDE, 0)
                .unwrap_err()
                .contains("'allow_other'")
        );
        let repeated = pick(&["a", "a"]);
        assert!(
            state
                .request(&repeated, &OUTSIDE, 0)
                .unwrap_err()
                .contains("'items[1].id'")
        );
        let mut slow = pick(&["a"]);
        slow.wait_ms = Some(MAX_WAIT_MS + 1);
        assert!(
            state
                .request(&slow, &OUTSIDE, 0)
                .unwrap_err()
                .contains("'wait_ms'")
        );
        assert_eq!(state.pending(), 0);
    }

    #[test]
    fn the_origin_travels_with_the_requested_frame() {
        let mut state = BrokerState::default();
        let feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let mut params = input("Name");
        params.origin = Some(PromptOrigin {
            kind: OriginKind::Action,
            title: Some("New branch".into()),
            name: Some("new_branch".into()),
            file: None,
            agent: None,
            surface_id: Some(7),
            workspace_id: None,
            session: None,
        });
        state.request(&params, &OUTSIDE, 0).unwrap();
        let frame = &frames(&feed)[0];
        assert_eq!(frame["origin"]["title"], "New branch");
        assert_eq!(frame["origin"]["surface_id"], 7);
    }

    fn asked_by(session: &str) -> RequestParams {
        let mut params = input("Deploy?");
        params.origin = Some(PromptOrigin {
            kind: OriginKind::Agent,
            title: None,
            name: None,
            file: None,
            agent: Some("Claude Code".into()),
            surface_id: None,
            workspace_id: None,
            session: Some(session.into()),
        });
        params
    }

    #[test]
    fn the_end_of_an_asking_session_cancels_only_its_own_prompts() {
        let mut state = BrokerState::default();
        let feed = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let mine = pending_id(&state.request(&asked_by("s1"), &OUTSIDE, 0).unwrap());
        let other = pending_id(&state.request(&asked_by("s2"), &OUTSIDE, 0).unwrap());
        let unowned = pending_id(&state.request(&input("Name"), &OUTSIDE, 0).unwrap());
        assert!(state.cancel_naming("s1", 5));
        assert!(!state.cancel_naming("s1", 6), "nothing left to cancel");
        assert_eq!(
            state.lookup(mine, &OUTSIDE),
            Lookup::Ended(PromptOutcome::ended(PromptStatus::Cancelled, Some(mine)))
        );
        assert_eq!(state.lookup(other, &OUTSIDE), Lookup::Open);
        assert_eq!(state.lookup(unowned, &OUTSIDE), Lookup::Open);
        let ended: Vec<Value> = frames(&feed)
            .into_iter()
            .filter(|frame| frame["type"] == "ended")
            .collect();
        assert_eq!(
            ended,
            vec![json!({"type": "ended", "id": mine, "reason": "cancelled"})]
        );
    }

    #[test]
    fn the_blocking_broker_returns_pending_then_the_answer_through_wait() {
        let broker = std::sync::Arc::new(PromptBroker::default());
        let feed = broker.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
        );
        let outcome = broker.request(&input("Name"), &OUTSIDE).unwrap();
        let id = pending_id(&outcome);
        let replier = std::sync::Arc::clone(&broker);
        let answering = std::thread::spawn(move || {
            let frame = feed.frames.recv().unwrap();
            let id = frame["id"].as_u64().unwrap();
            replier.reply(answer(id, "done"), &OUTSIDE, None).unwrap();
        });
        let outcome = broker.wait(id, Some(MAX_WAIT_MS), &OUTSIDE).unwrap();
        answering.join().unwrap();
        assert_eq!(outcome.status, PromptStatus::Answered);
        assert_eq!(outcome.answer, Some(PromptAnswer::Text("done".into())));
        assert!(
            broker.wait(id, None, &OUTSIDE).is_err(),
            "the outcome was taken"
        );
    }

    #[test]
    fn a_wait_ends_when_its_caller_leaves_and_the_question_stays_open() {
        let broker = PromptBroker::default();
        let feed = broker.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
        );
        let asking = Arc::new(paneflow_host::departure::Departure::default());
        let outcome = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let mut asked = input("Name");
                asked.wait_ms = Some(MAX_WAIT_MS);
                asking.while_answering(|| broker.request(&asked, &OUTSIDE))
            });
            feed.frames.recv().unwrap();
            asking.leave();
            waiting.join().unwrap().unwrap()
        });
        assert_eq!(outcome.status, PromptStatus::Pending);
        let id = outcome.id.unwrap();
        broker.reply(answer(id, "done"), &OUTSIDE, None).unwrap();
        let kept = broker.wait(id, None, &OUTSIDE).unwrap();
        assert_eq!(kept.answer, Some(PromptAnswer::Text("done".into())));
    }

    fn pane(session: &str) -> Principal {
        Principal::Pane {
            session: session.into(),
            workspace: None,
        }
    }

    fn run_by_agent() -> RequestParams {
        let mut params = input("Branch name");
        params.origin = Some(PromptOrigin {
            kind: OriginKind::Action,
            title: Some("New branch".into()),
            name: Some("new_branch".into()),
            file: None,
            agent: Some("Claude Code".into()),
            surface_id: Some(4),
            workspace_id: None,
            session: Some("s1".into()),
        });
        params
    }

    fn token_of(frame: &Value) -> String {
        frame["token"].as_str().expect("a token").to_string()
    }

    fn with_token(id: u64, text: &str, token: Option<&str>) -> ReplyParams {
        ReplyParams {
            token: token.map(str::to_string),
            ..answer(id, text)
        }
    }

    #[test]
    fn each_follower_receives_its_own_token_for_each_prompt() {
        let mut state = BrokerState::default();
        let first = state.follow(
            vec![PromptKind::Input],
            Principal::Window,
            ConnectionId(7),
            0,
        );
        let second = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        state.request(&input("a"), &OUTSIDE, 0).unwrap();
        state.request(&asked_by("s1"), &OUTSIDE, 0).unwrap();
        let mut tokens: Vec<String> = frames(&first)
            .iter()
            .chain(frames(&second).iter())
            .map(token_of)
            .collect();
        assert_eq!(tokens.len(), 4);
        assert!(
            tokens
                .iter()
                .all(|token| token.len() == crate::handles::SECRET_HEX_LEN)
        );
        tokens.sort();
        tokens.dedup();
        assert_eq!(tokens.len(), 4, "distinct per prompt and per follower");
        let late = state.follow(
            vec![PromptKind::Input],
            Principal::External,
            ConnectionId(7),
            0,
        );
        let late_tokens: Vec<String> = late.pending.iter().map(token_of).collect();
        assert_eq!(late_tokens.len(), 2);
        assert!(late_tokens.iter().all(|token| !tokens.contains(token)));
    }

    #[test]
    fn an_agent_prompt_refuses_a_reply_without_its_token_as_if_it_were_not_pending() {
        for params in [asked_by("s1"), run_by_agent()] {
            let mut state = BrokerState::default();
            let window = state.follow(
                vec![PromptKind::Input],
                Principal::External,
                ConnectionId(7),
                0,
            );
            let id = pending_id(&state.request(&params, &OUTSIDE, 0).unwrap());
            let token = token_of(&frames(&window)[0]);
            let unknown = state.reply(with_token(id + 100, "x", None), &OUTSIDE, 1);
            assert_eq!(unknown, Err(ReplyError::NotPending(id + 100)));
            for offered in [None, Some("0".repeat(32)), Some(token[..31].to_string())] {
                assert_eq!(
                    state.reply(with_token(id, "yes", offered.as_deref()), &OUTSIDE, 1),
                    Err(ReplyError::NotPending(id))
                );
            }
            let cancel_without = ReplyParams {
                id,
                answer: None,
                cancel: Some(true),
                token: None,
                not_supported: None,
            };
            assert_eq!(
                state.reply(cancel_without, &OUTSIDE, 1),
                Err(ReplyError::NotPending(id))
            );
            assert_eq!(state.lookup(id, &OUTSIDE), Lookup::Open, "it stays pending");
            assert_eq!(
                state.reply(with_token(id, "yes", Some(&token)), &OUTSIDE, 2),
                Ok(Replied {
                    id,
                    reason: EndReason::Answered
                })
            );
        }
    }

    #[test]
    fn a_pane_never_sees_an_agent_prompt_and_cannot_answer_it_with_any_token() {
        let mut state = BrokerState::default();
        let in_pane = state.follow(vec![PromptKind::Input], pane("s2"), ConnectionId(7), 0);
        assert_eq!(
            state.request(&asked_by("s1"), &OUTSIDE, 0).unwrap(),
            PromptOutcome::ended(PromptStatus::NoClient, None),
            "a pane alone cannot show an agent's prompt"
        );
        let window = state.follow(
            vec![PromptKind::Input],
            Principal::Window,
            ConnectionId(7),
            0,
        );
        let agent = pending_id(&state.request(&asked_by("s1"), &OUTSIDE, 0).unwrap());
        let by_agent_run = pending_id(&state.request(&run_by_agent(), &OUTSIDE, 0).unwrap());
        assert!(frames(&in_pane).is_empty(), "no frame and no token");
        let late_pane = state.follow(vec![PromptKind::Input], pane("s1"), ConnectionId(7), 0);
        assert!(late_pane.pending.is_empty());
        let shown = frames(&window);
        for (id, frame) in [(agent, &shown[0]), (by_agent_run, &shown[1])] {
            let token = token_of(frame);
            for caller in [pane("s1"), pane("s2")] {
                assert_eq!(
                    state.reply(with_token(id, "yes", Some(&token)), &by(&caller), 1),
                    Err(ReplyError::NotPending(id))
                );
            }
            assert_eq!(state.lookup(id, &OUTSIDE), Lookup::Open);
        }
        state.unfollow(window.id, 2);
        assert_eq!(
            state.lookup(agent, &OUTSIDE),
            Lookup::Ended(PromptOutcome::ended(PromptStatus::NoClient, Some(agent))),
            "the pane follower left cannot keep an agent prompt alive"
        );
    }

    #[test]
    fn a_pane_still_answers_a_prompt_from_a_script_or_a_user_action_without_a_token() {
        let mut state = BrokerState::default();
        let in_pane = state.follow(vec![PromptKind::Input], pane("s2"), ConnectionId(7), 0);
        let mut by_user = input("Branch");
        by_user.origin = Some(PromptOrigin {
            agent: None,
            ..run_by_agent().origin.unwrap()
        });
        for params in [input("Name"), by_user] {
            let id = pending_id(&state.request(&params, &OUTSIDE, 0).unwrap());
            assert_eq!(frames(&in_pane).len(), 1);
            assert_eq!(
                state.reply(answer(id, "done"), &by(&pane("s2")), 1),
                Ok(Replied {
                    id,
                    reason: EndReason::Answered
                })
            );
            frames(&in_pane);
        }
    }

    #[test]
    fn only_the_pane_that_asked_and_callers_outside_every_pane_wait_on_a_question() {
        let gone = Principal::Unverified {
            reason: "gone".into(),
        };
        let outside = [Principal::Window, Principal::Worker, Principal::External];
        for requested_by in outside.iter().cloned().chain([pane("s1")]) {
            let mut state = BrokerState::default();
            let _window = state.follow(
                vec![PromptKind::Input],
                Principal::Window,
                ConnectionId(7),
                0,
            );
            let id = pending_id(
                &state
                    .request(&asked_by("s2"), &by(&requested_by), 0)
                    .unwrap(),
            );
            for ended in [false, true] {
                if ended {
                    assert!(state.withdraw(id, 1));
                }
                assert!(
                    outside
                        .iter()
                        .all(|caller| state.waitable_by(id, &by(caller)))
                );
                assert_eq!(
                    state.waitable_by(id, &by(&pane("s1"))),
                    requested_by.is_pane(),
                    "asked by {requested_by:?}"
                );
                assert!(
                    !state.waitable_by(id, &by(&pane("s2"))),
                    "the session the origin names is only a claim"
                );
                assert!(!state.waitable_by(id, &by(&gone)));
            }
            assert!(matches!(state.lookup(id, &OUTSIDE), Lookup::Ended(_)));
            assert!(!state.waitable_by(id, &by(&requested_by)), "it was taken");
        }
    }

    fn at(connection: u64) -> Caller<'static> {
        Caller {
            principal: &Principal::External,
            connection: ConnectionId(connection),
        }
    }

    fn asking(kind: &str) -> RequestParams {
        let items = (kind == "pick").then(|| json!(["yes"]));
        serde_json::from_value(
            json!({"kind": kind, "title": "Password", "items": items, "private": true}),
        )
        .unwrap()
    }

    fn follow_all(state: &mut BrokerState, principal: Principal, connection: u64) -> FollowerFeed {
        let kinds = vec![PromptKind::Input, PromptKind::Pick, PromptKind::Secret];
        state.follow(kinds, principal, ConnectionId(connection), 0)
    }

    #[test]
    fn a_private_prompt_reaches_only_the_connection_that_asks_and_answers_it_once() {
        for kind in ["secret", "input", "pick"] {
            let mut state = BrokerState::default();
            let asker = follow_all(&mut state, Principal::External, 1);
            let window = follow_all(&mut state, Principal::Window, 2);
            let id = pending_id(&state.request(&asking(kind), &at(1), 0).unwrap());
            let late = follow_all(&mut state, Principal::External, 3);
            let shown = frames(&asker);
            assert_eq!(shown.len(), 1);
            let token = shown[0]["token"].as_str().unwrap().to_string();
            assert!(frames(&window).is_empty() && late.pending.is_empty());

            for (caller, token) in [(at(2), Some(token.as_str())), (at(1), None)] {
                assert_eq!(
                    state.reply(with_token(id, "yes", token), &caller, 1),
                    Err(ReplyError::NotPending(id))
                );
            }
            assert!(!state.waitable_by(id, &at(2)));
            state
                .reply(with_token(id, "yes", Some(&token)), &at(1), 1)
                .unwrap();
            assert!(!state.waitable_by(id, &at(2)));
            assert!(state.waitable_by(id, &at(1)));
            let Lookup::Ended(outcome) = state.lookup(id, &OUTSIDE) else {
                panic!("the asker reads its answer");
            };
            assert_eq!(outcome.answer, Some(PromptAnswer::Text("yes".into())));
            assert!(!format!("{outcome:?}").contains("yes"));
            assert_eq!(state.lookup(id, &OUTSIDE), Lookup::Unknown);
            assert!(frames(&window).is_empty() && frames(&late).is_empty());
            assert!(
                frames(&asker)
                    .iter()
                    .all(|frame| frame.get("answer").is_none())
            );
        }
    }

    #[test]
    fn a_secret_left_by_its_connection_is_forgotten() {
        let mut state = BrokerState::default();
        let _asker = follow_all(&mut state, Principal::External, 1);
        let ask = |state: &mut BrokerState| {
            pending_id(&state.request(&asking("secret"), &at(1), 0).unwrap())
        };
        let answer = |state: &mut BrokerState, id: u64| {
            let token = state.open[&id].tokens.values().next().unwrap().clone();
            state
                .reply(with_token(id, "hunter2", Some(&token)), &at(1), 1)
                .unwrap();
        };
        let unread = ask(&mut state);
        answer(&mut state, unread);
        assert_eq!(state.next_deadline_ms(), Some(1 + ASKER_GRACE_MS));
        state.sweep(1 + ASKER_GRACE_MS);
        assert_eq!(state.lookup(unread, &OUTSIDE), Lookup::Unknown);

        let (answered, open) = (ask(&mut state), ask(&mut state));
        answer(&mut state, answered);
        assert!(state.forget_connection(ConnectionId(1), 2));
        for id in [answered, open] {
            assert_eq!(state.lookup(id, &OUTSIDE), Lookup::Unknown);
        }
    }

    #[test]
    fn a_caller_without_a_connection_of_its_own_asks_nobody() {
        let mut state = BrokerState::default();
        let _window = follow_all(&mut state, Principal::Window, 2);
        let internal = Caller {
            principal: &Principal::Worker,
            connection: ConnectionId::INTERNAL,
        };
        let _inside = follow_all(&mut state, Principal::Worker, 0);
        let unverified = Principal::Unverified {
            reason: "the peer exited".into(),
        };
        let _unknown = follow_all(&mut state, unverified.clone(), 4);
        let unknown = Caller {
            principal: &unverified,
            connection: ConnectionId(4),
        };
        for caller in [internal, unknown, at(9)] {
            assert_eq!(
                state.request(&asking("secret"), &caller, 0).unwrap().status,
                PromptStatus::NoClient
            );
        }
    }
}
