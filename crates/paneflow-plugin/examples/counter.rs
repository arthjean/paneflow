use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use paneflow_plugin::protocol::{
    BlockCreate, BlockNotice, Channel, Closed, Creator, CreatorApi, DataOpen, EndCode, Flavor,
    Hello, OpenClaim, Packet, StreamEvent, TerminalEvent, TerminalOpen,
};
use paneflow_plugin::{Block, Context, Plugin};
use serde_json::{Value, json};

struct CounterPlugin;

impl Plugin for CounterPlugin {
    fn creators(&self) -> Vec<Creator> {
        vec![Creator {
            name: "rust_counter".into(),
            title: "Rust Counter".into(),
            description: "An interactive counter.".into(),
            flavors: vec![Flavor {
                name: "plain".into(),
                ui: vec!["terminal".into()],
                open: vec![OpenClaim {
                    types: vec!["text/plain".into(), "text/markdown".into()],
                    rank: "fallback".into(),
                    many: false,
                }],
                ..Flavor::default()
            }],
            api: CreatorApi {
                events: [("counted".into(), json!({"type": "integer"}))].into(),
                ..CreatorApi::default()
            },
            data_streams: true,
        }]
    }

    fn create(
        &mut self,
        hello: &Hello,
        block: BlockCreate,
        context: Context,
    ) -> Result<Arc<dyn Block>, String> {
        let count = block
            .dir
            .as_ref()
            .map(|dir| {
                std::fs::read_to_string(dir.join("count"))
                    .map_err(|error| error.to_string())?
                    .parse::<u64>()
                    .map_err(|error| error.to_string())
            })
            .transpose()?
            .unwrap_or_default();
        Ok(Arc::new(Counter {
            count: AtomicU64::new(count),
            context,
            notices: hello
                .settings
                .as_ref()
                .filter(|settings| settings["record_notices"] == true)
                .map(|_| hello.state_dir.join("notices.jsonl")),
        }))
    }
}

struct Counter {
    count: AtomicU64,
    context: Context,
    notices: Option<PathBuf>,
}

impl Counter {
    fn increment(&self) {
        let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.context.emit("counted", json!(count));
        let _ = self.context.checkpoint();
    }
}

impl Block for Counter {
    fn event(&self, event: Value) {
        if let Some(path) = &self.notices
            && serde_json::from_value::<BlockNotice>(event.clone()).is_ok()
            && let Ok(mut notices) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
        {
            let _ = writeln!(notices, "{event}");
        }
        if event["type"] == "mouse" && event["payload"]["action"] == "press" {
            self.increment();
        }
    }

    fn snapshot(&self, dir: &Path) -> Result<(), String> {
        std::fs::write(
            dir.join("count"),
            self.count.load(Ordering::Relaxed).to_string(),
        )
        .map_err(|error| error.to_string())
    }

    fn data(&self, open: DataOpen, mut channel: Channel) -> io::Result<()> {
        let mut count = 0;
        let code = if open.reference == "details" {
            let response = json!({
                "block_id": open.key.header.block_id,
                "stream_id": open.key.header.stream_id,
                "client_id": open.client_id,
                "nonce": open.nonce,
                "subprotocol": open.subprotocol
            })
            .to_string();
            channel.bytes(response.as_bytes())?;
            count = response.len() as u64;
            EndCode::Ok
        } else if open.reference != "count" {
            EndCode::RefNotFound
        } else if open.subprotocol != "paneflow.data.bytes.v1" {
            EndCode::SubprotocolNotSupported
        } else {
            while let Some(packet) = channel.recv()? {
                match packet {
                    Packet::Bytes(input) => {
                        for _ in input.iter().filter(|byte| **byte == b'+') {
                            self.increment();
                        }
                    }
                    Packet::Event(StreamEvent::InputEnd { .. }) => break,
                    Packet::Event(StreamEvent::Cancel { .. }) => return Ok(()),
                    _ => {}
                }
            }
            let response = self.count.load(Ordering::Relaxed).to_string();
            channel.bytes(response.as_bytes())?;
            count = response.len() as u64;
            channel.event(&StreamEvent::OutputEnd { count })?;
            EndCode::Ok
        };
        channel.event(&StreamEvent::Closed(Closed {
            code,
            count,
            message: None,
            terminal_result: None,
        }))
    }

    fn terminal(&self, open: TerminalOpen, mut channel: Channel) -> io::Result<()> {
        let mut from_server = channel.try_clone()?;
        let message = Mutex::new(None);
        let (wake, updates) = mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            let inbox = &message;
            let mut size = open.size;
            let mut dark = open.theme.as_ref().is_none_or(|theme| theme.dark);
            let listener = scope.spawn(move || {
                while let Ok(Some(packet)) = from_server.recv() {
                    match packet {
                        Packet::Bytes(input) => {
                            for _ in input.iter().filter(|byte| **byte == b'x') {
                                self.increment();
                            }
                            if input.starts_with(b"\x1b[<0;") && input.ends_with(b"M") {
                                self.increment();
                            }
                        }
                        Packet::Event(StreamEvent::Terminal(TerminalEvent::Resize(new))) => {
                            size = new;
                        }
                        Packet::Event(StreamEvent::Terminal(TerminalEvent::Theme(new))) => {
                            dark = new.dark;
                        }
                        _ => {}
                    }
                    *inbox
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((size, dark));
                    let _ = wake.try_send(());
                }
            });
            let mut tick = 0;
            let result = loop {
                let (size, dark) = message
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .unwrap_or_else(|| {
                        (
                            open.size,
                            open.theme.as_ref().is_none_or(|theme| theme.dark),
                        )
                    });
                let count = self.count.load(Ordering::Relaxed);
                let mode = if dark { "dark" } else { "light" };
                let frame = format!(
                    "\x1b[?1000h\x1b[?1006h\x1b[2J\x1b[HCount {count}\r\nSize {}x{} {mode}\r\nTick {tick}\r\n",
                    size.columns, size.rows
                );
                if let Err(error) = channel.bytes(frame.as_bytes()) {
                    break Err(error);
                }
                match updates.recv_timeout(Duration::from_millis(100)) {
                    Ok(()) => {}
                    Err(RecvTimeoutError::Timeout) => tick += 1,
                    Err(RecvTimeoutError::Disconnected) => break Ok(()),
                }
            };
            channel.close();
            let _ = listener.join();
            result
        })
    }
}

fn main() -> io::Result<()> {
    paneflow_plugin::run(CounterPlugin)
}
