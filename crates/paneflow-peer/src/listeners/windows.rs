use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::os::windows::io::AsRawHandle;

use super::{Bound, HeldPort, KnownMembers, PanePorts, PortHolder};
use crate::process_list::{WindowsProcessEntry, windows_processes};
use crate::tcp::windows::listeners;
use crate::windows::{creation_time, open_for_reading, still_running};
use crate::{Lifetime, PaneLeader};

const OTHER_SYSTEM_LAUNCHER: &str = "wsl.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Listener {
    pub(crate) bound: Bound,
    pub(crate) pid: u32,
    pub(crate) created_at: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Table(Vec<Listener>);

pub(super) fn read_table() -> io::Result<Table> {
    let mut listeners = listeners().map_err(io::Error::other)?;
    listeners.sort_unstable();
    Ok(Table(listeners))
}

pub(super) fn all_open(held: &[&HeldPort]) -> io::Result<bool> {
    let Table(listeners) = read_table()?;
    let open: HashSet<(Bound, u64)> = listeners
        .iter()
        .map(|listener| (listener.bound, listener.created_at))
        .collect();
    Ok(held
        .iter()
        .all(|held| open.contains(&(held.bound, held.socket))))
}

struct Members {
    pane_of: HashMap<u32, usize>,
    started: HashMap<u32, Option<u64>>,
}

impl Members {
    fn started_at(&mut self, pid: u32) -> Option<u64> {
        *self
            .started
            .entry(pid)
            .or_insert_with(|| crate::process_start_time(pid))
    }

    fn identity(&mut self, pid: u32) -> Option<PortHolder> {
        let started_at = self.started_at(pid)?;
        Some(PortHolder { started_at, pid })
    }
}

fn members(
    entries: &[WindowsProcessEntry],
    leaders: &[PaneLeader],
    known: &KnownMembers,
    panes: &mut [PanePorts],
) -> Members {
    let mut members = Members {
        pane_of: HashMap::new(),
        started: entries
            .iter()
            .filter(|entry| entry.started_at.is_some())
            .map(|entry| (entry.pid, entry.started_at))
            .collect(),
    };
    for (pane, leader) in leaders.iter().enumerate() {
        if members.started_at(leader.pid) == Some(leader.started_at) {
            members.pane_of.insert(leader.pid, pane);
        }
        if let Some(job) = leader.job.as_deref() {
            match job.process_ids() {
                Ok(pids) => {
                    for pid in pids {
                        members.pane_of.entry(pid).or_insert(pane);
                    }
                }
                Err(_) => panes[pane].partial = true,
            }
        }
    }
    let known_pids: HashSet<u32> = known.panes.keys().map(|process| process.pid).collect();
    for entry in entries {
        if known_pids.contains(&entry.pid)
            && !members.pane_of.contains_key(&entry.pid)
            && let Some(process) = members.identity(entry.pid)
            && let Some(pane) = known.pane_of(process, leaders)
        {
            members.pane_of.insert(entry.pid, pane);
        }
    }
    let mut children: HashMap<u32, Vec<&WindowsProcessEntry>> = HashMap::new();
    for entry in entries {
        children.entry(entry.parent_pid).or_default().push(entry);
    }
    let mut pending: VecDeque<u32> = members.pane_of.keys().copied().collect();
    while let Some(parent) = pending.pop_front() {
        let Some(pane) = members.pane_of.get(&parent).copied() else {
            continue;
        };
        let lifetime = Lifetime::running(parent, members.started_at(parent));
        for child in children.get(&parent).into_iter().flatten() {
            if members.pane_of.contains_key(&child.pid) {
                continue;
            }
            if child.is_child_of(lifetime) {
                members.pane_of.insert(child.pid, pane);
                pending.push_back(child.pid);
            } else if child.started_at.is_none() && lifetime.started_at.is_some() {
                panes[pane].partial = true;
            }
        }
    }
    members
}

fn pane_of_an_exited_owner(listener: &Listener, leaders: &[PaneLeader]) -> Option<usize> {
    let process = open_for_reading(listener.pid).ok()?;
    let handle = process.as_raw_handle();
    if still_running(handle) || creation_time(handle)? > listener.created_at {
        return None;
    }
    leaders.iter().position(|leader| {
        leader
            .job
            .as_deref()
            .is_some_and(|job| job.holds(handle).unwrap_or(false))
    })
}

pub(super) fn attribute(
    Table(listeners): &Table,
    leaders: &[PaneLeader],
    known: &mut KnownMembers,
) -> io::Result<Vec<PanePorts>> {
    let entries = windows_processes()?;
    let mut panes = vec![PanePorts::default(); leaders.len()];
    let mut members = members(&entries, leaders, known, &mut panes);
    for entry in &entries {
        if let Some(pane) = members.pane_of.get(&entry.pid)
            && entry.name.eq_ignore_ascii_case(OTHER_SYSTEM_LAUNCHER)
        {
            panes[*pane].partial = true;
        }
    }
    for listener in listeners {
        let (pane, holder) = match members.pane_of.get(&listener.pid).copied() {
            Some(pane) => match members.identity(listener.pid) {
                Some(holder) if holder.started_at <= listener.created_at => (pane, Some(holder)),
                Some(_) => continue,
                None => (pane, None),
            },
            None => match pane_of_an_exited_owner(listener, leaders) {
                Some(pane) => (pane, None),
                None => continue,
            },
        };
        panes[pane].hold(HeldPort {
            bound: listener.bound,
            socket: listener.created_at,
            holder,
        });
    }
    let members: Vec<(PortHolder, usize)> = members
        .pane_of
        .iter()
        .filter_map(|(pid, pane)| {
            let started_at = members.started.get(pid).copied().flatten()?;
            Some((
                PortHolder {
                    started_at,
                    pid: *pid,
                },
                *pane,
            ))
        })
        .collect();
    known.replace(members.into_iter(), leaders);
    Ok(panes)
}

#[cfg(test)]
impl Table {
    pub(super) fn holding(listeners: Vec<Listener>) -> Self {
        Self(listeners)
    }

    pub(super) fn of(&self, pid: u32) -> Vec<Listener> {
        self.0
            .iter()
            .copied()
            .filter(|listener| listener.pid == pid)
            .collect()
    }
}
