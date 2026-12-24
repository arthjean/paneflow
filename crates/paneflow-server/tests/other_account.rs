#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_wire::client::{Control, Opened, Tunnelled, hello, tunnel};
use paneflow_wire::data::{DataStream, TERMINAL_SUBPROTOCOL, Ticket};
use serde_json::{Value, json};

use crate::child;
use crate::one_server::{PATIENCE, Server, serve, server_executable, stop_server};

const ACCOUNT: &str = "PANEFLOW_SECOND_ACCOUNT";
const ENDPOINT: &str = "PF_TEST_ENDPOINT";
const FOREIGN_TICKET: &str = "PF_TEST_FOREIGN_TICKET";
const ANSWER: &str = "the other account says ";

fn open(endpoint: &Path) -> Result<Box<Control>, String> {
    match Control::open(
        endpoint,
        &hello(API_REVISION, API_MIN_REVISION, None),
        PATIENCE,
    ) {
        Ok(Opened::Welcome(control)) => Ok(control),
        Ok(_) => Err("not welcomed".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

fn asked(client: &mut Control, method: &str, payload: Value) -> Value {
    let answer = client.call(method, payload).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

fn new_ticket(client: &mut Control, session: &Value) -> String {
    let connected = asked(
        client,
        "data.connect",
        json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
    );
    connected["ticket"].as_str().unwrap().to_string()
}

fn streams(endpoint: &Path, ticket: &str) -> bool {
    let ticket = Ticket::decode(ticket).unwrap();
    DataStream::hello(endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE).is_ok()
}

#[test]
#[ignore = "runs as the second account of another test"]
fn call_the_server_from_here() {
    let endpoint = PathBuf::from(std::env::var_os(ENDPOINT).unwrap());
    let answer = match open(&endpoint) {
        Err(refusal) => json!({"refused": refusal}),
        Ok(mut client) => {
            let who = asked(&mut client, "system.whoami", json!({}));
            let listed = asked(&mut client, "client.list", json!({}));
            let created = asked(
                &mut client,
                "session.create",
                json!({"cwd": "/", "shell": "/bin/sh"}),
            );
            let ticket = new_ticket(&mut client, &created["session"]);
            let unknown = format!("/api/pairing/dial?server={}", "A".repeat(43));
            let dialed = match tunnel(endpoint.as_path(), &unknown, PATIENCE).unwrap() {
                Tunnelled::Refused(answer) => answer.status,
                Tunnelled::Open(_) => 101,
            };
            json!({
                "dialed": dialed,
                "who": who,
                "listed": listed,
                "session": created["session"],
                "own_ticket": streams(&endpoint, &ticket),
                "foreign_ticket": std::env::var(FOREIGN_TICKET)
                    .is_ok_and(|ticket| streams(&endpoint, &ticket)),
            })
        }
    };
    println!("\n{ANSWER}{answer}");
}

struct Bench {
    folder: tempfile::TempDir,
    endpoint: PathBuf,
    server: Option<Server>,
}

impl Bench {
    fn open(flags: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        loosen(folder.path());
        let home = folder.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let program = folder.path().join("other-account");
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        loosen(&program);
        let endpoint = folder.path().join("host.sock");
        let mut arguments = vec!["--endpoint", endpoint.to_str().unwrap()];
        arguments.extend(flags);
        let server = serve(&home, &server_executable(), &arguments);
        let deadline = std::time::Instant::now() + PATIENCE;
        while open(&endpoint).is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "the server never answered"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Self {
            folder,
            endpoint,
            server: Some(server),
        }
    }

    fn home(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    fn as_the_other_account(&self, endpoint: &Path, ticket: &str) -> Value {
        let account = std::env::var(ACCOUNT).expect("PANEFLOW_SECOND_ACCOUNT names an account");
        let output = Command::new("sudo")
            .args(["-n", "-u", &account, "env"])
            .arg(format!("{ENDPOINT}={}", endpoint.display()))
            .arg(format!("{FOREIGN_TICKET}={ticket}"))
            .arg(self.folder.path().join("other-account"))
            .args([
                "--exact",
                child::name(call_the_server_from_here),
                "--ignored",
                "--nocapture",
            ])
            .current_dir("/")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        let answer = said.lines().find_map(|line| line.strip_prefix(ANSWER));
        serde_json::from_str(answer.unwrap_or_else(|| panic!("{output:?}"))).unwrap()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Ok(mut client) = open(&self.endpoint) {
            let _ = client.call("server.stop", json!({}));
        }
        if let Some(server) = self.server.take() {
            stop_server(server);
        }
    }
}

fn loosen(path: &Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o777)).unwrap();
}

#[test]
#[ignore = "needs sudo and PANEFLOW_SECOND_ACCOUNT, another account of this machine"]
fn without_the_option_another_account_is_refused_even_by_a_loosened_socket() {
    let bench = Bench::open(&[]);
    let by_the_socket = bench.as_the_other_account(&bench.endpoint, "");
    assert!(by_the_socket.get("refused").is_some(), "{by_the_socket}");
    loosen(&bench.endpoint);
    let by_the_server = bench.as_the_other_account(&bench.endpoint, "");
    assert!(by_the_server.get("refused").is_some(), "{by_the_server}");
}

#[test]
#[ignore = "needs sudo and PANEFLOW_SECOND_ACCOUNT, another account of the group of this one"]
fn a_group_member_let_in_has_the_same_rights_under_its_own_name_and_no_ticket_of_the_owner() {
    let bench = Bench::open(&["--socket-mode", "0660"]);
    let mut owner = open(&bench.endpoint).unwrap();
    let shell = json!({"cwd": bench.home(), "shell": "/bin/sh"});
    let own = asked(&mut owner, "session.create", shell);
    let ticket = new_ticket(&mut owner, &own["session"]);
    let member = bench.as_the_other_account(&bench.endpoint, &ticket);
    assert!(member.get("refused").is_none(), "{member}");
    let account = std::env::var(ACCOUNT).unwrap();
    let uid = Command::new("id").args(["-u", &account]).output().unwrap();
    let uid: u32 = String::from_utf8_lossy(&uid.stdout).trim().parse().unwrap();
    let listed = member["listed"]["clients"].as_array().unwrap();
    let listed = listed
        .iter()
        .find(|client| client["identity"]["uid"] == uid)
        .unwrap_or_else(|| panic!("{member}"));
    for identity in [&member["who"]["identity"], &listed["identity"]] {
        assert_eq!(identity["uid"], uid, "{member}");
        assert_eq!(identity["display"], format!("uid {uid}"), "{member}");
    }
    assert_eq!(member["dialed"], 403, "{member}");
    assert_eq!(member["own_ticket"], true, "{member}");
    assert_eq!(member["foreign_ticket"], false, "{member}");
    let listed = asked(&mut owner, "session.list", json!({}));
    assert!(
        listed
            .to_string()
            .contains(member["session"].as_str().unwrap()),
        "{listed}"
    );

    let inside = bench.folder.path().join("inside");
    std::fs::create_dir(&inside).unwrap();
    let sandboxed = json!({"cwd": inside, "shell": "/bin/sh", "sandbox": true});
    let pane = asked(&mut owner, "session.create", sandboxed);
    let endpoint =
        paneflow_home::pane_endpoint_path(&bench.home(), pane["session"].as_str().unwrap());
    let mut opened = endpoint.as_path();
    while opened != bench.folder.path() {
        loosen(opened);
        opened = opened.parent().unwrap();
    }
    assert!(open(&endpoint).is_ok(), "the owner reaches the pane socket");
    let member = bench.as_the_other_account(&endpoint, "");
    assert!(member.get("refused").is_some(), "{member}");
}
