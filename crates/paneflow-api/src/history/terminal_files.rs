use super::{Revision, moved_surfaces};

pub(super) const REVISION: u32 = moved_surfaces::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[
            "terminal.list_dir",
            "terminal.clipboard_read",
            "terminal.upload_begin",
            "terminal.download_begin",
            "terminal.drop",
        ],
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    #[test]
    fn the_files_of_a_terminal_need_their_revision() {
        for method in revision().added_methods {
            assert_eq!(History::shipped().method_since(method), REVISION);
        }
    }
}
