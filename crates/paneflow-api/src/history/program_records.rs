use serde_json::Value;

use super::{Layouts, Revision};

pub const REVISION: u32 = 11;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["session.program_records"],
        added_events: &[
            "terminal.program_record_changed",
            "terminal.program_record_removed",
            "terminal.program_resume_changed",
        ],
        down_result: with_plain_resume_records,
        ..Revision::new(REVISION)
    }
}

fn with_plain_resume_records(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method != "session.resume_records" {
        return result;
    }
    for record in result["records"].as_array_mut().into_iter().flatten() {
        let Some(fields) = record.as_object_mut() else {
            continue;
        };
        fields.remove("env");
        fields.remove("env_withheld");
        if let Some(pid) = fields.get("owner").and_then(|owner| owner.get("pid")) {
            fields.insert("owner".into(), pid.clone());
        }
        if !fields.contains_key("reported_command")
            && let Some(command) = fields.get("command")
        {
            fields.insert("reported_command".into(), command.clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::{EventMessage, History};

    #[test]
    fn an_older_client_reads_resume_records_as_before_and_hears_no_new_event() {
        let history = History::shipped();
        let result = json!({"records": [
            {"record": 3, "owner": {"pid": 42, "name": "claude"}, "command": ["claude", "-r"], "env": ["A=b"]},
            {"record": 2, "owner": {"pid": 7, "name": "vim"}, "command": null, "reported_command": ["vim"], "env_withheld": true},
        ]});
        let down = |revision| {
            history.down_result(
                &Layouts::default(),
                revision,
                "session.resume_records",
                result.clone(),
            )
        };
        assert_eq!(down(REVISION), result);
        assert_eq!(
            down(REVISION - 1),
            json!({"records": [
                {"record": 3, "owner": 42, "command": ["claude", "-r"], "reported_command": ["claude", "-r"]},
                {"record": 2, "owner": 7, "command": null, "reported_command": ["vim"]},
            ]})
        );
        for kind in revision().added_events {
            let event = || EventMessage {
                kind: "events.follow".into(),
                payload: json!({"type": kind, "data": {}}),
            };
            let down = |revision| history.down_event(&Layouts::default(), revision, event());
            assert_eq!(down(REVISION), Some(event()));
            assert_eq!(down(REVISION - 1), None, "{kind}");
        }
    }
}
