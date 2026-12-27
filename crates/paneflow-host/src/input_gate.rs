use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub(crate) struct InputGate {
    holds: Mutex<usize>,
    opened: Condvar,
}

pub struct HeldInput(Arc<InputGate>);

impl InputGate {
    fn holds(&self) -> MutexGuard<'_, usize> {
        self.holds.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn hold(self: &Arc<Self>) -> HeldInput {
        *self.holds() += 1;
        HeldInput(Arc::clone(self))
    }

    pub(crate) fn pass(&self) {
        let _open = self
            .opened
            .wait_while(self.holds(), |holds| *holds > 0)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl Drop for HeldInput {
    fn drop(&mut self) {
        *self.0.holds() -= 1;
        self.0.opened.notify_all();
    }
}
