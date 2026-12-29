use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paneflow_api::methods::availability::Availability;
use paneflow_api::methods::clients::ConnectionState;
use paneflow_api::methods::config::{ConfigProblem, Severity};
use paneflow_api::methods::events::{EventData, EventIds, PluginsChanged};
use paneflow_api::methods::host::{ServerPluginError, ServerPluginStatus};
use paneflow_host::worker_lane::PluginNotice;
use paneflow_layout::SurfaceId;
use paneflow_plugin::protocol::{BlockNotice, ConnectionState as PluginConnection};
use paneflow_script::plugins::Declaration;
use paneflow_wire::{ApiError, ErrorCode};

use crate::server::Worker;
use crate::surface_types::Outage;

use super::control::{Connection, Failure, StartFailure};
use super::{launch, plugin_text};

const TEN_MINUTES: Duration = Duration::from_secs(600);
const HEALTHY_RUN: Duration = Duration::from_secs(60);
const WARN_AT: Duration = Duration::from_secs(5);
const RESTART_AT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(200);
const MAX_NOTICES: usize = 256;

type Blocks = Arc<Mutex<BTreeSet<String>>>;

#[derive(Default)]
struct Budget {
    crashes: VecDeque<Instant>,
    delay: u32,
}

impl Budget {
    fn crash(&mut self, now: Instant, started: Instant) -> Option<Duration> {
        if now.saturating_duration_since(started) >= HEALTHY_RUN {
            self.delay = 0;
        }
        prune(&mut self.crashes, now);
        self.crashes.push_back(now);
        self.delay = self.delay.saturating_add(1);
        (self.crashes.len() <= 5)
            .then(|| Duration::from_secs((1 << (self.delay - 1).min(6)).min(60)))
    }
}

fn prune(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= TEN_MINUTES)
    {
        times.pop_front();
    }
}

struct Entry {
    declaration: Declaration,
    status: ServerPluginStatus,
    link: Option<Arc<Connection>>,
    launched_at: Instant,
    has_run: bool,
    retry: Option<Instant>,
    budget: Budget,
    strikes: BTreeMap<String, VecDeque<Instant>>,
    warned: BTreeSet<String>,
    blocked: Blocks,
    program_stamp: Option<(SystemTime, u64)>,
    attempted_program_stamp: Option<(SystemTime, u64)>,
    replacing_program_stamp: Option<(SystemTime, u64)>,
    observed_lua_stamp: Option<(SystemTime, u64)>,
    next_file_check: Instant,
}

impl Entry {
    fn new(declaration: Declaration) -> Self {
        Self {
            status: ServerPluginStatus {
                name: declaration.name.clone(),
                availability: None,
                pid: None,
                version: None,
                restarts: 0,
                last_error: None,
                creators: Vec::new(),
                update_pending: false,
            },
            declaration,
            link: None,
            launched_at: Instant::now(),
            has_run: false,
            retry: None,
            budget: Budget::default(),
            strikes: BTreeMap::new(),
            warned: BTreeSet::new(),
            blocked: Arc::default(),
            program_stamp: None,
            attempted_program_stamp: None,
            replacing_program_stamp: None,
            observed_lua_stamp: None,
            next_file_check: Instant::now(),
        }
    }

    fn strike(&mut self, block: &str, now: Instant) -> bool {
        let times = self.strikes.entry(block.to_string()).or_default();
        prune(times, now);
        times.push_back(now);
        times.len() >= 3
    }
}

fn stamp(declaration: &Declaration) -> Option<(SystemTime, u64)> {
    let path = declaration
        .lua_source
        .as_ref()
        .unwrap_or(&declaration.program);
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn same(a: &Declaration, b: &Declaration) -> bool {
    a.program == b.program
        && a.args == b.args
        && a.env == b.env
        && a.settings == b.settings
        && a.enabled == b.enabled
        && a.lua_source == b.lua_source
        && a.invoke_actions == b.invoke_actions
        && a.invoke_creator_actions == b.invoke_creator_actions
        && a.invoke_creator_methods == b.invoke_creator_methods
        && a.subscribe_renames == b.subscribe_renames
        && a.describe_own_surface == b.describe_own_surface
}

fn trace(message: String, plugin_message: Option<String>) -> ServerPluginError {
    ServerPluginError {
        message,
        at: paneflow_api::time::rfc3339(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        ),
        plugin_message: plugin_message.as_deref().and_then(plugin_text),
    }
}

fn crash_outage(delay: Option<Duration>) -> Outage {
    let (reason, message) = if delay.is_some() {
        ("plugin_crashed", "The plugin crashed.")
    } else {
        ("plugin_failed", "The plugin could not start.")
    };
    Outage {
        reason: reason.into(),
        message: message.into(),
        retry_at: delay.map(|delay| SystemTime::now() + delay),
    }
}

fn crash_error(summary: &str, delay: Option<Duration>) -> ServerPluginError {
    let given_up = if delay.is_some() {
        ""
    } else {
        ", and the server stopped trying after too many failures in a row"
    };
    let summary = summary.trim_end_matches('.');
    trace(format!("{summary}{given_up}."), None)
}

#[derive(Default)]
pub(crate) struct Plugins {
    entries: Mutex<BTreeMap<String, Entry>>,
    starting: Mutex<BTreeMap<String, Arc<Connection>>>,
    notices: Mutex<VecDeque<PluginNotice>>,
    transition: Mutex<()>,
    generation: AtomicU64,
}

impl Plugins {
    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn starting(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Connection>>> {
        self.starting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> (u64, Vec<ServerPluginStatus>) {
        let entries = self.entries();
        let rows = entries.values().map(|entry| entry.status.clone()).collect();
        (self.generation.load(Ordering::Acquire), rows)
    }

    fn changed(&self, worker: &Worker) {
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        worker.events.append(
            EventIds::default(),
            &EventData::PluginsChanged(PluginsChanged { generation }),
        );
    }

    pub fn notice(&self, notice: PluginNotice) {
        let mut notices = self.notices.lock().unwrap_or_else(PoisonError::into_inner);
        if notices.len() < MAX_NOTICES {
            notices.push_back(notice);
        }
    }

    fn deliver_notice(
        &self,
        worker: &Worker,
        notice: PluginNotice,
        owner_reasons: &mut BTreeMap<u64, (Option<String>, String)>,
    ) {
        let (workspace, body) = match notice {
            PluginNotice::OwnerChanged {
                surface,
                owner,
                reason,
            } => {
                owner_reasons.insert(surface, (owner, reason));
                return;
            }
            PluginNotice::ClientConnected {
                workspace,
                client_id,
            } => (workspace, BlockNotice::ClientConnected { client_id }),
            PluginNotice::ClientDisconnected {
                workspace,
                client_id,
            } => (workspace, BlockNotice::ClientDisconnected { client_id }),
            PluginNotice::ClientConnectionChanged {
                workspace,
                client_id,
                state,
            } => (
                workspace,
                BlockNotice::ClientConnectionChanged {
                    client_id,
                    connection_state: match state {
                        ConnectionState::Connected => PluginConnection::Connected,
                        ConnectionState::Lost => PluginConnection::Lost,
                    },
                },
            ),
        };
        let links: Vec<_> = self
            .entries()
            .values()
            .filter_map(|entry| entry.link.clone())
            .collect();
        let layout = worker.layout.current_state();
        for link in links {
            for block in link.blocks() {
                if workspace.is_none_or(|workspace| {
                    block
                        .parse()
                        .ok()
                        .and_then(|id| layout.workspace_of_surface(SurfaceId(id)))
                        .is_some_and(|shown| shown.id.get() == workspace)
                }) {
                    link.notice(&block, &body);
                }
            }
        }
    }

    fn reconcile_owners(
        worker: &Worker,
        links: &[(String, Arc<Connection>)],
        reasons: &BTreeMap<u64, (Option<String>, String)>,
    ) {
        let blocks: Vec<_> = links
            .iter()
            .filter(|(_, connection)| connection.supports_data_protocol())
            .flat_map(|(_, connection)| {
                connection.blocks().into_iter().filter_map(move |block| {
                    Some((SurfaceId(block.parse().ok()?), block, connection))
                })
            })
            .collect();
        if blocks.is_empty() {
            return;
        }
        let owners = worker
            .layout
            .owners_of_surfaces(blocks.iter().map(|(surface, ..)| *surface));
        for (surface, block, connection) in blocks {
            let owner = owners.get(&surface).cloned();
            let reason = reasons
                .get(&surface.get())
                .filter(|(known, _)| *known == owner)
                .map_or("synchronized", |(_, reason)| reason.as_str());
            connection.owner(&block, owner, reason);
        }
    }

    pub fn watch(worker: &Arc<Worker>) {
        let weak = Arc::downgrade(worker);
        let watched = std::thread::Builder::new()
            .name("paneflow-plugins".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(POLL);
                    let Some(worker) = weak.upgrade() else { return };
                    if worker.shutdown.load(Ordering::Acquire) {
                        return;
                    }
                    worker.plugins.tick(&worker);
                }
            });
        if let Err(error) = watched {
            log::warn!("paneflow-serve: cannot start the plugin monitor: {error}");
        }
    }

    pub fn declare(
        &self,
        worker: &Arc<Worker>,
        declarations: Vec<Declaration>,
        keep_missing: bool,
    ) -> Vec<ConfigProblem> {
        let _turn = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut problems = Vec::new();
        let names: BTreeSet<_> = declarations
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        if !keep_missing {
            let removed: Vec<_> = self
                .entries()
                .keys()
                .filter(|name| !names.contains(*name))
                .cloned()
                .collect();
            for name in removed {
                self.retire(worker, &name);
            }
        }
        for declaration in declarations {
            if worker.shutdown.load(Ordering::Acquire) {
                break;
            }
            let name = &declaration.name;
            if let Some(entry) = self.entries().get_mut(name) {
                if same(&entry.declaration, &declaration) {
                    entry.declaration.auto_update = declaration.auto_update;
                    if entry.link.is_some() || !declaration.enabled {
                        continue;
                    }
                }
                if !declaration.subscribe_renames && entry.declaration.subscribe_renames {
                    entry.declaration.subscribe_renames = false;
                    if let Some(link) = &entry.link {
                        link.revoke_renames();
                    }
                }
                if !declaration.describe_own_surface && entry.declaration.describe_own_surface {
                    entry.declaration.describe_own_surface = false;
                    if let Some(link) = &entry.link {
                        link.revoke_own_surface();
                    }
                }
                let methods = &mut entry.declaration.invoke_creator_methods;
                let previous = methods.len();
                methods.retain(|name| declaration.invoke_creator_methods.contains(name));
                if methods.len() != previous
                    && let Some(link) = &entry.link
                {
                    link.restrict_creator_methods(methods);
                }
            }
            if !declaration.enabled {
                self.retire(worker, name);
                let mut entry = Entry::new(declaration);
                entry.status.availability = Some(Availability::unavailable(
                    "plugin_disabled",
                    "The plugin is disabled in the configuration.",
                ));
                self.entries().insert(entry.status.name.clone(), entry);
                self.changed(worker);
                continue;
            }
            if let Err(error) = self.start(worker, declaration.clone(), true) {
                let message = format!("{}: plugin {name}: {error}", declaration.source);
                problems.push(paneflow_script::config::problem_from_message(
                    Severity::Warning,
                    &message,
                ));
            }
        }
        problems
    }

    fn retire(&self, worker: &Arc<Worker>, name: &str) {
        let old = self.entries().remove(name);
        if let Some(old) = old {
            let _ = worker.replace_plugin_surface_types(name, Vec::new(), |_| Ok(()));
            if let Some(link) = old.link {
                link.stop();
            }
            self.changed(worker);
        }
    }

    fn start(
        &self,
        worker: &Arc<Worker>,
        declaration: Declaration,
        reset: bool,
    ) -> Result<(), String> {
        let name = &declaration.name;
        let lua_stamp = declaration
            .lua_source
            .is_some()
            .then(|| stamp(&declaration));
        let program_stamp = stamp(&declaration);
        let blocked = self
            .entries()
            .get(name)
            .filter(|_| !reset)
            .map_or_else(Arc::default, |entry| Arc::clone(&entry.blocked));
        {
            let mut rows = self.entries();
            let entry = rows
                .entry(name.clone())
                .or_insert_with(|| Entry::new(declaration.clone()));
            if let Some(stamp) = lua_stamp {
                entry.observed_lua_stamp = stamp;
            }
            if entry.link.is_none() {
                let mut starting = Availability::starting();
                starting.reason = "plugin_starting".into();
                starting.message = Some(format!("The plugin {name} is starting."));
                entry.status.availability = Some(starting);
                entry.retry = None;
            }
        }
        let starting_types = self
            .entries()
            .get(name)
            .filter(|entry| entry.link.is_none())
            .map_or_else(Vec::new, |entry| entry.status.creators.clone());
        for creator in starting_types {
            let _ = worker.withdraw_surface_type(
                &creator,
                Outage {
                    reason: "plugin_starting".into(),
                    message: format!("The plugin {name} is starting."),
                    retry_at: None,
                },
            );
        }
        self.changed(worker);
        let unblocked = Arc::clone(&blocked);
        let result = launch(
            worker,
            &declaration,
            |link| {
                let mut starting = self.starting();
                if worker.shutdown.load(Ordering::Acquire) {
                    return Err("the server stopped while the plugin started".into());
                }
                starting.insert(name.clone(), Arc::clone(link));
                Ok(())
            },
            Arc::clone(&blocked),
        )
        .and_then(|loaded| {
            if worker.shutdown.load(Ordering::Acquire) {
                return Err("the server stopped while the plugin started".into());
            }
            if let Some(failure) = loaded.connection.failure() {
                return Err(failure.into());
            }
            let mut old = None;
            worker.replace_plugin_surface_types(name, loaded.drivers, |names| {
                let mut rows = self.entries();
                if worker.shutdown.load(Ordering::Acquire) {
                    return Err("the server stopped while the plugin started".into());
                }
                let entry = rows
                    .entry(name.clone())
                    .or_insert_with(|| Entry::new(declaration.clone()));
                entry.status.pid = loaded.connection.pid();
                old = entry.link.replace(loaded.connection);
                entry.status.restarts += u64::from(entry.has_run);
                entry.has_run = true;
                entry.status.version = loaded.version;
                entry.status.creators = names;
                entry.status.availability = None;
                entry.status.update_pending = false;
                entry.retry = None;
                entry.launched_at = Instant::now();
                entry.program_stamp = stamp(&declaration);
                entry.attempted_program_stamp = None;
                entry.observed_lua_stamp = lua_stamp.flatten();
                entry.declaration = declaration.clone();
                entry.warned.clear();
                if reset {
                    entry.budget = Budget::default();
                    entry.strikes.clear();
                    entry.blocked = blocked;
                }
                Ok(())
            })?;
            Ok(old)
        });
        let starting = self.starting().remove(name);
        match result {
            Ok(old) => {
                if let Some(old) = old {
                    old.stop();
                }
                self.changed(worker);
                Ok(())
            }
            Err(error) => {
                if let Some(starting) = starting {
                    starting.cancel_start();
                }
                let told = error.to_string();
                log::warn!("paneflow-serve: plugin {name}: {told}");
                let mut outage = Outage {
                    reason: "plugin_failed".into(),
                    message: "The plugin could not start.".into(),
                    retry_at: None,
                };
                let names = {
                    let mut rows = self.entries();
                    let entry = rows
                        .entry(name.clone())
                        .or_insert_with(|| Entry::new(declaration.clone()));
                    if entry.link.is_some() {
                        entry.status.last_error = Some(trace(error.summary(), error.said()));
                        Vec::new()
                    } else {
                        entry.retry = None;
                        entry.declaration = declaration;
                        entry.program_stamp = program_stamp;
                        entry.status.last_error = Some(if error.is_tried_again() {
                            if reset {
                                entry.budget = Budget::default();
                                entry.strikes.clear();
                                entry.blocked = unblocked;
                            }
                            let now = Instant::now();
                            let delay = entry.budget.crash(now, now);
                            entry.retry = delay.map(|delay| now + delay);
                            outage = crash_outage(delay);
                            crash_error(&error.summary(), delay)
                        } else {
                            trace(error.summary(), error.said())
                        });
                        entry.status.availability = Some(outage.clone().into());
                        entry.status.creators.clone()
                    }
                };
                for creator in names {
                    let _ = worker.withdraw_surface_type(&creator, outage.clone());
                }
                self.changed(worker);
                Err(told)
            }
        }
    }

    pub fn restart(&self, worker: &Arc<Worker>, name: &str) -> Result<(), ApiError> {
        let _turn = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let declaration = self
            .entries()
            .get(name)
            .map(|entry| entry.declaration.clone())
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No plugin has that name."))?;
        if !declaration.enabled {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The plugin is disabled in the configuration.",
            ));
        }
        self.start(worker, declaration, true)
            .map_err(|error| ApiError::new(ErrorCode::Conflict, error))
    }

    fn failed(&self, worker: &Arc<Worker>, name: &str, failure: Failure) {
        let now = Instant::now();
        let (names, outage) = {
            let mut rows = self.entries();
            let Some(entry) = rows.get_mut(name) else {
                return;
            };
            let delay = if matches!(failure, Failure::Left(_)) {
                None
            } else {
                entry.budget.crash(now, entry.launched_at)
            };
            entry.retry = delay.map(|delay| now + delay);
            let (outage, last_error) = match failure {
                Failure::Left(said) => {
                    let message = "The plugin stopped.".to_string();
                    let outage = Outage {
                        reason: "plugin_stopped".into(),
                        message: message.clone(),
                        retry_at: None,
                    };
                    (outage, trace(message, Some(said)))
                }
                Failure::Crashed(ended) => {
                    let summary = StartFailure::Crashed(ended).summary();
                    (crash_outage(delay), crash_error(&summary, delay))
                }
                Failure::Broken(detail) => {
                    let mut outage = crash_outage(delay);
                    outage.message.clone_from(&detail);
                    (outage, trace(detail, None))
                }
            };
            entry.link = None;
            entry.status.pid = None;
            entry.status.availability = Some(outage.clone().into());
            entry.status.last_error = Some(last_error);
            (entry.status.creators.clone(), outage)
        };
        for creator in names {
            let _ = worker.withdraw_surface_type(&creator, outage.clone());
        }
        self.changed(worker);
    }

    fn tick(&self, worker: &Arc<Worker>) {
        let Ok(_turn) = self.transition.try_lock() else {
            return;
        };
        let now = Instant::now();
        let notices =
            std::mem::take(&mut *self.notices.lock().unwrap_or_else(PoisonError::into_inner));
        let mut reasons = BTreeMap::new();
        for notice in notices {
            self.deliver_notice(worker, notice, &mut reasons);
        }
        let mut replaced = self.changed_lua_sources(now);
        replaced.extend(self.replaced_programs_of_stopped_plugins(now));
        for declaration in replaced {
            if worker.shutdown.load(Ordering::Acquire) {
                return;
            }
            let _ = self.start(worker, declaration, true);
        }
        let active: Vec<_> = self
            .entries()
            .iter()
            .filter_map(|(name, entry)| Some((name.clone(), Arc::clone(entry.link.as_ref()?))))
            .collect();
        Self::reconcile_owners(worker, &active, &reasons);
        for (name, link) in active {
            if let Some(failure) = link.failure() {
                self.failed(worker, &name, failure);
                continue;
            }
            link.deliver_renames();
            if !self.health(worker, &name, &link, now) {
                let (changed, update) = self.check_program(&name, now, link.is_idle());
                if changed {
                    self.changed(worker);
                }
                if let Some(update) = update {
                    if worker.shutdown.load(Ordering::Acquire) {
                        return;
                    }
                    let _ = self.start(worker, update, false);
                } else {
                    link.ping(now);
                }
            }
        }
        let due: Vec<_> = self
            .entries()
            .values()
            .filter(|entry| entry.retry.is_some_and(|retry| retry <= now))
            .map(|entry| entry.declaration.clone())
            .collect();
        for declaration in due {
            if worker.shutdown.load(Ordering::Acquire) {
                return;
            }
            let _ = self.start(worker, declaration, false);
        }
    }

    fn check_program(&self, name: &str, now: Instant, idle: bool) -> (bool, Option<Declaration>) {
        let declaration = {
            let mut rows = self.entries();
            let Some(entry) = rows.get_mut(name) else {
                return (false, None);
            };
            if entry.declaration.lua_source.is_some() || now < entry.next_file_check {
                return (false, None);
            }
            entry.next_file_check = now + Duration::from_secs(1);
            entry.declaration.clone()
        };
        let current = stamp(&declaration);
        let mut rows = self.entries();
        let Some(entry) = rows.get_mut(name) else {
            return (false, None);
        };
        let updated = entry.program_stamp != current;
        let changed = std::mem::replace(&mut entry.status.update_pending, updated) != updated;
        let update = (updated
            && current.is_some()
            && current != entry.attempted_program_stamp
            && (idle || declaration.auto_update))
            .then(|| {
                entry.attempted_program_stamp = current;
                declaration
            });
        (changed, update)
    }

    fn replaced_programs_of_stopped_plugins(&self, now: Instant) -> Vec<Declaration> {
        let stopped: Vec<_> = self
            .entries()
            .values_mut()
            .filter(|entry| {
                entry.link.is_none()
                    && entry.declaration.enabled
                    && entry.declaration.lua_source.is_none()
                    && now >= entry.next_file_check
            })
            .map(|entry| {
                entry.next_file_check = now + Duration::from_secs(1);
                entry.declaration.clone()
            })
            .collect();
        stopped
            .into_iter()
            .filter(|declaration| {
                let current = stamp(declaration);
                let mut rows = self.entries();
                let Some(entry) = rows.get_mut(&declaration.name) else {
                    return false;
                };
                let replacing = current.filter(|_| current != entry.program_stamp);
                let seen_before = std::mem::replace(&mut entry.replacing_program_stamp, replacing);
                replacing.is_some() && replacing == seen_before
            })
            .collect()
    }

    fn changed_lua_sources(&self, now: Instant) -> Vec<Declaration> {
        let candidates: Vec<_> = self
            .entries()
            .values_mut()
            .filter(|entry| {
                entry.declaration.enabled
                    && entry.declaration.lua_source.is_some()
                    && now >= entry.next_file_check
            })
            .map(|entry| {
                entry.next_file_check = now + Duration::from_secs(1);
                (entry.declaration.clone(), entry.observed_lua_stamp)
            })
            .collect();
        candidates
            .into_iter()
            .filter_map(|(declaration, previous)| {
                (stamp(&declaration) != previous).then_some(declaration)
            })
            .collect()
    }

    fn health(&self, worker: &Arc<Worker>, name: &str, link: &Connection, now: Instant) -> bool {
        for (block, detail) in link.take_faults() {
            if let Some(entry) = self.entries().get_mut(name) {
                entry
                    .blocked
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(block.clone());
                entry.status.last_error = Some(trace(
                    format!("A surface of {name} failed."),
                    Some(detail.clone()),
                ));
            }
            if let Ok(surface) = block.parse() {
                worker.plugin_surface_fault(surface, detail);
            }
            self.changed(worker);
        }
        let stalls = link.stalls();
        let (warning, restart, stopped) = {
            let mut rows = self.entries();
            let Some(entry) = rows.get_mut(name) else {
                return false;
            };
            let warning: BTreeSet<_> = stalls
                .iter()
                .filter(|(_, age)| **age >= WARN_AT)
                .map(|(id, _)| id.clone())
                .collect();
            let noticed: Vec<_> = entry
                .warned
                .symmetric_difference(&warning)
                .map(|id| (id.clone(), warning.contains(id)))
                .collect();
            entry.warned = warning;
            let restarting: Vec<_> = stalls
                .iter()
                .filter(|(_, age)| **age >= RESTART_AT)
                .map(|(id, _)| id.clone())
                .collect();
            let mut stopped = Vec::new();
            for block in &restarting {
                if entry.strike(block, now) {
                    entry
                        .blocked
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(block.clone());
                    stopped.push(block.clone());
                }
            }
            (noticed, !restarting.is_empty(), stopped)
        };
        for (block, slow) in warning {
            if let Ok(surface) = block.parse() {
                worker.plugin_surface_slow(surface, slow);
            }
        }
        for block in stopped {
            if let Ok(surface) = block.parse() {
                worker.plugin_surface_fault(
                    surface,
                    "The plugin had to restart three times for this surface.".into(),
                );
            }
        }
        if restart {
            link.interrupt("A surface stopped answering its plugin calls.".into());
        }
        !stalls.is_empty()
    }

    pub fn stop(&self) {
        for (_, link) in std::mem::take(&mut *self.starting()) {
            link.cancel_start();
        }
        let rows = std::mem::take(&mut *self.entries());
        std::thread::scope(|scope| {
            for (_, entry) in rows {
                if let Some(link) = entry.link {
                    scope.spawn(move || link.stop());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sixth_crash_in_the_window_stops_retries() {
        let start = Instant::now();
        let mut budget = Budget::default();
        for (elapsed, delay) in [(1, 1), (2, 2), (4, 4), (8, 8), (16, 16)] {
            let now = start + Duration::from_secs(elapsed);
            assert_eq!(budget.crash(now, now), Some(Duration::from_secs(delay)));
        }
        let last = start + Duration::from_secs(32);
        assert_eq!(budget.crash(last, last), None);
        let later = start + Duration::from_secs(632);
        assert_eq!(budget.crash(later, start), Some(Duration::from_secs(1)));
    }

    #[test]
    fn rapid_relaunches_are_capped_even_when_old_failures_expire() {
        let start = Instant::now();
        let mut budget = Budget {
            delay: 32,
            ..Budget::default()
        };
        assert_eq!(budget.crash(start, start), Some(Duration::from_secs(60)));
        let healthy = start + HEALTHY_RUN;
        assert_eq!(budget.crash(healthy, start), Some(Duration::from_secs(1)));
    }

    #[test]
    fn changing_the_program_marks_the_reported_status_as_update_pending() {
        let home = tempfile::tempdir().expect("temporary home");
        let program = home.path().join("counter");
        std::fs::write(&program, "old").expect("old program");
        let mut entry = Entry::new(Declaration {
            name: "counter".into(),
            program: program.clone(),
            args: Vec::new(),
            env: BTreeMap::new(),
            settings: None,
            enabled: true,
            auto_update: false,
            source: String::new(),
            lua_source: None,
            invoke_actions: Default::default(),
            invoke_creator_actions: Default::default(),
            invoke_creator_methods: Default::default(),
            subscribe_renames: false,
            describe_own_surface: false,
        });
        entry.program_stamp = stamp(&entry.declaration);
        let plugins = Plugins::default();
        plugins.entries().insert("counter".into(), entry);
        let now = Instant::now();
        assert_eq!(plugins.check_program("counter", now, false), (false, None));
        assert!(!plugins.status().1[0].update_pending);
        std::fs::write(&program, "new program").expect("new program");
        assert_eq!(
            plugins.check_program("counter", now + Duration::from_secs(1), false),
            (true, None)
        );
        assert!(plugins.status().1[0].update_pending);
    }

    #[test]
    fn only_a_third_strike_for_the_same_block_within_the_window_can_stop_it() {
        let declaration = Declaration {
            name: "counter".into(),
            program: Default::default(),
            args: Vec::new(),
            env: BTreeMap::new(),
            settings: None,
            enabled: true,
            auto_update: false,
            source: String::new(),
            lua_source: None,
            invoke_actions: Default::default(),
            invoke_creator_actions: Default::default(),
            invoke_creator_methods: Default::default(),
            subscribe_renames: false,
            describe_own_surface: false,
        };
        let mut entry = Entry::new(declaration);
        let now = Instant::now();
        assert!(!entry.strike("two", now));
        assert!(!entry.strike("one", now));
        assert!(!entry.strike("one", now + Duration::from_secs(1)));
        assert!(entry.strike("one", now + Duration::from_secs(2)));
        assert!(!entry.strike("one", now + TEN_MINUTES + Duration::from_secs(2)));
    }
}
