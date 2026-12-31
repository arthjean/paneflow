use gpui::{Context, Window};
use paneflow_api::methods::config::ReturnPort;

use crate::PaneFlowApp;
use crate::app::command_palette::Scope;
use crate::app::layout_bridge::sync::{ForwardNews, ForwardRow, SignIn};
use crate::app::remote_files::FAILED_MS;
use crate::port_forward::{Address, Stage, Target};

pub(crate) const NO_PORT_FORWARDS: &str = "No port forwards";
const NOTHING_TO_CLOSE: &str = "There are no port forwards to close.";
const NEEDS_A_REMOTE_WORKSPACE: &str = "Port forwarding needs a workspace on a remote host.";

#[derive(Debug, Clone)]
enum Choice {
    Start(Address),
    Browse(u64, Option<Address>),
    Close(u64),
    CloseAll,
}

#[derive(Debug, Clone)]
pub(crate) struct PortForwardChoice {
    choice: Choice,
    pub(crate) detail: String,
}

impl PortForwardChoice {
    pub(crate) fn is_what_was_typed(&self) -> bool {
        matches!(self.choice, Choice::Start(_) | Choice::Browse(_, Some(_)))
    }

    pub(crate) fn keywords(&self) -> &'static str {
        match self.choice {
            Choice::CloseAll => "stop|every",
            _ => "",
        }
    }
}

fn title(row: &ForwardRow) -> String {
    match row.port() {
        Some(port) => format!("localhost:{port}"),
        None => format!("Forwarding {}…", row.target),
    }
}

fn place(target: &Target, machine: &str) -> String {
    if target.is_localhost() {
        format!("{machine}:{}", target.port)
    } else {
        format!("{target} via {machine}")
    }
}

fn status(row: &ForwardRow) -> Option<String> {
    match row.stage {
        Stage::Starting => Some("Starting…".into()),
        _ if row.reconnecting => Some("Reconnecting…".into()),
        Stage::Ready { connections: 0, .. } | Stage::Ended(_) => None,
        Stage::Ready { connections: 1, .. } => Some("1 connection".into()),
        Stage::Ready { connections, .. } => Some(format!("{connections} connections")),
    }
}

fn detail(row: &ForwardRow) -> String {
    let place = place(&row.target, &row.machine);
    match status(row) {
        Some(status) => format!("{place} · {status}"),
        None => place,
    }
}

impl PaneFlowApp {
    fn shown_host_label(&self) -> &str {
        self.remote_hosts
            .shown_host()
            .and_then(|id| self.remote_hosts.host(id))
            .map_or("the host", |item| &item.host.label)
    }

    pub(crate) fn forward_port_placeholder(&self) -> String {
        format!("Port, host:port, or URL on {}", self.shown_host_label())
    }

    pub(crate) fn forward_port_notice(&self) -> String {
        format!("Type a port on {}, such as 8080", self.shown_host_label())
    }

    pub(crate) fn refusal_to_forward(&self) -> Option<String> {
        match self.remote_hosts.shown_host() {
            Some(host) => self.remote_hosts.refuses_to_forward(host),
            None => Some(NEEDS_A_REMOTE_WORKSPACE.into()),
        }
    }

    pub(crate) fn ports_to_forward(&self, typed: &str) -> Vec<(String, PortForwardChoice)> {
        let Some(host) = self.remote_hosts.shown_host() else {
            return Vec::new();
        };
        let mut rows = self.remote_hosts.forwards(Some(host));
        let mut typed = Address::typed(typed);
        let running = typed
            .as_ref()
            .and_then(|typed| rows.iter().position(|row| row.target == typed.target));
        if let Some(running) = running {
            rows[..=running].rotate_right(1);
        }
        let new = typed.take_if(|_| running.is_none()).map(|address| {
            let label = format!("Forward {}", address.target);
            let detail = format!(
                "From {} to a port on this computer",
                self.shown_host_label()
            );
            let choice = Choice::Start(address);
            (label, PortForwardChoice { choice, detail })
        });
        let running = rows.iter().map(|row| {
            let choice = Choice::Browse(row.id, typed.take());
            let detail = detail(row);
            (title(row), PortForwardChoice { choice, detail })
        });
        new.into_iter().chain(running).collect()
    }

    pub(crate) fn port_forwards_to_close(&self) -> Vec<(String, PortForwardChoice)> {
        let rows = self.remote_hosts.forwards(None);
        let all = (rows.len() > 1).then(|| {
            let detail = format!("{} forwards", rows.len());
            let choice = Choice::CloseAll;
            (
                "Close all port forwards".to_owned(),
                PortForwardChoice { choice, detail },
            )
        });
        let each = rows.iter().map(|row| {
            let choice = Choice::Close(row.id);
            let detail = detail(row);
            (title(row), PortForwardChoice { choice, detail })
        });
        each.chain(all).collect()
    }

    pub(crate) fn choose_port_forward(
        &mut self,
        choice: PortForwardChoice,
        cx: &mut Context<Self>,
    ) {
        match choice.choice {
            Choice::Start(address) => {
                if let Some(host) = self.remote_hosts.shown_host().map(str::to_owned) {
                    self.forward_port_of(&host, address, false, cx);
                }
            }
            Choice::Browse(id, address) => {
                if let Some(page) = self.remote_hosts.page_of_forward(id, address) {
                    self.open_external_url(page, cx);
                }
            }
            Choice::Close(id) => {
                let rows = self.remote_hosts.forwards(None);
                let Some(row) = rows.iter().find(|row| row.id == id) else {
                    return;
                };
                let closed = match row.port() {
                    Some(port) => format!("Closed localhost:{port}"),
                    None => format!("Closed {}", row.target),
                };
                self.remote_hosts.close_forward(id);
                self.show_toast(closed, cx);
            }
            Choice::CloseAll => {
                self.remote_hosts.close_every_forward();
                self.show_toast("Closed all port forwards", cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn forward_port_of(
        &mut self,
        host: &str,
        address: Address,
        opens: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.remote_hosts.refuses_to_forward(host) {
            self.show_toast(reason, cx);
            return;
        }
        let wake = self.app_wake.clone();
        if let Some(page) = self.remote_hosts.forward(host, address, opens, &wake) {
            self.open_external_url(page, cx);
        }
        cx.notify();
    }

    pub(crate) fn forward_a_sign_in(
        &mut self,
        host: &str,
        back: &ReturnPort,
        surface: Option<u64>,
        sign_in: SignIn,
        cx: &mut Context<Self>,
    ) {
        let page = match self.remote_hosts.refuses_to_forward(host) {
            Some(reason) => {
                self.tell_a_failed_sign_in(back.port, &reason, cx);
                sign_in.into_page()
            }
            None => {
                let target = Target::on_the_host(back.address.as_deref(), back.port);
                let wake = self.app_wake.clone();
                self.remote_hosts
                    .forward_a_sign_in(host, target, surface, sign_in, &wake)
            }
        };
        if let Some(page) = page {
            self.open_external_url(page, cx);
        }
        cx.notify();
    }

    fn tell_a_failed_sign_in(&mut self, port: u16, reason: &str, cx: &mut Context<Self>) {
        let said = format!(
            "Could not forward localhost:{port} for sign-in\n{reason} The page may not be able to finish the sign-in."
        );
        self.push_toast(said, Vec::new(), FAILED_MS, cx);
    }

    pub(crate) fn tell_the_forward_news(&mut self, cx: &mut Context<Self>) {
        for news in self.remote_hosts.take_forward_news() {
            match news {
                ForwardNews::Ready { port } => {
                    self.show_toast(format!("Forwarding localhost:{port}"), cx);
                }
                ForwardNews::SignInReady { port, page } => {
                    let said = format!(
                        "Forwarding localhost:{port} for sign-in\nThe forward closes when the sign-in is over."
                    );
                    self.push_toast(said, Vec::new(), FAILED_MS, cx);
                    self.open_external_url(page, cx);
                }
                ForwardNews::SignInFailed { port, reason, page } => {
                    self.tell_a_failed_sign_in(port, &reason, cx);
                    self.open_external_url(page, cx);
                }
                ForwardNews::Opened { page } => self.open_external_url(page, cx),
                ForwardNews::Failed { target, reason } => {
                    self.show_toast(format!("Could not forward {target}\n{reason}"), cx);
                }
            }
        }
    }

    pub(crate) fn handle_forward_port(
        &mut self,
        _: &crate::ForwardPort,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.refusal_to_forward() {
            Some(reason) => self.show_toast(reason, cx),
            None => self.open_palette_at(Scope::ForwardPort, window, cx),
        }
    }

    pub(crate) fn handle_close_port_forward(
        &mut self,
        _: &crate::ClosePortForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.forwards(None).is_empty() {
            self.show_toast(NOTHING_TO_CLOSE, cx);
        } else {
            self.open_palette_at(Scope::ClosePortForward, window, cx);
        }
    }
}
