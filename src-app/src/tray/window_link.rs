use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::Listener as _;
use interprocess::local_socket::{Listener, Stream};

const PATIENCE: Duration = Duration::from_secs(3);
const ACCEPT_RETRY: Duration = Duration::from_millis(200);
const MAX_REQUEST: u64 = 64;
const PING: &str = "ping";
const TAKEN: &[u8] = b"ok\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowCommand {
    Show,
    CheckForUpdates,
    Settings,
    Quit,
    QuitBesideTheServer,
    ConfirmQuit,
}

impl WindowCommand {
    const ALL: [Self; 6] = [
        Self::Show,
        Self::CheckForUpdates,
        Self::Settings,
        Self::Quit,
        Self::QuitBesideTheServer,
        Self::ConfirmQuit,
    ];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::CheckForUpdates => "check-for-updates",
            Self::Settings => "settings",
            Self::Quit => "quit",
            Self::QuitBesideTheServer => "quit-beside-the-server",
            Self::ConfirmQuit => "confirm-quit",
        }
    }

    pub(super) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.name() == name)
    }
}

pub(crate) fn serve(home: &Path, commands: smol::channel::Sender<WindowCommand>) -> io::Result<()> {
    let listener = paneflow_host::server::bind_owner_only(
        &paneflow_home::window_endpoint_path(home),
        "paneflow window",
    )?;
    std::thread::Builder::new()
        .name("paneflow-window-link".into())
        .spawn(move || accept(&listener, &commands))
        .map(drop)
}

fn accept(listener: &Listener, commands: &smol::channel::Sender<WindowCommand>) {
    while !commands.is_closed() {
        let stream = match listener.accept() {
            Ok(stream) => stream,
            Err(error) => {
                log::debug!("paneflow: a tray connection failed: {error}");
                std::thread::sleep(ACCEPT_RETRY);
                continue;
            }
        };
        let commands = commands.clone();
        let _ = std::thread::Builder::new()
            .name("paneflow-window-request".into())
            .spawn(move || {
                if let Err(error) = answer(stream, &commands) {
                    log::debug!("paneflow: a tray request failed: {error}");
                }
            });
    }
}

fn answer(stream: Stream, commands: &smol::channel::Sender<WindowCommand>) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.by_ref().take(MAX_REQUEST).read_line(&mut line)?;
    let name = line.trim_end();
    if name != PING {
        let command = WindowCommand::named(name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown request"))?;
        commands.try_send(command).map_err(io::Error::other)?;
    }
    let stream = stream.get_mut();
    stream.write_all(TAKEN)?;
    stream.flush()
}

pub(super) fn window_is_open(home: &Path) -> bool {
    ask_for(home, PING).is_ok()
}

pub(super) fn ask(home: &Path, command: WindowCommand) -> io::Result<()> {
    ask_for(home, command.name())
}

fn ask_for(home: &Path, name: &str) -> io::Result<()> {
    let endpoint = paneflow_home::window_endpoint_path(home);
    let mut window = paneflow_wire::Duplex::connect(&endpoint, PATIENCE)?;
    window
        .send_half()
        .send_all(format!("{name}\n").as_bytes(), PATIENCE)?;
    let deadline = Instant::now() + PATIENCE;
    let mut reply = Vec::new();
    let mut buffer = [0u8; 16];
    while reply.len() < TAKEN.len() {
        match window.recv_half().recv(&mut buffer, deadline)? {
            0 => break,
            read => reply.extend_from_slice(&buffer[..read]),
        }
    }
    if reply == TAKEN {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the window did not take the request",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_takes_the_commands_it_knows_and_a_ping_reaches_no_one() {
        let home = tempfile::tempdir().unwrap();
        assert!(!window_is_open(home.path()));
        assert!(ask(home.path(), WindowCommand::Show).is_err());
        let (sender, commands) = smol::channel::unbounded();
        serve(home.path(), sender).unwrap();
        assert!(window_is_open(home.path()));
        assert!(commands.is_empty());
        for command in WindowCommand::ALL {
            ask(home.path(), command).unwrap();
            assert_eq!(commands.try_recv(), Ok(command));
        }
        assert!(ask_for(home.path(), "format-disk").is_err());
        assert!(commands.is_empty());
        #[cfg(unix)]
        let _ = std::fs::remove_file(paneflow_home::window_endpoint_path(home.path()));
    }
}
