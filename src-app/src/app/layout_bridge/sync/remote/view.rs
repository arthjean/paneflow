use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable, MouseButton, Role, SharedString, Window,
    div, prelude::*, px,
};
use paneflow_config::schema::SessionId;
use paneflow_layout::{
    Direction, Edge, NewPane, NewSurface, Node, Op, PaneId, SurfaceId, Workspace, WorkspaceId,
};

use super::{LayoutLink, LayoutSync, RemoteHosts};
use crate::PaneFlowApp;
use crate::app::layout_bridge::{gestures::terminal_definition, sync::PLACEHOLDER_FLOOR};
use crate::keybindings::ShortcutTable;
use crate::terminal::{TerminalEvent, TerminalView};
use crate::ui_primitives::AccessibleControlExt as _;

const LOCAL_ONLY: &str = "Available for workspaces on this machine.";

static NO_SHORTCUTS: ShortcutTable = ShortcutTable::EMPTY;

const PAGE_ACTIONS: [&str; 3] = ["close_pane", "close_tab", "close_workspace"];

pub(crate) struct ShortcutTarget {
    pub(crate) link: paneflow_wire::link::Link,
    pub(crate) workspace: u64,
    pub(crate) surface: u64,
    pub(crate) window: u64,
}

#[derive(Default)]
pub(super) struct Page {
    workspace: Option<(u64, Workspace)>,
    terminals: HashMap<SurfaceId, (SessionId, Entity<TerminalView>)>,
    focus: Option<SurfaceId>,
    notice: bool,
}

impl Page {
    pub(super) fn action(&mut self, target: u64, action: &str, sync: &mut LayoutSync) {
        let Some((revision, ws)) = &self.workspace else {
            return;
        };
        let Some(tab) = ws.tabs.get(ws.active_tab) else {
            return;
        };
        let Some((_, terminal)) = self.focus.and_then(|surface| self.terminals.get(&surface))
        else {
            return;
        };
        if terminal.entity_id().as_u64() != target
            || sync.held_revision(ws.id.0) != Some(*revision)
            || sync.wanted.contains(&ws.id.0)
            || sync.reading.contains(&ws.id.0)
        {
            return;
        }
        let op = match action {
            "close_pane" => tab.focused.map(|pane| Op::ClosePane {
                pane,
                keep_undo: true,
            }),
            "close_tab" => Some(Op::CloseTab {
                tab: tab.id,
                keep_sessions: true,
            }),
            "close_workspace" => Some(Op::CloseWorkspace {
                workspace: ws.id,
                focus: true,
            }),
            "toggle_files_sidebar"
            | "toggle_diff_dock"
            | "toggle_diff_dock_maximize"
            | "diff_new_file_tab"
            | "diff_new_terminal_tab"
            | "open_file_finder"
            | "reveal_workspace_in_file_manager"
            | "open_workspace_in_zed"
            | "open_workspace_in_cursor"
            | "open_workspace_in_webstorm"
            | "open_workspace_in_vscode" => {
                self.notice = true;
                None
            }
            _ => None,
        };
        if let Some(op) = op {
            sync.submit(&op, Some(ws.id.0));
        }
    }
}

pub(super) fn split(target: PaneId, direction: Direction) -> Op {
    Op::Split {
        target,
        direction,
        edge: Edge::After,
        focus: true,
        pane: NewPane {
            id: PaneId(PLACEHOLDER_FLOOR),
            active: 0,
            surfaces: vec![NewSurface {
                id: SurfaceId(PLACEHOLDER_FLOOR + 1),
                definition: terminal_definition(),
            }],
        },
    }
}

impl RemoteHosts {
    pub(crate) fn active(&self) -> bool {
        self.current.is_some()
    }

    pub(crate) fn shortcuts(&self) -> Option<&ShortcutTable> {
        let route = self.current.as_ref()?;
        Some(
            self.hosts
                .iter()
                .find(|item| item.host.id == route.id)
                .map_or(&NO_SHORTCUTS, |item| &item.shortcuts),
        )
    }

    pub(crate) fn shortcut_label(&self, action: &str) -> Option<&str> {
        if !PAGE_ACTIONS.contains(&action) && !paneflow_serve::control_lane::runs_on_server(action)
        {
            return None;
        }
        self.shortcuts()?.label(action)
    }

    pub(crate) fn close_shown(&mut self) -> bool {
        let Some(route) = self.current.clone() else {
            return false;
        };
        route.apply(
            self,
            Op::CloseWorkspace {
                workspace: WorkspaceId(route.workspace),
                focus: true,
            },
        );
        true
    }

    pub(crate) fn shortcut_target(&self, cx: &gpui::App) -> Option<ShortcutTarget> {
        let route = self.current.as_ref()?;
        let item = self
            .hosts
            .iter()
            .find(|item| item.host.id == route.id && item.sync.phase == super::Phase::Live)?;
        let page = &item.page;
        if page.workspace.as_ref()?.1.id.0 != route.workspace {
            return None;
        }
        let surface = page.focus?;
        let (_, terminal) = page.terminals.get(&surface)?;
        Some(ShortcutTarget {
            link: item.sync.link.as_ref()?.control()?,
            workspace: route.workspace,
            surface: surface.0,
            window: terminal.read(cx).client_action_target()?,
        })
    }

    pub(crate) fn title(&self) -> Option<String> {
        let route = self.current.as_ref()?;
        let host = self.hosts.iter().find(|host| host.host.id == route.id)?;
        let row = host
            .rows()
            .iter()
            .find(|row| row.workspace_id == route.workspace)?;
        Some(format!("{} / {} - Paneflow", host.host.label, row.title))
    }

    pub(crate) fn selected(&self, id: &str, workspace: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|route| route.id == id && route.workspace == workspace)
    }

    pub(crate) fn local(&mut self) {
        if let Some(Route { id, .. }) = self.current.take()
            && let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id)
        {
            item.page = Page::default();
        }
    }

    pub(crate) fn select(&mut self, id: &str, workspace: u64) {
        if self
            .hosts
            .iter()
            .any(|item| item.host.id == id && item.reconnecting())
        {
            return;
        }
        self.local();
        if let Some(item) = self.hosts.iter_mut().find(|item| {
            item.host.id == id
                && item.sync.is_live()
                && item.rows().iter().any(|row| row.workspace_id == workspace)
        }) {
            self.current = Some(Route {
                selection: Arc::new(()),
                id: id.to_owned(),
                workspace,
            });
            item.sync.submit(
                &Op::SelectWorkspace {
                    workspace: WorkspaceId(workspace),
                    focus: true,
                },
                Some(workspace),
            );
        }
    }

    pub(crate) fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<PaneFlowApp>,
    ) -> Option<AnyElement> {
        let route = self.current.clone()?;
        let workspace = route.workspace;
        let id = &route.id;
        let Some(item) = self.hosts.iter_mut().find(|item| {
            item.host.id == *id && item.rows().iter().any(|row| row.workspace_id == workspace)
        }) else {
            self.local();
            return None;
        };
        let reconnecting = item.reconnecting();
        let page = &mut item.page;
        let ui = crate::theme::active_palette();
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .bg(ui.background)
            .text_color(ui.text_color);
        let Some(view) = item.sync.views.get(&workspace) else {
            return Some(body.child("Loading workspace").into_any_element());
        };

        if reconnecting {
            for (_, terminal) in page.terminals.values() {
                terminal.update(cx, |view, cx| view.suspend_remote(cx));
            }
        }
        if !reconnecting
            && page
                .workspace
                .as_ref()
                .is_none_or(|(revision, _)| *revision != view.revision)
        {
            let Ok(ws) = serde_json::from_value::<Workspace>(serde_json::Value::Object(
                view.layout.0.clone(),
            )) else {
                return Some(body.child("Workspace unavailable").into_any_element());
            };
            if ws.id.0 != workspace {
                return Some(body.child("Workspace unavailable").into_any_element());
            }
            let Some(link) = item.sync.link.as_ref().and_then(LayoutLink::control) else {
                return Some(body.child("Connection lost.").into_any_element());
            };
            let mut existing = std::mem::take(&mut page.terminals);
            let previous = page.focus.take();
            if let Some(tab) = ws.tabs.get(ws.active_tab)
                && let Some(root) = &tab.root
            {
                let panes = root.panes();
                let focused = tab.focused.or_else(|| panes.first().map(|pane| pane.id));
                for pane in panes {
                    let Some(surface) = pane.active_surface() else {
                        continue;
                    };
                    let Some(session) = surface.session() else {
                        continue;
                    };
                    let sid = surface.id;
                    let entry = existing
                        .remove(&sid)
                        .filter(|(old, _)| old == session)
                        .unwrap_or_else(|| {
                            let terminal = cx.new(|cx| {
                                TerminalView::attach_existing(
                                    workspace,
                                    None,
                                    session.clone(),
                                    Some((sid.0, link.clone())),
                                    cx,
                                )
                            });
                            let route = route.clone();
                            cx.subscribe(&terminal, move |app, source, event, cx| {
                                if matches!(event, TerminalEvent::RemoteSessionMissing)
                                    && let Some(host) = route.host(&mut app.remote_hosts)
                                    && host
                                        .page
                                        .terminals
                                        .get(&sid)
                                        .is_some_and(|(_, current)| current == &source)
                                {
                                    host.sync.wanted.insert(workspace);
                                    host.sync.converge();
                                    cx.notify();
                                }
                            })
                            .detach();
                            (session.clone(), terminal)
                        });
                    if focused == Some(pane.id) {
                        if previous != Some(sid) {
                            window.focus(&entry.1.read(cx).focus_handle(cx), cx);
                        }
                        page.focus = Some(sid);
                    }
                    page.terminals.insert(sid, entry);
                }
            }
            page.workspace = Some((view.revision, ws));
        }
        let Some((_, ws)) = page.workspace.as_ref() else {
            return Some(body.child("Reconnecting").into_any_element());
        };
        let mut header = div()
            .flex()
            .items_center()
            .text_size(px(12.))
            .gap_2()
            .px_2()
            .py_1()
            .child(format!("{} / {}", item.host.label, ws.title))
            .when(reconnecting, |header| header.child("Reconnecting"))
            .child(button("Local", cx, |app| app.remote_hosts.local()));
        for feature in ["Dock", "Files", "Diff", "Editor", "Git"] {
            header = header.child(button(feature, cx, |app| app.remote_hosts.notice(true)));
        }
        let mut tabs = div().flex().gap_2().text_size(px(12.)).px_2();
        for (index, tab) in ws.tabs.iter().enumerate() {
            let target = route.clone();
            let tab_id = tab.id;
            tabs = tabs.child(
                div()
                    .when(index == ws.active_tab, |tab| {
                        tab.bg(crate::app::constants::sidebar_tab_hover_background())
                    })
                    .child(button(
                        format!(
                            "{} - {}",
                            index + 1,
                            tab.name.as_deref().unwrap_or("Terminal")
                        ),
                        cx,
                        move |app| {
                            target.apply(&mut app.remote_hosts, Op::SelectTab { tab: tab_id })
                        },
                    )),
            );
        }
        if page.notice {
            header = header.child(button("Dismiss", cx, |app| {
                app.remote_hosts.notice(false);
            }));
        }
        let body = body
            .child(header)
            .when(page.notice, |body| {
                body.child(
                    div()
                        .id("remote-feature-notice")
                        .role(Role::Status)
                        .aria_label(LOCAL_ONLY)
                        .child(LOCAL_ONLY),
                )
            })
            .child(tabs);
        let content = ws.tabs.get(ws.active_tab).and_then(|tab| {
            let root = tab.root.as_ref()?;
            Some(match tab.zoomed.and_then(|id| root.pane(id)) {
                Some(pane) => route.pane(pane, page, cx),
                None => route.node(root, page, cx),
            })
        });
        Some(body.children(content).into_any_element())
    }

    pub(crate) fn notice(&mut self, visible: bool) {
        if let Some(Route { id, .. }) = &self.current
            && let Some(host) = self.hosts.iter_mut().find(|item| item.host.id == *id)
        {
            host.page.notice = visible;
        }
    }
}

fn button(
    label: impl Into<SharedString>,
    cx: &Context<PaneFlowApp>,
    action: impl Fn(&mut PaneFlowApp) + 'static,
) -> impl IntoElement {
    let label = label.into();
    div()
        .id(label.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .cursor_pointer()
        .px_1()
        .rounded_sm()
        .hover(|style| style.bg(crate::app::constants::sidebar_tab_hover_background()))
        .on_activate(cx.listener(move |app, _: &ClickEvent, _, cx| {
            action(app);
            cx.notify()
        }))
        .child(label)
}

#[derive(Clone)]
pub(super) struct Route {
    selection: Arc<()>,
    id: String,
    workspace: u64,
}

impl Route {
    pub(super) fn refresh(&mut self, host: &str) {
        if self.id == host {
            self.selection = Arc::new(());
        }
    }

    fn host<'a>(&self, hosts: &'a mut RemoteHosts) -> Option<&'a mut super::RemoteHost> {
        if !Arc::ptr_eq(&self.selection, &hosts.current.as_ref()?.selection) {
            return None;
        }
        hosts
            .hosts
            .iter_mut()
            .find(|item| item.host.id == self.id && item.sync.phase == super::Phase::Live)
    }

    pub(super) fn apply(&self, hosts: &mut RemoteHosts, op: Op) {
        if let Some(host) = self.host(hosts) {
            host.sync.submit(&op, Some(self.workspace));
        }
    }

    fn node(&self, node: &Node, page: &Page, cx: &Context<PaneFlowApp>) -> AnyElement {
        match node {
            Node::Split(split) => div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .when(split.direction == Direction::Horizontal, |row| {
                    row.flex_col()
                })
                .children(split.children.iter().map(|child| {
                    div()
                        .flex()
                        .flex_basis(gpui::relative(child.ratio))
                        .flex_grow(1.)
                        .min_w_0()
                        .min_h_0()
                        .child(self.node(&child.node, page, cx))
                }))
                .into_any_element(),
            Node::Pane(pane) => self.pane(pane, page, cx),
        }
    }

    fn pane(
        &self,
        pane: &paneflow_layout::Pane,
        page: &Page,
        cx: &Context<PaneFlowApp>,
    ) -> AnyElement {
        let row = div().flex().flex_1().min_w_0().min_h_0().overflow_hidden();
        let pane_id = pane.id;
        let target = self.clone();
        let mut header = div()
            .id(SharedString::from(format!("remote-pane-{}", pane_id.0)))
            .flex()
            .gap_2()
            .px_2()
            .text_size(px(12.));
        for (label, direction) in [
            ("Split horizontally", Direction::Horizontal),
            ("Split vertically", Direction::Vertical),
        ] {
            let route = self.clone();
            header = header.child(button(label, cx, move |app| {
                route.apply(&mut app.remote_hosts, split(pane_id, direction))
            }));
        }
        if pane.surfaces.len() > 1 {
            for (i, surface) in pane.surfaces.iter().enumerate() {
                let route = self.clone();
                let surface = surface.id;
                header = header.child(button(format!("Surface {}", i + 1), cx, move |app| {
                    route.apply(&mut app.remote_hosts, Op::SelectSurface { surface })
                }));
            }
        }
        let terminal = pane
            .active_surface()
            .and_then(|s| page.terminals.get(&s.id));
        row.flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |app, _, _, _| {
                            target.apply(&mut app.remote_hosts, Op::FocusPane { pane: pane_id })
                        }),
                    )
                    .map(|body| match terminal {
                        Some((_, entity)) => body.child(entity.clone()),
                        None => body.child(LOCAL_ONLY),
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wake::AppWake;
    use crate::test_server::{TestServer, call};
    use paneflow_api::methods::hosts::{Host, HostList};
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[gpui::test]
    fn delayed_remote_close_cannot_follow_the_user_into_another_workspace(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let wait = Duration::from_secs(30);
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({
            "default_shell": shell,
            "shell_integration": false,
            "ipc": {"scripting": true, "orchestration": true},
            "shortcuts": {"x": "close_pane", "y": "close_tab"}
        });
        std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(home.path());
        for title in ["A", "B"] {
            call(
                &server.endpoint,
                "workspace.create",
                json!({"name":title,"cwd":home.path()}),
                wait,
            );
        }
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
            }],
            hash: String::new(),
        });
        let (wake, _rx) = AppWake::channel();
        let endpoint = server.endpoint.clone();
        hosts.toggle_with("lab", wake.clone(), move |_, open| open((&endpoint).into()));
        super::super::tests::wait_for(&mut hosts, &wake, |hosts| {
            let sync = &hosts[0].sync;
            sync.is_settled()
                && sync.views.len() == 2
                && sync
                    .views
                    .values()
                    .all(|v| v.tabs[0].panes[0].surfaces[0].session.is_some())
        });
        let host = &mut hosts.hosts[0];
        let link = host.sync.link.as_ref().unwrap().control().unwrap();
        let mut workspace = |title: &str| {
            let view = host.sync.views.values().find(|v| v.title == title).unwrap();
            let ws: Workspace =
                serde_json::from_value(serde_json::Value::Object(view.layout.0.clone())).unwrap();
            let surface = ws.tabs[0].root.as_ref().unwrap().panes()[0]
                .active_surface()
                .unwrap();
            let session = surface.session().unwrap().clone();
            let sid = surface.id;
            let terminal = cx.new(|cx| {
                TerminalView::attach_existing(
                    ws.id.0,
                    None,
                    session.clone(),
                    Some((sid.0, link.clone())),
                    cx,
                )
            });
            Page {
                focus: Some(sid),
                workspace: Some((view.revision, ws)),
                terminals: HashMap::from([(sid, (session, terminal))]),
                notice: false,
            }
        };
        let a = workspace("A");
        let b = workspace("B");
        let key = |page: &Page, letter: &str| {
            let sid = page.focus.unwrap();
            let target = page.terminals[&sid]
                .1
                .read_with(cx, |v, _| v.client_action_target().unwrap());
            let params = json!({
                "workspace_id": page.workspace.as_ref().unwrap().1.id.0,
                "surface_id": sid.0,
                "window_id": target,
                "key": {
                    "key": format!("key_{letter}"), "mods": "", "consumed_mods": "",
                    "text": letter, "unshifted_codepoint": 0, "composing": false, "action": "press"
                }
            });
            link.call("client.key", params, wait).unwrap();
        };
        let receive_action = |host: &mut super::super::RemoteHost| {
            let deadline = Instant::now() + wait;
            loop {
                if let Some(incoming) = host.sync.link.as_ref().unwrap().try_recv() {
                    let action = matches!(incoming, super::super::Incoming::RemoteAction { .. });
                    host.receive(incoming);
                    if action {
                        return;
                    }
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        key(&a, "x");
        key(&a, "y");
        host.page = b;
        receive_action(host);
        receive_action(host);
        assert!(
            host.sync.is_drained(),
            "late shortcuts issued layout operations against B: {:?}",
            host.sync.pending
        );
        key(&host.page, "y");
        host.page.workspace.as_mut().unwrap().0 -= 1;
        receive_action(host);
        assert!(host.sync.is_drained(), "the displayed revision is stale");
        host.page = a;
        key(&host.page, "x");
        receive_action(host);
        assert_eq!(
            host.sync.pending.values().next().unwrap().workspace,
            Some(host.page.workspace.as_ref().unwrap().1.id.0)
        );
    }
}
