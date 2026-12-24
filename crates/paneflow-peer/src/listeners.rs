use std::collections::HashMap;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, Ipv6Addr};

use crate::PaneLeader;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PortHolder {
    pub started_at: u64,
    pub pid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Bound {
    pub port: u16,
    pub address: IpAddr,
    pub zone: u32,
}

impl Bound {
    pub(crate) fn new(address: IpAddr, zone: u32, port: u16) -> Self {
        let address = address.to_canonical();
        let zone = match address {
            IpAddr::V6(address) if is_link_local(address) => zone,
            _ => 0,
        };
        Self {
            port,
            address,
            zone,
        }
    }

    pub fn address_text(&self) -> String {
        match self.zone {
            0 => self.address.to_string(),
            zone => format!("{}%{zone}", self.address),
        }
    }
}

fn is_link_local(address: Ipv6Addr) -> bool {
    address.segments()[0] & 0xffc0 == 0xfe80
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldPort {
    pub bound: Bound,
    pub socket: u64,
    pub holder: Option<PortHolder>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanePorts {
    pub ports: Vec<HeldPort>,
    pub partial: bool,
}

impl PanePorts {
    fn hold(&mut self, held: HeldPort) {
        let Some(known) = self
            .ports
            .iter_mut()
            .find(|known| known.bound == held.bound)
        else {
            self.ports.push(held);
            return;
        };
        let started = |held: &HeldPort| {
            held.holder.map_or((u64::MAX, u32::MAX), |holder| {
                (holder.started_at, holder.pid)
            })
        };
        if (started(&held), held.socket) < (started(known), known.socket) {
            *known = held;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thoroughness {
    SkipIfNothingMoved,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct LeaderKey {
    pid: u32,
    started_at: u64,
}

impl LeaderKey {
    fn of(leader: &PaneLeader) -> Self {
        Self {
            pid: leader.pid,
            started_at: leader.started_at,
        }
    }
}

#[derive(Debug, Default)]
struct KnownMembers {
    panes: HashMap<PortHolder, LeaderKey>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    strangers: HashSet<PortHolder>,
}

impl KnownMembers {
    fn pane_of(&self, process: PortHolder, leaders: &[PaneLeader]) -> Option<usize> {
        let leader = self.panes.get(&process)?;
        leaders
            .iter()
            .position(|known| LeaderKey::of(known) == *leader)
    }

    fn replace(&mut self, members: impl Iterator<Item = (PortHolder, usize)>, of: &[PaneLeader]) {
        self.panes = members
            .filter_map(|(process, pane)| Some((process, LeaderKey::of(of.get(pane)?))))
            .collect();
    }
}

#[derive(Debug, Default)]
struct LastScan {
    table: Option<platform::Table>,
    leaders: Vec<LeaderKey>,
    panes: Vec<PanePorts>,
}

impl LastScan {
    fn holders_still_run(&self) -> bool {
        self.panes
            .iter()
            .flat_map(|pane| &pane.ports)
            .filter_map(|held| held.holder)
            .all(|holder| crate::process_start_time(holder.pid) == Some(holder.started_at))
    }

    fn still_holds(&self, table: &platform::Table, leaders: &[PaneLeader]) -> bool {
        self.table.as_ref() == Some(table)
            && self.panes.iter().all(|pane| !pane.partial)
            && self
                .leaders
                .iter()
                .copied()
                .eq(leaders.iter().map(LeaderKey::of))
            && self
                .panes
                .iter()
                .flat_map(|pane| &pane.ports)
                .all(|held| held.holder.is_some())
            && self.holders_still_run()
    }
}

#[derive(Debug, Default)]
pub struct PortScanner {
    known: KnownMembers,
    last: LastScan,
}

impl PortScanner {
    pub fn every_held_port_is_still_open(&self) -> bool {
        let held: Vec<&HeldPort> = self
            .last
            .panes
            .iter()
            .flat_map(|pane| &pane.ports)
            .collect();
        held.is_empty()
            || self.last.holders_still_run() && platform::all_open(&held).unwrap_or(true)
    }

    pub fn scan(
        &mut self,
        leaders: &[PaneLeader],
        thoroughness: Thoroughness,
    ) -> io::Result<Vec<PanePorts>> {
        if leaders.is_empty() {
            return Ok(Vec::new());
        }
        let table = platform::read_table()?;
        if thoroughness == Thoroughness::SkipIfNothingMoved
            && self.last.still_holds(&table, leaders)
        {
            return Ok(self.last.panes.clone());
        }
        let mut panes = platform::attribute(&table, leaders, &mut self.known)?;
        for pane in &mut panes {
            pane.ports.sort_unstable_by_key(|held| held.bound);
        }
        self.last = LastScan {
            table: Some(table),
            leaders: leaders.iter().map(LeaderKey::of).collect(),
            panes: panes.clone(),
        };
        Ok(panes)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use super::{HeldPort, KnownMembers, PanePorts};
    use crate::PaneLeader;

    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct Table;

    pub(super) fn read_table() -> std::io::Result<Table> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(super) fn all_open(_: &[&HeldPort]) -> std::io::Result<bool> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(super) fn attribute(
        _: &Table,
        _: &[PaneLeader],
        _: &mut KnownMembers,
    ) -> std::io::Result<Vec<PanePorts>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests;
