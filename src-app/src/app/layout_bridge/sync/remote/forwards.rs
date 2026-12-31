use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use paneflow_api::methods::events::{TERMINAL_EXITED, TERMINAL_PORTS_CHANGED};
use paneflow_api::methods::ports::TerminalPorts;
use serde_json::Value;

use super::{LayoutLink, RemoteHost, RemoteHosts};
use crate::app::wake::AppWake;
use crate::port_forward::{Address, PortForward, Route, Stage, Target};

static STARTED: AtomicU64 = AtomicU64::new(0);
const LONGEST_SIGN_IN: Duration = Duration::from_secs(15 * 60);
const AFTER_THE_SIGN_IN: Duration = Duration::from_secs(3);

struct Forward {
    id: u64,
    forward: PortForward,
    seen: Stage,
    opening: Option<Address>,
    sign_in: Option<SignIn>,
}

pub(crate) struct SignIn {
    page: Option<String>,
    pid: Option<u32>,
    session: Option<String>,
    was_listening: bool,
    until: Instant,
}

impl SignIn {
    pub(crate) fn new(page: String, pid: Option<u32>) -> Self {
        Self {
            page: Some(page),
            pid,
            session: None,
            was_listening: pid.is_some(),
            until: Instant::now() + LONGEST_SIGN_IN,
        }
    }

    pub(crate) fn into_page(self) -> Option<String> {
        self.page
    }

    fn note(&mut self, port: u16, ports: &TerminalPorts) {
        let listener = ports.ports.iter().find(|listener| {
            let is_another = self
                .pid
                .zip(listener.pid)
                .is_some_and(|(known, now)| known != now);
            listener.port == port && !is_another
        });
        if let Some(listener) = listener {
            self.pid = self.pid.or(listener.pid);
            self.was_listening = true;
        } else if self.was_listening && ports.tells_what_closed() {
            self.until = self.until.min(Instant::now() + AFTER_THE_SIGN_IN);
        }
    }
}

impl Forward {
    fn ready_at(&self) -> Option<u16> {
        match self.forward.stage() {
            Stage::Ready { port, .. } => Some(port),
            _ => None,
        }
    }

    fn page(&mut self, address: Address) -> Option<String> {
        match self.forward.stage() {
            Stage::Ready { port, .. } => Some(address.page_at(port)),
            _ => {
                self.opening = Some(address);
                None
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Forwards {
    pub(super) route: Arc<Route>,
    started: Vec<Forward>,
}

pub(crate) enum ForwardNews {
    Ready {
        port: u16,
    },
    Opened {
        page: String,
    },
    Failed {
        target: Target,
        reason: String,
    },
    SignInReady {
        port: u16,
        page: String,
    },
    SignInFailed {
        port: u16,
        reason: String,
        page: String,
    },
}

pub(crate) struct ForwardRow {
    pub(crate) id: u64,
    pub(crate) machine: String,
    pub(crate) target: Target,
    pub(crate) stage: Stage,
    pub(crate) reconnecting: bool,
}

impl ForwardRow {
    pub(crate) fn port(&self) -> Option<u16> {
        match self.stage {
            Stage::Ready { port, .. } => Some(port),
            _ => None,
        }
    }
}

impl Forwards {
    fn close_all(&mut self) -> Vec<JoinHandle<()>> {
        std::mem::take(&mut self.started)
            .into_iter()
            .filter_map(|mut item| item.forward.close())
            .collect()
    }

    pub(super) fn next_end(&self) -> Option<Instant> {
        let sign_ins = self.started.iter().filter_map(|item| item.sign_in.as_ref());
        sign_ins.map(|sign_in| sign_in.until).min()
    }

    pub(super) fn note_event(&mut self, event: &Value) {
        let Some(session) = event["session"].as_str() else {
            return;
        };
        let of_the_session = |item: &Forward| {
            item.sign_in
                .as_ref()
                .is_some_and(|sign_in| sign_in.session.as_deref() == Some(session))
        };
        if event["type"] == TERMINAL_EXITED {
            self.started.retain(|item| !of_the_session(item));
        }
        if event["type"] != TERMINAL_PORTS_CHANGED || !self.started.iter().any(of_the_session) {
            return;
        }
        let Ok(ports) = serde_json::from_value(event["payload"].clone()) else {
            return;
        };
        for item in self.started.iter_mut().filter(|item| of_the_session(item)) {
            let port = item.forward.target().port;
            if let Some(sign_in) = &mut item.sign_in {
                sign_in.note(port, &ports);
            }
        }
    }

    fn read(&mut self, news: &mut Vec<ForwardNews>) -> bool {
        let now = Instant::now();
        let started = self.started.len();
        self.started.retain(|item| {
            item.sign_in
                .as_ref()
                .is_none_or(|sign_in| sign_in.until > now)
        });
        let mut changed = self.started.len() != started;
        self.started.retain_mut(|item| {
            let stage = item.forward.stage();
            if stage == item.seen {
                return true;
            }
            changed = true;
            let was_starting = item.seen == Stage::Starting;
            item.seen = stage.clone();
            match stage {
                Stage::Starting => {}
                Stage::Ready { port, .. } => {
                    let page = item
                        .sign_in
                        .as_mut()
                        .and_then(|sign_in| sign_in.page.take());
                    if let Some(page) = page {
                        news.push(ForwardNews::SignInReady { port, page });
                    } else if was_starting {
                        if let Some(address) = item.opening.take() {
                            news.push(ForwardNews::Opened {
                                page: address.page_at(port),
                            });
                        }
                        news.push(ForwardNews::Ready { port });
                    }
                }
                Stage::Ended(reason) => {
                    let target = item.forward.target().clone();
                    let page = item
                        .sign_in
                        .as_mut()
                        .and_then(|sign_in| sign_in.page.take());
                    news.push(match page {
                        Some(page) => ForwardNews::SignInFailed {
                            port: target.port,
                            reason,
                            page,
                        },
                        None => ForwardNews::Failed { target, reason },
                    });
                    return false;
                }
            }
            true
        });
        changed
    }
}

impl RemoteHost {
    pub(super) fn end_the_forwards(&mut self) {
        let farewells = self.forwards.close_all();
        if let Some(link) = &self.sync.link {
            link.close_after(farewells);
        }
        self.forwards = Forwards::default();
    }

    pub(super) fn lead_the_forwards(&self) {
        let link = self.sync.link.as_ref().and_then(LayoutLink::control);
        self.forwards.route.lead_to(link);
    }
}

impl RemoteHosts {
    pub(crate) fn refuses_to_forward(&self, host: &str) -> Option<String> {
        let Some(item) = self.host(host).filter(|item| item.is_live()) else {
            let label = self.host(host).map_or(host, |item| &item.host.label);
            return Some(format!("{label} is not connected."));
        };
        let revision = item.control.as_ref().and_then(|link| link.revision());
        revision
            .is_none_or(|revision| revision < paneflow_api::history::TUNNEL_REVISION)
            .then(|| {
                format!(
                    "The Paneflow server on {} is too old to forward ports.",
                    item.host.label
                )
            })
    }

    pub(crate) fn forward(
        &mut self,
        host: &str,
        address: Address,
        opens: bool,
        wake: &AppWake,
    ) -> Option<String> {
        let shown = self.shown().filter(|shown| shown.host == host);
        let item = self.hosts.iter_mut().find(|item| item.host.id == host)?;
        let running = item.forwards.started.iter_mut().find(|running| {
            running.sign_in.is_none() && *running.forward.target() == address.target
        });
        if let Some(running) = running {
            return opens.then(|| running.page(address)).flatten();
        }
        item.forwards.started.push(Forward {
            id: STARTED.fetch_add(1, Ordering::Relaxed),
            forward: PortForward::start(
                address.target.clone(),
                shown.map(|shown| shown.workspace),
                Arc::clone(&item.forwards.route),
                wake.clone(),
                false,
            ),
            seen: Stage::Starting,
            opening: opens.then_some(address),
            sign_in: None,
        });
        None
    }

    pub(crate) fn forward_a_sign_in(
        &mut self,
        host: &str,
        target: Target,
        surface: Option<u64>,
        mut sign_in: SignIn,
        wake: &AppWake,
    ) -> Option<String> {
        let shown = self.shown().filter(|shown| shown.host == host);
        let item = self.hosts.iter_mut().find(|item| item.host.id == host)?;
        sign_in.session = surface.and_then(|surface| item.session_of(surface));
        let started = &mut item.forwards.started;
        let already_leads_there = started.iter().any(|running| {
            let leads_to = running.forward.target();
            running.sign_in.is_none()
                && leads_to.is_localhost()
                && leads_to.port == target.port
                && running.ready_at() == Some(target.port)
        });
        if already_leads_there {
            return sign_in.page;
        }
        let running = started
            .iter_mut()
            .find(|running| running.sign_in.is_some() && *running.forward.target() == target);
        if let Some(running) = running {
            let page = running.ready_at().and_then(|_| sign_in.page.take());
            let waiting = running.sign_in.replace(sign_in).and_then(|was| was.page);
            return page.or(waiting);
        }
        started.push(Forward {
            id: STARTED.fetch_add(1, Ordering::Relaxed),
            forward: PortForward::start(
                target,
                shown.map(|shown| shown.workspace),
                Arc::clone(&item.forwards.route),
                wake.clone(),
                true,
            ),
            seen: Stage::Starting,
            opening: None,
            sign_in: Some(sign_in),
        });
        None
    }

    pub(crate) fn page_of_forward(&mut self, id: u64, typed: Option<Address>) -> Option<String> {
        let running = self
            .hosts
            .iter_mut()
            .flat_map(|item| &mut item.forwards.started)
            .find(|running| running.id == id)?;
        let address = typed.unwrap_or_else(|| Address::from(running.forward.target().clone()));
        running.page(address)
    }

    pub(crate) fn forwards(&self, host: Option<&str>) -> Vec<ForwardRow> {
        let mut rows: Vec<ForwardRow> = self
            .hosts
            .iter()
            .filter(|item| host.is_none_or(|host| item.host.id == host))
            .flat_map(|item| {
                item.forwards.started.iter().map(|running| ForwardRow {
                    id: running.id,
                    machine: item.host.label.clone(),
                    target: running.forward.target().clone(),
                    stage: running.forward.stage(),
                    reconnecting: !item.is_live(),
                })
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.id));
        rows
    }

    pub(crate) fn close_forward(&mut self, id: u64) {
        for item in &mut self.hosts {
            item.forwards.started.retain(|running| running.id != id);
        }
    }

    pub(crate) fn close_every_forward(&mut self) -> Vec<JoinHandle<()>> {
        self.hosts
            .iter_mut()
            .flat_map(|item| item.forwards.close_all())
            .collect()
    }

    pub(super) fn read_the_forwards(&mut self) -> bool {
        self.hosts.iter_mut().fold(false, |changed, item| {
            item.forwards.read(&mut self.forward_news) | changed
        })
    }

    pub(crate) fn take_forward_news(&mut self) -> Vec<ForwardNews> {
        std::mem::take(&mut self.forward_news)
    }
}
