use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_host::agent::AgentBus;
use paneflow_host::work_counters::{Counter, counters_value};
use serde_json::{Value, json};

use crate::event_log::EventLog;
use crate::layout_authority::ConnectionId;
use crate::protocol::{DEFAULT_ACTIVITY_LOG_LIMIT, WorkerIdentity};
use crate::registry::{RegistryBuilder, ServeError, registry};
use crate::snapshot_digest::SnapshotDigest;
use crate::state::WorkerState;
use crate::usage::Usage;
use crate::usage::probe::{self, ProbeSlots};
use paneflow_agent_config::usage::accounts::UsageAgent;
use paneflow_api::Principal;

use crate::session_reports::{HeldReports, SessionReport};

pub const MIN_FOLLOW_KEEPALIVE: Duration = Duration::from_millis(10);
const IMPORT_PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

pub struct Worker {
    pub identity: WorkerIdentity,
    pub home: PathBuf,
    pub core: crate::core::Core,
    pub state: Mutex<WorkerState>,
    pub bus: AgentBus,
    pub sweeps: Counter,
    pub core_snapshot_fetches: Counter,
    pub usage_probes: Counter,
    pub shutdown: Arc<AtomicBool>,
    pub(crate) shutdown_gate: Mutex<()>,
    pub(crate) shutdown_requested: Condvar,
    pub core_connected: AtomicBool,
    pub broadcast_snapshot: Mutex<Option<SnapshotDigest>>,
    pub usage: Mutex<Usage>,
    pub probe_slots: ProbeSlots,
    pub events: EventLog,
    pub(crate) held_reports: Mutex<HeldReports>,
    pub config: Arc<crate::config_runtime::ConfigRuntime>,
    pub prompts: crate::prompts::PromptBroker,
    pub agent_limit: crate::agent_asks::AgentRateLimit,
    pub action_runs: crate::action_runs::ActionRuns,
    pub integration_refreshes: std::sync::atomic::AtomicU64,
    pub layout: Arc<crate::layout_authority::LayoutAuthority>,
    pub principals: Mutex<std::collections::HashMap<ConnectionId, Principal>>,
    pub(crate) connection_clients: Mutex<std::collections::HashMap<ConnectionId, String>>,
    pub agent_callers:
        Mutex<std::collections::HashMap<ConnectionId, crate::agent_caller::CallerVerdict>>,
    pub policy: paneflow_host::policy::PolicySource,
    pub(crate) acting: crate::authority::ActingRuns,
    pub pane_grants: crate::pane_grants::PaneGrantStore,
    pub grant_profiles: crate::grant_methods::ProfileSource,
    pub follow_keepalive: Duration,
    pub usage_import: crate::usage::backfill::ImportLimits,
    pub core_retry: crate::core_link::CoreRetry,
}

pub fn follow_keepalive(configured: Duration) -> Duration {
    configured.max(MIN_FOLLOW_KEEPALIVE)
}

impl Worker {
    fn lock_principals(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<ConnectionId, Principal>> {
        self.principals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn principal_of(&self, connection: ConnectionId) -> Principal {
        if connection == ConnectionId::INTERNAL {
            return Principal::Worker;
        }
        self.lock_principals()
            .get(&connection)
            .cloned()
            .unwrap_or_else(|| Principal::Unverified {
                reason: "the connection has not been classified".into(),
            })
    }

    fn lock_agent_callers(
        &self,
    ) -> std::sync::MutexGuard<
        '_,
        std::collections::HashMap<ConnectionId, crate::agent_caller::CallerVerdict>,
    > {
        self.agent_callers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn admit_connection(
        &self,
        connection: ConnectionId,
        principal: Principal,
        client_id: &str,
        peer: Option<&paneflow_peer::PeerIdentity>,
    ) {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(connection, client_id.to_string());
        if let (Principal::Pane { session, .. }, Some(identity)) = (&principal, peer) {
            let verdict = crate::agent_caller::classify_caller(
                &paneflow_peer::LiveLineage,
                &crate::agent_caller::LiveProcesses,
                (identity.pid(), identity.started_at()),
                crate::agent_caller::leader_of_session(&self.home, session),
            );
            log::debug!(
                "paneflow-serve: the caller {} in pane session {session} is {verdict:?}",
                identity.pid()
            );
            self.lock_agent_callers().insert(connection, verdict);
        }
        self.lock_principals().insert(connection, principal);
    }

    pub fn agent_caller(
        &self,
        connection: ConnectionId,
        principal: &Principal,
    ) -> Option<crate::agent_caller::CallerVerdict> {
        if connection == ConnectionId::INTERNAL || !principal.is_pane() {
            return None;
        }
        match self.lock_agent_callers().get(&connection) {
            Some(verdict) if verdict.is_agent() => Some(verdict.clone()),
            Some(_) => None,
            None => Some(crate::agent_caller::CallerVerdict::Agent {
                label: None,
                evidence: "the caller's parents were never read".into(),
            }),
        }
    }

    pub(crate) fn client_of(&self, connection: ConnectionId) -> Option<String> {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&connection)
            .cloned()
    }

    pub(crate) fn forget_connection(&self, connection: ConnectionId) {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&connection);
        self.lock_principals().remove(&connection);
        self.lock_agent_callers().remove(&connection);
    }

    pub fn lock_usage(&self) -> std::sync::MutexGuard<'_, Usage> {
        self.usage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn publish_usage(&self) {
        let frame = self.lock_usage().take_changed_frame();
        if let Some(frame) = frame {
            self.bus.broadcast(&frame);
            let mut data = serde_json::Map::new();
            data.insert("usage".to_string(), frame["usage"].clone());
            self.events.append_all([(
                paneflow_api::methods::events::USAGE_CHANGED.to_string(),
                paneflow_api::methods::events::EventIds::default(),
                data,
            )]);
        }
    }

    pub fn absorb_plan_limits(&self, frame: &Value) {
        let changed = self
            .lock_usage()
            .apply_plan_limits(frame, crate::state::now_ms());
        if changed {
            self.lock_usage().flush(Instant::now(), false);
            self.publish_usage();
        }
    }

    pub fn absorb_turn_signals(&self) {
        let signals = self.lock_state().drain_turn_signals();
        if signals.is_empty() {
            return;
        }
        let turn_ends = self.lock_usage().apply_turn_signals(&signals);
        let claimed =
            self.lock_usage()
                .claim_codex_reads(turn_ends.codex, Duration::ZERO, Instant::now());
        self.read_codex(claimed);
        self.read_transcripts(turn_ends.transcripts);
        self.lock_usage().flush(Instant::now(), false);
        self.publish_usage();
    }

    pub fn sweep_usage(&self) {
        if self.core_connected.load(Ordering::Acquire) {
            let (running, in_turn) = {
                let state = self.lock_state();
                (state.running_sessions(), state.sessions_in_turn())
            };
            self.lock_usage()
                .expire_turns(&running, &in_turn, crate::state::now_ms());
        }
        self.lock_usage().forget_removed_accounts();
        let live_codex = self.running_codex_dirs();
        let claimed = self.lock_usage().claim_codex_reads(
            live_codex,
            crate::usage::codex::CODEX_POLL_INTERVAL,
            Instant::now(),
        );
        self.read_codex(claimed);
        self.lock_usage().flush(Instant::now(), false);
        self.publish_usage();
    }

    pub fn refresh_usage(self: &Arc<Self>, params: &Value) -> Value {
        let requested = probe::requested_accounts(params);
        let mut dirs: Vec<PathBuf> = paneflow_agent_config::codex_home().into_iter().collect();
        dirs.extend(self.running_codex_dirs());
        dirs.extend(
            requested
                .iter()
                .filter(|(agent, _)| *agent == UsageAgent::Codex)
                .map(|(_, dir)| dir.clone()),
        );
        self.lock_usage().forget_removed_accounts();
        let held = self.lock_usage().codex_dirs();
        dirs.extend(held);
        let claimed = self.lock_usage().claim_codex_reads(
            dirs,
            crate::usage::codex::CODEX_READ_FLOOR,
            Instant::now(),
        );
        self.read_codex(claimed);
        self.lock_usage().flush(Instant::now(), false);
        self.publish_usage();
        let probes = self
            .lock_usage()
            .claim_probes(requested, probe::PROBE_FLOOR, Instant::now());
        for (agent, dir) in probes {
            self.spawn_probe(agent, dir);
        }
        self.lock_usage().snapshot()
    }

    pub fn import_usage(self: &Arc<Self>, params: &Value) -> Value {
        let accounts = probe::requested_accounts(params);
        let force = params
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.start_import(accounts, force);
        self.lock_usage().snapshot()
    }

    pub fn start_import(
        self: &Arc<Self>,
        accounts: Vec<(UsageAgent, PathBuf)>,
        force: bool,
    ) -> bool {
        if !self.lock_usage().begin_import(force) {
            return false;
        }
        self.publish_usage();
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-usage-import".to_string())
            .spawn(move || worker.run_import(&accounts));
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: cannot start the activity import: {error}");
            self.lock_usage()
                .finish_import(None, crate::state::now_ms());
            self.publish_usage();
            return false;
        }
        true
    }

    fn run_import(&self, accounts: &[(UsageAgent, PathBuf)]) {
        let files = crate::usage::backfill::import_files(accounts);
        let now = crate::state::now_ms();
        let mut published = Instant::now();
        let outcome = crate::usage::backfill::run_import(
            files,
            &self.usage_import,
            &crate::usage::ledger::local_calendar(),
            now,
            &self.shutdown,
            |files| {
                if published.elapsed() >= IMPORT_PROGRESS_INTERVAL {
                    published = Instant::now();
                    self.lock_usage().import_progress(files);
                    self.publish_usage();
                }
            },
        );
        let interrupted = outcome.is_none();
        let booked = self
            .lock_usage()
            .finish_import(outcome, crate::state::now_ms());
        if interrupted {
            log::info!("paneflow-serve: the activity import stopped before it finished");
        } else {
            log::info!("paneflow-serve: imported {booked} days of past activity");
        }
        self.lock_usage().flush(Instant::now(), true);
        self.publish_usage();
    }

    fn spawn_probe(self: &Arc<Self>, agent: UsageAgent, dir: PathBuf) {
        self.usage_probes.increment();
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-usage-probe".to_string())
            .spawn(move || worker.run_probe(agent, &dir));
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: cannot start a usage probe: {error}");
        }
    }

    fn run_probe(&self, agent: UsageAgent, dir: &std::path::Path) {
        let _slot = self.probe_slots.acquire();
        if self.shutdown.load(Ordering::Acquire) {
            return;
        }
        let user_home = paneflow_agent_config::home_dir();
        let now = crate::state::now_ms();
        match probe::probe_account(agent, dir, &self.home, user_home.as_deref(), now / 1000) {
            Ok(outcome) => {
                let changed =
                    self.lock_usage()
                        .record_probe(agent, dir, outcome, crate::state::now_ms());
                if changed {
                    self.lock_usage().flush(Instant::now(), false);
                    self.publish_usage();
                }
            }
            Err(error) => log::warn!(
                "paneflow-serve: the {} usage probe for {} kept the previous limits: {error}",
                agent.display_name(),
                dir.display()
            ),
        }
    }

    fn running_codex_dirs(&self) -> Vec<PathBuf> {
        let codex = UsageAgent::Codex.runtime_slug();
        self.lock_state()
            .running_accounts()
            .into_iter()
            .filter(|account| account.agent == codex && !account.config_dir.is_empty())
            .map(|account| PathBuf::from(account.config_dir))
            .collect()
    }

    fn read_codex(&self, dirs: Vec<PathBuf>) {
        if dirs.is_empty() {
            return;
        }
        let now = crate::state::now_ms();
        let readings = crate::usage::read_codex_accounts(dirs, now / 1000);
        let rollouts: Vec<crate::usage::TranscriptRead> = readings
            .iter()
            .filter_map(|(dir, _)| crate::usage::codex_transcript(dir))
            .collect();
        {
            let mut usage = self.lock_usage();
            for (dir, reading) in readings {
                usage.record_codex(&dir, reading, now);
            }
        }
        self.read_transcripts(rollouts);
    }

    fn read_transcripts(&self, reads: Vec<crate::usage::TranscriptRead>) {
        for read in reads {
            let cursor = self.lock_usage().token_cursor(&read.path);
            let Some(pass) = crate::usage::read_transcript(&read, cursor, crate::state::now_ms())
            else {
                continue;
            };
            self.lock_usage().record_tokens(&read.account, pass);
        }
    }

    pub fn shutdown_unless_in_server(&self) {
        if !self.identity.in_server {
            self.request_shutdown();
        }
    }

    pub fn request_shutdown(&self) {
        self.layout.flush();
        let _gate = self
            .shutdown_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.shutdown.store(true, Ordering::Release);
        self.shutdown_requested.notify_all();
        self.bus.disconnect_all();
        self.events.close();
        self.prompts.close();
    }

    pub fn absorb_state_events(&self) {
        let mut state = self.lock_state();
        let events = state.drain_events();
        for event in &events {
            if event.kind == crate::state::TERMINAL_EXITED {
                self.prompts.cancel_asked_by(&event.session.to_string());
            }
        }
        self.report(
            crate::state::newest_of_each_kind(events)
                .into_iter()
                .map(|event| SessionReport {
                    kind: event.kind.to_string(),
                    session: event.session.to_string(),
                    data: event.data,
                })
                .collect(),
        );
        drop(state);
    }

    fn report(&self, reports: Vec<SessionReport>) {
        let mut held = self
            .held_reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if held.is_empty() && reports.is_empty() {
            return;
        }
        let ready = held.settle(reports, &self.layout.session_places());
        self.events.append_all(ready.into_iter().map(|placed| {
            (
                placed.report.kind,
                paneflow_api::methods::events::EventIds {
                    workspace_id: placed.place.map(|(workspace, _)| workspace),
                    surface_id: placed.place.map(|(_, surface)| surface),
                    session: Some(placed.report.session),
                    ..Default::default()
                },
                placed.report.data,
            )
        }));
    }

    pub(crate) fn apply_layout_op(
        &self,
        connection: ConnectionId,
        op: Value,
        ids_from: Option<u64>,
        may_spawn: bool,
    ) -> Result<crate::layout_authority::ApplyOutcome, ServeError> {
        let outcome = self.layout.apply(
            connection,
            op,
            ids_from,
            crate::state::now_ms(),
            may_spawn,
            &|events| self.log_layout_events(events),
        );
        self.report(Vec::new());
        outcome
    }

    fn apply_layout_batch(
        &self,
        connection: ConnectionId,
        ops: Vec<Value>,
        may_spawn: bool,
    ) -> Result<crate::layout_authority::BatchOutcome, ServeError> {
        let outcome = self.layout.apply_batch(
            connection,
            ops,
            crate::state::now_ms(),
            may_spawn,
            &|events| self.log_layout_events(events),
        );
        self.report(Vec::new());
        outcome
    }

    fn log_layout_events(&self, events: &[paneflow_api::methods::events::PublishedEvent]) {
        self.append_layout_events(events.to_vec());
    }

    pub fn identity_value(&self) -> Value {
        serde_json::to_value(&self.identity).unwrap_or_else(|_| json!({}))
    }

    pub fn append_layout_events(
        &self,
        events: Vec<paneflow_api::methods::events::PublishedEvent>,
    ) -> Vec<u64> {
        if events.is_empty() {
            return Vec::new();
        }
        self.events.append_all(
            events
                .into_iter()
                .map(|event| (event.kind, event.ids, event.data)),
        )
    }

    pub fn wait_for_shutdown(&self) {
        let mut gate = self
            .shutdown_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while !self.shutdown.load(Ordering::Acquire) {
            gate = self
                .shutdown_requested
                .wait(gate)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn lock_state(&self) -> std::sync::MutexGuard<'_, WorkerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn broadcast_snapshot_if_changed(&self, sessions: Vec<Value>) -> bool {
        let digest = SnapshotDigest::of(&sessions);
        {
            let mut held = self
                .broadcast_snapshot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *held == Some(digest) {
                return false;
            }
            *held = Some(digest);
        }
        self.bus
            .broadcast(&json!({"type": "snapshot", "sessions": sessions}));
        true
    }

    pub fn snapshot_frame(&self) -> Value {
        let sessions = self.lock_state().snapshot();
        let usage = self.lock_usage().frame();
        json!({
            "worker": self.identity,
            "capabilities": self.identity.capabilities,
            "core_connected": self.core_connected.load(Ordering::Acquire),
            "sessions": sessions,
            "usage": usage,
        })
    }

    pub fn status_frame(&self) -> Value {
        json!({
            "pid": self.identity.pid,
            "protocol": self.identity.protocol,
            "home": self.identity.home,
            "endpoint": self.identity.endpoint,
            "version": self.identity.version,
            "session_count": self.lock_state().len(),
            "core_connected": self.core_connected.load(Ordering::Acquire),
            "capabilities": self.identity.capabilities,
            "counters": self.work_counters(),
            "layout": self.layout.status(),
        })
    }

    pub fn work_counters(&self) -> Value {
        let broadcasts = self.bus.broadcasts();
        let mut counters = serde_json::Map::new();
        for (name, value) in [
            ("snapshot_broadcasts", broadcasts.snapshot.get()),
            ("projection_broadcasts", broadcasts.event.get()),
            ("sweeps", self.sweeps.get()),
            ("core_snapshot_fetches", self.core_snapshot_fetches.get()),
            ("usage_probes", self.usage_probes.get()),
        ] {
            counters.insert(name.to_string(), json!(value));
        }
        counters_value(counters)
    }

    pub fn publish(&self, projection: &crate::state::Projection, source: &Value) {
        let session = &projection.session;
        let frame = json!({
            "type": "event",
            "session": session["session"],
            "title": session["title"],
            "kind": source["kind"],
            "tool": source["tool"],
            "pid": source["pid"],
            "tool_name": source["tool_name"],
            "exit_code": source["exit_code"],
            "emitted_at_ms": source["emitted_at_ms"],
            "event_source": source["event_source"],
            "hook_payload": source["hook_payload"],
            "agent": session["activity"],
            "activity_source": session["activity_source"],
            "status": session["status"],
            "outcome": session["outcome"],
            "runtime_id": session["runtime_id"],
            "foreground_runtime_id": session["foreground_runtime_id"],
            "declared_status": session["declared_status"],
            "program_status_capable": session["program_status_capable"],
            "program_status_reported": session["program_status_reported"],
            "facts": session["facts"],
            "updated_at_ms": session["updated_at_ms"],
            "notify": projection
                .notification
                .as_ref()
                .map(crate::notifications::Notification::to_value),
        });
        self.bus.broadcast(&frame);
        self.report(vec![SessionReport {
            kind: paneflow_api::methods::events::AGENT_PROJECTION.to_string(),
            session: frame["session"].as_str().unwrap_or_default().to_string(),
            data: frame.as_object().cloned().unwrap_or_default(),
        }]);
    }
}

pub fn in_server_refusal(pid: u32) -> String {
    format!(
        "the worker runs inside the Paneflow server (pid {pid}); `paneflow server stop` stops the server"
    )
}

pub(crate) fn next_connection() -> crate::layout_authority::ConnectionId {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    crate::layout_authority::ConnectionId(NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn register_methods(builder: RegistryBuilder) -> RegistryBuilder {
    use paneflow_api::methods::{
        config, events, grant, layout, prompt, surface, system, worker, workspace,
    };

    builder
        .ready::<worker::Hello>(|worker, _| Ok(worker.identity_value()))
        .ready::<worker::Status>(|worker, _| Ok(worker.status_frame()))
        .closing::<worker::Shutdown>(
            |worker, _| {
                if worker.identity.in_server {
                    return Err(ServeError {
                        code: crate::protocol::ERR_INVALID_REQUEST,
                        message: in_server_refusal(worker.identity.pid),
                        data: None,
                    });
                }
                Ok(json!({"stopping": true, "pid": worker.identity.pid}))
            },
            Worker::shutdown_unless_in_server,
        )
        .ready::<worker::Snapshot>(|worker, _| Ok(worker.snapshot_frame()))
        .stream::<worker::Follow>()
        .ready::<worker::ActivityLogMethod>(|worker, call| {
            let limit = call
                .params
                .limit
                .filter(|limit| *limit > 0)
                .unwrap_or(DEFAULT_ACTIVITY_LOG_LIMIT);
            Ok(json!({"entries": worker.lock_state().activity_log().to_values(limit)}))
        })
        .ready::<worker::UsageSnapshotMethod>(|worker, _| Ok(worker.lock_usage().snapshot()))
        .ready::<worker::UsageRefresh>(|worker, call| Ok(worker.refresh_usage(call.raw)))
        .ready::<worker::UsageImport>(|worker, call| Ok(worker.import_usage(call.raw)))
        .stream::<events::Follow>()
        .ready::<config::Status>(|worker, _| to_value(worker.config.status()))
        .ready::<config::Reload>(|worker, _| to_value(worker.config.reload(worker)))
        .ready::<config::ListActions>(|worker, _| to_value(worker.config.actions()))
        .ready::<config::InvokeAction>(|worker, call| {
            worker
                .invoke_action(call.params, &call.authority.principal, call.connection)
                .and_then(to_value)
        })
        .ready::<prompt::ResolveAgentPrompt>(|worker, call| {
            to_value(worker.resolve_agent_prompt(
                call.params,
                &call.authority.principal,
                call.connection,
            ))
        })
        .ready::<config::WaitAction>(|worker, call| {
            worker
                .wait_action(call.params, &call.authority.principal)
                .and_then(to_value)
        })
        .ready::<config::GetClientKeymap>(|worker, _| to_value(worker.config.client_keymap()))
        .ready::<config::ListKeymap>(|worker, _| to_value(worker.config.keymap()))
        .ready::<grant::Request>(|worker, call| {
            worker
                .request_grant(call.params, &call.authority.principal, call.connection)
                .and_then(to_value)
        })
        .ready::<grant::List>(|worker, call| {
            to_value(worker.list_grants(&call.authority.principal))
        })
        .ready::<grant::Revoke>(|worker, call| {
            worker
                .revoke_grant(call.params, &call.authority.principal)
                .and_then(to_value)
        })
        .ready::<grant::Delegate>(|worker, call| {
            worker
                .delegate_grant(call.params, &call.authority.principal)
                .and_then(to_value)
        })
        .ready::<prompt::Request>(|worker, call| {
            worker
                .request_prompt(call.params, &call.authority.principal, call.connection)
                .and_then(to_value)
        })
        .ready::<prompt::Wait>(|worker, call| {
            worker
                .wait_prompt(
                    call.params.id,
                    call.params.wait_ms,
                    &call.authority.principal,
                )
                .and_then(to_value)
        })
        .ready::<prompt::ReplyTo>(|worker, call| {
            worker
                .prompts
                .reply(call.params, &call.authority.principal)
                .and_then(to_value)
        })
        .stream::<prompt::Follow>()
        .ready::<layout::ViewMethod>(|worker, call| {
            to_value(worker.layout.view(call.params.unless_revision))
        })
        .ready::<layout::Attach>(|worker, call| {
            to_value(worker.layout.attach(call.connection, call.params.client))
        })
        .ready::<layout::LeaseIds>(|worker, call| {
            worker.layout.lease(call.connection).and_then(to_value)
        })
        .ready::<layout::Apply>(|worker, call| {
            if let Some(ops) = call.params.ops {
                if call.params.op.is_some() || call.params.ids_from.is_some() {
                    return Err(ServeError::invalid_params(
                        "ops is exclusive with op and ids_from",
                    ));
                }
                let outcome = worker.apply_layout_batch(
                    call.connection,
                    ops.into_iter()
                        .map(|op| serde_json::Value::Object(op.0))
                        .collect(),
                    call.authority.may_spawn(),
                )?;
                for typed in outcome.to_type {
                    crate::typing::type_when_settled(worker.core.clone(), typed);
                }
                if let Some(error) = outcome.launch_error {
                    return Err(error);
                }
                return to_value(paneflow_api::methods::layout::AppliedOp {
                    revision: worker.layout.revision(),
                    events: outcome.events,
                    revisions: Some(outcome.revisions),
                    ids: Some(outcome.ids),
                });
            }
            let spawner = crate::structural::window_spawner(
                call.params.spawned_by,
                &call.authority.principal,
            )?;
            let Some(op) = call.params.op else {
                return Err(ServeError::invalid_params("layout.apply needs op or ops"));
            };
            let op = serde_json::Value::Object(op.0);
            let created = match spawner {
                Some(_) => crate::structural::created_ids(&op),
                None => Vec::new(),
            };
            let outcome = worker.apply_layout_op(
                call.connection,
                op,
                call.params.ids_from,
                call.authority.may_spawn(),
            )?;
            if let Some(parent) = spawner.as_deref()
                && outcome.launch_error.is_none()
            {
                crate::structural::record_window_spawns(worker, parent, &created);
            }
            match outcome.launch_error {
                Some(error) => Err(error),
                None => to_value(outcome.applied),
            }
        })
        .ready::<workspace::View>(|worker, call| {
            let (view, events) = worker.layout.workspace_view(call.params.workspace_id);
            worker.append_layout_events(events);
            to_value(view.ok_or_else(|| workspace_not_found(call.params.workspace_id))?)
        })
        .ready::<workspace::Detached>(|worker, call| {
            let (inventory, events) = worker.layout.detached_inventory(call.params.workspace_id);
            worker.append_layout_events(events);
            to_value(inventory.ok_or_else(|| workspace_not_found(call.params.workspace_id))?)
        })
        .asynchronous::<surface::Split>(crate::structural::surface_split)
        .ready::<surface::Rename>(crate::structural::surface_rename)
        .ready::<surface::Focus>(crate::structural::surface_focus)
        .asynchronous::<workspace::Create>(crate::structural::workspace_create)
        .asynchronous::<workspace::Up>(crate::structural::workspace_up)
        .ready::<workspace::Select>(crate::structural::workspace_select)
        .ready::<workspace::Close>(crate::structural::workspace_close)
        .ready::<workspace::RestoreLayout>(crate::structural::workspace_restore_layout)
        .ready::<layout::Launch>(|worker, call| {
            let launched = worker.layout.launch(
                call.connection,
                call.params,
                call.authority.switch_open_for_variables(),
            )?;
            worker.append_layout_events(launched.events.clone());
            to_value(launched)
        })
        .ready::<layout::Sweep>(|worker, call| {
            let window = call.authority.principal == paneflow_api::Principal::Window;
            to_value(worker.layout.sweep(call.connection, window, call.params)?)
        })
        .ready::<layout::HoldUnsaved>(|worker, call| {
            to_value(
                worker
                    .layout
                    .hold_unsaved(call.connection, call.params.tabs)?,
            )
        })
        .ready::<layout::Adopt>(|worker, call| {
            let (adopted, events) = worker.layout.adopt(
                call.connection,
                call.params.view,
                call.params.acknowledged,
                call.authority.may_spawn(),
            )?;
            worker.append_layout_events(events);
            to_value(adopted)
        })
        .inline::<system::Describe>(|_, call| registry()?.describe(call.params.method.as_deref()))
        .inline::<system::WhoAmI>(|worker, call| {
            Ok(worker.principal_of(call.connection).whoami_value())
        })
}

fn workspace_not_found(workspace_id: u64) -> ServeError {
    ServeError {
        code: paneflow_host::worker_lane::ERR_NOT_FOUND,
        message: format!("workspace {workspace_id} is not in the server's layout"),
        data: Some(json!({"reason": "not_found"})),
    }
}

fn to_value(value: impl serde::Serialize) -> Result<Value, ServeError> {
    serde_json::to_value(value).map_err(|error| ServeError {
        code: crate::protocol::ERR_INTERNAL,
        message: format!("the reply cannot be encoded: {error}"),
        data: None,
    })
}
