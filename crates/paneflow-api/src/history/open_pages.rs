use super::{Revision, dropped_flags};

pub(super) const REVISION: u32 = dropped_flags::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["client.open_url"],
        ..Revision::new(REVISION)
    }
}
