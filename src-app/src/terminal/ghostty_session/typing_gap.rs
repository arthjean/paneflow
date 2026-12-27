use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::client_key::{ClientKey, KeyAction};

use super::SessionInner;

pub(super) const TYPING_PAUSE: Duration = Duration::from_secs(1);
pub(super) const NO_LOSS_COUNT_YET: u64 = u64::MAX;

#[derive(Default)]
pub(super) struct TypingGap {
    open: Option<OpenGap>,
    presses_kept_out: HashSet<String>,
}

struct OpenGap {
    from: Instant,
    found_at: Instant,
    last_typed_at: Instant,
    only_a_paste_is_missing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Passage {
    Free,
    ShortcutOnly,
    Refused,
}

pub(super) fn lock_typing_gap(inner: &SessionInner) -> MutexGuard<'_, TypingGap> {
    lock(&inner.typing_gap)
}

fn lock(gap: &Mutex<TypingGap>) -> MutexGuard<'_, TypingGap> {
    gap.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TypingGap {
    pub(super) fn open(&mut self, lost_typed_at: Instant, a_paste: bool) {
        let now = Instant::now();
        self.open = Some(match self.open.take() {
            None => OpenGap {
                from: lost_typed_at,
                found_at: now,
                last_typed_at: now,
                only_a_paste_is_missing: a_paste,
            },
            Some(gap) => OpenGap {
                from: gap.from.min(lost_typed_at),
                found_at: now,
                last_typed_at: now,
                only_a_paste_is_missing: gap.only_a_paste_is_missing && a_paste,
            },
        });
    }

    pub(super) fn close(&mut self) {
        self.open = None;
    }

    pub(super) fn line_dropped(&mut self, interrupted_at: Instant) {
        self.open.take_if(|gap| gap.from <= interrupted_at);
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    fn covers(&mut self, typed_at: Instant) -> Option<&mut OpenGap> {
        let paused = self
            .open
            .as_ref()
            .is_some_and(|gap| typed_at >= gap.last_typed_at + TYPING_PAUSE);
        if paused {
            self.open = None;
        }
        self.open.as_mut().filter(|gap| typed_at >= gap.from)
    }

    pub(super) fn passage_of_key(&mut self, key: &ClientKey, typed_at: Instant) -> Passage {
        if interrupts(key) {
            return Passage::Free;
        }
        let Some(gap) = self.covers(typed_at) else {
            return Passage::Free;
        };
        gap.last_typed_at = gap.last_typed_at.max(typed_at);
        gap.only_a_paste_is_missing = false;
        if typed_at <= gap.found_at {
            Passage::Refused
        } else {
            Passage::ShortcutOnly
        }
    }

    pub(super) fn refuses_text(&mut self, typed_at: Instant) -> bool {
        let Some(gap) = self.covers(typed_at) else {
            return false;
        };
        gap.last_typed_at = gap.last_typed_at.max(typed_at);
        gap.only_a_paste_is_missing = false;
        true
    }

    pub(super) fn refuses_paste(&mut self, pasted_at: Instant) -> bool {
        let replaces_the_lost_one = self
            .covers(pasted_at)
            .is_some_and(|gap| gap.only_a_paste_is_missing && pasted_at > gap.found_at);
        if replaces_the_lost_one {
            self.close();
            return false;
        }
        self.refuses_text(pasted_at)
    }

    pub(super) fn keep_out(&mut self, key: &ClientKey) {
        self.presses_kept_out.insert(key.key.clone());
    }

    pub(super) fn kept_out(&mut self, key: &ClientKey) -> bool {
        self.presses_kept_out.remove(&key.key)
    }
}

pub(super) fn interrupts(key: &ClientKey) -> bool {
    key.key == "key_c"
        && !matches!(key.action, KeyAction::Release)
        && key.mods.split('+').any(|held| held == "ctrl")
        && !key
            .mods
            .split('+')
            .any(|held| matches!(held, "alt" | "shift" | "super"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, mods: &str) -> ClientKey {
        ClientKey {
            key: name.to_owned(),
            mods: mods.to_owned(),
            consumed_mods: String::new(),
            text: String::new(),
            unshifted_codepoint: 0,
            composing: false,
            action: KeyAction::Press,
        }
    }

    const STEP: Duration = Duration::from_millis(600);

    #[test]
    fn the_gap_closes_only_once_the_typing_has_paused() {
        let mut gap = TypingGap::default();
        let typed = key("key_a", "");
        let lost = Instant::now();
        assert_eq!(gap.passage_of_key(&typed, lost), Passage::Free);
        gap.open(lost, false);
        assert_eq!(gap.passage_of_key(&typed, lost), Passage::Refused);
        for step in 1..5 {
            let at = lost + STEP * step;
            assert_eq!(gap.passage_of_key(&typed, at), Passage::ShortcutOnly);
        }
        let paused = lost + STEP * 4 + TYPING_PAUSE;
        assert_eq!(gap.passage_of_key(&typed, paused), Passage::Free);
        assert_eq!(gap.passage_of_key(&typed, paused), Passage::Free);
    }

    #[test]
    fn keys_queued_before_the_lost_one_pass() {
        let mut gap = TypingGap::default();
        let earlier = Instant::now();
        let lost = earlier + Duration::from_millis(1);
        gap.open(lost, false);
        assert_eq!(
            gap.passage_of_key(&key("enter", ""), earlier),
            Passage::Free
        );
        assert_ne!(gap.passage_of_key(&key("enter", ""), lost), Passage::Free);
        gap.line_dropped(earlier);
        assert!(
            gap.is_open(),
            "Ctrl+C typed before the loss repairs nothing"
        );
        gap.line_dropped(lost);
        assert!(!gap.is_open());
    }

    #[test]
    fn only_ctrl_c_alone_always_passes() {
        let mut gap = TypingGap::default();
        let lost = Instant::now();
        gap.open(lost, false);
        assert_eq!(
            gap.passage_of_key(&key("key_c", "ctrl"), lost),
            Passage::Free
        );
        for (name, mods) in [
            ("key_c", ""),
            ("key_c", "shift+ctrl"),
            ("key_c", "ctrl+alt"),
            ("key_c", "super"),
            ("key_d", "ctrl"),
        ] {
            assert_ne!(gap.passage_of_key(&key(name, mods), lost), Passage::Free);
        }
    }

    #[test]
    fn a_paste_can_replace_the_one_that_was_lost_when_nothing_else_is_missing() {
        let mut gap = TypingGap::default();
        let lost = Instant::now();
        gap.open(lost, true);
        assert!(
            gap.refuses_paste(lost),
            "a paste queued behind the lost one"
        );
        let mut gap = TypingGap::default();
        gap.open(lost, true);
        assert!(!gap.refuses_paste(lost + STEP));
        assert!(!gap.is_open());
        gap.open(lost, true);
        assert!(gap.refuses_text(lost + STEP));
        assert!(gap.refuses_paste(lost + STEP));
        let mut gap = TypingGap::default();
        gap.open(lost, false);
        assert!(gap.refuses_paste(lost + STEP));
    }
}
