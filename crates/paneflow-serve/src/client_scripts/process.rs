use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufReader, PipeReader, PipeWriter, Write as _};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use paneflow_api::methods::clients::ClientScriptSource;
use paneflow_api::methods::config::InvokeContext;
use paneflow_process::{PipedSession, StdioSession};
use paneflow_script::config::{ActionFailure, KeyPress};
use paneflow_script::{CallError, isolated};
use serde_json::Value;

use super::messages::{self, FromScript, Loaded, ToScript};
use super::{ScriptBackend, SlotHeld};

pub const SCRIPT_SUBCOMMAND: &str = "client-script";
pub const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
pub const OUT_OF_MEMORY: i32 = 86;
const START_LIMIT: Duration = Duration::from_secs(20);
const LOAD_LIMIT: Duration = Duration::from_secs(10);
const EVENTS_WAITING: usize = 256;
const CALLS_AT_ONCE: usize = 16;
const BETWEEN_PINGS: Duration = Duration::from_secs(5);
const TURN: Duration = Duration::from_secs(1);
const SILENT_TURNS: usize = 6;
const EXIT_GRACE: Duration = Duration::from_secs(2);
const SMALL_STACK: usize = 256 * 1024;

struct Program {
    path: PathBuf,
    arguments: Vec<OsString>,
    build: String,
}

static PROGRAM: OnceLock<Program> = OnceLock::new();

pub fn run_scripts_in_this_program(build: String) {
    let path = if cfg!(target_os = "linux") {
        Ok(PathBuf::from("/proc/self/exe"))
    } else {
        std::env::current_exe()
    };
    match path {
        Ok(path) => drop(PROGRAM.set(Program {
            path,
            arguments: vec![SCRIPT_SUBCOMMAND.into()],
            build,
        })),
        Err(error) => log::warn!("client scripts are off: {error}"),
    }
}

#[derive(Default)]
struct State {
    ended: Option<String>,
    ready: Option<Sender<String>>,
    loading: Option<Sender<Loaded>>,
    calls: HashMap<u64, Sender<Result<bool, ActionFailure>>>,
    called: u64,
    asked: usize,
    events: VecDeque<Value>,
    wants_event: bool,
    behind: bool,
    answered_ping: bool,
}

pub(super) struct ScriptProcess {
    state: Mutex<State>,
    ended: Condvar,
    messages: Sender<Vec<u8>>,
    session: Mutex<StdioSession>,
}

struct Starting {
    process: Arc<ScriptProcess>,
    ready: Receiver<String>,
    loaded: Receiver<Loaded>,
}

fn failed(error: impl std::fmt::Display) -> String {
    format!("the script could not start: {error}")
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("paneflow-client-script-{name}"))
        .stack_size(SMALL_STACK)
        .spawn(work)
        .map(drop)
}

fn started(slot: SlotHeld, backend: Arc<ScriptBackend>) -> Result<Starting, String> {
    let program = PROGRAM
        .get()
        .ok_or("this server does not run client scripts")?;
    let mut command = Command::new(&program.path);
    command.args(&program.arguments);
    for (name, _) in std::env::vars_os() {
        if !name.eq_ignore_ascii_case("SystemRoot") {
            command.env_remove(name);
        }
    }
    if let Some(folder) = program.path.parent() {
        command.current_dir(folder);
    }
    let PipedSession {
        session,
        stdin,
        stdout,
    } = paneflow_process::spawn_with_only_its_pipes(command).map_err(failed)?;
    let (messages, written) = channel();
    let (ready, becomes_ready) = channel();
    let (loading, loaded) = channel();
    let process = Arc::new(ScriptProcess {
        state: Mutex::new(State {
            ready: Some(ready),
            loading: Some(loading),
            ..State::default()
        }),
        ended: Condvar::new(),
        messages,
        session: Mutex::new(session),
    });
    let reading = Arc::clone(&process);
    spawn("write", move || write(stdin, &written))
        .and_then(|()| {
            std::thread::Builder::new()
                .name("paneflow-client-script-read".into())
                .spawn(move || {
                    let _slot = slot;
                    reading.read(stdout, &backend);
                })
                .map(drop)
        })
        .map_err(|error| {
            process.end("the script could not start");
            failed(error)
        })?;
    Ok(Starting {
        process,
        ready: becomes_ready,
        loaded,
    })
}

fn write(mut stdin: PipeWriter, messages: &Receiver<Vec<u8>>) {
    while let Ok(line) = messages.recv() {
        if line.is_empty() || stdin.write_all(&line).is_err() {
            return;
        }
    }
}

impl ScriptProcess {
    pub fn load(
        slot: SlotHeld,
        backend: Arc<ScriptBackend>,
        sources: Vec<ClientScriptSource>,
    ) -> Result<(Arc<Self>, Loaded), String> {
        let Starting {
            process,
            ready,
            loaded,
        } = started(slot, backend)?;
        let leaver = Arc::clone(&process);
        let _watch = paneflow_host::departure::when_the_caller_leaves(move || {
            leaver.end("the client left while its script loaded");
        });
        match process.loaded(sources, &ready, &loaded) {
            Ok(loaded) if loaded.ok => Ok((process, loaded)),
            Ok(loaded) => {
                process.end("the script did not load");
                Ok((process, loaded))
            }
            Err(message) => {
                process.end(&message);
                Err(process.lock().ended.clone().unwrap_or(message))
            }
        }
    }

    fn loaded(
        self: &Arc<Self>,
        sources: Vec<ClientScriptSource>,
        ready: &Receiver<String>,
        loaded: &Receiver<Loaded>,
    ) -> Result<Loaded, String> {
        let stopped = || self.lock().ended.clone().unwrap_or_default();
        let late = |limit: Duration| {
            format!(
                "timeout: the scripts took more than {} s to load",
                limit.as_secs()
            )
        };
        let build = ready.recv_timeout(START_LIMIT).map_err(|_| {
            Some(stopped())
                .filter(|reason| !reason.is_empty())
                .unwrap_or_else(|| late(START_LIMIT))
        })?;
        if PROGRAM.get().is_none_or(|program| program.build != build) {
            return Err(
                "the Paneflow server was updated on disk; restart it to run client scripts"
                    .to_string(),
            );
        }
        let watched = Arc::clone(self);
        spawn("watch", move || watched.watch()).map_err(failed)?;
        if !self.send(&ToScript::Load(sources)) {
            return Err("the scripts are too large".to_string());
        }
        loaded.recv_timeout(LOAD_LIMIT).map_err(|_| {
            Some(stopped())
                .filter(|reason| !reason.is_empty())
                .unwrap_or_else(|| late(LOAD_LIMIT))
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: &ToScript) -> bool {
        messages::written(message).is_some_and(|line| self.messages.send(line).is_ok())
    }

    pub fn end(&self, reason: &str) {
        self.close(reason);
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
    }

    pub fn ended(&self) -> Option<String> {
        self.lock().ended.clone()
    }

    fn close(&self, reason: &str) {
        let mut state = self.lock();
        if state.ended.is_none() {
            log::info!("a client script ended: {reason}");
            state.ended = Some(reason.to_string());
        }
        state.ready = None;
        state.loading = None;
        state.calls.clear();
        state.events.clear();
        drop(state);
        self.ended.notify_all();
        let _ = self.messages.send(Vec::new());
    }

    pub fn hear(&self, event: &Value) -> Option<String> {
        let mut state = self.lock();
        if state.ended.is_some() {
            return None;
        }
        if state.wants_event {
            state.wants_event = !self.send(&ToScript::Event(event.clone()));
            return None;
        }
        if state.events.len() < EVENTS_WAITING {
            state.events.push_back(event.clone());
            return None;
        }
        (!std::mem::replace(&mut state.behind, true))
            .then(|| event["type"].as_str().unwrap_or_default().to_string())
    }

    pub fn call_function(
        &self,
        index: usize,
        press: KeyPress,
        mut context: InvokeContext,
    ) -> Option<Result<bool, ActionFailure>> {
        let (reply, answer) = channel();
        let id = {
            let mut state = self.lock();
            if state.ended.is_some() {
                return None;
            }
            state.called += 1;
            let id = state.called;
            state.calls.insert(id, reply);
            id
        };
        let sent = self.send(&ToScript::Call {
            id,
            index,
            press: Box::new(press),
            server: context.server.take(),
            servers: std::mem::take(&mut context.servers),
            context: Box::new(context),
        });
        if !sent {
            self.lock().calls.remove(&id);
        }
        answer.recv().ok()
    }

    fn read(self: &Arc<Self>, stdout: PipeReader, backend: &Arc<ScriptBackend>) {
        let mut from = BufReader::new(stdout);
        loop {
            match messages::read(&mut from) {
                Ok(Some(message)) => self.heard(message, backend),
                Ok(None) => break,
                Err(error) => {
                    self.end(&format!("the script was stopped: {error}"));
                    break;
                }
            }
        }
        let status = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wait_for_exit(EXIT_GRACE)
            .and_then(|status| status.code());
        let reason = match status {
            Some(OUT_OF_MEMORY) => "the script was stopped: it took too much memory",
            _ => "the script stopped",
        };
        self.end(reason);
        backend.process_ended(self, &self.ended().unwrap_or_default());
    }

    fn heard(self: &Arc<Self>, message: FromScript, backend: &Arc<ScriptBackend>) {
        match message {
            FromScript::Ready { build } => {
                if let Some(ready) = self.lock().ready.take() {
                    let _ = ready.send(build);
                }
            }
            FromScript::Loaded(loaded) => {
                if let Some(loading) = self.lock().loading.take() {
                    let _ = loading.send(*loaded);
                }
            }
            FromScript::Called { id, result } => {
                if let Some(reply) = self.lock().calls.remove(&id) {
                    let _ = reply.send(result);
                }
            }
            FromScript::Ask { id, asked } if asked.is_quick() => {
                self.reply(id, backend.answer(asked));
            }
            FromScript::Ask { id, asked } => self.answer(id, asked, backend),
            FromScript::NextEvent => {
                let mut state = self.lock();
                match state.events.pop_front() {
                    Some(event) => {
                        state.wants_event = !self.send(&ToScript::Event(event));
                    }
                    None => {
                        state.wants_event = true;
                        state.behind = false;
                    }
                }
            }
            FromScript::Pong => self.lock().answered_ping = true,
            FromScript::Log { level, message } => backend.log(&level, &message),
            FromScript::Ended(reason) => self.close(&isolated::clipped(&reason)),
            FromScript::Report(message) => backend.report(&message),
        }
    }

    fn answer(self: &Arc<Self>, id: u64, asked: messages::Asked, backend: &Arc<ScriptBackend>) {
        let full = {
            let mut state = self.lock();
            let full = state.asked >= CALLS_AT_ONCE;
            state.asked += usize::from(!full);
            full
        };
        let refuse = |message: String| {
            self.reply(id, Err(CallError::new(message, CallError::UNAVAILABLE)));
        };
        if full {
            return refuse(format!(
                "a client script makes at most {CALLS_AT_ONCE} calls at once"
            ));
        }
        let (process, backend) = (Arc::clone(self), Arc::clone(backend));
        let spawned = std::thread::Builder::new()
            .name("paneflow-client-script-call".into())
            .spawn(move || {
                let result = backend.answer(asked);
                process.lock().asked -= 1;
                process.reply(id, result);
            });
        if let Err(error) = spawned {
            self.lock().asked -= 1;
            refuse(format!("the server cannot run the call: {error}"));
        }
    }

    fn reply(&self, id: u64, result: Result<Value, CallError>) {
        if !self.send(&ToScript::Answer { id, result }) {
            self.send(&ToScript::Answer {
                id,
                result: Err(CallError::new(
                    "the answer is too large for a client script",
                    CallError::UNAVAILABLE,
                )),
            });
        }
    }

    fn watch(&self) {
        let mut silent = None;
        loop {
            let state = self.lock();
            let wait = silent.map_or(BETWEEN_PINGS, |_| TURN);
            let (mut state, _) = self
                .ended
                .wait_timeout_while(state, wait, |state| state.ended.is_none())
                .unwrap_or_else(PoisonError::into_inner);
            if state.ended.is_some() {
                return;
            }
            silent = match silent {
                Some(_) if state.answered_ping => None,
                Some(turns) if turns >= SILENT_TURNS => {
                    drop(state);
                    return self.end("timeout: the script was stopped, it no longer answered");
                }
                Some(turns) => Some(turns + 1),
                None => {
                    state.answered_ping = false;
                    self.send(&ToScript::Ping);
                    Some(1)
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use paneflow_api::Principal;
    use paneflow_api::methods::config::{BindingTarget, KeyBindingRow, Keymap};
    use paneflow_host::departure::Departure;
    use paneflow_host::worker_lane::{BindingOutcome, BindingRequest, KeyRequest, LaneCaller};

    use super::super::ClientScripts;
    use super::*;
    use crate::layout_authority::ConnectionId;

    const SCRIPT_BUILD: &str = "test";
    const WATCHED_SILENCE: Duration =
        Duration::from_secs(BETWEEN_PINGS.as_secs() + TURN.as_secs() * SILENT_TURNS as u64);

    fn line_of(message: &FromScript) -> String {
        String::from_utf8(messages::written(message).unwrap())
            .unwrap()
            .trim_end()
            .to_string()
    }

    fn ready_after(folder: &std::path::Path, delay: Duration, keymap: Keymap) -> Program {
        let ready = line_of(&FromScript::Ready {
            build: SCRIPT_BUILD.into(),
        });
        let loaded = line_of(&FromScript::Loaded(Box::new(Loaded::new(
            true,
            None,
            keymap,
            Vec::new(),
        ))));
        let seconds = delay.as_secs();
        #[cfg(windows)]
        {
            let path = folder.join("slow.cmd");
            let waits = seconds + 1;
            std::fs::write(
                &path,
                format!(
                    "@echo off\r\n%SystemRoot%\\System32\\ping.exe -n {waits} 127.0.0.1 >nul\r\n\
                     echo {ready}\r\nset /p line=\r\necho {loaded}\r\nset /p line=\r\n"
                ),
            )
            .unwrap();
            Program {
                path: PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                    .join("System32")
                    .join("cmd.exe"),
                arguments: vec!["/d".into(), "/c".into(), path.into()],
                build: SCRIPT_BUILD.into(),
            }
        }
        #[cfg(unix)]
        {
            let path = folder.join("slow.sh");
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\nsleep {seconds}\necho '{ready}'\nread line\necho '{loaded}'\nread line\n"
                ),
            )
            .unwrap();
            Program {
                path: "/bin/sh".into(),
                arguments: vec![path.into()],
                build: SCRIPT_BUILD.into(),
            }
        }
    }

    fn load_when_ready_after(delay: Duration) -> Result<(Arc<ScriptProcess>, Loaded), String> {
        let folder = tempfile::tempdir().unwrap();
        let program = ready_after(folder.path(), delay, Keymap::default());
        assert!(PROGRAM.set(program).is_ok(), "one script program a process");
        let scripts = ClientScripts::default();
        let backend = Arc::new(ScriptBackend {
            worker: std::sync::Weak::new(),
            voice: Arc::new(|_, _| Ok(Value::Null)),
            stopped: Arc::new(|_| {}),
            client_id: "client:test".into(),
            connection: ConnectionId::INTERNAL,
            departure: Arc::new(Departure::default()),
        });
        let slot = scripts.take_slot(&Principal::Window).unwrap();
        let loaded = ScriptProcess::load(slot, backend, Vec::new());
        if let Ok((process, _)) = &loaded {
            process.end("the test is over");
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        while scripts.running() > 0 {
            assert!(Instant::now() < deadline, "the process never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        loaded
    }

    #[test]
    fn a_client_with_its_own_script_finds_what_init_lua_binds_while_it_loads() {
        let home = tempfile::tempdir().unwrap();
        let opens = home.path().join("opens");
        let ran = |key: &str| home.path().join(format!("{key} ran"));
        std::fs::write(
            paneflow_home::init_lua_path_in(home.path()),
            format!(
                "while not paneflow.fs.exists({opens:?}) do end\n\
                 for _, key in ipairs{{ 'f5', 'f6' }} do\n\
                   paneflow.action{{ name = 'greet_' .. key, title = 'Greet', run = function()\n\
                     paneflow.fs.write({:?} .. '/' .. key .. ' ran', 'yes') end }}\n\
                 end\n\
                 paneflow.bind('f5', 'greet_f5')",
                home.path(),
            ),
        )
        .unwrap();
        let running = crate::test_host::open_quiet_worker(
            home.path(),
            crate::worker::Launching {
                first_load_wait: Duration::from_secs(600),
                ..Default::default()
            },
        );
        let keymap = Keymap {
            bindings: vec![KeyBindingRow {
                key: "f6".into(),
                keys: vec!["f6".into()],
                mode: None,
                action: "greet_f6".into(),
                args: None,
                source: "keys.lua:1".into(),
                target: BindingTarget::Lua,
                function: None,
                of_the_client: false,
            }],
            ..Keymap::default()
        };
        let program = ready_after(home.path(), Duration::ZERO, keymap);
        assert!(PROGRAM.set(program).is_ok(), "one script program a process");
        let lane = running.control_lane();
        let press = |key: &str| {
            let caller = LaneCaller {
                client_id: "client:scripted",
                principal: &Principal::Window,
                peer: None,
                user: None,
            };
            let typed = KeyRequest {
                chords: vec![paneflow_host::client_key::Chord::parse(key).unwrap()],
                ..Default::default()
            };
            lane.handle_binding(&caller, 0, 0, BindingRequest::Key(typed))
        };
        let caller = LaneCaller {
            client_id: "client:scripted",
            principal: &Principal::Window,
            peer: None,
            user: None,
        };
        let source = paneflow_api::methods::clients::ClientScriptSource {
            name: Some("keys.lua".into()),
            source: "paneflow.bind('f6', 'greet_f6')".into(),
        };
        lane.set_script(
            &caller,
            vec![source],
            Arc::new(|_, _| Ok(Value::Null)),
            Arc::new(|_| {}),
        )
        .unwrap();
        std::thread::scope(|scope| {
            let pressed = ["f5", "f6"].map(|key| (key, scope.spawn(move || press(key))));
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&opens, "").unwrap();
            for (key, pressed) in pressed {
                let outcome = pressed.join().unwrap();
                assert!(
                    outcome
                        .as_ref()
                        .is_ok_and(|outcome| *outcome != BindingOutcome::Unbound),
                    "{key}: {outcome:?}"
                );
                let deadline = Instant::now() + Duration::from_secs(60);
                while !ran(key).exists() {
                    assert!(Instant::now() < deadline, "the action of {key} never ran");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        running.stop();
    }

    #[test]
    fn a_process_slower_to_start_than_the_watched_silence_still_loads() {
        let delay = WATCHED_SILENCE + Duration::from_secs(3);
        assert!(delay < START_LIMIT);
        match load_when_ready_after(delay) {
            Ok((_, loaded)) => assert!(loaded.ok),
            Err(reason) => panic!("a healthy script was refused: {reason}"),
        }
    }

    #[test]
    fn a_process_never_ready_is_ended_at_the_start_limit() {
        match load_when_ready_after(Duration::from_secs(600)) {
            Ok(_) => panic!("a process that was never ready loaded"),
            Err(reason) => assert_eq!(
                reason,
                format!(
                    "timeout: the scripts took more than {} s to load",
                    START_LIMIT.as_secs()
                )
            ),
        }
    }
}
