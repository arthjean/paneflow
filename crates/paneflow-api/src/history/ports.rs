use super::Revision;

pub(super) const REVISION: u32 = 15;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["surface.ports"],
        added_events: &["terminal.ports_changed"],
        ..Revision::new(REVISION)
    }
}
