use std::sync::{Arc, Condvar, Mutex, PoisonError};

use paneflow_host::departure::{Watch, when_the_caller_leaves};

pub(crate) fn ring_when_the_caller_leaves<T: Send + 'static>(
    state: &Arc<Mutex<T>>,
    changed: &Arc<Condvar>,
) -> Option<Watch> {
    let (state, changed) = (Arc::clone(state), Arc::clone(changed));
    when_the_caller_leaves(move || {
        drop(state.lock().unwrap_or_else(PoisonError::into_inner));
        changed.notify_all();
    })
}
