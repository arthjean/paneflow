use serde_json::Value;

use super::{Layouts, Revision, navigation, items_mut};

pub(super) const REVISION: u32 = navigation::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    let resources = match method {
        "server.status" => {
            remove(&mut result, &["asleep_count", "sleep_after_ms"]);
            None
        }
        "host.status" => result.get_mut("resources"),
        "client.bootstrap" => result.pointer_mut("/status/resources"),
        _ => None,
    };
    for session in resources
        .into_iter()
        .flat_map(|resources| items_mut(resources, "sessions"))
    {
        if let Some(memory) = session.get_mut("memory") {
            remove(memory, &["asleep", "asleep_file_bytes"]);
        }
    }
    result
}

fn remove(value: &mut Value, names: &[&str]) {
    if let Value::Object(fields) = value {
        fields.retain(|name, _| !names.contains(&name.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_a_status_without_sleeping_terminals() {
        let history = History::shipped();
        let down = |method: &str, result: Value| {
            history.down_result(&Layouts::default(), REVISION - 1, method, result)
        };
        assert_eq!(
            down(
                "server.status",
                json!({"pid": 1, "asleep_count": 2, "sleep_after_ms": 60_000})
            ),
            json!({"pid": 1})
        );
        let resources = |memory: Value| json!({"sessions": [{"memory": memory}, {}]});
        let newer = resources(json!({"resident_bytes": 0, "asleep": true, "asleep_file_bytes": 9}));
        let older = resources(json!({"resident_bytes": 0}));
        assert_eq!(
            down("host.status", json!({"resources": newer.clone()})),
            json!({"resources": older})
        );
        let booted = down("client.bootstrap", json!({"status": {"resources": newer}}));
        assert_eq!(booted["status"]["resources"], older);
    }
}
