use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;

use super::{KnownMembers, PortHolder};
use crate::membership::{ProcessFacts, ProcessTable, classify_in};
use crate::{Membership, PaneLeader};

struct OnceRead<T> {
    table: T,
    read: RefCell<HashMap<u32, Result<ProcessFacts, io::ErrorKind>>>,
}

impl<T: ProcessTable> ProcessTable for OnceRead<T> {
    fn facts(&self, pid: u32) -> io::Result<ProcessFacts> {
        (*self
            .read
            .borrow_mut()
            .entry(pid)
            .or_insert_with(|| self.table.facts(pid).map_err(|error| error.kind())))
        .map_err(io::Error::from)
    }

    fn is_hidden(&self, pid: u32) -> bool {
        self.table.is_hidden(pid)
    }
}

fn pane_it_was_started_in(
    process: PortHolder,
    leaders: &[PaneLeader],
    session_started_in: impl Fn(u32) -> io::Result<Option<String>>,
) -> io::Result<Option<usize>> {
    let session = session_started_in(process.pid)?;
    Ok(leaders.iter().position(|leader| {
        session.as_deref() == Some(leader.session.as_str())
            && leader.started_at <= process.started_at
    }))
}

pub(super) fn members(
    table: impl ProcessTable,
    pids: impl Iterator<Item = u32>,
    leaders: &[PaneLeader],
    known: &mut KnownMembers,
    session_started_in: impl Fn(u32) -> io::Result<Option<String>>,
) -> Vec<(PortHolder, usize)> {
    let table = OnceRead {
        table,
        read: RefCell::default(),
    };
    let mut strangers = HashSet::new();
    let found: Vec<(PortHolder, usize)> = pids
        .filter_map(|pid| {
            let started_at = table.facts(pid).ok()?.started_at;
            let process = PortHolder { started_at, pid };
            let pane = match classify_in(&table, pid, started_at, leaders) {
                Membership::Pane { session, .. } => {
                    leaders.iter().position(|leader| leader.session == session)
                }
                Membership::Stale => None,
                Membership::NotInPane | Membership::Unverified { .. } => {
                    known.pane_of(process, leaders).or_else(|| {
                        if known.strangers.contains(&process) {
                            strangers.insert(process);
                            return None;
                        }
                        let pane = pane_it_was_started_in(process, leaders, &session_started_in);
                        if let Ok(None) = pane {
                            strangers.insert(process);
                        }
                        pane.ok().flatten()
                    })
                }
            }?;
            Some((process, pane))
        })
        .collect();
    known.strangers = strangers;
    known.replace(found.iter().copied(), leaders);
    found
}
