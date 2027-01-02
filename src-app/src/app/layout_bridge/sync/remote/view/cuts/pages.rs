use std::net::TcpListener;
#[cfg(not(target_os = "macos"))]
use std::net::TcpStream;

use super::files::Downloads;
use super::*;
#[cfg(not(target_os = "macos"))]
use crate::app::layout_bridge::client::Incoming;
use crate::external_open::OpenedPages;

const SIGN_IN: &str = "https://id.example/authorize?client=7";

impl Lab {
    fn asked_to_open(&mut self, pane: u64, url: &str, forward: Value) -> Value {
        let endpoint = self.server.as_ref().unwrap().endpoint.clone();
        let listed = call(
            &endpoint,
            "client.list",
            json!({"performs": "open_url"}),
            PATIENCE,
        );
        let clients = listed["clients"].as_array().unwrap();
        assert_eq!(clients.len(), 1, "{listed}");
        let window = clients[0]["client_id"].clone();
        let surface = self.surface_of(pane);
        self.click_into(pane);
        self.type_text("k");
        let asked = json!({"surface_id": surface});
        let shows_the_pane = || {
            let described = call(&endpoint, "surface.describe", asked.clone(), PATIENCE);
            described["surface"]["owner"] == window
        };
        self.pump("the window that shows the pane", |_, _| shows_the_pane());
        let performed = call(
            &endpoint,
            "client.perform",
            json!({
                "client_id": window,
                "action": "open_url",
                "args": {"url": url, "forward": forward},
                "surface_id": surface,
            }),
            PATIENCE,
        );
        performed["result"].clone()
    }

    fn pages(&mut self) -> Vec<String> {
        self.cx
            .update(|_, cx| std::mem::take(&mut cx.global_mut::<OpenedPages>().0))
    }

    fn wait_for_a_page(&mut self) -> Vec<String> {
        self.pump("a page", |_, cx| !cx.global::<OpenedPages>().0.is_empty());
        self.pages()
    }

    fn says(&mut self, message: &str) {
        self.pump(message, |app, _| {
            app.toast_messages().iter().any(|said| said == message)
        });
    }

    #[cfg(not(target_os = "macos"))]
    fn told_the_ports(&mut self, pane: u64, ports: &[u16]) {
        let surface = self.surface_of(pane);
        let ports: Vec<Value> = ports
            .iter()
            .map(|port| json!({"port": port, "address": "127.0.0.2", "protocol": "tcp", "first_seen_at_ms": 0, "pid": 42}))
            .collect();
        self.app.update(&mut self.cx, |app, _| {
            let host = &mut app.remote_hosts.hosts[0];
            let session = host.session_of(surface).unwrap();
            host.receive(Incoming::Surface(json!({
                "type": "terminal.ports_changed",
                "session": session,
                "payload": {"status": "ok", "ports": ports, "processes": []},
            })));
        });
    }

    fn forwards(&self) -> usize {
        self.app
            .read_with(&self.cx, |app, _| app.remote_hosts.forwards(None).len())
    }
}

#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn a_sign_in_of_the_host_comes_back_through_the_same_port_until_it_is_over(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(a_sign_in_of_the_host_comes_back_through_the_same_port_until_it_is_over)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.cx.update(|_, cx| cx.set_global(OpenedPages::default()));
    let program = TcpListener::bind("127.0.0.2:0").unwrap();
    let port = program.local_addr().unwrap().port();
    let pane = lab.shown_panes()[0];
    let back = json!({"port": port, "address": "127.0.0.2", "pid": 42});
    assert_eq!(
        lab.asked_to_open(pane, SIGN_IN, back.clone()),
        json!({"opened": true})
    );
    assert_eq!(lab.wait_for_a_page(), [SIGN_IN]);
    lab.says(&format!(
        "Forwarding localhost:{port} for sign-in\nThe forward closes when the sign-in is over."
    ));
    let _browser = TcpStream::connect(("127.0.0.1", port)).unwrap();
    program.accept().unwrap();

    lab.asked_to_open(pane, SIGN_IN, back);
    assert_eq!(lab.wait_for_a_page(), [SIGN_IN]);
    assert_eq!(lab.forwards(), 1);

    lab.told_the_ports(pane, &[port]);
    lab.pump_a_moment();
    assert_eq!(lab.forwards(), 1);
    lab.told_the_ports(pane, &[]);
    lab.pump("the end of the forward", |app, _| {
        app.remote_hosts.forwards(None).is_empty()
    });
    lab.leave();
}

#[gpui::test]
fn a_sign_in_page_opens_even_when_its_port_is_taken_on_this_computer(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_sign_in_page_opens_even_when_its_port_is_taken_on_this_computer) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.cx.update(|_, cx| cx.set_global(OpenedPages::default()));
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let pane = lab.shown_panes()[0];
    lab.asked_to_open(pane, SIGN_IN, json!({"port": port}));
    assert_eq!(lab.wait_for_a_page(), [SIGN_IN]);
    lab.says(&format!(
        "Could not forward localhost:{port} for sign-in\nAnother program on this computer is using port {port}. The page may not be able to finish the sign-in."
    ));
    assert_eq!(lab.forwards(), 0);
    lab.leave();
}

#[gpui::test]
fn a_program_opens_a_file_from_its_host_and_from_this_computer(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_program_opens_a_file_from_its_host_and_from_this_computer) {
        return;
    }
    let mut lab = Lab::open(cx);
    let downloads = Downloads::of(&mut lab);
    let report = lab.home.path().join("a report.txt");
    std::fs::write(&report, "passed").unwrap();
    let pane = lab.shown_panes()[0];
    let path = report.to_str().unwrap().replace('\\', "/");
    let url = format!(
        "file:///{}",
        path.trim_start_matches('/').replace(' ', "%20")
    );
    lab.asked_to_open(pane, &url, Value::Null);
    lab.pump("the report", |_, _| {
        !downloads.fake.opened.lock().unwrap().is_empty()
    });
    let opened = downloads.opened();
    assert_ne!(opened, std::slice::from_ref(&report));
    assert_eq!(std::fs::read_to_string(&opened[0]).unwrap(), "passed");

    lab.app.update(&mut lab.cx, |app, cx| {
        let asked = serde_json::from_value(json!({"url": url})).unwrap();
        app.open_url_reply(asked, cx);
    });
    lab.pump("the report of this computer", |_, _| {
        !downloads.fake.opened.lock().unwrap().is_empty()
    });
    assert_eq!(downloads.opened(), [report]);
    lab.leave();
}
