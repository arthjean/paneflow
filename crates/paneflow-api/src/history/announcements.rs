use super::{Revision, remote_surfaces};

pub const REVISION: u32 = remote_surfaces::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["surface.announcements"],
        added_events: &[
            "terminal.clipboard_written",
            "terminal.desktop_notification",
            "terminal.progress_report",
        ],
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::{EventMessage, History, Layouts};

    #[test]
    fn an_older_client_hears_none_of_the_announcements_and_cannot_ask_for_them() {
        let history = History::shipped();
        for kind in revision().added_events {
            let event = || EventMessage {
                kind: "surface_event".into(),
                payload: json!({"type": kind, "payload": {}}),
            };
            let down = |revision| history.down_event(&Layouts::default(), revision, event());
            assert_eq!(down(REVISION), Some(event()));
            assert_eq!(down(REVISION - 1), None, "{kind}");
        }
        assert_eq!(
            history.request_since("surface.announcements", &json!({})),
            REVISION
        );
    }
}
