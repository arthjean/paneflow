use super::{Revision, key_actions};

pub(super) const REVISION: u32 = key_actions::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["hosts.patch"],
        ..Revision::new(REVISION)
    }
}
