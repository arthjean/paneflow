use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use gpui::{App, ClipboardItem};

static LAST_COPY: Mutex<Option<Instant>> = Mutex::new(None);

#[expect(clippy::disallowed_methods)]
pub(crate) fn copy(cx: &App, item: ClipboardItem) {
    cx.write_to_clipboard(item);
    *LAST_COPY.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
}

pub(crate) fn untouched_since(moment: Instant) -> bool {
    LAST_COPY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_none_or(|last| last <= moment)
}
