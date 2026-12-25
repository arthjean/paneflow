use super::{Revision, announcements};

pub(super) const REVISION: u32 = announcements::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["terminal.input"],
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    #[test]
    fn grouped_input_needs_its_revision() {
        assert_eq!(History::shipped().method_since("terminal.input"), REVISION);
    }
}
