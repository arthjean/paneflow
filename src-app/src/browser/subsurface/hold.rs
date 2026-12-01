use std::sync::{Arc, Mutex, PoisonError};

pub(crate) type Release = Box<dyn FnOnce() + Send>;

struct Inner(Mutex<Option<Release>>);

impl Drop for Inner {
    fn drop(&mut self) {
        let release = self
            .0
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(release) = release {
            release();
        }
    }
}

#[derive(Clone)]
pub(crate) struct SlotHold {
    _inner: Arc<Inner>,
}

impl SlotHold {
    pub(crate) fn new(release: Release) -> Self {
        Self {
            _inner: Arc::new(Inner(Mutex::new(Some(release)))),
        }
    }

    pub(crate) fn into_release(self) -> Release {
        Box::new(move || drop(self))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_slot_returns_to_the_host_once_every_holder_let_it_go() {
        let released = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&released);
        let hold = SlotHold::new(Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        let compositor = hold.clone();
        let window = hold.clone().into_release();
        drop(hold);
        window();
        assert_eq!(released.load(Ordering::SeqCst), 0);
        drop(compositor);
        assert_eq!(released.load(Ordering::SeqCst), 1);
    }
}
