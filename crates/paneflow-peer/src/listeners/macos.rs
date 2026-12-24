use std::collections::HashMap;
use std::io;

use super::{HeldPort, KnownMembers, PanePorts, unix};
use crate::PaneLeader;
use crate::macos::LiveTable;
use crate::tcp::macos::{is_gone, listeners_of, processes};

#[derive(Debug)]
pub(super) struct Table(Vec<i32>);

impl PartialEq for Table {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

pub(super) fn read_table() -> io::Result<Table> {
    processes().map(Table)
}

pub(super) fn all_open(held: &[&HeldPort]) -> io::Result<bool> {
    let mut open = HashMap::new();
    for held in held {
        let Some(holder) = held.holder else {
            continue;
        };
        let listeners = match open.entry(holder.pid) {
            std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::hash_map::Entry::Vacant(unread) => {
                unread.insert(listeners_of(holder.pid as i32)?)
            }
        };
        if !listeners.contains(&(held.bound, held.socket)) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn attribute(
    Table(pids): &Table,
    leaders: &[PaneLeader],
    known: &mut KnownMembers,
) -> io::Result<Vec<PanePorts>> {
    let pids = pids.iter().filter_map(|pid| u32::try_from(*pid).ok());
    let mut panes = vec![PanePorts::default(); leaders.len()];
    for (process, pane) in unix::members(LiveTable, pids, leaders, known, |_| Ok(None)) {
        let pane = &mut panes[pane];
        match listeners_of(process.pid as i32) {
            Ok(listeners) => {
                for (bound, socket) in listeners {
                    pane.hold(HeldPort {
                        bound,
                        socket,
                        holder: Some(process),
                    });
                }
            }
            Err(error) => pane.partial |= !is_gone(&error),
        }
    }
    Ok(panes)
}
