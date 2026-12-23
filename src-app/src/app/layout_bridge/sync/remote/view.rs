use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable, MouseButton, Role, SharedString, Window,
    div, prelude::*, px,
};
use paneflow_config::schema::SessionId;
use paneflow_layout::{
    Direction, Edge, NewNode, NewPane, NewSurface, NewTab, Node, Op, PaneId, SurfaceId, TabId,
    Workspace, WorkspaceId,
};

use super::{LayoutLink, LayoutSync, RemoteHosts};
use crate::PaneFlowApp;
use crate::app::detached_panes::inventory::{self, Action};
use crate::app::layout_bridge::{gestures::terminal_definition, sync::PLACEHOLDER_FLOOR};
use crate::app::window::FocusReturn;
use crate::keybindings::ShortcutTable;
use crate::settings::components::KeyboardStopExt as _;
use crate::terminal::host_link::LaunchedProgram;
use crate::terminal::{TerminalEvent, TerminalView};
use crate::ui_primitives::AccessibleControlExt as _;

const LOCAL_ONLY: &str = "Available for workspaces on this machine.";

static NO_SHORTCUTS: ShortcutTable = ShortcutTable::EMPTY;

const PAGE_ACTIONS: [&str; 4] = [
    "close_pane",
    "close_tab",
    "close_workspace",
    "toggle_detached_pane",
];

pub(crate) struct ShortcutTarget {
    pub(crate) link: paneflow_wire::link::Link,
    pub(crate) workspace: u64,
    pub(crate) surface: u64,
    pub(crate) window: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Return {
    SameServer,
    AnotherServer,
}

#[derive(Default)]
pub(super) struct Page {
    opened_from: Option<FocusReturn>,
    back: Option<Return>,
    workspace: Option<(u64, Workspace)>,
    terminals: HashMap<SurfaceId, (SessionId, Entity<TerminalView>)>,
    launched: HashMap<SessionId, LaunchedProgram>,
    focus: Option<SurfaceId>,
    focus_asked: Option<PaneId>,
    notice: bool,
}

impl Page {
    pub(super) fn workspace_shown(&self) -> Option<u64> {
        self.workspace.as_ref().map(|(_, ws)| ws.id.0)
    }

    pub(super) fn come_back(&mut self, same_server: bool) {
        self.focus_asked = None;
        if self.opened_from.is_some() {
            self.back = Some(if same_server && self.back != Some(Return::AnotherServer) {
                Return::SameServer
            } else {
                Return::AnotherServer
            });
        }
    }

    pub(super) fn note_launch(&mut self, event: &serde_json::Value) {
        if let Some((session, launched)) = LaunchedProgram::from_event(event)
            && self.terminals.values().any(|(shown, _)| *shown == session)
        {
            self.launched.insert(session, launched);
        }
    }

    fn show_launched_programs(&mut self, cx: &mut Context<PaneFlowApp>) {
        let launched = std::mem::take(&mut self.launched);
        for (session, terminal) in self.terminals.values() {
            if let Some(launched) = launched.get(session).copied() {
                terminal.update(cx, |view, cx| view.note_launch(launched, true, cx));
            }
        }
    }

    fn surface_with_the_focus(&self, window: &Window, cx: &gpui::App) -> Option<SurfaceId> {
        self.terminals.iter().find_map(|(surface, (_, terminal))| {
            terminal
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
                .then_some(*surface)
        })
    }

    fn ask_for_the_focus(&mut self, pane: PaneId, workspace: u64, sync: &mut LayoutSync) {
        self.focus_asked = Some(pane);
        sync.submit(&Op::FocusPane { pane }, Some(workspace));
    }

    fn follow_the_pane_in_use(&mut self, sync: &mut LayoutSync, window: &Window, cx: &gpui::App) {
        let used = self.surface_with_the_focus(window, cx);
        if used.is_none() || self.focus.is_none() {
            return;
        }
        let Some((_, ws)) = &mut self.workspace else {
            return;
        };
        let (workspace, shown) = (ws.id.0, ws.active_tab);
        let Some(tab) = ws.tabs.get_mut(shown) else {
            return;
        };
        let Some(pane) = tab.root.as_ref().and_then(|root| pane_showing(root, used)) else {
            return;
        };
        self.focus = used;
        if tab.focused == Some(pane) {
            return;
        }
        tab.focused = Some(pane);
        if self.focus_asked != Some(pane) {
            self.ask_for_the_focus(pane, workspace, sync);
        }
    }

    fn shows_nothing_of_a_closed_workspace(&mut self) {
        self.workspace = None;
        self.terminals.clear();
        self.focus = None;
    }

    pub(super) fn action(&mut self, target: u64, action: &str, sync: &mut LayoutSync) {
        let Some((revision, ws)) = &self.workspace else {
            return;
        };
        let Some(tab) = ws.tabs.get(ws.active_tab) else {
            return;
        };
        let Some(surface) = self.focus else {
            return;
        };
        let Some((_, terminal)) = self.terminals.get(&surface) else {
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
            "toggle_detached_pane" if sync.can_detach(ws.id.0) => inventory::placement_target(ws)
                .and_then(|pane| tab.root.as_ref()?.pane(pane))
                .filter(|pane| {
                    pane.active_surface()
                        .is_some_and(|active| active.id == surface)
                })
                .map(|pane| Op::DetachPane { pane: pane.id }),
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

fn pane_showing(root: &Node, surface: Option<SurfaceId>) -> Option<PaneId> {
    root.panes()
        .iter()
        .find(|pane| surface.is_some() && pane.active_surface().map(|s| s.id) == surface)
        .map(|pane| pane.id)
}

pub(super) fn split(target: PaneId, direction: Direction) -> Op {
    Op::Split {
        target,
        direction,
        edge: Edge::After,
        focus: true,
        pane: terminal_pane(PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1),
    }
}

fn terminal_pane(pane: u64, surface: u64) -> NewPane {
    NewPane {
        id: PaneId(pane),
        active: 0,
        surfaces: vec![NewSurface {
            id: SurfaceId(surface),
            definition: terminal_definition(),
        }],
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
        let route = self.current.as_ref()?;
        if action == "toggle_detached_pane"
            && !self
                .hosts
                .iter()
                .any(|item| item.host.id == route.id && item.sync.can_detach(route.workspace))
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
            .any(|item| item.host.id == id && (item.reconnecting() || item.access_was_removed()))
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
            item.host.id == *id
                && (item.page.back.is_some()
                    || item.rows().iter().any(|row| row.workspace_id == workspace))
        }) else {
            self.local();
            return None;
        };
        let reconnecting = item.reconnecting();
        let closed_during_the_cut = !item.rows().iter().any(|row| row.workspace_id == workspace);
        if !closed_during_the_cut {
            item.sync.watch_detached(workspace);
        }
        let page = &mut item.page;
        let opened_from = page
            .opened_from
            .get_or_insert_with(|| FocusReturn::capture(window, cx))
            .clone();
        let ui = crate::theme::active_palette();
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .bg(ui.background)
            .text_color(ui.text_color);
        if closed_during_the_cut {
            page.shows_nothing_of_a_closed_workspace();
            let message = format!("This workspace is no longer open on {}.", item.host.label);
            return Some(
                body.child(
                    div()
                        .id("remote-workspace-closed")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .px_2()
                        .py_1()
                        .text_size(px(12.))
                        .child(message),
                )
                .child(button("Local", cx, |app| {
                    app.remote_hosts.local();
                    app.focus_the_shown_layout_pane();
                }))
                .into_any_element(),
            );
        }
        let Some(view) = item.sync.views.get(&workspace) else {
            return Some(body.child("Loading workspace").into_any_element());
        };

        if reconnecting {
            for (_, terminal) in page.terminals.values() {
                terminal.update(cx, |view, cx| view.suspend_remote(cx));
            }
        }
        let focus_was_answered =
            !reconnecting && page.focus_asked.is_some() && item.sync.focus_is_answered(workspace);
        if focus_was_answered {
            page.focus_asked = None;
        }
        if !reconnecting
            && (page.back.is_some()
                || focus_was_answered
                || page
                    .workspace
                    .as_ref()
                    .is_none_or(|(revision, _)| *revision != view.revision))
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
            let revision = view.revision;
            let back = page.back.take();
            let first_drawing = page.workspace.is_none();
            let used = page.surface_with_the_focus(window, cx);
            let typed_into = used.filter(|surface| {
                page.terminals.get(surface).is_some_and(|(_, terminal)| {
                    terminal.read(cx).focus_handle(cx).is_focused(window)
                })
            });
            let keeps_the_pane_in_use = back.is_some() || page.focus_asked.is_some();
            let mut existing = std::mem::take(&mut page.terminals);
            if back == Some(Return::AnotherServer) {
                existing.clear();
            }
            let previous = page.focus.take();
            let shown = ws.active_tab;
            if let Some(tab) = ws.tabs.get(shown)
                && let Some(root) = &tab.root
            {
                let panes = root.panes();
                let focused = pane_showing(root, used)
                    .filter(|_| keeps_the_pane_in_use)
                    .or(tab.focused)
                    .or_else(|| panes.first().map(|pane| pane.id));
                for pane in panes {
                    let Some(surface) = pane.active_surface() else {
                        continue;
                    };
                    let Some(session) = surface.session() else {
                        continue;
                    };
                    let sid = surface.id;
                    let kept = existing.remove(&sid).filter(|(old, _)| old == session);
                    let replaced = kept.is_none();
                    if back.is_some()
                        && let Some((_, terminal)) = &kept
                    {
                        terminal.update(cx, |view, cx| view.resume_remote(cx));
                    }
                    let entry = kept.unwrap_or_else(|| {
                        let terminal = cx.new(|cx| {
                            TerminalView::attach_existing(
                                workspace,
                                None,
                                None,
                                session.clone(),
                                Some((sid.0, link.clone())),
                                cx,
                            )
                        });
                        let id = id.clone();
                        cx.subscribe(&terminal, move |app, source, event, cx| {
                            if matches!(event, TerminalEvent::RemoteSessionMissing)
                                && let Some(host) = app.remote_hosts.live(&id)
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
                        let goes_there = if first_drawing {
                            opened_from.still_holds(window, cx)
                        } else if keeps_the_pane_in_use {
                            replaced && typed_into == Some(sid)
                        } else {
                            previous != Some(sid)
                        };
                        if goes_there {
                            window.focus(&entry.1.read(cx).focus_handle(cx), cx);
                        }
                        page.focus = Some(sid);
                    }
                    page.terminals.insert(sid, entry);
                }
            }
            page.workspace = Some((revision, ws));
        }
        if !reconnecting {
            page.follow_the_pane_in_use(&mut item.sync, window, cx);
        }
        page.show_launched_programs(cx);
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
            let can_detach = item.sync.can_detach(workspace);
            Some(match tab.zoomed.and_then(|id| root.pane(id)) {
                Some(pane) => route.pane(pane, page, can_detach, cx),
                None => route.node(root, page, can_detach, cx),
            })
        });
        let inventory = item.sync.detached_inventory(workspace).and_then(|held| {
            let route = route.clone();
            inventory::render(
                held,
                item.sync.detached_expanded(),
                inventory::placement_target(ws).is_some(),
                cx,
                move |app, action, _, cx| {
                    if let Err(message) = route.detached_action(&mut app.remote_hosts, action) {
                        app.show_toast(message, cx);
                    }
                    cx.notify();
                },
            )
        });
        Some(
            body.child(div().flex().flex_1().min_h_0().children(content))
                .children(inventory)
                .into_any_element(),
        )
    }

    fn live(&mut self, id: &str) -> Option<&mut super::RemoteHost> {
        self.hosts
            .iter_mut()
            .find(|item| item.host.id == id && item.sync.phase == super::Phase::Live)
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
    pub(super) fn matches(&self, host: &str, workspace: u64) -> bool {
        self.id == host && self.workspace == workspace
    }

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

    fn focus_pane(&self, hosts: &mut RemoteHosts, pane: PaneId) {
        if let Some(host) = self.host(hosts) {
            host.page
                .ask_for_the_focus(pane, self.workspace, &mut host.sync);
        }
    }

    fn detach_pane(&self, hosts: &mut RemoteHosts, pane: PaneId) -> bool {
        let Some(host) = self.host(hosts) else {
            return false;
        };
        host.sync.can_detach(self.workspace)
            && host
                .sync
                .submit(&Op::DetachPane { pane }, Some(self.workspace))
                .is_some()
    }

    fn detached_action(&self, hosts: &mut RemoteHosts, action: Action) -> Result<(), &'static str> {
        let Some(host) = self.host(hosts) else {
            return Err("The workspace is unavailable");
        };
        let workspace = self.workspace;
        if !host.sync.can_detach(workspace) {
            return Err("Detached panes are unavailable");
        }
        match action {
            Action::Toggle => host.sync.toggle_detached_inventory(workspace),
            Action::NewTab => {
                let op = Op::OpenTab {
                    workspace: WorkspaceId(workspace),
                    tab: NewTab {
                        id: TabId(PLACEHOLDER_FLOOR),
                        name: None,
                        worktree: None,
                        root: Some(NewNode::Pane(terminal_pane(
                            PLACEHOLDER_FLOOR + 1,
                            PLACEHOLDER_FLOOR + 2,
                        ))),
                    },
                    fill_empty_active: true,
                };
                host.sync.submit(&op, Some(workspace));
            }
            Action::Place(pane) => {
                let target = host
                    .page
                    .workspace
                    .as_ref()
                    .and_then(|(_, ws)| inventory::placement_target(ws));
                if !target.is_some_and(|target| {
                    host.sync
                        .submit_detached(workspace, pane, &inventory::place(pane, target))
                }) {
                    return Err("The detached pane could not be placed");
                }
            }
            Action::Close(pane) => {
                if !host
                    .sync
                    .submit_detached(workspace, pane, &inventory::close(pane))
                {
                    return Err("The detached pane could not be closed");
                }
            }
        }
        Ok(())
    }

    fn node(
        &self,
        node: &Node,
        page: &Page,
        can_detach: bool,
        cx: &Context<PaneFlowApp>,
    ) -> AnyElement {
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
                        .child(self.node(&child.node, page, can_detach, cx))
                }))
                .into_any_element(),
            Node::Pane(pane) => self.pane(pane, page, can_detach, cx),
        }
    }

    fn pane(
        &self,
        pane: &paneflow_layout::Pane,
        page: &Page,
        can_detach: bool,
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
        if can_detach {
            let route = self.clone();
            header = header.child(
                div()
                    .id("remote-detach-pane")
                    .accessible_control(gpui::accesskit::Role::Button, "Detach pane")
                    .keyboard_stop(px(4.))
                    .cursor_pointer()
                    .px_1()
                    .rounded_sm()
                    .hover(|style| style.bg(crate::app::constants::sidebar_tab_hover_background()))
                    .on_activate(cx.listener(move |app, _, _, cx| {
                        if !route.detach_pane(&mut app.remote_hosts, pane_id) {
                            app.show_toast("The pane could not be detached", cx);
                        }
                    }))
                    .child("Detach"),
            );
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
                            target.focus_pane(&mut app.remote_hosts, pane_id)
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
mod cuts;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wake::AppWake;
    use crate::test_server::{TestServer, call};
    use paneflow_api::methods::hosts::{Host, HostList};
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn both_remote_windows_can_place_and_close_a_pane_from_the_shared_inventory() {
        let home = tempfile::tempdir().unwrap();
        let wait = Duration::from_secs(30);
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({"default_shell": shell, "shell_integration": false});
        std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(home.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Shared","cwd":home.path()}),
            wait,
        );
        let (wake, _rx) = AppWake::channel();
        let mut windows = [RemoteHosts::default(), RemoteHosts::default()];
        for hosts in &mut windows {
            hosts.replace(HostList {
                hosts: vec![Host {
                    id: "lab".into(),
                    label: "Lab".into(),
                    endpoints: vec!["ssh://lab".into()],
                }],
                hash: String::new(),
            });
            let endpoint = server.endpoint.clone();
            hosts.toggle_with("lab", wake.clone(), move |_, open| open((&endpoint).into()));
            super::super::tests::wait_for(hosts, &wake, |items| {
                items[0].sync.is_settled()
                    && items[0]
                        .sync
                        .views
                        .values()
                        .any(|view| view.tabs[0].panes[0].surfaces[0].session.is_some())
            });
            let workspace = hosts.hosts[0].rows()[0].workspace_id;
            hosts.select("lab", workspace);
            hosts.hosts[0].sync.watch_detached(workspace);
            super::super::tests::wait_for(hosts, &wake, |items| {
                items[0].sync.can_detach(workspace)
            });
        }
        let workspace = windows[0].hosts[0].rows()[0].workspace_id;
        let pane = PaneId(windows[0].hosts[0].sync.views[&workspace].tabs[0].panes[0].pane_id);
        let session = windows[0].hosts[0].sync.views[&workspace].tabs[0].panes[0].surfaces[0]
            .session
            .clone();
        let route = windows[0].current.clone().unwrap();
        assert!(route.detach_pane(&mut windows[0], pane));

        for hosts in &mut windows {
            super::super::tests::wait_for(hosts, &wake, |items| {
                let sync = &items[0].sync;
                sync.views[&workspace].tabs.is_empty()
                    && sync.detached_inventory(workspace).is_some_and(|inventory| {
                        inventory.panes.len() == 1 && inventory.panes[0].pane_id == pane.0
                    })
            });
        }
        route
            .detached_action(&mut windows[0], Action::NewTab)
            .unwrap();
        super::super::tests::wait_for(&mut windows[0], &wake, |items| {
            items[0].sync.views[&workspace]
                .tabs
                .first()
                .is_some_and(|tab| {
                    tab.panes.len() == 1 && tab.panes[0].surfaces[0].session.is_some()
                })
        });
        let host = &mut windows[0].hosts[0];
        let view = &host.sync.views[&workspace];
        let ws: Workspace =
            serde_json::from_value(serde_json::Value::Object(view.layout.0.clone())).unwrap();
        let focused = inventory::placement_target(&ws).unwrap();
        host.page.workspace = Some((view.revision, ws));
        route
            .detached_action(&mut windows[0], Action::Place(pane))
            .unwrap();
        let placed_in_view = |items: &[super::super::RemoteHost]| {
            let sync = &items[0].sync;
            sync.views[&workspace]
                .tabs
                .first()
                .is_some_and(|tab| tab.panes.len() == 2)
                && sync
                    .detached_inventory(workspace)
                    .is_some_and(|held| held.panes.is_empty())
        };
        super::super::tests::wait_for(&mut windows[0], &wake, placed_in_view);

        let stale = windows[1].current.clone().unwrap();
        stale
            .detached_action(&mut windows[1], Action::Close(pane))
            .expect("the second window still shows the detached pane");
        super::super::tests::wait_for(&mut windows[1], &wake, |items| {
            placed_in_view(items) && items[0].sync.is_drained()
        });
        assert_eq!(
            windows[1].take_detached_refusal().as_deref(),
            Some("The detached pane could not be closed")
        );

        for hosts in &windows {
            let model: Workspace = serde_json::from_value(serde_json::Value::Object(
                hosts.hosts[0].sync.views[&workspace].layout.0.clone(),
            ))
            .unwrap();
            assert_eq!(inventory::placement_target(&model), Some(focused));
            assert!(
                model
                    .active_tab()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .contains(pane)
            );
            let placed = hosts.hosts[0].sync.views[&workspace].tabs[0]
                .panes
                .iter()
                .find(|placed| placed.pane_id == pane.0)
                .unwrap();
            assert_eq!(placed.surfaces[0].session, session);
        }
        assert!(route.detach_pane(&mut windows[0], pane));
        for hosts in &mut windows {
            super::super::tests::wait_for(hosts, &wake, |items| {
                let sync = &items[0].sync;
                sync.views[&workspace].tabs[0].panes.len() == 1
                    && sync
                        .detached_inventory(workspace)
                        .is_some_and(|held| held.panes.len() == 1)
            });
        }
        let visible = windows[1].hosts[0].sync.views[&workspace].clone();
        let revision = windows[1].hosts[0]
            .sync
            .detached_inventory(workspace)
            .unwrap()
            .revision;
        route
            .detached_action(&mut windows[0], Action::Close(pane))
            .unwrap();
        for hosts in &mut windows {
            super::super::tests::wait_for(hosts, &wake, |items| {
                items[0]
                    .sync
                    .detached_inventory(workspace)
                    .is_some_and(|inventory| {
                        inventory.panes.is_empty() && inventory.revision > revision
                    })
            });
            assert_eq!(hosts.hosts[0].sync.views[&workspace], visible);
        }
    }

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
            "shortcuts": {"x": "close_pane", "y": "close_tab", "z": "toggle_detached_pane"}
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
                ..Page::default()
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
        let receive_until =
            |host: &mut super::super::RemoteHost,
             done: &dyn Fn(&super::super::RemoteHost, bool) -> bool| {
                let deadline = Instant::now() + wait;
                loop {
                    if let Some(incoming) = host.sync.link.as_ref().unwrap().try_recv() {
                        let action =
                            matches!(incoming, super::super::Incoming::RemoteAction { .. });
                        let _ = host.receive(incoming);
                        host.sync.converge();
                        if done(host, action) {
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
        receive_until(host, &|_, action| action);
        receive_until(host, &|_, action| action);
        assert!(
            host.sync.is_drained(),
            "late shortcuts issued layout operations against B: {:?}",
            host.sync.pending
        );
        key(&host.page, "y");
        host.page.workspace.as_mut().unwrap().0 -= 1;
        receive_until(host, &|_, action| action);
        assert!(host.sync.is_drained(), "the displayed revision is stale");
        let (revision, workspace) = host.page.workspace.as_mut().unwrap();
        *revision += 1;
        let pane = inventory::placement_target(workspace).unwrap();
        let workspace = workspace.id.0;
        key(&host.page, "z");
        receive_until(host, &|_, action| action);
        assert!(host.sync.is_drained(), "the detached inventory is unknown");

        host.sync.watch_detached(workspace);
        receive_until(host, &|host, _| host.sync.can_detach(workspace));
        key(&host.page, "z");
        receive_until(host, &|_, action| action);
        assert!(
            host.sync
                .pending
                .values()
                .any(|op| { op.kind == "detach_pane" && op.workspace == Some(workspace) })
        );
        receive_until(host, &|host, _| {
            host.sync.is_settled()
                && host.sync.views[&workspace].tabs.is_empty()
                && host
                    .sync
                    .detached_inventory(workspace)
                    .is_some_and(|held| held.panes.len() == 1 && held.panes[0].pane_id == pane.0)
        });

        host.page = a;
        key(&host.page, "x");
        receive_until(host, &|_, action| action);
        assert_eq!(
            host.sync.pending.values().next().unwrap().workspace,
            Some(host.page.workspace.as_ref().unwrap().1.id.0)
        );
    }
}
