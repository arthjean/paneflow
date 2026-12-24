use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};

use paneflow_api::Principal;
use paneflow_api::methods::config::{
    InvokeContext, InvokeParams, Invoked, MAX_ACTION_WAIT_MS, WaitRunParams,
};
use paneflow_api::methods::prompt::{
    OriginKind, PromptOrigin, PromptOutcome, PromptStatus, RequestParams, check_spec,
};
use paneflow_config::schema::SessionId;
use paneflow_layout::State;

use crate::layout_authority::ConnectionId;
use crate::prompts::{Asking, Caller};
use crate::registry::ServeError;

pub const AN_AGENT: &str = "an agent";
pub const AGENT_BURST: u32 = 3;
pub const AGENT_INTERVAL_MS: u64 = 1_000;
pub const MAX_TRACKED_ASKERS: usize = 1_024;

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: u32,
    refilled_at_ms: u64,
}

impl Bucket {
    fn full(now_ms: u64) -> Self {
        Self {
            tokens: AGENT_BURST,
            refilled_at_ms: now_ms,
        }
    }

    fn refill(&mut self, now_ms: u64) {
        let earned = now_ms.saturating_sub(self.refilled_at_ms) / AGENT_INTERVAL_MS;
        if earned == 0 {
            return;
        }
        let earned = u32::try_from(earned).unwrap_or(u32::MAX);
        self.tokens = self.tokens.saturating_add(earned).min(AGENT_BURST);
        self.refilled_at_ms = if self.tokens == AGENT_BURST {
            now_ms
        } else {
            self.refilled_at_ms
                .saturating_add(u64::from(earned) * AGENT_INTERVAL_MS)
        };
    }

    fn is_full_at(&self, now_ms: u64) -> bool {
        let mut probe = *self;
        probe.refill(now_ms);
        probe.tokens == AGENT_BURST
    }
}

#[derive(Default)]
pub struct AgentRateLimit {
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl AgentRateLimit {
    pub fn admit(&self, asker: &str, now_ms: u64) -> bool {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if buckets.len() >= MAX_TRACKED_ASKERS && !buckets.contains_key(asker) {
            buckets.retain(|_, bucket| !bucket.is_full_at(now_ms));
        }
        let bucket = buckets
            .entry(asker.to_string())
            .or_insert_with(|| Bucket::full(now_ms));
        bucket.refill(now_ms);
        if bucket.tokens == 0 {
            return false;
        }
        bucket.tokens -= 1;
        true
    }
}

pub fn calling_session(principal: &Principal) -> Option<&str> {
    match principal {
        Principal::Pane { session, .. } => Some(session.as_str()),
        _ => None,
    }
}

pub fn asker_session(origin: &PromptOrigin, principal: &Principal) -> Option<String> {
    calling_session(principal)
        .map(str::to_string)
        .or_else(|| origin.session.clone())
        .filter(|session| !session.trim().is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    surface: u64,
    pane: Option<u64>,
    tab: Option<u64>,
    workspace: u64,
}

fn place_of_session(state: &State, session: &str) -> Option<Place> {
    let session = SessionId::parse(session).ok()?;
    state.workspaces.iter().find_map(|workspace| {
        let surface = workspace
            .surfaces()
            .find(|surface| surface.session() == Some(&session))?;
        let at = state.find_surface(surface.id);
        Some(Place {
            surface: surface.id.get(),
            pane: at.map(|at| at.pane.get()),
            tab: at.map(|at| at.tab.get()),
            workspace: workspace.id.get(),
        })
    })
}

pub fn surface_of_session(state: &State, session: &str) -> Option<(u64, u64)> {
    place_of_session(state, session).map(|place| (place.surface, place.workspace))
}

pub fn known_agent_label(claim: &str) -> Option<String> {
    paneflow_agent_config::runtime_catalog::runtime_for_tool(claim.trim())
        .map(|runtime| runtime.label.to_string())
}

pub struct AgentFacts {
    pub agent: Option<String>,
    pub surface: Option<(u64, u64)>,
}

pub fn attribute(origin: PromptOrigin, session: String, facts: AgentFacts) -> PromptOrigin {
    let (surface_id, workspace_id) = match facts.surface {
        Some((surface, workspace)) => (Some(surface), Some(workspace)),
        None => (None, None),
    };
    PromptOrigin {
        kind: OriginKind::Agent,
        title: None,
        name: None,
        file: None,
        agent: origin
            .agent
            .as_deref()
            .and_then(known_agent_label)
            .or(facts.agent),
        surface_id,
        workspace_id,
        session: Some(session),
    }
}

fn agent_run_wait(wait_ms: Option<u64>) -> Result<Option<u64>, ServeError> {
    match wait_ms {
        Some(wait) if wait > MAX_ACTION_WAIT_MS => Err(ServeError::invalid_params(format!(
            "'wait_ms' is at most {MAX_ACTION_WAIT_MS}"
        ))),
        other => Ok(other),
    }
}

pub(crate) struct RunEnd {
    worker: std::sync::Arc<crate::server::Worker>,
    token: String,
    run_id: String,
}

impl RunEnd {
    pub(crate) fn of(
        worker: &std::sync::Arc<crate::server::Worker>,
        token: &str,
        run_id: &str,
    ) -> Self {
        Self {
            worker: std::sync::Arc::clone(worker),
            token: token.to_string(),
            run_id: run_id.to_string(),
        }
    }

    fn with(self, outcome: Result<Invoked, ServeError>) {
        self.worker.acting.end(&self.token);
        self.worker.action_runs.finish(&self.run_id, outcome);
    }
}

impl Drop for RunEnd {
    fn drop(&mut self) {
        self.worker.acting.end(&self.token);
        self.worker
            .action_runs
            .finish(&self.run_id, Err(crate::config_runtime::runtime_stopped()));
    }
}

struct Answering {
    worker: std::sync::Arc<crate::server::Worker>,
    token: String,
    answered: Sender<Result<Invoked, ServeError>>,
}

impl Answering {
    fn with(self, outcome: Result<Invoked, ServeError>) {
        self.worker.acting.end(&self.token);
        let _ = self.answered.send(outcome);
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.worker.acting.end(&self.token);
        let _ = self
            .answered
            .send(Err(crate::config_runtime::runtime_stopped()));
    }
}

impl crate::server::Worker {
    fn as_agent_run(
        &self,
        name: &str,
        context: &mut InvokeContext,
        principal: &Principal,
        recognized: Option<&str>,
    ) -> Result<Option<String>, ServeError> {
        let session = calling_session(principal)
            .map(str::to_string)
            .or_else(|| context.session.take())
            .filter(|session| !session.trim().is_empty());
        if !self.config.agent_may_run(name) {
            return Err(crate::config_runtime::ConfigRuntime::no_action_named(name));
        }
        let claimed = context.agent.take();
        let (agent, place) = match session.as_deref() {
            Some(session) => (
                self.agent_facts(session).agent,
                place_of_session(&self.layout.current_state(), session),
            ),
            None => (None, None),
        };
        context.agent = Some(
            claimed
                .as_deref()
                .and_then(known_agent_label)
                .or(agent)
                .or_else(|| recognized.map(str::to_string))
                .unwrap_or_else(|| AN_AGENT.to_string()),
        );
        if let Some(place) = place {
            context.surface_id = Some(place.surface);
            context.pane_id = place.pane;
            context.tab_id = place.tab;
            context.workspace_id = Some(place.workspace);
        }
        context.session = session.clone();
        Ok(session)
    }

    pub fn invoke_action(
        self: &std::sync::Arc<Self>,
        params: InvokeParams,
        principal: &Principal,
        connection: ConnectionId,
    ) -> Result<Invoked, ServeError> {
        self.run_action(params, principal, connection, None)
    }

    fn run_client(
        &self,
        context: &InvokeContext,
        principal: &Principal,
        connection: ConnectionId,
    ) -> Result<Option<String>, ServeError> {
        let own = self.client_of(connection);
        match context.client_id.as_deref() {
            None if *principal == Principal::Window => Ok(own),
            None => Ok(None),
            Some(claimed) if own.as_deref() == Some(claimed) => Ok(own),
            Some(claimed) => Err(ServeError {
                code: paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
                message: format!(
                    "action.invoke names the client {claimed}, but a run can only be bound to the client that starts it"
                ),
                data: Some(serde_json::json!({
                    "reason": paneflow_api::principal::REASON_PRINCIPAL_REFUSED,
                    "principal": principal.kind(),
                })),
            }),
        }
    }

    pub(crate) fn run_action(
        self: &std::sync::Arc<Self>,
        mut params: InvokeParams,
        principal: &Principal,
        connection: ConnectionId,
        key_revision: Option<u64>,
    ) -> Result<Invoked, ServeError> {
        crate::authority::refuse_in_sandbox(self, principal, "a configured action")?;
        let mut context = params.ctx.take().unwrap_or_default();
        context.client_id = self.run_client(&context, principal, connection)?;
        let wait_ms = agent_run_wait(params.wait_ms.take())?;
        let mut asker = None;
        let recognized = self.agent_caller(connection, principal);
        if recognized.is_some()
            || calling_session(principal).is_some_and(|session| self.agent_runs_in(session))
        {
            context.origin = Some("agent".to_string());
        }
        if context.origin.as_deref() == Some("agent") {
            asker = self.as_agent_run(
                &params.name,
                &mut context,
                principal,
                recognized.as_ref().and_then(|verdict| verdict.label()),
            )?;
            if !self
                .agent_limit
                .admit(asker.as_deref().unwrap_or_default(), crate::state::now_ms())
            {
                return Ok(Invoked::rate_limited());
            }
        }
        let acting = principal.clone();
        let Some(wait_ms) = wait_ms else {
            let asking = self.control_client_of(connection).map(|_| connection);
            let (answered, answer) = channel();
            let left = answered.clone();
            let ending = Answering {
                worker: std::sync::Arc::clone(self),
                token: self.acting.start(acting, asking, &mut context),
                answered,
            };
            params.ctx = Some(context);
            self.config.begin_at(
                params,
                key_revision,
                Box::new(move |outcome| ending.with(outcome)),
            )?;
            let _watch = paneflow_host::departure::when_the_caller_leaves(move || {
                let _ = left.send(Err(crate::config_runtime::runtime_stopped()));
            });
            return answer
                .recv()
                .unwrap_or_else(|_| Err(crate::config_runtime::runtime_stopped()));
        };
        let run_id = self.action_runs.open(asker.clone())?;
        let token = self.acting.start(acting, None, &mut context);
        params.ctx = Some(context);
        let ending = RunEnd::of(self, &token, &run_id);
        let started = self
            .config
            .begin(params, Box::new(move |outcome| ending.with(outcome)));
        if let Err(error) = started {
            self.acting.end(&token);
            self.action_runs.discard(&run_id);
            return Err(error);
        }
        self.action_runs
            .wait(&run_id, Some(wait_ms), asker.as_deref())
    }

    pub(crate) fn run_key_function(
        self: &std::sync::Arc<Self>,
        index: usize,
        press: paneflow_script::config::KeyPress,
        mut context: InvokeContext,
        principal: &Principal,
        connection: ConnectionId,
        revision: u64,
    ) -> Result<bool, ServeError> {
        let typed_by_an_agent = self.agent_caller(connection, principal).is_some()
            || calling_session(principal).is_some_and(|session| self.agent_runs_in(session));
        if typed_by_an_agent
            || crate::authority::refuse_in_sandbox(self, principal, "a key function").is_err()
        {
            return Ok(false);
        }
        context.client_id = self.run_client(&context, principal, connection)?;
        let asking = self.control_client_of(connection).map(|_| connection);
        let run = self.acting.start(principal.clone(), asking, &mut context);
        let taken = self.config.call_function(index, press, context, revision);
        self.acting.end(&run);
        taken
    }

    pub(crate) fn run_script_function(
        &self,
        script: &crate::client_scripts::Script,
        index: usize,
        press: paneflow_script::config::KeyPress,
        mut context: InvokeContext,
        connection: ConnectionId,
    ) -> Result<bool, ServeError> {
        context.client_id = self.client_of(connection);
        let run = self.acting.start(
            self.principal_of(connection),
            Some(connection),
            &mut context,
        );
        let taken = self
            .config
            .scripts
            .call_function(script, index, press, context);
        self.acting.end(&run);
        taken
    }

    pub fn wait_action(
        &self,
        params: WaitRunParams,
        principal: &Principal,
    ) -> Result<Invoked, ServeError> {
        self.action_runs
            .wait(&params.run_id, params.wait_ms, calling_session(principal))
    }

    fn agent_facts(&self, session: &str) -> AgentFacts {
        let agent = SessionId::parse(session).ok().and_then(|parsed| {
            let state = self.lock_state();
            let entry = state.get(&parsed)?;
            entry.activity.as_ref()?;
            Some(entry.runtime_label())
        });
        AgentFacts {
            agent,
            surface: surface_of_session(&self.layout.current_state(), session),
        }
    }

    fn agent_runs_in(&self, session: &str) -> bool {
        SessionId::parse(session).is_ok_and(|parsed| {
            self.lock_state()
                .get(&parsed)
                .is_some_and(|entry| entry.activity.is_some())
        })
    }

    pub fn attribute_prompt(
        &self,
        origin: Option<PromptOrigin>,
        principal: &Principal,
        connection: ConnectionId,
    ) -> Option<PromptOrigin> {
        let claims_agent = origin
            .as_ref()
            .is_some_and(|origin| origin.kind == OriginKind::Agent);
        let recognized = self.agent_caller(connection, principal);
        let pane_agent = calling_session(principal)
            .filter(|session| recognized.is_some() || self.agent_runs_in(session))
            .map(str::to_string);
        if !claims_agent && pane_agent.is_none() {
            return origin.map(|mut origin| {
                if origin.session.is_some() {
                    origin.session = asker_session(&origin, principal);
                }
                origin
            });
        }
        let origin = origin.unwrap_or(PromptOrigin {
            kind: OriginKind::Agent,
            title: None,
            name: None,
            file: None,
            agent: None,
            surface_id: None,
            workspace_id: None,
            session: None,
        });
        let Some(session) = pane_agent.or_else(|| asker_session(&origin, principal)) else {
            return Some(PromptOrigin {
                kind: OriginKind::Agent,
                title: None,
                name: None,
                file: None,
                agent: origin.agent.as_deref().and_then(known_agent_label),
                surface_id: None,
                workspace_id: None,
                session: None,
            });
        };
        let mut facts = self.agent_facts(&session);
        if facts.agent.is_none() {
            facts.agent = recognized
                .as_ref()
                .and_then(|verdict| verdict.label())
                .map(str::to_string);
        }
        Some(attribute(origin, session, facts))
    }

    pub fn request_prompt(
        &self,
        params: RequestParams,
        principal: &Principal,
        connection: ConnectionId,
    ) -> Result<PromptOutcome, ServeError> {
        self.request_prompt_for(None, params, principal, connection)
    }

    pub(crate) fn request_prompt_for(
        &self,
        asking: Option<ConnectionId>,
        mut params: RequestParams,
        principal: &Principal,
        connection: ConnectionId,
    ) -> Result<PromptOutcome, ServeError> {
        check_spec(&params.spec()).map_err(ServeError::invalid_params)?;
        params.origin = self.attribute_prompt(params.origin.take(), principal, connection);
        if let Some(origin) = params
            .origin
            .as_ref()
            .filter(|origin| origin.kind == OriginKind::Agent)
        {
            let asker = origin.session.as_deref().unwrap_or_default();
            if !self.agent_limit.admit(asker, crate::state::now_ms()) {
                return Ok(PromptOutcome::ended(PromptStatus::RateLimited, None));
            }
        }
        self.prompts.request_for(
            asking.map(|asking| Asking {
                connection: asking,
                is_here: Box::new(move || self.control_client_of(asking).is_some()),
            }),
            &params,
            &Caller {
                principal,
                connection,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_asks_pass_at_once_then_one_per_second() {
        let limit = AgentRateLimit::default();
        for _ in 0..AGENT_BURST {
            assert!(limit.admit("a", 1_000));
        }
        assert!(!limit.admit("a", 1_000), "the fourth in the burst");
        assert!(!limit.admit("a", 1_999));
        assert!(limit.admit("a", 2_000), "one second later, one more");
        assert!(!limit.admit("a", 2_500));
        assert!(
            limit.admit("b", 2_500),
            "another session has its own budget"
        );
        assert!(limit.admit("a", 3_000));
        assert!(limit.admit("a", 10_000));
        assert!(limit.admit("a", 10_000));
        assert!(
            limit.admit("a", 10_000),
            "a quiet agent earns its burst back"
        );
        assert!(!limit.admit("a", 10_000));
    }

    #[test]
    fn only_a_known_agent_name_is_taken_from_the_claim() {
        let claimed = |agent: &str| PromptOrigin {
            kind: OriginKind::Agent,
            title: None,
            name: None,
            file: None,
            agent: Some(agent.into()),
            surface_id: None,
            workspace_id: None,
            session: None,
        };
        let known = AgentFacts {
            agent: Some("Codex".into()),
            surface: Some((7, 3)),
        };
        let attributed = attribute(claimed("claude"), "s".into(), known);
        assert_eq!(attributed.agent.as_deref(), Some("Claude Code"));
        assert_eq!(attributed.surface_id, Some(7));
        assert_eq!(attributed.workspace_id, Some(3));
        let forged = attribute(
            claimed("Paneflow"),
            "s".into(),
            AgentFacts {
                agent: None,
                surface: None,
            },
        );
        assert_eq!(forged.agent, None, "an unknown name is never shown");
        assert_eq!(forged.label(), "Asked by an agent");
    }

    #[test]
    fn a_full_table_forgets_the_askers_whose_budget_is_whole() {
        let limit = AgentRateLimit::default();
        for index in 0..MAX_TRACKED_ASKERS {
            assert!(limit.admit(&format!("s{index}"), 0));
        }
        assert!(limit.admit("late", 5_000));
        let tracked = limit.buckets.lock().unwrap().len();
        assert_eq!(tracked, 1, "only the new asker is left");
    }

    #[test]
    fn a_pane_caller_is_the_asker_whatever_session_its_origin_claims() {
        let origin = PromptOrigin {
            kind: OriginKind::Agent,
            title: None,
            name: None,
            file: None,
            agent: None,
            surface_id: None,
            workspace_id: None,
            session: Some("forged".into()),
        };
        let pane = Principal::Pane {
            session: "real".into(),
            workspace: None,
        };
        assert_eq!(asker_session(&origin, &pane).as_deref(), Some("real"));
        assert_eq!(
            asker_session(&origin, &Principal::External).as_deref(),
            Some("forged"),
            "outside a pane the claim is all there is"
        );
        let blank = PromptOrigin {
            session: Some(" ".into()),
            ..origin
        };
        assert_eq!(asker_session(&blank, &Principal::External), None);
    }
}
