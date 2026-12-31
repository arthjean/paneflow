use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use paneflow_host::pages::{program_dir_in, program_in};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home, ok};
use crate::support::ServerProcess;

const PATIENCE: Duration = Duration::from_secs(60);
const SIGN_IN: &str =
    "https://id.example/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback";

struct Window {
    link: Link,
    events: Receiver<LinkEvent>,
}

impl Window {
    fn open(home: &Path) -> Self {
        let hello = LinkHello::new("app", "a window", "1").performing(["open_url"]);
        let endpoint = paneflow_home::host_endpoint_path(home);
        let (link, events) = Link::open_with_channel(&endpoint, hello).unwrap();
        Self { link, events }
    }

    fn opens(&self) -> Value {
        loop {
            let LinkEvent::Event {
                event_type,
                payload,
            } = self.events.recv_timeout(PATIENCE).unwrap()
            else {
                continue;
            };
            if event_type != "client.perform" {
                continue;
            }
            assert_eq!(payload["action"], "open_url", "{payload}");
            assert_eq!(payload["origin"], "cli", "{payload}");
            let reply = json!({"request_id": payload["request_id"], "result": {"opened": true}});
            self.link.call("client.reply", reply, PATIENCE).unwrap();
            return payload;
        }
    }
}

fn said(command: &mut Command) -> (Option<i32>, String) {
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    (output.status.code(), said)
}

#[test]
fn a_program_in_a_pane_opens_its_pages_in_the_connected_window() {
    let home = configured_home(json!({}));
    let _server = ServerProcess::start(home.path());
    let cwd = home.path().to_str().unwrap();
    ok(home.path(), &["new", "--name", "web", "--cwd", cwd]);
    let listed = ok(home.path(), &["ls", "--json"]);
    let pane = listed["surfaces"][0]["surface_id"].clone();

    let shim = program_in(home.path());
    std::fs::create_dir_all(program_dir_in(home.path())).unwrap();
    std::fs::copy(crate::paneflow_executable(), &shim).unwrap();
    let open = |arguments: &[&str]| {
        let mut asked = command(home.path(), &[]);
        let mut shim = Command::new(&shim);
        shim.args(arguments);
        for (name, value) in asked.env_remove(paneflow_home::SERVER_ENV).get_envs() {
            match value {
                Some(value) => shim.env(name, value),
                None => shim.env_remove(name),
            };
        }
        shim.env("PANEFLOW_SURFACE_ID", pane.to_string());
        shim
    };
    let (code, error) = said(&mut open(&[SIGN_IN]));
    assert_eq!(
        (code, error.as_str()),
        (
            Some(3),
            "paneflow-open: no Paneflow window is connected to open it"
        )
    );

    let window = Window::open(home.path());
    let (code, error) = said(&mut open(&["https://example.com", "nowhere.txt"]));
    assert_eq!(
        (code, error.as_str()),
        (
            Some(3),
            "paneflow-open: nowhere.txt: no such file, and not a URL"
        )
    );
    std::thread::scope(|scope| {
        let asking = scope.spawn(|| said(&mut open(&["-v", SIGN_IN])));
        let asked = window.opens();
        assert_eq!(asked["surface_id"], pane, "{asked}");
        assert_eq!(
            asked["args"],
            json!({"url": SIGN_IN, "forward": {"port": 8976}})
        );
        let (code, why) = asking.join().unwrap();
        assert_eq!(code, Some(0), "{why}");
        assert!(why.contains("the only window connected"), "{why}");
        assert!(why.contains("asking for a forward of port 8976"), "{why}");
    });

    let report = home.path().join("a report.html");
    std::fs::write(&report, "passed").unwrap();
    std::thread::scope(|scope| {
        let asking = scope.spawn(|| said(&mut open(&[report.to_str().unwrap()])));
        let url = window.opens()["args"]["url"].take();
        let url = url.as_str().unwrap();
        assert!(
            url.starts_with("file:///") && url.ends_with("/a%20report.html"),
            "{url}"
        );
        assert_eq!(asking.join().unwrap(), (Some(0), String::new()));
    });

    std::thread::scope(|scope| {
        let mut verb = command(home.path(), &["open", "mailto:me@example.com"]);
        verb.env_remove(paneflow_home::SERVER_ENV);
        let asking = scope.spawn(move || said(&mut verb));
        let asked = window.opens();
        assert_eq!(asked["args"], json!({"url": "mailto:me@example.com"}));
        assert_eq!(asking.join().unwrap(), (Some(0), String::new()));
    });

    let second = Window::open(home.path());
    let (code, error) = said(&mut open(&["https://example.com"]));
    assert_eq!(code, Some(3), "{error}");
    assert!(error.contains("2 windows are connected"), "{error}");
    assert!(error.ends_with("name one with --client"), "{error}");
    drop(second);
}
