use std::path::Path;

use paneflow_plugin::protocol::{
    API_MAX, API_MIN, DATA_REVISION, DELEGATION_REVISION, MAX_FRAME, PLUGIN_ERROR, Protocol,
    STORAGE_ERROR,
};
use serde_json::json;

#[test]
fn the_plugin_protocol_snapshot_matches_the_codec_and_messages() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol/plugin-v1.json");
    let mut documentation = json!({
        "revision": {"min": API_MIN, "max": API_MAX, "data": DATA_REVISION, "delegation": DELEGATION_REVISION},
        "control": {"encoding": "utf-8 json per newline", "maximum_payload_bytes": MAX_FRAME},
        "snapshot_errors": {
            PLUGIN_ERROR: "the block refuses; the host keeps the previous snapshot",
            STORAGE_ERROR: "the folder could not be written; the host may ask again with a new folder"
        },
        "data": {
            "opening": "one control-encoded stream_open on the endpoint from hello",
            "framing": {"header": ["u8 kind", "u32 big-endian payload length"], "maximum_payload_bytes": MAX_FRAME},
            "kinds": {"1": "opaque bytes", "2": "utf-8 json framed_data_event"}
        },
        "schema": schemars::schema_for!(Protocol),
    });
    documentation.sort_all_objects();
    let rendered = serde_json::to_string_pretty(&documentation).unwrap() + "\n";
    if std::env::var("PANEFLOW_PLUGIN_SNAPSHOT").as_deref() == Ok("write") {
        std::fs::write(&path, &rendered).unwrap();
    }
    let checked_in = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert_eq!(checked_in, rendered);
}
