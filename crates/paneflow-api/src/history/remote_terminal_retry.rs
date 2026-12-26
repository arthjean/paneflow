use super::Revision;

pub const REVISION: u32 = super::file_viewer::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[crate::methods::session::SESSION_RECONNECT],
        ..Revision::new(REVISION)
    }
}
