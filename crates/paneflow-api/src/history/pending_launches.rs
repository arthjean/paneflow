use serde_json::{Value, json};

use super::{ErrorMessage, Revision, viewer_open};

pub(super) const REVISION: u32 = viewer_open::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: |method, payload| {
            method == crate::methods::session::SESSION_CREATE
                && crate::retry::asks_for_a_retry_key(method, payload)
        },
        down_success: the_refusal_of_a_slow_launch,
        down_error: without_the_failed_session,
        ..Revision::new(REVISION)
    }
}

fn the_refusal_of_a_slow_launch(method: &str, result: &Value) -> Option<ErrorMessage> {
    use crate::methods::session::{SESSION_CREATE, SESSION_RESTART};
    if !matches!(method, SESSION_CREATE | SESSION_RESTART) || result["pending_launch"] != true {
        return None;
    }
    let session = result["session"].as_str()?;
    Some(ErrorMessage {
        code: "conflict".into(),
        message: format!(
            "session {session} is still starting: follow it with session.inspect instead of asking again"
        ),
        status: 409,
        data: Some(json!({"reason": "launch_pending", "session": session})),
    })
}

fn without_the_failed_session(_method: &str, mut error: ErrorMessage) -> ErrorMessage {
    error.data = error
        .data
        .filter(|data| !crate::retry::names_a_failed_session(data));
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{History, Layouts};

    fn answer_at(revision: u32, method: &str, result: Value) -> Result<Value, Box<ErrorMessage>> {
        History::shipped().down_answer(&Layouts::default(), revision, method, Ok(result))
    }

    #[test]
    fn an_older_client_is_refused_a_slow_launch_as_before_and_told_which_session_to_follow() {
        let pending = json!({"session": "s-1", "live": false, "pending_launch": true});
        for method in ["session.create", "session.restart"] {
            assert_eq!(
                answer_at(REVISION, method, pending.clone()),
                Ok(pending.clone())
            );
            for revision in [1, REVISION - 1] {
                let refused = answer_at(revision, method, pending.clone()).unwrap_err();
                assert_eq!((refused.code.as_str(), refused.status), ("conflict", 409));
                assert_eq!(
                    refused.data,
                    Some(json!({"reason": "launch_pending", "session": "s-1"}))
                );
                assert!(refused.message.contains("session s-1 is still starting"));
            }
        }
    }

    #[test]
    fn an_older_client_reads_a_failed_launch_without_the_session_it_names_now() {
        let failed = |data| {
            Err(Box::new(ErrorMessage {
                code: "internal".into(),
                message: "session s-1 could not start: no such program".into(),
                status: 500,
                data,
            }))
        };
        let read_at = |revision, answer| {
            History::shipped().down_answer(&Layouts::default(), revision, "session.create", answer)
        };
        let named = failed(Some(crate::retry::failed_session("s-1")));
        assert_eq!(read_at(REVISION, named.clone()), named);
        assert_eq!(read_at(REVISION - 1, named), failed(None));
        let in_a_pane = failed(Some(json!({"reason": "launch_failed", "surface_ids": [7]})));
        assert_eq!(read_at(REVISION - 1, in_a_pane.clone()), in_a_pane);
    }

    #[test]
    fn an_older_client_reads_a_started_session_and_an_inspected_one_unchanged() {
        let started = json!({"session": "s-1", "live": true});
        let pending = json!({"session": "s-1", "live": false, "pending_launch": true});
        for (method, result) in [("session.create", started), ("session.inspect", pending)] {
            assert_eq!(answer_at(1, method, result.clone()), Ok(result));
        }
    }
}
