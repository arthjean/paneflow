#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use paneflow_script::{CallError, PaneContext};
use serde_json::json;
use support::{FakeBackend, failed, harness, returned};

fn backend() -> FakeBackend {
    let mut backend = FakeBackend::new().answering(|method, params| match method {
        "surface.describe" if params["surface_id"] == 404 => {
            Err(CallError::new("surface 404 not found", -32004))
        }
        "surface.describe" => Ok(json!({
            "surface": {"surface_id": params["surface_id"], "workspace_id": 3, "type": "document",
                "session": null},
            "api": {"methods": {}, "events": {}}
        })),
        "surface.call" => Ok(json!({"answered": params["method"]})),
        "surface.event" => Ok(json!({"sent": true})),
        _ => Ok(json!({"events": []})),
    });
    backend.context = PaneContext {
        surface_id: Some(7),
        ..PaneContext::default()
    };
    backend
}

#[test]
fn a_handle_calls_sends_events_to_and_closes_the_surface_it_names() {
    let harness = harness(backend());
    let value = returned(harness.run(
        "local own = paneflow.surface() \
         local other = paneflow.surface(9, { type = 'document', workspace_id = 3 }) \
         return { own = own.id, id = other.id, workspace = other.workspace_id, kind = other.type, \
                  called = other:call('reload', { hard = true }).answered, \
                  sent = other:event({ type = 'paste', payload = { text = 'hi' } }).sent, \
                  closed = other:close() and own:close({ undoable_for_secs = 30 }) }",
    ));
    assert_eq!(
        value,
        json!({"own": 7, "id": 9, "workspace": 3, "kind": "document", "called": "reload",
            "sent": true, "closed": true})
    );
    let calls = harness.backend.calls();
    assert_eq!(
        calls[2..],
        [
            (
                "surface.call".to_string(),
                json!({"surface_id": 9, "method": "reload", "args": {"hard": true}})
            ),
            (
                "surface.event".to_string(),
                json!({"workspace_id": 3, "surface_id": 9,
                    "event": {"type": "paste", "payload": {"text": "hi"}}})
            ),
            (
                "layout.apply".to_string(),
                json!({"op": {"op": "close_surface", "surface": 9}})
            ),
            (
                "layout.apply".to_string(),
                json!({"op": {"op": "close_surface", "surface": 7, "undoable_for_secs": 30}})
            ),
        ]
    );
}

#[test]
fn a_surface_that_is_absent_or_not_the_one_asked_for_gives_no_handle() {
    let harness = harness(backend());
    let value = returned(harness.run(
        "local function why(...) local handle, message = paneflow.surface(...) assert(handle == nil) return message end \
         return { why(404), why(9, { type = 'terminal' }), why(9, { workspace_id = 4 }) }",
    ));
    assert_eq!(
        value,
        json!([
            "surface 404 not found",
            "surface 9 is of type document, not terminal",
            "surface 9 is in workspace 3, not 4"
        ])
    );
    let mistaken = failed(harness.run("paneflow.surface(9, { kind = 'terminal' })"));
    assert!(mistaken.contains("kind"), "{mistaken}");
}

#[test]
fn the_methods_of_the_api_stay_beside_the_handle() {
    let harness = harness(backend());
    let value = returned(
        harness.run("return paneflow.surface.call({ surface_id = 9, method = 'reload' }).answered"),
    );
    assert_eq!(value, "reload");
}
