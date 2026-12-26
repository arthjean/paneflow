use super::{Revision, network_plugins};

pub(super) const REVISION: u32 = network_plugins::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["surface.open"],
        ..Revision::new(REVISION)
    }
}
