use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_host::agent::AgentBus;
use paneflow_host::work_counters::{Counter, counters_value};
use serde_json::{Value, json};

use crate::event_log::EventLog;
use crate::layout_authority::{ConnectionId, Requester};
use crate::prompts::Caller;
use crate::protocol::{DEFAULT_ACTIVITY_LOG_LIMIT, WorkerIdentity};
use crate::registry::{RegistryBuilder, ServeError, registry};
use crate::snapshot_digest::SnapshotDigest;
use crate::state::WorkerState;
use crate::usage::Usage;
use crate::usage::probe::{self, ProbeSlots};
use paneflow_agent_config::usage::accounts::UsageAgent;
use paneflow_api::Principal;
use paneflow_api::methods::events::{
    EventData, EventIds, PublishedEvent, SnapshotNotice, UsageChange, UsageNotice,
};
use paneflow_api::methods::facts::AgentRow;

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
    pub(crate) plugins: crate::plugins::Plugins,
    pub prompts: crate::prompts::PromptBroker,
    pub agent_limit: crate::agent_asks::AgentRateLimit,
    pub action_runs: crate::action_runs::ActionRuns,
    pub integration_refreshes: std::sync::atomic::AtomicU64,
    pub layout: Arc<crate::layout_authority::LayoutAuthority>,
    pub surfaces: Arc<crate::surface_types::Surfaces>,
    pub principals: Mutex<std::collections::HashMap<ConnectionId, Principal>>,
    pub(crate) connection_clients: Mutex<std::collections::HashMap<ConnectionId, String>>,
    pub(crate) connection_users: Mutex<std::collections::HashMap<ConnectionId, String>>,
    pub(crate) focus_history: Mutex<crate::focus_history::FocusHistory>,
    pub agent_callers:
        Mutex<std::collections::HashMap<ConnectionId, crate::agent_caller::CallerVerdict>>,
    pub(crate) acting: crate::authority::ActingRuns,
    pub follow_keepalive: Duration,
    pub usage_import: crate::usage::backfill::ImportLimits,
    pub core_retry: crate::core_link::CoreRetry,
}

pub fn follow_keepalive(configured: Duration) -> Duration {
    configured.max(MIN_FOLLOW_KEEPALIVE)
}

const CONTROL_CLIENT: &str = "client:";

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

    fn lock_connection_users(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<ConnectionId, String>> {
        self.connection_users
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn user_of(&self, connection: ConnectionId) -> Option<String> {
        self.lock_connection_users().get(&connection).cloned()
    }

    pub(crate) fn admit_connection(
        &self,
        connection: ConnectionId,
        principal: Principal,
        client_id: &str,
        peer: Option<&paneflow_peer::PeerIdentity>,
        user: Option<&str>,
    ) {
        if let Some(user) = user {
            self.lock_connection_users()
                .insert(connection, user.to_string());
        }
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(connection, client_id.to_string());
        if let (Principal::Pane { session, .. }, Some(identity)) = (&principal, peer) {
            let verdict = crate::agent_caller::classify_caller(
                &paneflow_peer::LiveLineage,
                &crate::agent_caller::LiveProcesses,
                (identity.pid(), identity.started_at()),
                crate::agent_caller::leader_of_session(self.core.host(), session),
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

    pub(crate) fn connection_of_client(&self, client: &str) -> Option<ConnectionId> {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(_, known)| *known == client)
            .map(|(connection, _)| *connection)
    }

    pub(crate) fn client_of(&self, connection: ConnectionId) -> Option<String> {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&connection)
            .cloned()
    }

    pub(crate) fn control_client_of(&self, connection: ConnectionId) -> Option<String> {
        self.client_of(connection)
            .filter(|client| client.starts_with(CONTROL_CLIENT))
    }

    pub(crate) fn forget_connection(&self, connection: ConnectionId) {
        self.connection_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&connection);
        self.lock_principals().remove(&connection);
        self.lock_agent_callers().remove(&connection);
        self.lock_connection_users().remove(&connection);
        self.config.scripts.forget(connection);
        self.prompts.forget_connection(connection);
    }

    pub fn lock_usage(&self) -> std::sync::MutexGuard<'_, Usage> {
        self.usage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn publish_usage(&self) {
        let frame = self.lock_usage().take_changed_frame();
        if let Some(usage) = frame {
            self.bus.broadcast(&json!(UsageNotice::new(usage.clone())));
            self.events.append(
                EventIds::default(),
                &EventData::UsageChanged(UsageChange { usage }),
            );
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
        self.core.host().withdraw_restores();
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
            if matches!(event.data, EventData::TerminalExited(_)) {
                self.prompts.cancel_naming(&event.session.to_string());
            }
        }
        self.report(
            crate::state::newest_of_each_kind(events)
                .into_iter()
                .map(|event| SessionReport {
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
            PublishedEvent::new(
                EventIds {
                    workspace_id: placed.place.map(|(workspace, _)| workspace),
                    surface_id: placed.place.map(|(_, surface)| surface),
                    session: Some(placed.report.session),
                    ..EventIds::default()
                },
                &placed.report.data,
            )
        }));
    }

    pub(crate) fn apply_layout_op<'a>(
        self: &Arc<Self>,
        requester: impl Into<Requester<'a>>,
        op: Value,
        ids_from: Option<u64>,
    ) -> Result<crate::layout_authority::ApplyOutcome, ServeError> {
        let requester = requester.into();
        let visited = self.visited_by(requester.client);
        let requester = Requester {
            visited: &visited,
            ..requester
        };
        let outcome = self.layout.apply(requester, op, ids_from, &|events| {
            self.log_layout_events(events)
        });
        if let Ok(outcome) = &outcome {
            self.own_reopened(requester, &outcome.returned);
            self.own_transferred(requester, &outcome.transferred);
        }
        self.settle_surfaces();
        self.report(Vec::new());
        outcome
    }

    pub(crate) fn start_in_surface(
        &self,
        surface: paneflow_layout::SurfaceId,
        session: &paneflow_config::schema::SessionId,
        start: &mut dyn FnMut() -> Result<paneflow_host::SessionSummary, paneflow_host::HostError>,
    ) -> Result<paneflow_host::SessionSummary, paneflow_host::HostError> {
        let started = self
            .layout
            .start_in_surface(surface, session, start, &|events| {
                self.log_layout_events(events);
            });
        self.report(Vec::new());
        started
    }

    fn own_reopened<'a>(
        &self,
        requester: Requester<'_>,
        returned: impl IntoIterator<Item = &'a crate::layout_authority::Returned>,
    ) {
        let sessions: Vec<_> = returned
            .into_iter()
            .flat_map(|back| back.sessions.iter().cloned())
            .collect();
        let client = requester
            .client
            .and_then(|connection| Some((self.client_of(connection)?, connection)));
        if let Some((client, connection)) = client
            && !sessions.is_empty()
        {
            self.core
                .host()
                .terminals_reopened(&client, &self.principal_of(connection), &sessions);
        }
    }

    fn own_transferred(
        &self,
        requester: Requester<'_>,
        sessions: &[paneflow_config::schema::SessionId],
    ) {
        if sessions.is_empty() {
            return;
        }
        let mover = requester
            .client
            .and_then(|connection| Some((self.client_of(connection)?, connection)))
            .map(|(client, connection)| (client, self.principal_of(connection)));
        let mover = mover
            .as_ref()
            .map(|(client, principal)| (client.as_str(), principal));
        self.core.host().terminals_transferred(mover, sessions);
    }

    pub(crate) fn apply_layout_batch(
        self: &Arc<Self>,
        requester: Requester<'_>,
        ops: Vec<Value>,
    ) -> Result<crate::layout_authority::BatchOutcome, ServeError> {
        let visited = self.visited_by(requester.client);
        let requester = Requester {
            visited: &visited,
            ..requester
        };
        let mut outcome = self
            .layout
            .apply_batch(requester, ops, &|events| self.log_layout_events(events));
        if let Ok(outcome) = &mut outcome {
            self.own_reopened(requester, &outcome.returned);
            if !outcome.transferred.is_empty() {
                self.own_transferred(requester, &outcome.transferred);
                for (workspace, revision) in &mut outcome.revisions {
                    if let Ok(id) = workspace.parse() {
                        *revision = self.layout.view_revision(paneflow_layout::WorkspaceId(id));
                    }
                }
            }
        }
        self.settle_surfaces();
        self.report(Vec::new());
        outcome
    }

    pub(crate) fn log_layout_events(&self, events: &[PublishedEvent]) {
        self.append_layout_events(events.to_vec());
    }

    pub fn identity_value(&self) -> Value {
        serde_json::to_value(&self.identity).unwrap_or_else(|_| json!({}))
    }

    pub fn append_layout_events(&self, events: Vec<PublishedEvent>) -> Vec<u64> {
        if events.is_empty() {
            return Vec::new();
        }
        self.events.append_all(events)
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

    pub fn broadcast_snapshot_if_changed(&self, sessions: Vec<AgentRow>) -> bool {
        let digest = SnapshotDigest::of(&sessions.iter().map(|row| json!(row)).collect::<Vec<_>>());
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
        self.bus.broadcast(&json!(SnapshotNotice::new(sessions)));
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

    pub fn publish(&self, projection: &crate::state::Projection) {
        let frame = projection.to_frame();
        self.bus.broadcast(&json!(frame));
        self.report(vec![SessionReport {
            session: frame.session.clone(),
            data: EventData::AgentProjection(Box::new(frame)),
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
        closing, config, events, layout, navigation, prompt, surface, surface_type, system, worker,
        workspace,
    };

    use crate::surface_types::methods as surface_methods;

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
        .ready::<config::GetClientKeymap>(|worker, call| {
            worker
                .config
                .client_keymap(worker, &call.params, call.connection)
                .and_then(to_value)
        })
        .ready::<config::ListKeymap>(|worker, _| to_value(worker.config.keymap()))
        .ready::<paneflow_api::methods::session::Reconnect>(|worker, call| {
            crate::ssh_reconnect::reconnect(worker, call.connection, &call.params.session)
        })
        .ready::<prompt::Request>(|worker, call| {
            worker
                .request_prompt(call.params, &call.authority.principal, call.connection)
                .and_then(to_value)
        })
        .ready::<prompt::Wait>(|worker, call| {
            worker
                .prompts
                .wait(
                    call.params.id,
                    call.params.wait_ms,
                    &Caller {
                        principal: &call.authority.principal,
                        connection: call.connection,
                    },
                )
                .and_then(to_value)
        })
        .ready::<prompt::ReplyTo>(|worker, call| {
            let answering_client = worker.control_client_of(call.connection);
            worker
                .prompts
                .reply(
                    call.params,
                    &Caller {
                        principal: &call.authority.principal,
                        connection: call.connection,
                    },
                    answering_client,
                )
                .and_then(to_value)
        })
        .stream::<prompt::Follow>()
        .ready::<layout::ViewMethod>(|worker, call| {
            to_value(worker.layout.view(call.params.unless_revision))
        })
        .ready::<layout::Attach>(|worker, call| {
            let attached = worker.layout.attach(call.connection, call.params.client);
            worker.settle_surfaces();
            to_value(attached)
        })
        .ready::<layout::LeaseIds>(|worker, call| {
            worker.layout.lease(call.connection).and_then(to_value)
        })
        .ready::<layout::Apply>(|worker, call| {
            let requester = Requester {
                connection: call.connection,
                authority: Some(call.authority),
                client: call.authority.client,
                visited: &[],
                guards: &call.params.guards,
            };
            if let Some(ops) = call.params.ops {
                if call.params.op.is_some() || call.params.ids_from.is_some() {
                    return Err(ServeError::invalid_params(
                        "ops is exclusive with op and ids_from",
                    ));
                }
                let ops: Vec<Value> = ops
                    .into_iter()
                    .map(|op| serde_json::Value::Object(op.0))
                    .collect();
                for op in &ops {
                    call.authority.refuse_launching_op(op)?;
                }
                let outcome = worker.apply_layout_batch(requester, ops)?;
                for (created, typed) in outcome.to_type {
                    crate::typing::type_when_settled(worker.core.clone(), created, typed);
                }
                if let Some(error) = outcome.launch_error {
                    return Err(error);
                }
                return to_value(paneflow_api::methods::layout::AppliedOp {
                    revision: worker.layout.revision(),
                    events: outcome.events,
                    revisions: Some(outcome.revisions),
                    ids: Some(outcome.ids),
                    results: outcome.results,
                });
            }
            if !call.params.guards.is_empty() {
                return Err(ServeError::invalid_params("guards require ops"));
            }
            let Some(op) = call.params.op else {
                return Err(ServeError::invalid_params("layout.apply needs op or ops"));
            };
            let op = serde_json::Value::Object(op.0);
            call.authority.refuse_launching_op(&op)?;
            let outcome = worker.apply_layout_op(requester, op, call.params.ids_from)?;
            match outcome.launch_error {
                Some(error) => Err(error),
                None => to_value(outcome.applied),
            }
        })
        .ready::<workspace::View>(|worker, call| {
            let (view, events) = worker.layout.workspace_view(call.params.workspace_id);
            worker.append_layout_events(events);
            worker.settle_surfaces();
            to_value(view.ok_or_else(|| workspace_not_found(call.params.workspace_id))?)
        })
        .ready::<surface_type::ListTypes>(surface_methods::list)
        .asynchronous::<surface_type::Create>(surface_methods::create)
        .asynchronous::<surface_type::OpenItems>(crate::surface_types::file_open::open)
        .asynchronous::<surface_type::CallSurface>(surface_methods::call)
        .ready::<surface_type::DescribeSurface>(surface_methods::describe)
        .ready::<surface_type::ListSurfaceActions>(surface_methods::actions)
        .ready::<surface_type::DetachSurface>(surface_methods::detach)
        .ready::<surface_type::PlaceSurface>(surface_methods::place)
        .ready::<surface_type::ListWorkspaceSurfaces>(surface_methods::list_of_workspace)
        .ready::<closing::CloseSurface>(crate::structural::surface_close)
        .ready::<closing::UndoClose>(crate::structural::undo_close)
        .ready::<navigation::Reverse>(crate::navigation::reverse)
        .ready::<navigation::FocusToward>(crate::navigation::focus_toward)
        .ready::<navigation::FocusNextPane>(crate::navigation::focus_next_pane)
        .ready::<navigation::FocusPreviousPane>(crate::navigation::focus_previous_pane)
        .ready::<navigation::FocusNextTab>(crate::navigation::focus_next_tab)
        .ready::<navigation::FocusPreviousTab>(crate::navigation::focus_previous_tab)
        .ready::<navigation::FocusTab>(crate::navigation::focus_tab)
        .asynchronous::<surface::Split>(crate::structural::surface_split)
        .ready::<surface::Rename>(crate::structural::surface_rename)
        .ready::<surface::Focus>(crate::structural::surface_focus)
        .asynchronous::<workspace::Create>(crate::structural::workspace_create)
        .asynchronous::<workspace::Up>(crate::structural::workspace_up)
        .ready::<workspace::Select>(crate::structural::workspace_select)
        .ready::<workspace::Close>(crate::structural::workspace_close)
        .ready::<workspace::RestoreLayout>(crate::structural::workspace_restore_layout)
        .ready::<layout::Launch>(|worker, call| {
            let launched = worker.layout.launch(call.connection, call.params)?;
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
        .ready::<layout::HoldLayer>(|worker, call| {
            let held = worker
                .layout
                .hold_layer(call.connection, &call.params, &|events| {
                    worker.log_layout_events(events);
                })?;
            to_value(held)
        })
        .ready::<layout::Adopt>(|worker, call| {
            let (adopted, events) =
                worker
                    .layout
                    .adopt(call.connection, call.params.view, call.params.acknowledged)?;
            worker.append_layout_events(events);
            worker.layout.follow_moved_terminals();
            worker.settle_surfaces();
            to_value(adopted)
        })
        .inline::<system::Describe>(|_, call| registry()?.describe(call.params.method.as_deref()))
        .inline::<system::WhoAmI>(|worker, call| {
            Ok(worker.principal_of(call.connection).whoami_value())
        })
}

pub(crate) fn workspace_not_found(workspace_id: u64) -> ServeError {
    ServeError {
        code: paneflow_host::worker_lane::ERR_NOT_FOUND,
        message: format!("workspace {workspace_id} is not in the server's layout"),
        data: Some(json!({"reason": "not_found"})),
    }
}

pub(crate) fn to_value(value: impl serde::Serialize) -> Result<Value, ServeError> {
    serde_json::to_value(value).map_err(|error| ServeError {
        code: crate::protocol::ERR_INTERNAL,
        message: format!("the reply cannot be encoded: {error}"),
        data: None,
    })
}
