use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use super::{LayoutLink, RemoteHost, RemoteHosts};
use crate::app::wake::AppWake;
use crate::port_forward::{Address, PortForward, Route, Stage, Target};

static STARTED: AtomicU64 = AtomicU64::new(0);

struct Forward {
    id: u64,
    forward: PortForward,
    seen: Stage,
    opening: Option<Address>,
}

impl Forward {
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
    Ready { port: u16 },
    Opened { page: String },
    Failed { target: Target, reason: String },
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

    fn read(&mut self, news: &mut Vec<ForwardNews>) -> bool {
        let mut changed = false;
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
                    if was_starting {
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
                    news.push(ForwardNews::Failed { target, reason });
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
        let running = item
            .forwards
            .started
            .iter_mut()
            .find(|running| *running.forward.target() == address.target);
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
            ),
            seen: Stage::Starting,
            opening: opens.then_some(address),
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
