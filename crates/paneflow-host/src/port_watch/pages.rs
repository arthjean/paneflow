use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_api::methods::ports::{ListeningProcess, TerminalPorts};
use paneflow_config::schema::SessionId;
use serde::Serialize;

const MESSAGE_BYTES: usize = 40 * 1024;
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
const MAX_STORED: usize = 32;

struct Stored {
    id: String,
    session: SessionId,
    ports: Arc<TerminalPorts>,
    kept_until: Instant,
}

#[derive(Default)]
pub(super) struct StoredLists(Vec<Stored>);

fn size(entry: &impl Serialize) -> usize {
    serde_json::to_vec(entry).map_or(MESSAGE_BYTES, |text| text.len() + 1)
}

fn page(ports: &TerminalPorts, offset: usize) -> TerminalPorts {
    let mut left = MESSAGE_BYTES;
    let mut page = TerminalPorts {
        status: ports.status.clone(),
        ..TerminalPorts::default()
    };
    let mut processes: Vec<&ListeningProcess> = Vec::new();
    for port in ports.ports.iter().skip(offset) {
        let holder = ports
            .processes
            .binary_search_by_key(&port.pid, |process| Some(process.pid))
            .ok()
            .map(|at| &ports.processes[at])
            .filter(|holder| !processes.iter().any(|known| known.pid == holder.pid));
        let needed = size(port) + holder.map_or(0, size);
        if needed > left {
            page.truncated = true;
            break;
        }
        left -= needed;
        page.ports.push(port.clone());
        processes.extend(holder);
    }
    processes.sort_unstable_by_key(|process| process.pid);
    page.processes = processes.into_iter().cloned().collect();
    page
}

impl StoredLists {
    pub(super) fn first(
        &mut self,
        session: &SessionId,
        ports: &Arc<TerminalPorts>,
        now: Instant,
    ) -> TerminalPorts {
        let mut first = page(ports, 0);
        if first.truncated {
            first.id = Some(self.keep(session, ports, now));
        }
        first
    }

    fn keep(&mut self, session: &SessionId, ports: &Arc<TerminalPorts>, now: Instant) -> String {
        let kept_until = now + KEPT_FOR;
        self.0.retain(|stored| stored.kept_until > now);
        let known = self
            .0
            .iter_mut()
            .find(|stored| stored.session == *session && stored.ports == *ports);
        if let Some(known) = known {
            known.kept_until = kept_until;
            return known.id.clone();
        }
        if self.0.len() >= MAX_STORED {
            self.0.remove(0);
        }
        let id = SessionId::new().to_string();
        self.0.push(Stored {
            id: id.clone(),
            session: session.clone(),
            ports: Arc::clone(ports),
            kept_until,
        });
        id
    }

    pub(super) fn read_on(
        &mut self,
        session: &SessionId,
        id: &str,
        offset: usize,
        now: Instant,
    ) -> Option<TerminalPorts> {
        let stored = self.0.iter().find(|stored| {
            stored.id == id && stored.session == *session && stored.kept_until > now
        })?;
        let mut next = page(&stored.ports, offset);
        next.id = next.truncated.then(|| id.to_string());
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::ports::{ListeningPort, OK, TCP};

    fn many(count: u32) -> Arc<TerminalPorts> {
        let text = "x".repeat(200);
        Arc::new(TerminalPorts {
            status: OK.into(),
            ports: (0..count)
                .map(|at| ListeningPort {
                    port: 1000 + at as u16,
                    address: "127.0.0.1".into(),
                    protocol: TCP.into(),
                    first_seen_at_ms: 1,
                    pid: Some(at / 2),
                })
                .collect(),
            processes: (0..count.div_ceil(2))
                .map(|pid| ListeningProcess {
                    pid,
                    name: text.clone(),
                    path: None,
                    argv0: None,
                    script: None,
                    cwd: Some(text.clone()),
                })
                .collect(),
            ..TerminalPorts::default()
        })
    }

    #[test]
    fn a_list_too_long_for_one_message_is_read_whole_through_its_id() {
        let session = SessionId::new();
        let whole = many(1000);
        let now = Instant::now();
        let mut lists = StoredLists::default();
        let first = lists.first(&session, &whole, now);
        assert!(first.truncated);
        assert_eq!(lists.first(&session, &many(1000), now).id, first.id);
        let id = first.id.clone().unwrap();
        let mut read = Vec::new();
        let mut next = first;
        loop {
            assert!(size(&next) <= MESSAGE_BYTES + 256);
            let named: std::collections::BTreeSet<_> =
                next.ports.iter().filter_map(|port| port.pid).collect();
            assert!(next.processes.iter().map(|process| process.pid).eq(named));
            read.extend(next.ports);
            if !next.truncated {
                break;
            }
            next = lists.read_on(&session, &id, read.len(), now).unwrap();
        }
        assert_eq!(read, whole.ports);
        assert_eq!(lists.read_on(&SessionId::new(), &id, 0, now), None);
        assert_eq!(lists.read_on(&session, &id, 0, now + KEPT_FOR), None);
    }

    #[test]
    fn a_short_list_has_no_id() {
        let short = many(3);
        let first = StoredLists::default().first(&SessionId::new(), &short, Instant::now());
        assert_eq!(first, *short);
    }
}
