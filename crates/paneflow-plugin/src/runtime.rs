use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value, json};

use crate::protocol::{
    API_MAX, BlockCreate, Channel, Closed, Creator, DATA_REVISION, DataOpen, EndCode, Hello,
    HostFrame, PluginFrame, ReplyError, StreamEvent, StreamKey, TerminalOpen, Welcome,
    read_control, write_control,
};

pub trait Plugin {
    fn initialize(&mut self, _hello: &Hello) -> Result<(), String> {
        Ok(())
    }

    fn creators(&self) -> Vec<Creator>;

    fn version(&self) -> Option<String> {
        None
    }

    fn create(
        &mut self,
        hello: &Hello,
        block: BlockCreate,
        context: Context,
    ) -> Result<Arc<dyn Block>, String>;
}

pub trait Block: Send + Sync + 'static {
    fn call(&self, method: &str, _args: Map<String, Value>) -> Result<Value, String> {
        Err(format!("unknown method {method}"))
    }

    fn call_with_caller(
        &self,
        method: &str,
        args: Map<String, Value>,
        _caller: Option<Value>,
    ) -> Result<Value, String> {
        self.call(method, args)
    }

    fn event(&self, _event: Value) {}

    fn snapshot(&self, _dir: &Path) -> Result<(), String> {
        Ok(())
    }

    fn close(&self) -> Result<(), String> {
        Ok(())
    }

    fn data(&self, _open: DataOpen, mut channel: Channel) -> io::Result<()> {
        channel.event(&StreamEvent::Closed(Closed {
            code: EndCode::RefNotFound,
            count: 0,
            message: None,
            terminal_result: None,
        }))
    }

    fn terminal(&self, _open: TerminalOpen, _channel: Channel) -> io::Result<()> {
        Ok(())
    }
}

type Output = Arc<Mutex<io::Stdout>>;

#[derive(Clone)]
pub struct Context {
    block_id: String,
    sequence: Arc<AtomicU64>,
    output: Output,
}

impl Context {
    pub fn emit(&self, name: &str, payload: Value) -> io::Result<()> {
        self.action(json!({"type": "event", "payload": {"name": name, "payload": payload}}))
    }

    pub fn checkpoint(&self) -> io::Result<()> {
        self.action(json!({"type": "checkpoint"}))
    }

    pub fn fault(&self, message: impl Into<String>) -> io::Result<()> {
        write_control(
            &mut *lock(&self.output),
            &PluginFrame::Fault {
                block_id: self.block_id.clone(),
                message: message.into(),
                stack: None,
            },
        )
    }

    fn action(&self, action: Value) -> io::Result<()> {
        let mut output = lock(&self.output);
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        write_control(
            &mut *output,
            &PluginFrame::Action {
                block_id: self.block_id.clone(),
                seq,
                action,
            },
        )
    }
}

pub fn run(mut plugin: impl Plugin) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut buffer = Vec::new();
    let mut first = true;
    let mut runtime = Runtime::default();
    while read_control(&mut input, &mut buffer)? != 0 {
        let frame = serde_json::from_slice::<HostFrame>(&buffer)?;
        if first {
            first = false;
            let HostFrame::Hello(hello) = frame else {
                return Err(io::Error::other("expected hello"));
            };
            runtime.welcome(hello, &mut plugin)?;
        } else if !runtime.handle(frame, &mut plugin)? {
            break;
        }
    }
    runtime.close_all();
    Ok(())
}

struct Runtime {
    hello: Option<Hello>,
    output: Output,
    blocks: BTreeMap<String, Arc<dyn Block>>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            hello: None,
            output: Arc::new(Mutex::new(io::stdout())),
            blocks: BTreeMap::new(),
        }
    }
}

impl Runtime {
    fn close_all(&mut self) {
        std::thread::scope(|scope| {
            for block in std::mem::take(&mut self.blocks).into_values() {
                let worker = Arc::clone(&block);
                if std::thread::Builder::new()
                    .spawn_scoped(scope, move || worker.close())
                    .is_err()
                {
                    let _ = block.close();
                }
            }
        });
    }

    fn send(&self, frame: PluginFrame) -> io::Result<()> {
        let mut output = lock(&self.output);
        write_control(&mut *output, &frame)
    }

    fn reply(&self, id: u64, result: Result<Value, String>) -> io::Result<()> {
        let (result, error) = match result {
            Ok(value) => (Some(value), None),
            Err(message) => (
                None,
                Some(ReplyError {
                    code: "plugin_error".into(),
                    message,
                }),
            ),
        };
        self.send(PluginFrame::Reply { id, result, error })
    }

    fn welcome(&mut self, hello: Hello, plugin: &mut impl Plugin) -> io::Result<()> {
        let revision = hello.api_revision.min(API_MAX);
        if revision < DATA_REVISION.max(hello.api_min_revision) {
            return Err(io::Error::other("no shared protocol revision"));
        }
        plugin.initialize(&hello).map_err(io::Error::other)?;
        self.hello = Some(hello);
        self.send(PluginFrame::Welcome(Welcome {
            api_revision: revision,
            version: plugin.version(),
            creators: plugin.creators(),
        }))
    }

    fn get(&self, block: &str) -> Result<&Arc<dyn Block>, String> {
        self.blocks
            .get(block)
            .ok_or_else(|| format!("unknown block {block}"))
    }

    fn create(&mut self, block: BlockCreate, plugin: &mut impl Plugin) -> Result<Value, String> {
        let hello = self.hello.as_ref().ok_or("no hello received")?;
        let id = block.block_id.clone();
        let std::collections::btree_map::Entry::Vacant(slot) = self.blocks.entry(id.clone()) else {
            return Err("the block is already running".into());
        };
        let context = Context {
            block_id: id,
            sequence: Arc::default(),
            output: Arc::clone(&self.output),
        };
        let made = plugin.create(hello, block, context)?;
        slot.insert(made);
        Ok(Value::Null)
    }

    fn stream(
        &self,
        key: &StreamKey,
        run: impl FnOnce(Arc<dyn Block>, Channel) -> io::Result<()> + Send + 'static,
    ) -> Result<Value, String> {
        let endpoint = self
            .hello
            .as_ref()
            .and_then(|hello| hello.data_endpoint)
            .ok_or("no data endpoint")?;
        let block = Arc::clone(self.get(&key.header.block_id)?);
        let channel = Channel::connect(endpoint, key).map_err(|error| error.to_string())?;
        std::thread::Builder::new()
            .name("paneflow-plugin-stream".into())
            .spawn(move || {
                if let Err(error) = run(block, channel) {
                    let _ = writeln!(io::stderr(), "{error}");
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Value::Null)
    }

    fn handle(&mut self, frame: HostFrame, plugin: &mut impl Plugin) -> io::Result<bool> {
        match frame {
            HostFrame::Create { id, block, .. } | HostFrame::Restore { id, block, .. } => {
                let result = self.create(block, plugin);
                self.reply(id, result)?;
            }
            HostFrame::Call {
                id,
                block_id,
                method,
                args,
                caller,
                ..
            } => self.reply(
                id,
                self.get(&block_id)
                    .and_then(|block| block.call_with_caller(&method, args, caller)),
            )?,
            HostFrame::Snapshot {
                id, block_id, dir, ..
            } => self.reply(
                id,
                self.get(&block_id)
                    .and_then(|block| block.snapshot(&dir))
                    .map(|()| Value::Null),
            )?,
            HostFrame::Close { id, block_id, .. } => {
                let result = self
                    .blocks
                    .remove(&block_id)
                    .map_or(Ok(()), |block| block.close());
                self.reply(id, result.map(|()| Value::Null))?;
            }
            HostFrame::Event {
                block_id,
                seq,
                event,
            } => {
                if let Ok(block) = self.get(&block_id) {
                    block.event(event);
                }
                self.send(PluginFrame::Ack { block_id, seq })?;
            }
            HostFrame::DataOpen { id, open, .. } => {
                let result = self.stream(&open.key.clone(), move |block, channel| {
                    block.data(open, channel)
                });
                self.reply(id, result)?;
            }
            HostFrame::TerminalOpen { id, open, .. } => {
                let result = self.stream(&open.key.clone(), move |block, channel| {
                    block.terminal(open, channel)
                });
                self.reply(id, result)?;
            }
            HostFrame::Ping { id, .. } => self.reply(id, Ok(Value::Null))?,
            HostFrame::Shutdown { .. } => {
                self.send(PluginFrame::Stopping)?;
                return Ok(false);
            }
            HostFrame::Ack { .. } | HostFrame::Cancel { .. } | HostFrame::Reply { .. } => {}
            HostFrame::Hello(_) => return Err(io::Error::other("duplicate hello")),
        }
        Ok(true)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
