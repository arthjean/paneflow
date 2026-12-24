use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_api::methods::ports::TerminalPorts;
use paneflow_config::schema::SessionId;

const PER_TERMINAL: Duration = Duration::from_secs(1);
const TOGETHER: usize = 100;

#[derive(Default)]
struct Shown {
    now: Arc<TerminalPorts>,
    sent: Option<Arc<TerminalPorts>>,
    sent_at: Option<Instant>,
    ended: bool,
}

impl Shown {
    fn is_news(&self) -> bool {
        match &self.sent {
            Some(sent) if self.ended => !sent.ports.is_empty(),
            Some(sent) => *sent != self.now,
            None => !self.now.ports.is_empty(),
        }
    }

    fn due_at(&self, now: Instant) -> Instant {
        self.sent_at.map_or(now, |at| at + PER_TERMINAL)
    }
}

#[derive(Default)]
pub(super) struct Announcements {
    terminals: BTreeMap<SessionId, Shown>,
    recent: Vec<Instant>,
}

impl Announcements {
    pub(super) fn now_shows(&mut self, session: &SessionId, ports: Arc<TerminalPorts>) {
        let shown = self.terminals.entry(session.clone()).or_default();
        shown.now = ports;
        shown.ended = false;
    }

    pub(super) fn end(&mut self, session: &SessionId, ports: Arc<TerminalPorts>) {
        if let Some(shown) = self.terminals.get_mut(session) {
            shown.now = ports;
            shown.ended = true;
        }
        self.forget_the_settled();
    }

    fn forget_the_settled(&mut self) {
        self.terminals
            .retain(|_, shown| !shown.ended || shown.is_news());
    }

    pub(super) fn due(&mut self, now: Instant) -> Vec<(SessionId, Arc<TerminalPorts>)> {
        self.recent
            .retain(|at| now.saturating_duration_since(*at) < PER_TERMINAL);
        let room = TOGETHER.saturating_sub(self.recent.len());
        let mut due: Vec<(&SessionId, &mut Shown)> = self
            .terminals
            .iter_mut()
            .filter(|(_, shown)| shown.is_news() && shown.due_at(now) <= now)
            .collect();
        due.sort_by_key(|(_, shown)| shown.sent_at);
        let sent: Vec<(SessionId, Arc<TerminalPorts>)> = due
            .into_iter()
            .take(room)
            .map(|(session, shown)| {
                shown.sent = Some(Arc::clone(&shown.now));
                shown.sent_at = Some(now);
                (session.clone(), Arc::clone(&shown.now))
            })
            .collect();
        self.recent.extend(sent.iter().map(|_| now));
        self.forget_the_settled();
        sent
    }

    pub(super) fn next(&self, now: Instant) -> Option<Instant> {
        let at = self
            .terminals
            .values()
            .filter(|shown| shown.is_news())
            .map(|shown| shown.due_at(now))
            .min()?;
        let full_until = (self.recent.len() >= TOGETHER)
            .then(|| self.recent.first().map(|first| *first + PER_TERMINAL))
            .flatten();
        Some(full_until.map_or(at, |until| at.max(until)))
    }

    pub(super) fn last_sent(&self) -> impl Iterator<Item = (&SessionId, &Arc<TerminalPorts>)> {
        self.terminals
            .iter()
            .filter_map(|(session, shown)| Some((session, shown.sent.as_ref()?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::ports::{ListeningPort, OK, PARTIAL, TCP, UNSUPPORTED};

    fn listing(status: &str, ports: &[u16]) -> Arc<TerminalPorts> {
        Arc::new(TerminalPorts {
            status: status.into(),
            ports: ports
                .iter()
                .map(|port| ListeningPort {
                    port: *port,
                    address: "127.0.0.1".into(),
                    protocol: TCP.into(),
                    first_seen_at_ms: 1,
                    pid: Some(7),
                })
                .collect(),
            ..TerminalPorts::default()
        })
    }

    #[test]
    fn a_terminal_is_announced_once_a_second_with_its_last_list_and_nothing_twice() {
        let session = SessionId::new();
        let mut news = Announcements::default();
        let start = Instant::now();
        news.now_shows(&session, listing(OK, &[]));
        assert_eq!(news.due(start), []);
        assert_eq!(news.next(start), None);
        news.now_shows(&session, listing(OK, &[80]));
        assert_eq!(news.due(start), [(session.clone(), listing(OK, &[80]))]);
        news.now_shows(&session, listing(OK, &[80, 81]));
        news.now_shows(&session, listing(PARTIAL, &[]));
        assert_eq!(news.due(start), []);
        let later = start + PER_TERMINAL;
        assert_eq!(news.next(start), Some(later));
        assert_eq!(news.due(later), [(session.clone(), listing(PARTIAL, &[]))]);
        news.now_shows(&session, listing(PARTIAL, &[]));
        assert_eq!(news.next(later), None);
    }

    #[test]
    fn a_program_that_ends_withdraws_its_ports_once() {
        let (serving, quiet) = (SessionId::new(), SessionId::new());
        let mut news = Announcements::default();
        let start = Instant::now();
        news.now_shows(&serving, listing(OK, &[80]));
        news.now_shows(&quiet, listing(OK, &[]));
        assert_eq!(news.due(start).len(), 1);
        for session in [&serving, &quiet] {
            news.end(session, listing(UNSUPPORTED, &[]));
        }
        let later = start + PER_TERMINAL;
        assert_eq!(news.due(later), [(serving, listing(UNSUPPORTED, &[]))]);
        assert_eq!(news.next(later), None);
        assert!(news.terminals.is_empty());
    }

    #[test]
    fn more_terminals_than_one_second_admits_are_delayed_and_never_dropped() {
        let mut news = Announcements::default();
        let start = Instant::now();
        for _ in 0..TOGETHER + 5 {
            news.now_shows(&SessionId::new(), listing(OK, &[80]));
        }
        assert_eq!(news.due(start).len(), TOGETHER);
        assert_eq!(news.due(start).len(), 0);
        let next = news.next(start).unwrap();
        assert_eq!(next, start + PER_TERMINAL);
        assert_eq!(news.due(next).len(), 5);
        assert_eq!(news.next(next), None);
    }
}
