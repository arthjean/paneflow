use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use paneflow_config::schema::OnQuit;
use paneflow_host::service::StartsAt;
use paneflow_tray::{Tray, Updates};
use serde_json::{Value, json};

use super::menu::{self, Server};
use super::window_link::{self, WindowCommand};
use super::{ACTION_FLAG, Owner, spawn_apart};
use crate::ai_types::AgentState;

const TICK: Duration = Duration::from_secs(1);
const ASK_SERVER_EVERY: Duration = Duration::from_secs(2);
const SERVER_PATIENCE: Duration = Duration::from_secs(3);
const PREVIOUS_ICON_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(100);
const FIRST_SERVER_WAIT: Duration = Duration::from_secs(60);
const LOST_SERVER_WAIT: Duration = Duration::from_secs(15);
const FAILED: i32 = 1;

struct Helper {
    home: PathBuf,
    owner: Owner,
    server: Mutex<Option<Server>>,
    leaving: AtomicBool,
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Running(Box<Server>),
    Stopped,
    Nothing,
}

#[derive(Debug, PartialEq, Eq)]
enum Quit {
    Leave,
    Confirm,
    Stop,
}

pub(super) fn run(home: &Path) -> i32 {
    if !paneflow_home::is_default_home(home) {
        unsafe { std::env::set_var(paneflow_home::HOME_ENV, home) };
    }
    unsafe { std::env::remove_var(paneflow_home::SERVER_ENV) };
    paneflow_home::serve_from(home);
    log_to_file(home);
    match show(home) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("paneflow: the tray icon stopped: {error}");
            FAILED
        }
    }
}

fn log_to_file(home: &Path) {
    if let Ok(file) = File::create(paneflow_home::tray_log_path_in(home)) {
        let _ = env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or("warn,zbus=off"),
        )
        .target(env_logger::Target::Pipe(Box::new(file)))
        .try_init();
    }
}

fn show(home: &Path) -> io::Result<()> {
    let owner = Owner::of(&super::program()?)?;
    let Some(_only_icon) = claim(home, &owner)? else {
        return Ok(());
    };
    let helper = Arc::new(Helper {
        home: home.to_path_buf(),
        owner,
        server: Mutex::new(None),
        leaving: AtomicBool::new(false),
    });
    helper.hear();
    let chosen = Arc::clone(&helper);
    let worker = Arc::clone(&helper);
    Tray {
        id: "paneflow".to_string(),
        view: helper.view(),
        primary: menu::OPEN,
        paint: super::glyph::paint,
        choose: Arc::new(move |id| chosen.choose(id)),
    }
    .run(move |updates| worker.follow(&updates))
}

fn claim(home: &Path, owner: &Owner) -> io::Result<Option<File>> {
    let lock = paneflow_home::open_lock_file(&paneflow_home::tray_lock_path_in(home))?;
    let deadline = Instant::now() + PREVIOUS_ICON_WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
            Err(std::fs::TryLockError::WouldBlock) => {}
        }
        if Instant::now() >= deadline || !owner.is_named_in(home) {
            return Ok(None);
        }
        std::thread::sleep(LOCK_RETRY);
    }
}

fn call(home: &Path, method: &str) -> io::Result<Option<Value>> {
    let asked = json!({
        "api_revision": paneflow_api::history::API_REVISION,
        "method": method,
        "payload": {},
    });
    let endpoint = paneflow_home::host_endpoint_path(home);
    let reply = paneflow_wire::client::call_once(endpoint.as_path(), &asked, SERVER_PATIENCE)?;
    Ok(reply.json().map(|mut reply| reply["payload"].take()))
}

fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn hear_server(home: &Path) -> Heard {
    match call(home, "server.status") {
        Ok(status) => status
            .as_ref()
            .and_then(server_in)
            .map_or(Heard::Nothing, |server| Heard::Running(Box::new(server))),
        Err(error) if is_absent(&error) => Heard::Stopped,
        Err(error) => {
            log::debug!("paneflow: the server did not answer the tray icon: {error}");
            Heard::Nothing
        }
    }
}

fn server_starts_with_the_machine(home: &Path) -> bool {
    paneflow_host::service::state_of(home)
        .is_some_and(|service| service.starts_at == Some(StartsAt::Boot))
}

fn quit_without_a_window(home: &Path) -> Quit {
    let config =
        paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(home));
    match call(home, "agent.snapshot") {
        Ok(snapshot) if snapshot.as_ref().is_some_and(every_agent_is_idle) => Quit::Stop,
        Err(error) if is_absent(&error) => Quit::Leave,
        _ if config.resolved_on_quit() == OnQuit::Stop => Quit::Confirm,
        _ => Quit::Stop,
    }
}

fn every_agent_is_idle(snapshot: &Value) -> bool {
    snapshot["sessions"].as_array().is_some_and(|sessions| {
        sessions
            .iter()
            .filter_map(|session| session["activity"]["state"].as_str())
            .all(|state| AgentState::parse(state).is_some_and(|state| !state.is_busy()))
    })
}

fn server_in(status: &Value) -> Option<Server> {
    Some(Server {
        version: status["version"].as_str()?.to_string(),
        tailscale: serde_json::from_value(status["tailscale"].clone()).ok(),
    })
}

fn is_time_to_leave(lost_for: Duration, seen_a_server: bool) -> bool {
    lost_for
        > if seen_a_server {
            LOST_SERVER_WAIT
        } else {
            FIRST_SERVER_WAIT
        }
}

impl Helper {
    fn server(&self) -> Option<Server> {
        self.server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn hear(&self) -> bool {
        let heard = match hear_server(&self.home) {
            Heard::Running(server) => Some(*server),
            Heard::Stopped => None,
            Heard::Nothing => return self.server().is_some(),
        };
        let running = heard.is_some();
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = heard;
        running
    }

    fn view(&self) -> paneflow_tray::View {
        menu::view(
            self.server().as_ref(),
            crate::update::last_check::read_in(&self.home),
            SystemTime::now(),
        )
    }

    fn follow(&self, updates: &Updates) {
        let mut asked = Instant::now();
        let mut needed = Instant::now();
        let mut running = self.server().is_some();
        let mut seen_a_server = running;
        loop {
            if !self.owner.is_named_in(&self.home) {
                return;
            }
            if self.leaving.load(Ordering::Acquire) {
                self.owner.withdraw_from(&self.home);
                return;
            }
            if asked.elapsed() >= ASK_SERVER_EVERY {
                running = self.hear();
                asked = Instant::now();
            }
            seen_a_server |= running;
            if running || window_link::window_is_open(&self.home) {
                needed = Instant::now();
            } else if is_time_to_leave(needed.elapsed(), seen_a_server) {
                self.owner.withdraw_from(&self.home);
                return;
            }
            updates.show(self.view());
            std::thread::sleep(TICK);
        }
    }

    fn choose(&self, id: u32) {
        let done = match id {
            menu::OPEN => self.on_the_window(WindowCommand::Show),
            menu::CHECK_FOR_UPDATES => self.on_the_window(WindowCommand::CheckForUpdates),
            menu::SETTINGS => self.on_the_window(WindowCommand::Settings),
            menu::QUIT => self.quit(),
            menu::COPY_VERSION => {
                paneflow_tray::copy_text(&menu::version_info(self.server().as_ref()))
            }
            menu::TAILSCALE_LINK => self
                .server()
                .and_then(|server| server.tailscale_link())
                .map_or(Ok(()), |url| crate::external_open::open_url(&url)),
            menu::TAILSCALE_DNS => crate::external_open::open_url(menu::DNS_URL),
            menu::COPY_TAILSCALE_ERROR => self
                .server()
                .and_then(|server| server.tailscale_error().map(str::to_owned))
                .map_or(Ok(()), |error| paneflow_tray::copy_text(&error)),
            _ => Ok(()),
        };
        if let Err(error) = done {
            log::warn!("paneflow: a tray menu choice failed: {error}");
        }
    }

    fn on_the_window(&self, command: WindowCommand) -> io::Result<()> {
        if window_link::ask(&self.home, &command).is_ok() {
            return Ok(());
        }
        let command = command.name();
        let arguments = [OsStr::new(ACTION_FLAG), OsStr::new(&*command)];
        spawn_apart(&self.owner.program, &arguments, &self.home, Stdio::null())
    }

    fn quit(&self) -> io::Result<()> {
        let (command, without_a_window) = if server_starts_with_the_machine(&self.home) {
            (WindowCommand::QuitBesideTheServer, Quit::Leave)
        } else {
            (WindowCommand::Quit, quit_without_a_window(&self.home))
        };
        if window_link::ask(&self.home, &command).is_ok() {
            return Ok(());
        }
        match without_a_window {
            Quit::Leave => {}
            Quit::Confirm => return self.on_the_window(WindowCommand::ConfirmQuit),
            Quit::Stop => {
                if let Err(error) = self.stop_server() {
                    log::warn!("paneflow: the tray could not stop the server: {error}");
                }
            }
        }
        self.leaving.store(true, Ordering::Release);
        Ok(())
    }

    fn stop_server(&self) -> io::Result<()> {
        let mut stop = Command::new(&self.owner.program);
        stop.args(super::STOP_THE_SERVER)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            stop.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let stopped = stop.output()?;
        if stopped.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                String::from_utf8_lossy(&stopped.stderr).trim().to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner_in(home: &Path) -> Owner {
        let program = home.join("paneflow");
        std::fs::write(&program, b"program").unwrap();
        let owner = Owner::of(&program).unwrap();
        owner.name_in(home).unwrap();
        owner
    }

    #[test]
    fn one_home_shows_one_icon_and_a_dismissed_one_stops_waiting() {
        let home = tempfile::tempdir().unwrap();
        let owner = owner_in(home.path());
        let first = claim(home.path(), &owner).unwrap();
        assert!(first.is_some());
        assert!(owner.already_shows_in(home.path()));
        std::fs::remove_file(paneflow_home::tray_owner_path_in(home.path())).unwrap();
        assert!(claim(home.path(), &owner).unwrap().is_none());
        drop(first);
        assert!(claim(home.path(), &owner).unwrap().is_some());
        owner.name_in(home.path()).unwrap();
        assert!(!owner.already_shows_in(home.path()));
        owner.withdraw_from(home.path());
        assert!(!owner.is_named_in(home.path()));
    }

    #[test]
    fn an_absent_server_is_stopped() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(hear_server(home.path()), Heard::Stopped);
    }

    #[test]
    fn the_icon_outlives_a_short_restart() {
        let short = Duration::from_secs(5);
        let long = Duration::from_secs(20);
        assert!(!is_time_to_leave(short, true));
        assert!(is_time_to_leave(long, true));
        assert!(!is_time_to_leave(long, false));
    }

    #[test]
    fn quitting_without_a_window_or_a_server_only_removes_the_icon() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(quit_without_a_window(home.path()), Quit::Leave);
    }

    #[test]
    fn quitting_without_a_window_stops_the_server_and_asks_only_if_the_config_says_stop() {
        let home = tempfile::tempdir().unwrap();
        let config = paneflow_home::config_path_in(home.path());
        std::fs::write(&config, r#"{"on_quit": "stop"}"#).unwrap();
        let server = crate::test_server::TestServer::start(home.path());
        assert_eq!(quit_without_a_window(home.path()), Quit::Stop);

        let (shell, args) = if cfg!(windows) {
            let works = r"prompt $E]7501;state=working$E\$G";
            ("cmd.exe", vec!["/D", "/K", works])
        } else {
            let works = r"printf '\033]7501;state=working\007'; sleep 600";
            ("/bin/sh", vec!["-c", works])
        };
        let program = server
            .host()
            .create(paneflow_host::CreateSession {
                shell: Some(shell.into()),
                args: args.into_iter().map(str::to_owned).collect(),
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap()
            .manifest;

        let answer = crate::test_server::call(
            &paneflow_home::host_endpoint_path(home.path()),
            "agent.event",
            json!({
                "session": program.session,
                "kind": "ai.prompt_submit",
                "tool": "claude",
                "emitted_at_ms": 1_700_000_000_000_u64,
                "runtime_generation": program.generation,
                "hook_payload": {"hook_event_name": "UserPromptSubmit"},
            }),
            SERVER_PATIENCE,
        );
        assert_eq!(answer["accepted"], true, "{answer}");
        let deadline = Instant::now() + Duration::from_secs(30);
        while quit_without_a_window(home.path()) != Quit::Confirm {
            assert!(Instant::now() < deadline, "the agent at work goes unseen");
            std::thread::sleep(LOCK_RETRY);
        }
        std::fs::write(&config, "{}").unwrap();
        assert_eq!(quit_without_a_window(home.path()), Quit::Stop);
        server.stop();
    }

    #[test]
    fn only_an_agent_at_work_or_waiting_for_you_is_worth_a_question() {
        let agents = |states: &[&str]| {
            let sessions: Vec<_> = states
                .iter()
                .map(|state| json!({"activity": {"state": state}}))
                .collect();
            json!({"sessions": sessions})
        };
        assert!(every_agent_is_idle(&agents(&[])));
        assert!(every_agent_is_idle(
            &json!({"sessions": [{"activity": null}]})
        ));
        assert!(!every_agent_is_idle(&agents(&["a newer state"])));
        assert!(every_agent_is_idle(&agents(&["finished", "errored"])));
        for busy in [AgentState::Thinking, AgentState::WaitingForInput] {
            assert!(!every_agent_is_idle(&agents(&[
                "finished",
                busy.wire_str()
            ])));
        }
        assert!(!every_agent_is_idle(&json!({})));
    }

    #[test]
    fn a_status_without_a_version_is_not_a_server() {
        assert_eq!(server_in(&json!({"tailscale": null})), None);
        assert_eq!(
            server_in(&json!({"version": "1.2.3"})),
            Some(Server {
                version: "1.2.3".into(),
                tailscale: None
            })
        );
    }
}
