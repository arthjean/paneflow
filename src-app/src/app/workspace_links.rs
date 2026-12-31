use std::time::Duration;

use gpui::{ClipboardItem, Context, Window};

use crate::PaneFlowApp;
use crate::app::layout_bridge::sync::RemoteWorkspace;
use crate::app::workspace_ops::WorkspaceFocusTarget;
use crate::tray::window_link::{self, WindowCommand};

const SCHEME: &str = "paneflow://";
const WORKSPACE: &str = "paneflow://workspace/";
const HOST: &str = "host=";
const LOOK_EVERY: Duration = Duration::from_millis(100);
const LOOKS: usize = 100;
const NOT_OPENED_MS: u64 = 8_000;
const NOT_A_WORKSPACE: &str = "This link doesn't name a workspace.";
const CLOSED: &str = "The workspace has closed.";
const NOT_CONNECTED: &str = "This computer isn't connected to the workspace's host. Add the host, \
                             or check its connection, then try again.";

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceLink {
    workspace: u64,
    machine: Option<String>,
}

impl WorkspaceLink {
    fn written(&self) -> String {
        let to = format!("{WORKSPACE}{}", self.workspace);
        match &self.machine {
            Some(machine) => format!("{to}?{HOST}{machine}"),
            None => to,
        }
    }

    fn read(link: &str) -> Option<Self> {
        let named = link.trim().strip_prefix(WORKSPACE)?;
        let named = named.split('#').next()?;
        let (workspace, query) = named.split_once('?').unwrap_or((named, ""));
        let machine = query
            .split('&')
            .find_map(|part| part.strip_prefix(HOST))
            .filter(|machine| !machine.is_empty())
            .map(str::to_owned);
        Some(Self {
            workspace: workspace.trim_end_matches('/').parse().ok()?,
            machine,
        })
    }

    fn may_be_on(&self, machine: Option<&str>) -> bool {
        self.machine.is_none() || self.machine.as_deref() == machine
    }
}

pub(crate) fn names_a_workspace(address: &str) -> bool {
    address.starts_with(WORKSPACE)
}

pub(crate) fn asked_at_launch(args: &[String]) -> Option<&str> {
    args.get(1)
        .map(String::as_str)
        .filter(|link| link.starts_with(SCHEME))
}

pub(crate) fn was_taken_by_the_open_window(link: &str) -> bool {
    let Some(home) = paneflow_home::paneflow_home() else {
        return false;
    };
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        AllowSetForegroundWindow(ASFW_ANY);
    }
    window_link::ask(&home, &WindowCommand::OpenLink(link.to_owned())).is_ok()
}

pub(crate) fn open_once_shown(link: &str) {
    let (sender, _) = window_link::requests();
    let _ = sender.try_send(WindowCommand::OpenLink(link.to_owned()));
}

impl PaneFlowApp {
    pub(crate) fn copy_workspace_link(&mut self, workspace: u64, cx: &mut Context<Self>) {
        let machine = paneflow_host::machine::host_id().map(str::to_owned);
        self.copy_link(WorkspaceLink { workspace, machine }, cx);
    }

    pub(crate) fn copy_remote_workspace_link(
        &mut self,
        at: &RemoteWorkspace,
        cx: &mut Context<Self>,
    ) {
        let machine = self
            .remote_hosts
            .host(&at.host)
            .and_then(|item| item.machine())
            .map(str::to_owned);
        let workspace = at.workspace;
        self.copy_link(WorkspaceLink { workspace, machine }, cx);
    }

    fn copy_link(&mut self, link: WorkspaceLink, cx: &mut Context<Self>) {
        crate::user_clipboard::copy(cx, ClipboardItem::new_string(link.written()));
        self.show_toast("Workspace link copied", cx);
    }

    pub(crate) fn open_workspace_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(link) = WorkspaceLink::read(link) else {
            self.followed_link = None;
            self.tell_an_unopened_link(NOT_A_WORKSPACE, cx);
            return;
        };
        self.followed_link = Some(cx.spawn(async move |_, cx: &mut gpui::AsyncApp| {
            for look in 1..=LOOKS {
                let shown = cx.update(|cx| {
                    let main = cx
                        .windows()
                        .into_iter()
                        .find_map(|window| window.downcast::<PaneFlowApp>())?;
                    main.update(cx, |app, window, cx| {
                        let shown = app.show_the_linked_workspace(&link, window, cx);
                        if !shown && look == LOOKS {
                            let why = app.why_it_is_missing(&link);
                            app.tell_an_unopened_link(why, cx);
                        }
                        shown
                    })
                    .ok()
                });
                if shown != Some(false) {
                    return;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        }));
    }

    fn show_the_linked_workspace(
        &mut self,
        link: &WorkspaceLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let shown_host = self.remote_hosts.shown_host().map(str::to_owned);
        let is_here = link.may_be_on(paneflow_host::machine::host_id());
        let here = self
            .workspaces
            .iter()
            .position(|ws| ws.id == link.workspace)
            .filter(|_| is_here);
        let there = self
            .remote_hosts
            .iter()
            .filter(|item| {
                item.is_live()
                    && link.may_be_on(item.machine())
                    && item
                        .rows()
                        .iter()
                        .any(|row| row.workspace_id == link.workspace)
            })
            .map(|item| item.host.id.clone())
            .max_by_key(|id| shown_host.as_ref() == Some(id));
        match (here, there) {
            (here, Some(host)) if here.is_none() || shown_host.as_ref() == Some(&host) => {
                self.dismiss_transient_surfaces();
                self.remote_hosts.select(&host, link.workspace);
                cx.notify();
                true
            }
            (Some(at), _) => {
                self.activate_workspace_at(at, WorkspaceFocusTarget::FirstPane, window, cx);
                true
            }
            _ => false,
        }
    }

    fn why_it_is_missing(&self, link: &WorkspaceLink) -> &'static str {
        let is_here = link.may_be_on(paneflow_host::machine::host_id());
        let mut hosts = self.remote_hosts.iter();
        if is_here || hosts.any(|item| item.is_live() && link.may_be_on(item.machine())) {
            CLOSED
        } else {
            NOT_CONNECTED
        }
    }

    fn tell_an_unopened_link(&mut self, why: &str, cx: &mut Context<Self>) {
        self.push_toast(
            format!("Couldn't open workspace link\n{why}"),
            Vec::new(),
            NOT_OPENED_MS,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_link_is_read_as_it_was_written() {
        for machine in [None, Some("0f3a".to_owned())] {
            let link = WorkspaceLink {
                workspace: 42,
                machine,
            };
            assert_eq!(WorkspaceLink::read(&link.written()), Some(link));
        }
        let loose = WorkspaceLink::read(" paneflow://workspace/7/?tab=1&host=ab#x ").unwrap();
        assert_eq!((loose.workspace, loose.machine.as_deref()), (7, Some("ab")));
    }

    #[test]
    fn a_link_that_names_no_workspace_is_refused() {
        for link in [
            "paneflow://workspace/",
            "paneflow://workspace/abc",
            "paneflow://workspace/-1",
            "paneflow://pair?a=1&k=2",
            "https://example.com/workspace/1",
        ] {
            assert_eq!(WorkspaceLink::read(link), None, "{link}");
        }
    }

    #[test]
    fn only_a_link_given_first_opens_at_launch() {
        let args = |rest: &[&str]| -> Vec<String> {
            std::iter::once("paneflow")
                .chain(rest.iter().copied())
                .map(str::to_owned)
                .collect()
        };
        let link = "paneflow://workspace/1";
        assert_eq!(asked_at_launch(&args(&[link])), Some(link));
        assert_eq!(asked_at_launch(&args(&["open", link])), None);
        assert_eq!(asked_at_launch(&args(&[])), None);
    }
}
