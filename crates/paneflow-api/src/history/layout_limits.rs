use serde_json::Value;

use super::{Layouts, Revision, availability};

pub(super) const REVISION: u32 = availability::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    let holder = match method {
        "server.status" => Some(&mut result),
        "host.status" => result.get_mut("layout"),
        "client.bootstrap" => result.pointer_mut("/status/layout"),
        _ => None,
    };
    if let Some(Value::Object(fields)) = holder {
        fields.remove("limits");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_a_status_without_the_limits() {
        let history = History::shipped();
        let down = |method: &str, result: Value| {
            history.down_result(&Layouts::default(), REVISION - 1, method, result)
        };
        let limits = json!({"workspaces": 0});
        assert_eq!(
            down("server.status", json!({"pid": 1, "limits": limits})),
            json!({"pid": 1})
        );
        assert_eq!(
            down(
                "host.status",
                json!({"layout": {"shown": true, "limits": limits}})
            ),
            json!({"layout": {"shown": true}})
        );
        let older = down(
            "client.bootstrap",
            json!({"status": {"layout": {"shown": true, "limits": limits}}}),
        );
        assert_eq!(older["status"], json!({"layout": {"shown": true}}));
    }
}
