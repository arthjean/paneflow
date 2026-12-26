use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;

use serde_json::{Value, json};

pub(super) fn run(drag_enabled: bool) -> Result<(), u8> {
    let mut blocks = BTreeMap::<String, u64>::new();
    let mut owners = BTreeMap::<String, String>::new();
    let mut delegated = BTreeMap::<String, DelegatedCall>::new();
    let mut endpoint = String::new();
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|_| 2_u8)?;
        let frame: Value = serde_json::from_str(&line).map_err(|_| 2_u8)?;
        let result = match frame["type"].as_str() {
            Some("hello") => {
                endpoint = frame["data_endpoint"].as_str().ok_or(2_u8)?.to_string();
                let mut welcome = json!({
                    "type": "welcome", "api_revision": frame["api_revision"], "creators": [{
                        "name": "opaque", "title": "Opaque Counter", "data_streams": true,
                        "flavors": [{"name": "counter", "ui": []}],
                        "api": {"methods": {"increment": {
                            "description": "Increment the counter", "input_schema": {"type": "object"},
                            "output_schema": {"type": "integer"}, "actions": []
                        }, "reserve_bytes": {
                            "description": "Reserve the counter data reference", "input_schema": {"type": "object"},
                            "output_schema": {"type": "string"}, "actions": []
                        }, "delegate": {
                            "description": "Describe the block and open a data channel", "input_schema": {"type": "object"},
                            "output_schema": {"type": "object"}, "actions": []
                        }}}
                    }]
                });
                if drag_enabled {
                    welcome["creators"].as_array_mut().ok_or(2_u8)?.push(json!({
                        "name": "inline_items", "title": "Inline Items",
                        "flavors": [{"name": "plain", "ui": [], "drag": true, "drop": ["data"]}],
                        "api": {"methods": {"drag": {}, "drop": {}}}
                    }));
                }
                send(&mut output, welcome)?;
                continue;
            }
            Some("block.create") => {
                blocks.insert(block_id(&frame)?.to_owned(), 0);
                Value::Null
            }
            Some("block.restore") => {
                let path = std::path::Path::new(frame["dir"].as_str().ok_or(3_u8)?).join("count");
                let count = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|saved| saved.parse().ok())
                    .unwrap_or_default();
                blocks.insert(block_id(&frame)?.to_owned(), count);
                Value::Null
            }
            Some("block.snapshot") => {
                let path = std::path::Path::new(frame["dir"].as_str().ok_or(3_u8)?).join("count");
                let count = blocks.get(block_id(&frame)?).ok_or(3_u8)?;
                std::fs::write(path, count.to_string()).map_err(|_| 3_u8)?;
                Value::Null
            }
            Some("block.call") if frame["method"] == "reserve_bytes" => {
                let owner = frame["caller"]["client_id"].as_str().ok_or(3_u8)?;
                owners.insert(block_id(&frame)?.to_string(), owner.to_string());
                json!("counter-bytes")
            }
            Some("block.call") if frame["method"] == "delegate" => {
                let block = block_id(&frame)?;
                let caller = &frame["caller"];
                let owner = caller["client_id"].as_str().ok_or(3_u8)?;
                owners.insert(block.to_owned(), owner.to_owned());
                let id = frame["id"].as_u64().ok_or(3_u8)?;
                let ticket_id = id + 1_000;
                delegated.insert(
                    block.to_owned(),
                    DelegatedCall {
                        id,
                        ticket_id,
                        caller: caller.clone(),
                        described: Value::Null,
                        denied: Value::Null,
                    },
                );
                for (id, method) in [(1, "surface.describe"), (2, "server.status")] {
                    send(
                        &mut output,
                        json!({
                            "type": "block.action", "block_id": block, "seq": id,
                            "action": {"type": "api", "payload": {
                                "id": id, "call_id": frame["id"], "target": block, "method": method, "args": {},
                            }}
                        }),
                    )?;
                }
                send(
                    &mut output,
                    json!({
                    "type": "host.issue_ticket", "id": ticket_id, "call_id": id,
                        "block_id": block, "ref": "counter-bytes", "subprotocol": frame["args"]["subprotocol"],
                    }),
                )?;
                continue;
            }
            Some("block.call")
                if drag_enabled && matches!(frame["method"].as_str(), Some("drag" | "drop")) =>
            {
                json!({"items": frame["args"]["items"]})
            }
            Some("block.call") => {
                let count = blocks.get_mut(block_id(&frame)?).ok_or(3_u8)?;
                *count += 1;
                json!(*count)
            }
            Some("block.close") => {
                blocks.remove(block_id(&frame)?);
                owners.remove(block_id(&frame)?);
                Value::Null
            }
            Some("data.open") => {
                let belongs = owners
                    .get(block_id(&frame)?)
                    .is_some_and(|owner| frame["client_id"] == *owner)
                    && frame["ref"] == "counter-bytes";
                let mut socket = TcpStream::connect(&endpoint).map_err(|_| 3_u8)?;
                writeln!(socket, "{}", json!({
                    "block_id": frame["block_id"], "stream_id": frame["stream_id"], "token": frame["token"]
                })).map_err(|_| 3_u8)?;
                std::thread::Builder::new()
                    .name("test-surface-bytes".into())
                    .spawn(move || data(socket, belongs))
                    .map_err(|_| 3_u8)?;
                Value::Null
            }
            Some("block.event") => {
                let event = &frame["event"];
                if event["type"] == "api_response"
                    && let Some(call) = delegated.get_mut(block_id(&frame)?)
                {
                    match event["payload"]["id"].as_u64() {
                        Some(1) => call.described = event["payload"]["result"].clone(),
                        Some(2) => call.denied = event["payload"]["error"].clone(),
                        _ => {}
                    }
                }
                send(
                    &mut output,
                    json!({"type": "ack", "block_id": frame["block_id"], "seq": frame["seq"]}),
                )?;
                continue;
            }
            Some("reply") => {
                let id = frame["id"].as_u64().ok_or(3_u8)?;
                let block = delegated
                    .iter()
                    .find(|(_, call)| call.ticket_id == id)
                    .map(|(block, _)| block.clone())
                    .ok_or(3_u8)?;
                let call = delegated.remove(&block).ok_or(3_u8)?;
                send(
                    &mut output,
                    json!({"type": "reply", "id": call.id, "result": {
                        "caller": call.caller, "description": call.described, "denied": call.denied,
                        "data": frame["result"], "data_error": frame["error"],
                    }}),
                )?;
                continue;
            }
            Some("shutdown") => return Ok(()),
            Some("cancel" | "ack") => continue,
            _ => Value::Null,
        };
        send(
            &mut output,
            json!({"type": "reply", "id": frame["id"], "result": result}),
        )?;
    }
    Ok(())
}

struct DelegatedCall {
    id: u64,
    ticket_id: u64,
    caller: Value,
    described: Value,
    denied: Value,
}

fn block_id(frame: &Value) -> Result<&str, u8> {
    frame["block_id"].as_str().ok_or(2)
}

fn send(output: &mut impl Write, value: Value) -> Result<(), u8> {
    writeln!(output, "{value}")
        .and_then(|()| output.flush())
        .map_err(|_| 3)
}

fn data(mut socket: TcpStream, belongs: bool) -> io::Result<()> {
    if !belongs {
        return packet(
            &mut socket,
            2,
            br#"{"type":"closed","payload":{"code":"ref_not_found","count":0}}"#,
        );
    }
    let mut count = 0;
    loop {
        let mut header = [0; 5];
        socket.read_exact(&mut header)?;
        let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut payload = vec![0; length];
        socket.read_exact(&mut payload)?;
        match header[0] {
            1 => {
                packet(&mut socket, 1, &payload)?;
                count += length;
            }
            2 if serde_json::from_slice::<Value>(&payload)?["type"] == "input_end" => break,
            _ => {}
        }
    }
    let status = json!({"type":"closed","payload":{"code":"ok","count":count}}).to_string();
    packet(&mut socket, 2, status.as_bytes())
}

fn packet(socket: &mut TcpStream, kind: u8, payload: &[u8]) -> io::Result<()> {
    let size = u32::try_from(payload.len()).map_err(io::Error::other)?;
    socket.write_all(&[kind])?;
    socket.write_all(&size.to_be_bytes())?;
    socket.write_all(payload)
}
