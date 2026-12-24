use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use paneflow_wire::transport::PeerWatch;

#[derive(Default)]
struct State {
    present: usize,
    admissions: u64,
    closed: bool,
}

#[derive(Default)]
pub(super) struct Presence(Mutex<State>);

pub(super) struct Present {
    presence: Arc<Presence>,
    link: PeerWatch,
    came_during_a_stop: bool,
}

impl Presence {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn enter(self: &Arc<Self>, link: PeerWatch) -> Present {
        let mut state = self.state();
        state.present += 1;
        state.admissions += 1;
        Present {
            presence: Arc::clone(self),
            link,
            came_during_a_stop: state.closed,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.state().present
    }

    pub(super) fn open(&self) {
        self.state().closed = false;
    }

    pub(super) fn admissions_while_empty(&self) -> Option<u64> {
        let state = self.state();
        (state.present == 0).then_some(state.admissions)
    }

    pub(super) fn close_unless(&self, in_use: impl FnOnce(usize) -> bool) -> bool {
        let mut state = self.state();
        if in_use(state.present) {
            return false;
        }
        state.closed = true;
        true
    }
}

impl Present {
    pub(super) fn link(&self) -> PeerWatch {
        self.link.clone()
    }

    pub(super) fn is_turned_away(&self) -> bool {
        self.came_during_a_stop && self.presence.state().closed
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        self.presence.state().present -= 1;
    }
}
