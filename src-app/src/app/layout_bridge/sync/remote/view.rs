use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable, MouseButton, Role, SharedString, Window,
    div, prelude::*, px,
};
use paneflow_api::methods::availability::Availability;
use paneflow_config::schema::SessionId;
use paneflow_layout::{
    Bounds, Direction, Edge, NewPane, NewSurface, Node, Op, Slot, SlotId, SurfaceId, Tab,
    Workspace, WorkspaceId,
};

use super::{LayoutLink, LayoutSync, RemoteHosts, RemoteWorkspace};
use crate::PaneFlowApp;
use crate::app::floating_panes::shared::toggle_op;
use crate::app::layout_bridge::{gestures::terminal_definition, sync::PLACEHOLDER_FLOOR};
use crate::app::window::FocusReturn;
use crate::keybindings::ShortcutTable;
use crate::terminal::host_link::LaunchedProgram;
use crate::terminal::{ShownReceipt, TerminalEvent, TerminalView};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::window_state::LastHost;

const LOCAL_ONLY: &str = "Available for workspaces on this machine.";

static NO_SHORTCUTS: ShortcutTable = ShortcutTable::EMPTY;

const PAGE_ACTIONS: [&str; 4] = [
    "close_pane",
    "close_tab",
    "close_workspace",
    "toggle_floating_pane",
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

const ACTION_PATIENCE: Duration = Duration::from_secs(2);

struct ActionDue {
    target: u64,
    action: String,
    until: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dropped {
    LeftBehind,
    TookTooLong,
    ConnectionLost,
}

pub(super) fn dropped_message(dropped: &[(String, Dropped)]) -> Option<String> {
    let (action, why) = dropped.last()?;
    let what = match (dropped.len(), action.as_str()) {
        (1, "close_pane") => "The pane was not closed",
        (1, "close_tab") => "The tab was not closed",
        (1, "close_workspace") => "The workspace was not closed",
        (1, "toggle_floating_pane") => "The pane was not floated or docked",
        (1, _) => "The shortcut did nothing",
        (count, _) => &format!("{count} shortcuts did nothing"),
    };
    let why = match why {
        Dropped::LeftBehind => "you moved away first",
        Dropped::TookTooLong => "the server took too long",
        Dropped::ConnectionLost => "the connection was lost",
    };
    Some(format!("{what}: {why}"))
}

#[derive(Default)]
pub(super) struct Page {
    opened_from: Option<FocusReturn>,
    back: Option<Return>,
    workspace: Option<(u64, Workspace)>,
    availabilities: HashMap<u64, Availability>,
    terminals: HashMap<SurfaceId, (SessionId, Entity<TerminalView>)>,
    launched: HashMap<SessionId, LaunchedProgram>,
    focus: Option<SurfaceId>,
    focus_asked: Option<SlotId>,
    actions_due: VecDeque<ActionDue>,
    pub(super) unsaid: Vec<(String, Dropped)>,
    notice: bool,
}

impl Page {
    pub(super) fn workspace_shown(&self) -> Option<u64> {
        self.workspace.as_ref().map(|(_, ws)| ws.id.0)
    }

    pub(super) fn come_back(&mut self, same_server: bool) {
        self.focus_asked = None;
        self.drop_the_actions_due(Dropped::ConnectionLost);
        if self.opened_from.is_some() {
            self.back = Some(if same_server && self.back != Some(Return::AnotherServer) {
                Return::SameServer
            } else {
                Return::AnotherServer
            });
        }
    }

    pub(super) fn drop_the_actions_due(&mut self, why: Dropped) {
        let dropped = self.actions_due.drain(..);
        self.unsaid.extend(dropped.map(|due| (due.action, why)));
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

    fn ask_for_the_focus(&mut self, pane: SlotId, workspace: u64, sync: &mut LayoutSync) {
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
        let Some(pane) = pane_showing(tab, used) else {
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

    pub(super) fn action(
        &mut self,
        target: u64,
        action: &str,
        sync: &mut LayoutSync,
    ) -> Option<u64> {
        self.actions_due.push_back(ActionDue {
            target,
            action: action.to_owned(),
            until: Instant::now() + ACTION_PATIENCE,
        });
        self.run_the_actions_due(sync)
    }

    fn has_an_action_of_a_pane_left_behind(&self) -> bool {
        self.actions_due
            .front()
            .is_some_and(|due| !self.uses_the_terminal(due.target))
    }

    fn uses_the_terminal(&self, target: u64) -> bool {
        self.focus
            .and_then(|surface| self.terminals.get(&surface))
            .is_some_and(|(_, terminal)| terminal.entity_id().as_u64() == target)
    }

    fn shows_the_newest_view(&self, sync: &LayoutSync) -> bool {
        self.workspace.as_ref().is_some_and(|(revision, ws)| {
            sync.held_revision(ws.id.0) == Some(*revision)
                && !sync.wanted.contains(&ws.id.0)
                && !sync.reading.contains(&ws.id.0)
        })
    }

    pub(super) fn run_the_actions_due(&mut self, sync: &mut LayoutSync) -> Option<u64> {
        loop {
            let due = self.actions_due.front()?;
            let dropped = if !self.uses_the_terminal(due.target) {
                Some(Dropped::LeftBehind)
            } else if Instant::now() >= due.until {
                Some(Dropped::TookTooLong)
            } else {
                None
            };
            if dropped.is_none() && !self.shows_the_newest_view(sync) {
                return None;
            }
            let ActionDue { action, .. } = self.actions_due.pop_front()?;
            if let Some(why) = dropped {
                self.unsaid.push((action, why));
            } else if let asked @ Some(_) = self.run_action(&action, sync) {
                return asked;
            }
        }
    }

    fn run_action(&mut self, action: &str, sync: &mut LayoutSync) -> Option<u64> {
        let (_, ws) = self.workspace.as_ref()?;
        let tab = ws.tabs.get(ws.active_tab)?;
        let surface = self.focus?;
        let op = match action {
            "close_pane" => tab.focused.map(|pane| Op::ClosePane {
                pane,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            }),
            "close_tab" => Some(Op::CloseTab {
                tab: Some(tab.id),
                workspace: None,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            }),
            "close_workspace" => return Some(ws.id.0),
            "toggle_floating_pane" => {
                pane_showing(tab, Some(surface)).and_then(|pane| toggle_op(tab, pane))
            }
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
        None
    }
}

fn shown_panes(tab: &Tab) -> impl Iterator<Item = Slot<'_>> {
    tab.slots().filter(|slot| tab.shows(slot.id))
}

fn pane_showing(tab: &Tab, surface: Option<SurfaceId>) -> Option<SlotId> {
    shown_panes(tab)
        .find(|pane| surface.is_some() && pane.active_surface().map(|s| s.id) == surface)
        .map(|pane| pane.id)
}

pub(super) fn split(target: SlotId, direction: Direction) -> Op {
    Op::Split {
        target,
        direction,
        edge: Edge::After,
        focus: true,
        pane: terminal_pane(PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1).into(),
        ratio: None,
    }
}

pub(super) fn terminal_pane(pane: u64, surface: u64) -> NewPane {
    NewPane {
        id: SlotId(pane),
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

    pub(crate) fn shown_host(&self) -> Option<&str> {
        self.current.as_ref().map(|route| route.id.as_str())
    }

    pub(crate) fn shown_tab_is_muted(&self) -> bool {
        self.current
            .as_ref()
            .and_then(|route| self.hosts.iter().find(|item| item.host.id == route.id))
            .and_then(|item| item.page.workspace.as_ref())
            .is_some_and(|(_, ws)| {
                ws.extras.muted || ws.active_tab().is_some_and(|tab| tab.extras.muted)
            })
    }

    pub(crate) fn next_action_deadline(&self) -> Option<Instant> {
        self.hosts
            .iter()
            .filter_map(|item| item.page.actions_due.front())
            .map(|due| due.until)
            .min()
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
        self.current.as_ref()?;
        self.shortcuts()?.label(action)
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
        self.leave_the_shown_host();
        self.remember(None);
    }

    pub(crate) fn focus_the_page(&self, window: &mut Window, cx: &mut gpui::App) {
        let shown = self
            .current
            .as_ref()
            .and_then(|route| self.host(&route.id))
            .and_then(|item| item.page.terminals.get(&item.page.focus?));
        if let Some((_, terminal)) = shown {
            window.focus(&terminal.read(cx).focus_handle(cx), cx);
        }
    }

    pub(super) fn sessions_on_screen(
        &self,
    ) -> impl Iterator<Item = (&super::RemoteHost, &SessionId)> {
        self.current
            .as_ref()
            .and_then(|route| self.host(&route.id))
            .into_iter()
            .flat_map(|item| {
                let shown = item.page.terminals.values();
                shown.map(move |(session, _)| (item, session))
            })
    }

    fn leave_the_shown_host(&mut self) {
        if let Some(Route { id, .. }) = self.current.take()
            && let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id)
        {
            item.page.drop_the_actions_due(Dropped::LeftBehind);
            self.unsaid.append(&mut item.page.unsaid);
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
        self.leave_the_shown_host();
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
            self.remember(Some(LastHost {
                host: id.to_owned(),
                workspace,
            }));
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
            page.availabilities = super::super::view_availabilities(view).collect();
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
            if let Some(tab) = ws.tabs.get(shown) {
                let focused = pane_showing(tab, used)
                    .filter(|_| keeps_the_pane_in_use)
                    .or(tab.focused)
                    .or_else(|| tab.first_shown_slot());
                for pane in shown_panes(tab) {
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
                                &surface.definition,
                                session.clone(),
                                Some((sid.0, link.clone())),
                                cx,
                            )
                        });
                        let id = id.clone();
                        cx.subscribe(&terminal, move |app, source, event, cx| {
                            if let TerminalEvent::ProgramNotification {
                                title,
                                body,
                                receipt,
                            } = event
                            {
                                ShownReceipt::show(receipt.as_ref(), || {
                                    app.show_remote_notification(
                                        (&id, sid.0),
                                        &source,
                                        (title, body),
                                        cx,
                                    );
                                });
                            }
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
            if page.has_an_action_of_a_pane_left_behind()
                || (!page.actions_due.is_empty() && page.shows_the_newest_view(&item.sync))
            {
                let app = cx.entity();
                cx.defer(move |cx| app.update(cx, |app, cx| app.process_layout_client(cx)));
            }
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
        let content = ws
            .tabs
            .get(ws.active_tab)
            .map(|tab| route.tab(tab, page, cx));
        Some(
            body.child(div().flex().flex_1().min_h_0().children(content))
                .into_any_element(),
        )
    }

    pub(super) fn live(&mut self, id: &str) -> Option<&mut super::RemoteHost> {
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
        .cursor_default()
        .px_1()
        .rounded_sm()
        .child(crate::ui_primitives::button_hover())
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

    pub(super) fn shows(&self) -> RemoteWorkspace {
        RemoteWorkspace {
            host: self.id.clone(),
            workspace: self.workspace,
        }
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

    fn focus_pane(&self, hosts: &mut RemoteHosts, pane: SlotId) {
        if let Some(host) = self.host(hosts) {
            host.page
                .ask_for_the_focus(pane, self.workspace, &mut host.sync);
        }
    }

    fn tab(&self, tab: &Tab, page: &Page, cx: &Context<PaneFlowApp>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let draw = |root: &Node, zoomed: Option<SlotId>| match zoomed.and_then(|id| root.slot(id)) {
            Some(pane) => self.pane(tab, pane, page, cx),
            None => self.node(tab, root, page, cx),
        };
        let covering = tab.floating_zoomed.and_then(|pane| tab.layer_of(pane));
        let layers = tab
            .floating
            .iter()
            .filter(|layer| !layer.minimized && Some(layer.id) != covering.map(|top| top.id))
            .map(|layer| (layer, layer.bounds))
            .chain(covering.map(|layer| {
                let whole = Bounds {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                };
                (layer, whole)
            }))
            .map(|(layer, bounds)| {
                let raise = self.clone();
                let id = layer.id;
                div()
                    .id(("remote-floating-window", id.0))
                    .absolute()
                    .left(gpui::relative(bounds.x))
                    .top(gpui::relative(bounds.y))
                    .w(gpui::relative(bounds.width))
                    .h(gpui::relative(bounds.height))
                    .occlude()
                    .flex()
                    .overflow_hidden()
                    .rounded(crate::app::constants::PANE_RADIUS)
                    .border_1()
                    .border_color(ui.divider_color)
                    .bg(ui.background.alpha(1.))
                    .capture_any_mouse_down(cx.listener(move |app, _, _, _| {
                        raise.apply(
                            &mut app.remote_hosts,
                            Op::RaiseLayer {
                                layer: id,
                                above: None,
                            },
                        );
                    }))
                    .child(draw(&layer.root, tab.floating_zoomed))
            });
        let minimized: Vec<_> = tab
            .floating
            .iter()
            .filter(|layer| layer.minimized)
            .enumerate()
            .map(|(index, layer)| {
                let route = self.clone();
                let layer = layer.id;
                button(format!("Show window {}", index + 1), cx, move |app| {
                    route.apply(&mut app.remote_hosts, Op::ShowLayer { layer, focus: true });
                })
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(tab.root.as_ref().map(|root| draw(root, tab.zoomed)))
                    .children(layers),
            )
            .when(!minimized.is_empty(), |body| {
                body.child(
                    div()
                        .id("remote-floating-taskbar")
                        .role(Role::Group)
                        .aria_label("Minimized Windows")
                        .flex()
                        .gap_2()
                        .px_2()
                        .text_size(px(12.))
                        .children(minimized),
                )
            })
            .into_any_element()
    }

    fn node(&self, tab: &Tab, node: &Node, page: &Page, cx: &Context<PaneFlowApp>) -> AnyElement {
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
                        .child(self.node(tab, &child.node, page, cx))
                }))
                .into_any_element(),
            Node::Pane(_) | Node::Group(_) => match node.as_slot() {
                Some(slot) => self.pane(tab, slot, page, cx),
                None => div().into_any_element(),
            },
        }
    }

    fn pane(
        &self,
        tab: &Tab,
        pane: Slot<'_>,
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
        let layer = tab.layer_of(pane_id).map(|layer| layer.id);
        if let Some(op) = toggle_op(tab, pane_id) {
            let route = self.clone();
            let label = if layer.is_some() {
                "Dock pane"
            } else {
                "Float pane"
            };
            header = header.child(button(label, cx, move |app| {
                route.apply(&mut app.remote_hosts, op.clone())
            }));
        }
        if let Some(layer) = layer {
            let route = self.clone();
            header = header.child(button("Minimize window", cx, move |app| {
                route.apply(&mut app.remote_hosts, Op::MinimizeLayer { layer })
            }));
        }
        if pane.panes.len() > 1 {
            for (i, surface) in pane.surfaces().enumerate() {
                let route = self.clone();
                let surface = surface.id;
                header = header.child(button(format!("Surface {}", i + 1), cx, move |app| {
                    route.apply(&mut app.remote_hosts, Op::SelectSurface { surface })
                }));
            }
        }
        let availability = pane
            .active_surface()
            .and_then(|surface| page.availabilities.get(&surface.id.0))
            .filter(|availability| !availability.is_starting());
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
                        None => match availability {
                            Some(availability) => body
                                .flex()
                                .child(crate::surface_ui::availability_notice(availability)),
                            None => body.child(LOCAL_ONLY),
                        },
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
    fn both_remote_windows_follow_a_floated_minimized_and_docked_pane() {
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
                    ..Default::default()
                }],
                hash: String::new(),
                ..Default::default()
            });
            let endpoint = server.endpoint.clone();
            hosts.toggle_with("lab", wake.clone(), move |_, open| open((&endpoint).into()));
            super::super::tests::wait_for(hosts, &wake, |items| {
                items[0].sync.is_settled()
                    && items[0]
                        .sync
                        .views
                        .values()
                        .any(|view| view.tabs[0].panes[0].surface.session.is_some())
            });
            let workspace = hosts.hosts[0].rows()[0].workspace_id;
            hosts.select("lab", workspace);
        }
        let workspace = windows[0].hosts[0].rows()[0].workspace_id;
        let shown = |hosts: &[super::super::RemoteHost]| -> Tab {
            let layout = hosts[0].sync.views[&workspace].layout.0.clone();
            let mut ws: Workspace =
                serde_json::from_value(serde_json::Value::Object(layout)).unwrap();
            ws.tabs.remove(0)
        };
        let pane = SlotId(windows[0].hosts[0].sync.views[&workspace].tabs[0].panes[0].slot_id);
        assert_eq!(
            toggle_op(&shown(&windows[0].hosts), pane),
            None,
            "the only pane of a tab stays tiled"
        );
        let route = windows[0].current.clone().unwrap();
        let mut steps = |op: &dyn Fn(&Tab) -> Op, done: &dyn Fn(&Tab) -> bool| {
            let op = op(&shown(&windows[0].hosts));
            route.apply(&mut windows[0], op);
            for hosts in &mut windows {
                super::super::tests::wait_for(hosts, &wake, |items| done(&shown(items)));
            }
        };
        let toggle = |tab: &Tab| toggle_op(tab, pane).unwrap();
        let layer = |tab: &Tab| tab.layer_of(pane).unwrap().id;
        steps(&|_| split(pane, Direction::Vertical), &|tab| {
            tab.slot_count() == 2
        });
        steps(&toggle, &|tab| tab.layer_of(pane).is_some());
        steps(&|tab| Op::MinimizeLayer { layer: layer(tab) }, &|tab| {
            !tab.shows(pane)
        });
        steps(
            &|tab| Op::ShowLayer {
                layer: layer(tab),
                focus: true,
            },
            &|tab| tab.shows(pane),
        );
        steps(&toggle, &|tab| {
            tab.floating.is_empty() && tab.root.as_ref().is_some_and(|root| root.contains(pane))
        });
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
            "shortcuts": {"x": "close_pane", "y": "close_tab", "z": "toggle_floating_pane"}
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
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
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
                    .all(|v| v.tabs[0].panes[0].surface.session.is_some())
        });
        let host = &mut hosts.hosts[0];
        let link = host.sync.link.as_ref().unwrap().control().unwrap();
        let mut workspace = |title: &str| {
            let view = host.sync.views.values().find(|v| v.title == title).unwrap();
            let ws: Workspace =
                serde_json::from_value(serde_json::Value::Object(view.layout.0.clone())).unwrap();
            let surface = ws.tabs[0].root.as_ref().unwrap().slots()[0]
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
        assert_eq!(host.page.actions_due.drain(..).count(), 1);
        let (revision, workspace) = host.page.workspace.as_mut().unwrap();
        *revision += 1;
        let pane = pane_showing(&workspace.tabs[0], host.page.focus).unwrap();
        let workspace = workspace.id.0;
        key(&host.page, "z");
        receive_until(host, &|_, action| action);
        assert!(host.sync.is_drained(), "the only pane of a tab stays tiled");

        host.sync
            .submit(&split(pane, Direction::Vertical), Some(workspace));
        let shown = |host: &super::super::RemoteHost| -> Option<(u64, Workspace)> {
            let view = host.sync.views.get(&workspace)?;
            let layout = serde_json::Value::Object(view.layout.0.clone());
            Some((view.revision, serde_json::from_value(layout).ok()?))
        };
        receive_until(host, &|host, _| {
            host.sync.is_settled()
                && shown(host).is_some_and(|(_, ws)| ws.tabs[0].slot_count() == 2)
        });
        host.page.workspace = shown(host);
        key(&host.page, "z");
        receive_until(host, &|_, action| action);
        assert!(
            host.sync
                .pending
                .values()
                .any(|op| op.kind == "float_pane" && op.workspace == Some(workspace))
        );
        receive_until(host, &|host, _| {
            host.sync.is_settled()
                && shown(host).is_some_and(|(_, ws)| ws.tabs[0].layer_of(pane).is_some())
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
