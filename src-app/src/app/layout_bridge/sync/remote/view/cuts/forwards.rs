use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};

use super::*;
use crate::external_open::OpenedPages;
use crate::port_forward::{Address, Stage};

const CLOSED_BY_THE_HOST: &str = "The tunnel was closed on the host.";

fn echoing_program() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            std::thread::spawn(move || {
                let lines = BufReader::new(client.try_clone().unwrap()).lines();
                for line in lines.map_while(Result::ok) {
                    writeln!(client, "echo {line}").unwrap();
                }
            });
        }
    });
    port
}

fn answer(client: &mut TcpStream, line: &str) -> String {
    client.set_read_timeout(Some(PATIENCE)).unwrap();
    writeln!(client, "{line}").unwrap();
    let mut answer = String::new();
    BufReader::new(client).read_line(&mut answer).unwrap();
    answer
}

impl Lab {
    fn open_the_forward_prompt(&mut self) {
        self.painted("main-panel");
        self.cx.dispatch_action(crate::ForwardPort);
        self.cx.run_until_parked_with_frame();
    }

    fn type_in_the_palette(&mut self, text: &str) -> Vec<(String, Option<String>)> {
        self.app.update(&mut self.cx, |app, cx| {
            app.command_palette_filter(text, cx);
            app.command_palette_entries(cx)
        })
    }

    fn choose_in_the_palette(&mut self, label: &str) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| app.command_palette_choose(label, window, cx));
        });
        self.cx.run_until_parked_with_frame();
    }

    fn wait_for_the_toast(&mut self, message: &str) {
        self.pump(message, |app, _| {
            app.toast_messages().iter().any(|said| said == message)
        });
    }

    fn forwarded_ports(&self) -> Vec<Option<u16>> {
        self.app.read_with(&self.cx, |app, _| {
            let rows = app.remote_hosts.forwards(None);
            rows.iter().map(|row| row.port()).collect()
        })
    }

    fn forward(&mut self, typed: &str) -> u16 {
        self.open_the_forward_prompt();
        self.type_in_the_palette(typed);
        self.choose_in_the_palette(&format!("Forward {typed}"));
        self.pump("the forward", |app, _| {
            app.remote_hosts.forwards(None)[0].port().is_some()
        });
        self.forwarded_ports()[0].unwrap()
    }

    fn tunnels_on_the_host(&self) -> Vec<Value> {
        let endpoint = &self.server.as_ref().unwrap().endpoint;
        let listed = call(
            endpoint,
            "workspace.list_surfaces",
            json!({"workspace_id": self.workspace}),
            PATIENCE,
        );
        let surfaces = listed["surfaces"].as_array().unwrap();
        let tunnels = surfaces.iter().filter(|one| one["type"] == "tunnel");
        tunnels.map(|one| one["surface_id"].clone()).collect()
    }

    fn wait_for_no_tunnel(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        while !self.tunnels_on_the_host().is_empty() {
            assert!(Instant::now() < deadline, "the tunnel stays on the host");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn opened_pages(&mut self) -> Vec<String> {
        self.cx
            .update(|_, cx| std::mem::take(&mut cx.global_mut::<OpenedPages>().0))
    }

    fn record_the_pages(&mut self) {
        self.cx
            .update(|_, cx| cx.set_global(OpenedPages::default()));
    }
}

#[gpui::test]
fn a_port_of_the_host_answers_on_this_computer_until_its_forward_is_closed(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(a_port_of_the_host_answers_on_this_computer_until_its_forward_is_closed)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.record_the_pages();
    let port = echoing_program();
    lab.open_the_forward_prompt();
    assert_eq!(lab.type_in_the_palette("nowhere"), []);
    let notice = lab
        .app
        .read_with(&lab.cx, |app, cx| app.palette_empty_notice(cx));
    assert_eq!(notice, "Type a port on Lab, such as 8080");
    let new = format!("Forward localhost:{port}");
    assert_eq!(
        lab.type_in_the_palette(&port.to_string()),
        [(
            new.clone(),
            Some("From Lab to a port on this computer".into())
        )]
    );
    lab.choose_in_the_palette(&new);
    lab.pump("the forward", |app, _| {
        app.remote_hosts.forwards(None)[0].port().is_some()
    });
    let here = lab.forwarded_ports()[0].unwrap();
    assert_ne!(here, port, "the program already holds its own port");
    lab.wait_for_the_toast(&format!("Forwarding localhost:{here}"));
    assert!(lab.opened_pages().is_empty());
    assert_eq!(lab.tunnels_on_the_host().len(), 1);

    let mut first = TcpStream::connect(("127.0.0.1", here)).unwrap();
    let mut second = TcpStream::connect(("127.0.0.1", here)).unwrap();
    assert_eq!(answer(&mut first, "one"), "echo one\n");
    assert_eq!(answer(&mut second, "two"), "echo two\n");
    lab.open_the_forward_prompt();
    let row = |status: &str| {
        (
            format!("localhost:{here}"),
            Some(format!("Lab:{port}{status}")),
        )
    };
    assert_eq!(lab.type_in_the_palette(""), [row(" · 2 connections")]);
    drop(second);
    lab.pump("one connection left", |app, _| {
        let rows = app.remote_hosts.forwards(None);
        matches!(rows[0].stage, Stage::Ready { connections: 1, .. })
    });
    let page = format!("http://localhost:{port}/app?tab=2");
    assert_eq!(lab.type_in_the_palette(&page), [row(" · 1 connection")]);
    lab.choose_in_the_palette(&format!("localhost:{here}"));
    assert_eq!(
        lab.opened_pages(),
        [format!("http://localhost:{here}/app?tab=2")]
    );
    assert_eq!(lab.forwarded_ports().len(), 1);

    lab.cx.dispatch_action(crate::ClosePortForward);
    lab.cx.run_until_parked_with_frame();
    lab.choose_in_the_palette(&format!("localhost:{here}"));
    lab.wait_for_the_toast(&format!("Closed localhost:{here}"));
    assert_eq!(lab.forwarded_ports(), []);
    let mut left = Vec::new();
    let _ = first.read_to_end(&mut left);
    assert!(left.is_empty());
    lab.wait_for_no_tunnel();
    lab.leave();
}

#[gpui::test]
fn a_forward_survives_a_cut_and_ends_with_its_host(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_forward_survives_a_cut_and_ends_with_its_host) {
        return;
    }
    let mut lab = Lab::open(cx);
    let (first, second) = (echoing_program(), echoing_program());
    let here = lab.forward(&format!("localhost:{first}"));
    lab.forward(&format!("127.0.0.1:{second}"));
    lab.cut_the_control_link();
    lab.app.update(&mut lab.cx, |app, _| {
        let rows = app.port_forwards_to_close();
        let details = rows
            .iter()
            .map(|(label, row)| (label.as_str(), &*row.detail));
        assert_eq!(rows.len(), 3);
        assert!(
            details
                .clone()
                .any(|row| row == ("Close all port forwards", "2 forwards"))
        );
        assert!(
            details
                .clone()
                .any(|(_, detail)| detail == format!("Lab:{first} · Reconnecting…"))
        );
    });
    lab.come_back();
    let mut client = TcpStream::connect(("127.0.0.1", here)).unwrap();
    assert_eq!(answer(&mut client, "again"), "echo again\n");
    assert_eq!(lab.tunnels_on_the_host().len(), 2);

    lab.app.update(&mut lab.cx, |app, _| {
        let wake = app.app_wake.clone();
        app.remote_hosts.toggle(LAB, wake);
    });
    assert_eq!(lab.forwarded_ports(), []);
    lab.wait_for_no_tunnel();
    lab.leave();
}

#[gpui::test]
fn a_local_link_of_a_remote_pane_opens_through_a_forward(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_local_link_of_a_remote_pane_opens_through_a_forward) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.record_the_pages();
    let port = echoing_program();
    let pane = lab.shown_panes()[0];
    let terminal = lab.terminal_of(pane);
    let follow = |lab: &mut Lab, path: &str| {
        let address = Address::of_a_local_page(&format!("http://0.0.0.0:{port}{path}")).unwrap();
        terminal.update(&mut lab.cx, |_, cx| {
            cx.emit(TerminalEvent::OpenForwardedPage(address));
        });
        lab.cx.run_until_parked_with_frame();
    };
    follow(&mut lab, "/first");
    lab.pump("the page", |_, cx| !cx.global::<OpenedPages>().0.is_empty());
    let here = lab.forwarded_ports()[0].unwrap();
    assert_eq!(
        lab.opened_pages(),
        [format!("http://localhost:{here}/first")]
    );
    follow(&mut lab, "/second");
    assert_eq!(
        lab.opened_pages(),
        [format!("http://localhost:{here}/second")]
    );
    assert_eq!(lab.forwarded_ports(), [Some(here)]);

    let tunnel = lab.tunnels_on_the_host().remove(0);
    let endpoint = lab.server.as_ref().unwrap().endpoint.clone();
    call(
        &endpoint,
        "surface.close",
        json!({"surface_id": tunnel}),
        PATIENCE,
    );
    let _client = TcpStream::connect(("127.0.0.1", here)).unwrap();
    lab.wait_for_the_toast(&format!(
        "Could not forward localhost:{port}\n{CLOSED_BY_THE_HOST}"
    ));
    assert_eq!(lab.forwarded_ports(), []);
    lab.leave();
}

#[gpui::test]
fn a_local_workspace_has_no_port_to_forward(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_local_workspace_has_no_port_to_forward) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.show_the_local_workspace();
    let app = lab.app.clone();
    lab.cx.update(|window, cx| {
        app.update(cx, |app, cx| app.focus_active_pane(window, cx));
    });
    lab.open_the_forward_prompt();
    lab.cx.dispatch_action(crate::ClosePortForward);
    lab.cx.run_until_parked_with_frame();
    let said = lab.app.read_with(&lab.cx, |app, _| {
        assert!(!app.command_palette_is_open());
        app.toast_messages()
    });
    assert_eq!(
        said,
        [
            "Port forwarding needs a workspace on a remote host.",
            "There are no port forwards to close."
        ]
    );
    lab.leave();
}
