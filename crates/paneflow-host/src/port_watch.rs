use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::ports::{
    ListeningPort, ListeningProcess, OK, PARTIAL, TCP, TerminalPorts, UNSUPPORTED,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_peer::{HeldPort, PaneLeader, PanePorts, PortHolder, PortScanner, Thoroughness};

use crate::host::SessionHost;

mod announce;
mod describe;
mod pages;
mod schedule;

use announce::Announcements;
use pages::StoredLists;
use schedule::{Found, Schedule};

pub const PORTS_FRAME: &str = "ports";

const RECENT_LOOK: Duration = Duration::from_millis(250);

pub(crate) struct LivePane {
    pub(crate) session: SessionId,
    pub(crate) generation: SessionGeneration,
    pub(crate) leader: PaneLeader,
}

struct Signals {
    schedule: Schedule,
    process_changed: bool,
    announce_at: Option<Instant>,
    closed: bool,
}

struct Shared {
    signals: Mutex<Signals>,
    changed: Condvar,
    watcher: Mutex<Watcher>,
}

pub(crate) struct PortWatch(Arc<Shared>);

impl Drop for PortWatch {
    fn drop(&mut self) {
        self.0.signals().closed = true;
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn signals(&self) -> MutexGuard<'_, Signals> {
        self.signals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn watcher(&self) -> MutexGuard<'_, Watcher> {
        self.watcher.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for_the_next_turn(&self) -> Option<Turn> {
        let mut signals = self.signals();
        loop {
            if signals.closed {
                return None;
            }
            let now = Instant::now();
            let look_at = signals.schedule.next();
            if look_at.is_some_and(|at| at <= now) {
                if !signals.schedule.look_is_due(now) {
                    return Some(Turn::Check);
                }
                let thorough = signals.schedule.follows_a_change(now);
                let changed = std::mem::take(&mut signals.process_changed);
                return Some(Turn::Look(if thorough || changed {
                    Thoroughness::Always
                } else {
                    Thoroughness::SkipIfNothingMoved
                }));
            }
            if signals.announce_at.is_some_and(|at| at <= now) {
                signals.announce_at = None;
                return Some(Turn::Announce);
            }
            let wake_at = [look_at, signals.announce_at].into_iter().flatten().min();
            signals = match wake_at {
                Some(at) => {
                    self.changed
                        .wait_timeout(signals, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(signals)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    fn check(&self, host: &SessionHost, watcher: &mut Watcher) {
        let started = Instant::now();
        if watcher.scanner.every_held_port_is_still_open() {
            let finished = Instant::now();
            let mut signals = self.signals();
            signals.schedule.checked(finished, finished - started);
        } else {
            self.look(host, watcher, Thoroughness::Always);
        }
    }

    fn look(&self, host: &SessionHost, watcher: &mut Watcher, thoroughness: Thoroughness) {
        let live = host.live_panes();
        let started = Instant::now();
        watcher.look(&live, thoroughness, crate::manifest::now_ms());
        let finished = Instant::now();
        let mut signals = self.signals();
        let found = if watcher.lists_a_port() {
            Found::Ports
        } else if !live.is_empty() || signals.process_changed {
            Found::Nothing
        } else {
            Found::NoPane
        };
        signals.schedule.looked(finished, finished - started, found);
        drop(signals);
        self.announce(host, watcher);
    }

    fn announce(&self, host: &SessionHost, watcher: &mut Watcher) {
        let now = Instant::now();
        for (session, ports) in watcher.announcements.due(now) {
            let ports = watcher.pages.first(&session, &ports, now);
            host.announce_ports(&session, &ports);
        }
        let next = watcher.announcements.next(now);
        self.signals().announce_at = next;
        self.changed.notify_all();
    }
}

enum Turn {
    Check,
    Look(Thoroughness),
    Announce,
}

impl PortWatch {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Shared {
            signals: Mutex::new(Signals {
                schedule: Schedule::default(),
                process_changed: false,
                announce_at: None,
                closed: false,
            }),
            changed: Condvar::new(),
            watcher: Mutex::default(),
        }))
    }

    pub(crate) fn spawn(&self, host: Weak<SessionHost>) {
        let shared = Arc::clone(&self.0);
        let spawned = std::thread::Builder::new()
            .name("paneflow-host-ports".into())
            .spawn(move || {
                while let Some(turn) = shared.wait_for_the_next_turn() {
                    let Some(host) = host.upgrade() else {
                        return;
                    };
                    let mut watcher = shared.watcher();
                    match turn {
                        Turn::Look(thoroughness) => {
                            shared.look(&host, &mut watcher, thoroughness);
                        }
                        Turn::Check => shared.check(&host, &mut watcher),
                        Turn::Announce => shared.announce(&host, &mut watcher),
                    }
                    drop(watcher);
                }
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-host: cannot start the port watch: {error}");
        }
    }

    pub(crate) fn note_activity(&self) {
        self.0.signals().schedule.activity(Instant::now());
        self.0.changed.notify_all();
    }

    pub(crate) fn note_process_change(&self) {
        let mut signals = self.0.signals();
        signals.process_changed = true;
        signals.schedule.process_change(Instant::now());
        drop(signals);
        self.0.changed.notify_all();
    }

    pub(crate) fn ports_of(&self, host: &SessionHost, session: &SessionId) -> TerminalPorts {
        let mut watcher = self.0.watcher();
        let Some(generation) = host.live_generation(session) else {
            return unsupported();
        };
        let recent = watcher
            .looked_at
            .is_some_and(|at| at.elapsed() <= RECENT_LOOK)
            && watcher
                .panes
                .get(session)
                .is_some_and(|pane| pane.generation == generation);
        let thoroughness = if recent {
            Thoroughness::SkipIfNothingMoved
        } else {
            Thoroughness::Always
        };
        self.0.look(host, &mut watcher, thoroughness);
        let watcher = &mut *watcher;
        match (&watcher.failure, watcher.panes.get(session)) {
            (Some(failure), _) => failure.clone(),
            (None, Some(pane)) => {
                watcher
                    .pages
                    .first(session, &Arc::clone(&pane.ports), Instant::now())
            }
            (None, None) => unsupported(),
        }
    }

    pub(crate) fn stored(
        &self,
        session: &SessionId,
        id: &str,
        offset: usize,
    ) -> Option<TerminalPorts> {
        self.0
            .watcher()
            .pages
            .read_on(session, id, offset, Instant::now())
    }

    pub(crate) fn announced(&self) -> Vec<(SessionId, TerminalPorts)> {
        let mut watcher = self.0.watcher();
        let watcher = &mut *watcher;
        let now = Instant::now();
        watcher
            .announcements
            .last_sent()
            .map(|(session, ports)| (session.clone(), watcher.pages.first(session, ports, now)))
            .collect()
    }
}

fn without_ports(status: &str) -> TerminalPorts {
    TerminalPorts {
        status: status.to_string(),
        ..TerminalPorts::default()
    }
}

pub(crate) fn unsupported() -> TerminalPorts {
    without_ports(UNSUPPORTED)
}

struct WatchedPane {
    generation: SessionGeneration,
    ports: Arc<TerminalPorts>,
    first_seen: Vec<(HeldPort, u64)>,
    described: HashMap<PortHolder, Option<ListeningProcess>>,
}

#[derive(Default)]
struct Watcher {
    scanner: PortScanner,
    looked_at: Option<Instant>,
    failure: Option<TerminalPorts>,
    panes: BTreeMap<SessionId, WatchedPane>,
    announcements: Announcements,
    pages: StoredLists,
}

impl Watcher {
    fn lists_a_port(&self) -> bool {
        self.panes.values().any(|pane| !pane.ports.ports.is_empty())
    }

    fn look(&mut self, live: &[LivePane], thoroughness: Thoroughness, now_ms: u64) {
        self.end_the_panes_without_a_program(live);
        let leaders: Vec<PaneLeader> = live.iter().map(|pane| pane.leader.clone()).collect();
        let scanned = self.scanner.scan(&leaders, thoroughness);
        self.looked_at = Some(Instant::now());
        self.failure = scanned.as_ref().err().map(|error| match error.kind() {
            std::io::ErrorKind::Unsupported => unsupported(),
            _ => {
                log::debug!("paneflow-host: the ports cannot be read: {error}");
                without_ports(PARTIAL)
            }
        });
        for (pane, found) in live.iter().zip(scanned.unwrap_or_default()) {
            self.record(pane, &found, now_ms);
        }
    }

    fn end_the_panes_without_a_program(&mut self, live: &[LivePane]) {
        let announcements = &mut self.announcements;
        self.panes.retain(|session, _| {
            let runs = live.iter().any(|pane| pane.session == *session);
            if !runs {
                announcements.end(session, Arc::new(unsupported()));
            }
            runs
        });
    }

    fn record(&mut self, pane: &LivePane, found: &PanePorts, now_ms: u64) {
        let held = self
            .panes
            .remove(&pane.session)
            .filter(|held| held.generation == pane.generation);
        let (seen_before, mut described) = held
            .map(|held| (held.first_seen, held.described))
            .unwrap_or_default();
        let first_seen: Vec<(HeldPort, u64)> = found
            .ports
            .iter()
            .map(|port| {
                let seen = seen_before.iter().find(|(before, _)| before == port);
                (*port, seen.map_or(now_ms, |(_, seen)| *seen))
            })
            .collect();
        described.retain(|holder, _| found.ports.iter().any(|port| port.holder == Some(*holder)));
        for holder in found.ports.iter().filter_map(|port| port.holder) {
            described
                .entry(holder)
                .or_insert_with(|| describe::process(holder));
        }
        let mut processes: Vec<ListeningProcess> = described.values().flatten().cloned().collect();
        processes.sort_unstable_by_key(|process| process.pid);
        let ports = Arc::new(TerminalPorts {
            status: if found.partial { PARTIAL } else { OK }.to_string(),
            ports: first_seen
                .iter()
                .map(|(port, seen)| ListeningPort {
                    port: port.bound.port,
                    address: port.bound.address_text(),
                    protocol: TCP.to_string(),
                    first_seen_at_ms: *seen,
                    pid: port.holder.map(|holder| holder.pid),
                })
                .collect(),
            processes,
            truncated: false,
            id: None,
        });
        self.announcements
            .now_shows(&pane.session, Arc::clone(&ports));
        self.panes.insert(
            pane.session.clone(),
            WatchedPane {
                generation: pane.generation,
                ports,
                first_seen,
                described,
            },
        );
    }
}
