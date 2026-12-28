use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Instant;

use super::lock;
use super::receipt::Sender;

const REMEMBERED: usize = 256;

#[derive(Debug, Default)]
struct Known {
    learned: Vec<(Instant, String)>,
    asked_at: Option<Instant>,
    drawn_at: Option<Instant>,
    shown: BTreeMap<String, String>,
}

impl Known {
    fn latest(&self) -> Option<&String> {
        self.learned.last().map(|(_, run)| run)
    }

    fn shown_to(&self, sender: &Sender) -> Option<&String> {
        if sender.is_a_window && self.drawn_at.is_some() {
            return self
                .latest()
                .filter(|_| self.asked_at.as_ref() >= self.drawn_at.as_ref());
        }
        let current_then = || {
            let before = self.learned.iter().rfind(|(at, _)| *at <= sender.since);
            before.or_else(|| self.learned.first()).map(|(_, run)| run)
        };
        self.shown.get(&*sender.client).or_else(current_then)
    }
}

#[derive(Debug, Default)]
pub(super) struct Runs(Mutex<HashMap<u64, Known>>);

impl Runs {
    pub(super) fn learned(&self, surface: u64, run: String) {
        let mut runs = lock(&self.0);
        let known = runs.entry(surface).or_default();
        let now = Instant::now();
        known.asked_at = Some(now);
        if known.latest() == Some(&run) {
            return;
        }
        if known.learned.len() == REMEMBERED {
            known.learned.remove(0);
        }
        known.learned.push((now, run));
    }

    pub(super) fn shows(&self, surface: u64, client: &str, run: String) {
        let mut runs = lock(&self.0);
        let shown = &mut runs.entry(surface).or_default().shown;
        shown.insert(client.to_owned(), run);
        if shown.len() > REMEMBERED {
            shown.pop_first();
        }
    }

    pub(super) fn drawn_again(&self, surface: u64) {
        lock(&self.0).entry(surface).or_default().drawn_at = Some(Instant::now());
    }

    pub(super) fn forget(&self, surface: u64) {
        lock(&self.0).remove(&surface);
    }

    pub(super) fn described(&self, surface: u64) -> Option<String> {
        let run = lock(&self.0).get(&surface)?.latest()?.clone();
        if let Some(sender) = Sender::current() {
            self.shows(surface, &sender.client, run.clone());
        }
        Some(run)
    }

    pub(super) fn shown_to_the_sender(&self, surface: u64) -> Option<String> {
        let runs = lock(&self.0);
        let known = runs.get(&surface)?;
        match Sender::current() {
            Some(sender) => known.shown_to(&sender),
            None => known.latest(),
        }
        .cloned()
    }
}
