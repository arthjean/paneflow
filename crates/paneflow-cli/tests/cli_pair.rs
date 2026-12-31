#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use paneflow_relay::{AccessList, Config, Ready};
use serde_json::Value;

use crate::ssh_questions::Terminal;
use crate::support::InProcessServer;

const PATIENCE: Duration = Duration::from_secs(60);

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .stdin(Stdio::null());
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command
}

struct Said {
    code: i32,
    out: String,
    err: String,
}

impl From<Output> for Said {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

fn said_in_time(mut command: Command) -> Said {
    let kept = tempfile::tempdir().unwrap();
    let [out, err] = ["out", "err"].map(|name| kept.path().join(name));
    let mut child = command
        .stdout(std::fs::File::create(&out).unwrap())
        .stderr(std::fs::File::create(&err).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let [stdout, stderr] = [out, err].map(|path| std::fs::read(path).unwrap());
    let Some(status) = status else {
        panic!(
            "{command:?} never ended: {}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
    };
    Output {
        status,
        stdout,
        stderr,
    }
    .into()
}

fn run(home: &Path, args: &[&str]) -> Said {
    said_in_time(command(home, args))
}

fn ok(home: &Path, args: &[&str]) -> String {
    let said = run(home, args);
    assert_eq!(said.code, 0, "{args:?}: {}{}", said.out, said.err);
    said.out
}

fn read(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&ok(home, args)).unwrap()
}

struct LocalRelay {
    address: String,
    port: u16,
    folder: tempfile::TempDir,
    runtime: Option<tokio::runtime::Runtime>,
}

impl LocalRelay {
    fn off() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let address = format!("http://127.0.0.1:{port}/");
        std::fs::write(
            folder.path().join("relay.toml"),
            format!("address = '{address}'\nservers = 'servers'\nlisten = ['127.0.0.1:{port}']\n"),
        )
        .unwrap();
        Self {
            address,
            port,
            folder,
            runtime: None,
        }
    }

    fn allowing(&mut self, servers: &[(&str, &str)]) {
        self.runtime = None;
        let config = Config::read(&self.folder.path().join("relay.toml")).unwrap();
        let mut list = AccessList::default();
        for (server, name) in servers {
            list.allow(server.parse().unwrap(), name).unwrap();
        }
        list.write(config.servers()).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.spawn(Ready::check(config).unwrap().serve());
        let deadline = Instant::now() + PATIENCE;
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < deadline, "the relay never listened");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.runtime = Some(runtime);
    }
}

fn link_in(screen: &str) -> String {
    let screen = regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|[\r\n]")
        .unwrap()
        .replace_all(screen, "")
        .into_owned();
    let link = regex::Regex::new(r#"pair "(paneflow://pair\?[^"]+)""#).unwrap();
    link.captures(&screen).expect("a link is shown")[1].to_owned()
}

fn waiting_device(owner: &Path) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let request = read(owner, &["pair", "list", "--json"])["request"].take();
        if !request.is_null() {
            return request;
        }
        assert!(Instant::now() < deadline, "no device asked to pair");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn joining(home: &Path, args: &[&str]) -> std::thread::JoinHandle<Said> {
    let command = command(home, args);
    std::thread::spawn(move || said_in_time(command))
}

#[test]
fn two_command_lines_pair_through_a_relay_set_from_one_of_them() {
    let (studio, laptop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (studio, laptop) = (studio.path(), laptop.path());
    let _servers = [
        InProcessServer::start(studio),
        InProcessServer::start(laptop),
    ];
    let mut relay = LocalRelay::off();

    assert!(ok(studio, &["pair", "relay"]).starts_with("No relay is set."));
    let unset = run(studio, &["pair", "--no-wait"]);
    assert_eq!((unset.code, unset.out.as_str()), (1, ""));
    assert!(unset.err.contains("Set a relay first"), "{}", unset.err);
    for (address, reason) in [
        ("http://relay.example.com/", "must start with https://"),
        ("relay", "This is not a relay address"),
    ] {
        let refused = run(studio, &["pair", "relay", address]);
        assert_eq!(refused.code, 1, "{address}");
        assert!(refused.err.contains(reason), "{}", refused.err);
    }
    assert!(ok(studio, &["pair", "relay"]).starts_with("No relay is set."));

    let off = run(studio, &["pair", "relay", &relay.address]);
    assert_eq!(off.code, 1);
    assert!(
        off.out.contains("Reason: Could not reach the relay"),
        "{}",
        off.out
    );

    let somebody = format!("ed25519:{}", "0".repeat(64));
    relay.allowing(&[(&somebody, "somebody")]);
    let unknown = run(studio, &["pair", "relay", &relay.address]);
    assert_eq!(unknown.code, 1);
    let allow = regex::Regex::new(r"paneflow-relay allow (ed25519:[0-9a-f]{64}) (\S+)").unwrap();
    let shown = allow
        .captures(&unknown.out)
        .expect("the command to allow it");
    relay.allowing(&[(&shown[1], &shown[2])]);
    let ready = ok(studio, &["pair", "relay", &relay.address]);
    assert!(ready.contains("State: ready"), "{ready}");
    relay.allowing(&[(&somebody, "somebody")]);
    let revoked = ok(studio, &["pair", "relay"]);
    assert!(
        revoked.contains("State: does not allow this server"),
        "{revoked}"
    );
    relay.allowing(&[(&shown[1], &shown[2])]);
    ok(studio, &["pair", "relay", &relay.address]);
    let ready = ok(studio, &["pair", "relay"]);
    assert!(ready.contains("State: ready"), "{ready}");

    let owner = Terminal::running(studio, &["pair", "--name", "Studio"]);
    owner.wait_for("Press Ctrl+C to cancel it.");
    let link = link_in(&owner.text());
    let turned_away = joining(laptop, &["pair", &link]);
    owner.wait_for("[y/n]");
    owner.press("n\r");
    owner.wait_for("Waiting for another device.");
    let turned_away = turned_away.join().unwrap();
    assert_eq!(turned_away.code, 1);
    assert!(
        turned_away
            .err
            .contains("The other computer declined this request."),
        "{}",
        turned_away.err
    );
    let joined = joining(laptop, &["pair", &link, "--name", "lab"]);
    let code = waiting_device(studio)["code"].as_str().unwrap().to_owned();
    let code = format!("{} {}", &code[..3], &code[3..]);
    owner.wait_for(&format!("the code {code}"));
    owner.press("y\r");
    let joined = joined.join().unwrap();
    assert_eq!(joined.code, 0, "{}", joined.err);
    assert!(joined.err.contains(&format!("the code {code}")));
    assert!(joined.out.contains("Paired with lab."), "{}", joined.out);
    let (succeeded, shown) = owner.finish();
    assert!(succeeded && shown.contains("Paired "), "{shown}");
    assert!(ok(laptop, &["-S", "lab", "ls", "--json"]).starts_with(['{', '[']));

    let devices = read(studio, &["pair", "list", "--json"])["devices"].take();
    let id = devices[0]["id"].as_str().unwrap();
    assert!(ok(studio, &["pair", "list"]).contains(id));
    let left = read(studio, &["pair", "remove", id, "--json"]);
    assert_eq!(left["devices"], Value::Null, "{left}");
    assert_ne!(run(laptop, &["-S", "lab", "ls"]).code, 0);
}

#[test]
fn a_link_left_open_is_answered_by_other_commands_and_every_refusal_is_readable() {
    let (studio, laptop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (studio, laptop) = (studio.path(), laptop.path());
    std::fs::write(
        paneflow_home::config_path_in(studio),
        r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
    )
    .unwrap();
    let _servers = [
        InProcessServer::start(studio),
        InProcessServer::start(laptop),
    ];
    let open = || {
        let opened = read(studio, &["pair", "--json", "--name", "Studio"]);
        assert!(opened["pairing"]["open_until"].is_string(), "{opened}");
        opened["link"].as_str().unwrap().to_owned()
    };

    let declined = joining(laptop, &["pair", &open()]);
    let request = waiting_device(studio);
    let wrong = run(studio, &["pair", "confirm", "ed25519:0"]);
    assert_ne!(wrong.code, 0);
    let code = request["code"].as_str().unwrap();
    let spaced = format!("{} {}", &code[..3], &code[3..]);
    assert!(ok(studio, &["pair", "list"]).contains(&spaced));
    let left = read(studio, &["pair", "reject", &spaced, "--json"]);
    assert_eq!(left["request"], Value::Null);
    assert!(left["open_until"].is_string(), "{left}");
    let declined = declined.join().unwrap();
    assert_eq!(declined.code, 1);
    assert!(
        declined
            .err
            .contains("The other computer declined this request."),
        "{}",
        declined.err
    );

    let closed = ok(studio, &["pair", "--no-wait"]).trim().to_owned();
    assert!(closed.starts_with("paneflow://pair?"), "{closed}");
    assert!(ok(studio, &["pair", "close"]).contains("no longer works"));
    assert!(read(studio, &["pair", "close", "--json"]).is_object());
    let late = run(laptop, &["pair", &closed]);
    assert_eq!(late.code, 1);
    assert!(
        late.err.contains("has expired or was already used"),
        "{}",
        late.err
    );

    #[cfg(windows)]
    assert_ne!(
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) },
        0
    );
    let terminal = Terminal::running(studio, &["pair"]);
    terminal.wait_for("Press Ctrl+C to cancel it.");
    let interrupted = link_in(&terminal.text());
    terminal.press("\x03");
    let (succeeded, shown) = terminal.finish();
    assert!(
        !succeeded && shown.contains("The link no longer works."),
        "{shown}"
    );
    assert_eq!(run(laptop, &["pair", &interrupted]).code, 1);

    let terminal = Terminal::running(studio, &["pair"]);
    terminal.wait_for("paneflow://pair?");
    terminal.press("\x03");
    let (succeeded, shown) = terminal.finish();
    assert!(
        !succeeded && shown.contains("The link no longer works."),
        "{shown}"
    );
    assert_eq!(
        read(studio, &["pair", "list", "--json"])["open_until"],
        Value::Null
    );

    let damaged = run(laptop, &["pair", "https://example.com/"]);
    assert_eq!(damaged.code, 1);
    assert!(
        damaged.err.contains("not a valid pairing link"),
        "{}",
        damaged.err
    );

    let joined = joining(laptop, &["pair", &open(), "--json"]);
    let request = waiting_device(studio);
    let paired = read(
        studio,
        &[
            "pair",
            "confirm",
            request["device_id"].as_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(paired["devices"].as_array().unwrap().len(), 1);
    let joined = joined.join().unwrap();
    assert_eq!(joined.code, 0, "{}", joined.err);
    assert_eq!(
        serde_json::from_str::<Value>(&joined.out).unwrap()["host"]["label"],
        "Studio"
    );

    let other = tempfile::tempdir().unwrap();
    let _other = InProcessServer::start(other.path());
    std::fs::copy(
        paneflow_home::config_path_in(studio),
        paneflow_home::config_path_in(other.path()),
    )
    .unwrap();
    let opened = read(other.path(), &["pair", "--json", "--name", "studio"]);
    let taken = run(laptop, &["pair", opened["link"].as_str().unwrap()]);
    assert_eq!(taken.code, 1);
    assert!(
        taken.err.contains("Choose another name with --name"),
        "{}",
        taken.err
    );
    let unasked = read(other.path(), &["pair", "list", "--json"]);
    assert!(unasked["open_until"].is_string() && unasked["request"].is_null());

    let away = run(
        laptop,
        &["-S", "ssh://nowhere", "pair", "paneflow://pair?a=x"],
    );
    assert_eq!(away.code, 3);
    assert!(
        away.err.contains("-S cannot target a local-only command"),
        "{}",
        away.err
    );
}
