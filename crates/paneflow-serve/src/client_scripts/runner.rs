use std::collections::HashMap;
use std::io::{BufReader, Write as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use paneflow_api::methods::clients::ClientScriptSource;
use paneflow_script::{
    Backend, CallError, Discovery, EventFeed, FeedFrame, Level, Mailbox, Options, PaneContext,
    Queued, Runtime, SessionIds, Sink, isolated,
};
use serde_json::Value;

use super::messages::{self, Asked, FromScript, Loaded, ToScript};

const DEFAULT_NAME: &str = "client.lua";

#[derive(Default)]
struct Server {
    asking: Mutex<HashMap<u64, Sender<Result<Value, CallError>>>>,
    asked: AtomicU64,
    mailbox: OnceLock<Mailbox>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(message: &FromScript) -> bool {
    let Some(line) = messages::written(message) else {
        return false;
    };
    let mut out = std::io::stdout().lock();
    if out.write_all(&line).and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
    true
}

impl Server {
    fn ask(&self, asked: Asked) -> Result<Value, CallError> {
        let id = self.asked.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = channel();
        lock(&self.asking).insert(id, reply);
        if !tell(&FromScript::Ask { id, asked }) {
            lock(&self.asking).remove(&id);
            return Err(CallError::new(
                "the request is too large for a client script",
                CallError::INVALID_PARAMS,
            ));
        }
        answer.recv().unwrap_or_else(|_| {
            Err(CallError::new(
                "the server left the call",
                CallError::UNAVAILABLE,
            ))
        })
    }

    fn hear(
        &self,
        message: ToScript,
        loads: &Sender<Vec<ClientScriptSource>>,
        events: &Sender<Value>,
    ) {
        match message {
            ToScript::Load(sources) => {
                let _ = loads.send(sources);
            }
            ToScript::Call {
                id,
                index,
                press,
                mut context,
                server,
                servers,
            } => {
                context.server = server;
                context.servers = servers;
                let Some(mailbox) = self.mailbox.get() else {
                    return;
                };
                mailbox.call_function(
                    index,
                    *press,
                    *context,
                    Box::new(move |result| {
                        tell(&FromScript::Called {
                            id,
                            result: result.map(|taken| taken.is_some()).map_err(|mut failure| {
                                failure.message = isolated::clipped(&failure.message);
                                failure
                            }),
                        });
                    }),
                );
            }
            ToScript::Answer { id, result } => {
                if let Some(reply) = lock(&self.asking).remove(&id) {
                    let _ = reply.send(result);
                }
            }
            ToScript::Event(event) => {
                let _ = events.send(event);
            }
            ToScript::Ping => {
                let pong = || {
                    tell(&FromScript::Pong);
                };
                match self.mailbox.get() {
                    Some(mailbox) => mailbox.between_slices(Box::new(pong)),
                    None => pong(),
                }
            }
        }
    }
}

struct ServerBackend {
    server: Arc<Server>,
    events: Mutex<Option<Receiver<Value>>>,
}

impl Backend for ServerBackend {
    fn discover(&self) -> Discovery {
        Discovery {
            methods: paneflow_api::catalog()
                .iter()
                .flat_map(paneflow_api::Catalog::iter)
                .map(|descriptor| descriptor.describe_from(true))
                .collect(),
            unavailable: None,
            context: PaneContext::default(),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.server.ask(Asked::Call {
            method: method.to_string(),
            params,
        })
    }

    fn call_granted(
        &self,
        method: &str,
        params: Value,
        grant: Option<&str>,
    ) -> Result<Value, CallError> {
        if crate::surface_types::methods::waits_for_a_host(method, &params) {
            return self.ask(method, params, grant);
        }
        self.call(method, params)
    }

    fn ask(&self, method: &str, params: Value, grant: Option<&str>) -> Result<Value, CallError> {
        self.server.ask(Asked::Prompt {
            method: method.to_string(),
            params,
            grant: grant.map(str::to_string),
        })
    }

    fn check_queue(&self, queued: &Queued, _grant: Option<&str>) -> Result<(), String> {
        self.server
            .ask(Asked::CheckQueue(queued.clone()))
            .map(drop)
            .map_err(|error| error.message)
    }

    fn queue(&self, queued: Queued, _grant: Option<&str>) -> Result<(), CallError> {
        self.server.ask(Asked::Queue(queued)).map(drop)
    }

    fn follow(&self) -> Result<Box<dyn EventFeed>, CallError> {
        lock(&self.events)
            .take()
            .map(|events| {
                Box::new(ServerFeed {
                    events,
                    asked: AtomicBool::new(false),
                }) as Box<dyn EventFeed>
            })
            .ok_or_else(|| {
                CallError::new(
                    "the events of this script are already followed",
                    CallError::UNAVAILABLE,
                )
            })
    }

    fn resolve_session(&self, session: &str) -> Option<SessionIds> {
        let ids = self.server.ask(Asked::Session(session.to_string())).ok()?;
        serde_json::from_value(ids).ok()?
    }

    fn window_attached(&self, _grant: Option<&str>) -> bool {
        self.server.ask(Asked::WindowAttached) == Ok(Value::Bool(true))
    }
}

struct ServerFeed {
    events: Receiver<Value>,
    asked: AtomicBool,
}

impl EventFeed for ServerFeed {
    fn next(&mut self, timeout: Duration) -> FeedFrame {
        if !self.asked.swap(true, Ordering::AcqRel) {
            tell(&FromScript::NextEvent);
        }
        match self.events.recv_timeout(timeout) {
            Ok(event) => {
                self.asked.store(false, Ordering::Release);
                FeedFrame::Event(event)
            }
            Err(_) => FeedFrame::Idle,
        }
    }
}

struct ServerSink;

impl Sink for ServerSink {
    fn log(&self, level: Level, message: &str) {
        tell(&FromScript::Log {
            level: level.label().to_string(),
            message: message.to_string(),
        });
    }

    fn report(&self, message: &str) {
        tell(&FromScript::Report(message.to_string()));
    }
}

fn named(script: &ClientScriptSource) -> String {
    script
        .name
        .clone()
        .unwrap_or_else(|| DEFAULT_NAME.to_string())
}

fn run(
    server: &Arc<Server>,
    sources: &[ClientScriptSource],
    events: Receiver<Value>,
) -> Result<(), String> {
    let mut options = Options::new(Arc::new(ServerSink));
    options.isolated = true;
    options.origin = "event".to_string();
    options.script_name = sources.first().map(named);
    let backend = Arc::new(ServerBackend {
        server: Arc::clone(server),
        events: Mutex::new(Some(events)),
    });
    let runtime = Runtime::new(backend, options)?;
    let chunks = sources
        .iter()
        .map(|script| {
            let name = named(script);
            runtime
                .compile(script.source.as_bytes(), &format!("@{name}"))
                .map_err(|message| {
                    if message.starts_with(&name) {
                        message
                    } else {
                        format!("{name}: {message}")
                    }
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    runtime.attach()?;
    let _ = server.mailbox.set(runtime.mailbox());
    runtime.serve_all(chunks, |report| {
        let loaded = Loaded::new(
            report.ok,
            report.error.map(|error| isolated::clipped(&error)),
            report.keymap,
            super::told(report.problems),
        );
        if !tell(&FromScript::Loaded(Box::new(loaded))) {
            tell(&FromScript::Loaded(Box::new(Loaded::failed(
                "the keys the scripts declare are too large",
            ))));
        }
    });
    if let Some(reason) = runtime.stopped_by() {
        tell(&FromScript::Ended(isolated::clipped(&reason)));
    }
    Ok(())
}

pub fn run_scripts(build: &str) -> ! {
    let server = Arc::new(Server::default());
    let (loads, sources) = channel::<Vec<ClientScriptSource>>();
    let (heard, events) = channel();
    let running = Arc::clone(&server);
    let started = std::thread::Builder::new()
        .name("paneflow-client-lua".into())
        .stack_size(isolated::STACK_BYTES)
        .spawn(move || {
            if let Ok(sources) = sources.recv()
                && let Err(message) = run(&running, &sources, events)
            {
                tell(&FromScript::Loaded(Box::new(Loaded::failed(
                    isolated::clipped(&message),
                ))));
            }
            std::process::exit(0);
        });
    if started.is_err() {
        std::process::exit(1);
    }
    tell(&FromScript::Ready {
        build: build.to_string(),
    });
    let mut from = BufReader::new(std::io::stdin());
    while let Ok(Some(message)) = messages::read(&mut from) {
        server.hear(message, &loads, &heard);
    }
    std::process::exit(0);
}
