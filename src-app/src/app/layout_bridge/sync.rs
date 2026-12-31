pub(super) mod remote;
#[cfg(test)]
pub(crate) use remote::DialedHost;
pub(crate) use remote::{
    ForwardNews, ForwardRow, RemoteChange, RemoteHost, RemoteHosts, RemoteTabKey, RemoteWorkspace,
    SignIn, THIS_COMPUTER,
};

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use gpui::Context;
use paneflow_api::methods::availability::Availability;
use paneflow_api::methods::events::TERMINAL_PORTS_CHANGED;
use paneflow_api::methods::ports::TerminalPorts;
use paneflow_api::methods::workspace::{ViewBounds, WorkspaceRow, WorkspaceView};
use paneflow_config::schema::SessionId;
use paneflow_layout::{Bounds, LayerId, Op, Snapshot, State, SurfaceId};
use serde_json::Value;

use super::client::{Connected, Incoming, LayoutLink, LayoutNotice, Request};
use crate::PaneFlowApp;
use crate::layout::{limits, pane_limit_message};
use crate::workspace::{PortEntry, one_per_port};

const DRAIN_MAX_PER_TICK: usize = 256;
const BOOTSTRAP_WAIT: Duration = Duration::from_secs(3);
pub(crate) const PLACEHOLDER_FLOOR: u64 = paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Local,
    Connecting,
    Live,
    Away,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnstartedTerminals {
    Offer,
    LeaveToTheServer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pending {
    kind: &'static str,
    placeholders: Vec<u64>,
    workspace: Option<u64>,
    closing_tab: Option<u64>,
    divider: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reread {
    Wanted,
    Sent,
}

#[derive(Debug, Default)]
struct UnsavedHold {
    wanted: BTreeMap<u64, Vec<String>>,
    sent: BTreeMap<u64, Vec<String>>,
    in_flight: bool,
}

#[derive(Debug, Default)]
struct LayerDrag {
    in_flight: bool,
    queued: Option<(LayerId, Option<Bounds>)>,
}

#[derive(Debug, Default)]
struct Divider {
    in_flight: Option<u64>,
    queued: Option<(Value, Option<u64>)>,
}

pub(crate) struct LayoutSync {
    link: Option<LayoutLink>,
    phase: Phase,
    next_token: u64,
    pending: BTreeMap<u64, Pending>,
    rows: Vec<WorkspaceRow>,
    views: BTreeMap<u64, WorkspaceView>,
    wanted: BTreeSet<u64>,
    reading: BTreeSet<u64>,
    list_wanted: bool,
    list_reading: bool,
    closing_tabs: BTreeSet<u64>,
    divider: Divider,
    layer_drag: LayerDrag,
    unsaved: UnsavedHold,
    #[cfg(test)]
    sent: Vec<Request>,
    status_reread: bool,
    render_due: bool,
    rereads: BTreeMap<u64, Reread>,
    list_reread: Option<Reread>,
    settling_after_a_cut: bool,
    views_until_the_focus: BTreeMap<u64, u8>,
    ports: BTreeMap<String, Vec<PortEntry>>,
    ports_asked: BTreeSet<String>,
    opening: Option<Opening>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Opening {
    probes_folders: bool,
}

fn ids_the_server_settles(op: &Op) -> Vec<u64> {
    match op {
        Op::BindSession { surface, .. } => vec![surface.0],
        _ => op.new_ids(),
    }
}

impl Default for LayoutSync {
    fn default() -> Self {
        Self {
            link: None,
            phase: Phase::Local,
            next_token: 1,
            pending: BTreeMap::new(),
            rows: Vec::new(),
            views: BTreeMap::new(),
            wanted: BTreeSet::new(),
            reading: BTreeSet::new(),
            list_wanted: false,
            list_reading: false,
            closing_tabs: BTreeSet::new(),
            divider: Divider::default(),
            layer_drag: LayerDrag::default(),
            unsaved: UnsavedHold::default(),
            #[cfg(test)]
            sent: Vec::new(),
            status_reread: false,
            render_due: false,
            rereads: BTreeMap::new(),
            list_reread: None,
            settling_after_a_cut: false,
            views_until_the_focus: BTreeMap::new(),
            ports: BTreeMap::new(),
            ports_asked: BTreeSet::new(),
            opening: None,
        }
    }
}

impl Pending {
    fn changes_floating(&self) -> bool {
        matches!(
            self.kind,
            "float_pane" | "open_floating" | "dock_pane" | "minimize_layer" | "show_layer"
        )
    }

    fn offered_surfaces(&self) -> impl Iterator<Item = u64> + '_ {
        self.placeholders
            .iter()
            .copied()
            .filter(|id| *id < PLACEHOLDER_FLOOR)
    }
}

impl LayoutSync {
    pub(crate) fn is_live(&self) -> bool {
        self.link.is_some()
    }

    pub(crate) fn is_drained(&self) -> bool {
        self.pending.is_empty()
    }

    pub(crate) fn held_revision(&self, workspace: u64) -> Option<u64> {
        self.views.get(&workspace).map(|view| view.revision)
    }

    #[cfg(test)]
    pub(crate) fn requests_sent(&self) -> u64 {
        self.sent.len() as u64
    }

    #[cfg(test)]
    pub(crate) fn changes_sent(&self) -> Vec<String> {
        self.sent.iter().filter_map(Request::change).collect()
    }

    fn focus_is_answered(&self, workspace: u64) -> bool {
        !self.views_until_the_focus.contains_key(&workspace)
            && !self
                .pending
                .values()
                .any(|request| request.kind == "focus_pane" && request.workspace == Some(workspace))
    }

    fn expect_the_view_of_a_focus(&mut self, request: &Pending) {
        if request.kind == "focus_pane"
            && let Some(workspace) = request.workspace
        {
            let views = 1 + u8::from(self.reading.contains(&workspace));
            self.views_until_the_focus.insert(workspace, views);
        }
    }

    fn count_a_view_of(&mut self, workspace: u64) {
        if let Some(views) = self.views_until_the_focus.get_mut(&workspace) {
            *views -= 1;
            if *views == 0 {
                self.views_until_the_focus.remove(&workspace);
            }
        }
    }

    pub(in crate::app) fn holds_every_view(&self) -> bool {
        self.phase == Phase::Live
            && self.pending.is_empty()
            && self.wanted.is_empty()
            && self.reading.is_empty()
            && !self.list_wanted
            && !self.list_reading
    }

    #[cfg(test)]
    pub(crate) fn is_settled(&self) -> bool {
        self.holds_every_view()
            && !self.layer_drag.in_flight
            && !self.unsaved.in_flight
            && self.unsaved.sent == self.unsaved.wanted
    }

    pub(crate) fn attach_link(&mut self, link: LayoutLink) {
        self.link = Some(link);
        self.phase = Phase::Connecting;
    }

    pub(crate) fn placeholders_in_flight(&self) -> BTreeSet<u64> {
        self.pending
            .values()
            .flat_map(|pending| pending.placeholders.iter().copied())
            .collect()
    }

    fn push(&mut self, request: Request) -> bool {
        let Some(link) = self.link.as_ref() else {
            return false;
        };
        #[cfg(test)]
        self.sent.push(request.clone());
        link.send(request);
        true
    }

    fn token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        token
    }

    pub(crate) fn submit(&mut self, op: &Op, workspace: Option<u64>) -> Option<u64> {
        let encoded = match serde_json::to_value(op) {
            Ok(encoded) => encoded,
            Err(error) => {
                log::warn!("paneflow: a layout op did not encode: {error}");
                return None;
            }
        };
        let closing_tab = match op {
            Op::CloseTab { tab, .. } => tab.map(|tab| tab.0),
            _ => None,
        };
        if let Op::PlaceLayer { layer, .. } = op {
            self.layer_drag.queued.take_if(|(held, _)| held == layer);
        }
        let token = self.token();
        self.pending.insert(
            token,
            Pending {
                kind: op.label(),
                placeholders: ids_the_server_settles(op),
                workspace,
                closing_tab,
                divider: false,
            },
        );
        if let Some(tab) = closing_tab {
            self.closing_tabs.insert(tab);
        }
        self.push(Request::Apply {
            token,
            ops: vec![encoded],
        });
        Some(token)
    }

    pub(crate) fn submit_ratios(&mut self, op: &Op, workspace: Option<u64>) {
        let Ok(encoded) = serde_json::to_value(op) else {
            return;
        };
        if self.divider.in_flight.is_some() {
            self.divider.queued = Some((encoded, workspace));
            return;
        }
        self.send_ratios(encoded, workspace);
    }

    fn send_ratios(&mut self, encoded: Value, workspace: Option<u64>) {
        let token = self.token();
        self.pending.insert(
            token,
            Pending {
                kind: "set_ratios",
                placeholders: Vec::new(),
                workspace,
                closing_tab: None,
                divider: true,
            },
        );
        self.divider.in_flight = Some(token);
        self.push(Request::Apply {
            token,
            ops: vec![encoded],
        });
    }

    pub(crate) fn ports_of(&self, session: &str) -> &[PortEntry] {
        self.ports.get(session).map_or(&[], Vec::as_slice)
    }

    fn ports_in(&self, workspace: u64) -> Vec<PortEntry> {
        let mut entries: Vec<PortEntry> = self
            .views
            .get(&workspace)
            .into_iter()
            .flat_map(view_sessions)
            .flat_map(|session| self.ports_of(&session))
            .cloned()
            .collect();
        one_per_port(&mut entries);
        entries
    }

    fn ask_for_the_ports(&mut self) {
        let sessions: BTreeSet<String> = self.views.values().flat_map(view_sessions).collect();
        self.ports.retain(|session, _| sessions.contains(session));
        self.ports_asked.clear();
        self.read_the_ports_of(sessions);
    }

    fn read_the_ports_of(&mut self, sessions: BTreeSet<String>) {
        self.ports_asked.extend(sessions.iter().cloned());
        if !sessions.is_empty() {
            let sessions = sessions.into_iter().collect();
            self.push(Request::Ports { sessions });
        }
    }

    fn absorb_the_ports_read(&mut self, session: &str, ports: &TerminalPorts) -> Vec<u16> {
        if !self.ports_asked.remove(session) {
            return Vec::new();
        }
        self.replace_ports(session, ports)
    }

    fn absorb_port_event(&mut self, event: &Value) -> Option<(String, Vec<u16>)> {
        if event["type"] != TERMINAL_PORTS_CHANGED {
            return None;
        }
        let session = event["session"].as_str()?;
        let ports = serde_json::from_value(event["payload"].clone())
            .inspect_err(|error| log::warn!("paneflow: a port list did not parse: {error}"))
            .ok()?;
        self.ports_asked.remove(session);
        Some((session.to_owned(), self.replace_ports(session, &ports)))
    }

    fn replace_ports(&mut self, session: &str, ports: &TerminalPorts) -> Vec<u16> {
        let now = PortEntry::listed(ports);
        let before = self.ports.remove(session).unwrap_or_default();
        let closed = before
            .iter()
            .filter(|_| ports.tells_what_closed())
            .map(|entry| entry.port)
            .filter(|port| now.iter().all(|entry| entry.port != *port))
            .collect();
        if !now.is_empty() {
            self.ports.insert(session.to_owned(), now);
        }
        closed
    }

    pub(crate) fn hold_layer(&mut self, layer: LayerId, bounds: Option<Bounds>) {
        if self.phase != Phase::Live {
            return;
        }
        if self.layer_drag.in_flight {
            self.layer_drag.queued = Some((layer, bounds));
            return;
        }
        self.layer_drag.in_flight = self.push(Request::HoldLayer {
            layer: layer.get(),
            bounds: bounds.map(|held| ViewBounds {
                x: held.x,
                y: held.y,
                width: held.width,
                height: held.height,
            }),
        });
    }

    fn layer_answered(&mut self) {
        self.layer_drag.in_flight = false;
        if let Some((layer, bounds)) = self.layer_drag.queued.take() {
            self.hold_layer(layer, bounds);
        }
    }

    pub(crate) fn hold_unsaved(&mut self, tabs: BTreeMap<u64, Vec<String>>) {
        self.unsaved.wanted = tabs;
        self.flush_unsaved();
    }

    fn flush_unsaved(&mut self) {
        if self.phase != Phase::Live
            || self.unsaved.in_flight
            || self.unsaved.sent == self.unsaved.wanted
        {
            return;
        }
        let tabs = self
            .unsaved
            .wanted
            .iter()
            .map(|(tab, files)| paneflow_api::methods::layout::UnsavedTab {
                tab_id: *tab,
                files: files.clone(),
            })
            .collect();
        if self.push(Request::HoldUnsaved { tabs }) {
            self.unsaved.in_flight = true;
            self.unsaved.sent = self.unsaved.wanted.clone();
        }
    }

    fn unsaved_resumed(&mut self) {
        self.unsaved.sent.clear();
        self.flush_unsaved();
    }

    fn unsaved_answered(&mut self) {
        self.unsaved.in_flight = false;
        self.flush_unsaved();
    }

    fn settle(&mut self, token: u64) -> Option<Pending> {
        let pending = self.pending.remove(&token)?;
        if let Some(tab) = pending.closing_tab {
            self.closing_tabs.remove(&tab);
        }
        if pending.divider && self.divider.in_flight == Some(token) {
            self.divider.in_flight = None;
            if let Some((encoded, workspace)) = self.divider.queued.take() {
                self.send_ratios(encoded, workspace);
            }
        }
        Some(pending)
    }

    fn reread(&mut self, workspace: Option<u64>) {
        match workspace {
            Some(workspace) => {
                self.views
                    .entry(workspace)
                    .and_modify(|view| view.revision = 0);
                self.wanted.insert(workspace);
            }
            None => self.wanted.extend(self.views.keys().copied()),
        }
        self.list_wanted = true;
    }

    fn note_changed(&mut self, workspace: u64, revision: u64) {
        if self
            .held_revision(workspace)
            .is_none_or(|held| revision > held)
        {
            self.wanted.insert(workspace);
        }
    }

    fn absorb_list(&mut self, rows: Vec<WorkspaceRow>) {
        let listed: BTreeSet<u64> = rows.iter().map(|row| row.workspace_id).collect();
        if self.list_reread == Some(Reread::Sent) {
            self.list_reread = None;
            for workspace in &listed {
                if !self.views.contains_key(workspace) {
                    self.rereads.entry(*workspace).or_insert(Reread::Wanted);
                }
            }
        }
        let lost: BTreeSet<u64> = self
            .views
            .iter()
            .filter(|(workspace, _)| !listed.contains(workspace))
            .flat_map(|(_, view)| view_surfaces(view))
            .collect();
        if !lost.is_empty() {
            self.reread_all_but(None);
        }
        self.views.retain(|workspace, _| listed.contains(workspace));
        for row in &rows {
            if self
                .held_revision(row.workspace_id)
                .is_none_or(|held| row.revision > held)
            {
                self.wanted.insert(row.workspace_id);
            }
        }
        self.rows = rows;
    }

    fn absorb_view(&mut self, view: WorkspaceView) -> bool {
        let workspace = view.workspace_id;
        self.reading.remove(&workspace);
        self.count_a_view_of(workspace);
        self.settle_reread(workspace);
        if self
            .held_revision(workspace)
            .is_some_and(|held| view.revision <= held)
        {
            return false;
        }
        if !self.rows.iter().any(|row| row.workspace_id == workspace) {
            self.list_wanted = true;
        }
        let now = view_surfaces(&view);
        let elsewhere: BTreeSet<u64> = self
            .views
            .iter()
            .filter(|(other, _)| **other != workspace)
            .flat_map(|(_, other)| view_surfaces(other))
            .collect();
        let lost = self.views.get(&workspace).is_some_and(|held| {
            view_surfaces(held)
                .iter()
                .any(|surface| !now.contains(surface) && !elsewhere.contains(surface))
        });
        let arrived = !elsewhere.is_disjoint(&now);
        if lost || arrived {
            self.reread_all_but(Some(workspace));
        }
        let held: BTreeSet<String> = self.views.values().flat_map(view_sessions).collect();
        let new = view_sessions(&view)
            .filter(|session| !held.contains(session))
            .collect();
        self.views.insert(workspace, view);
        self.read_the_ports_of(new);
        true
    }

    fn forget_view(&mut self, workspace: u64) {
        self.views_until_the_focus.remove(&workspace);
        self.reading.remove(&workspace);
        self.settle_reread(workspace);
        if let Some(gone) = self.views.remove(&workspace)
            && !view_surfaces(&gone).is_empty()
        {
            self.reread_all_but(Some(workspace));
        }
        self.rows.retain(|row| row.workspace_id != workspace);
        self.list_wanted = true;
    }

    fn settle_reread(&mut self, workspace: u64) {
        if self.rereads.get(&workspace) == Some(&Reread::Sent) {
            self.rereads.remove(&workspace);
        }
    }

    fn reread_all_but(&mut self, changed: Option<u64>) {
        let others: Vec<u64> = self
            .views
            .keys()
            .copied()
            .chain(self.rows.iter().map(|row| row.workspace_id))
            .filter(|workspace| Some(*workspace) != changed)
            .collect();
        for workspace in others {
            self.rereads.insert(workspace, Reread::Wanted);
            self.wanted.insert(workspace);
        }
        self.list_reread = Some(Reread::Wanted);
        self.list_wanted = true;
    }

    fn rendering_waits(&self) -> bool {
        !self.rereads.is_empty() || self.list_reread.is_some()
    }

    fn converge(&mut self) {
        if self.phase != Phase::Live {
            return;
        }
        self.flush_unsaved();
        let waiting_for_ids = self
            .pending
            .values()
            .any(|pending| !pending.placeholders.is_empty());
        if waiting_for_ids {
            return;
        }
        if self.list_wanted && !self.list_reading {
            self.list_wanted = false;
            self.list_reading = self.push(Request::List);
            if self.list_reading && self.list_reread == Some(Reread::Wanted) {
                self.list_reread = Some(Reread::Sent);
            }
        }
        let due: Vec<u64> = self.wanted.difference(&self.reading).copied().collect();
        for workspace in due {
            self.wanted.remove(&workspace);
            if self.push(Request::View { workspace }) {
                self.reading.insert(workspace);
                if let Some(reread) = self.rereads.get_mut(&workspace) {
                    *reread = Reread::Sent;
                }
            }
        }
    }

    pub(crate) fn view_state(&self) -> State {
        let mut rows: Vec<&WorkspaceRow> = self.rows.iter().collect();
        rows.sort_by_key(|row| row.index);
        let mut listed: Vec<u64> = rows.iter().map(|row| row.workspace_id).collect();
        listed.extend(
            self.views
                .keys()
                .copied()
                .filter(|workspace| !rows.iter().any(|row| row.workspace_id == *workspace)),
        );
        let mut workspaces = Vec::with_capacity(listed.len());
        let mut active_workspace = 0;
        let mut active_space = None;
        for workspace in listed {
            let Some(view) = self.views.get(&workspace) else {
                continue;
            };
            let Ok(mut ws) = serde_json::from_value::<paneflow_layout::Workspace>(Value::Object(
                view.layout.0.clone(),
            )) else {
                log::warn!("paneflow: the view of workspace {workspace} did not parse");
                continue;
            };
            let shown = ws.tabs.get(ws.active_tab).map(|tab| tab.id);
            ws.tabs.retain(|tab| !self.closing_tabs.contains(&tab.id.0));
            ws.active_tab = shown
                .and_then(|shown| ws.tabs.iter().position(|tab| tab.id == shown))
                .unwrap_or_else(|| ws.active_tab.min(ws.tabs.len().saturating_sub(1)));
            if rows
                .iter()
                .any(|row| row.workspace_id == workspace && row.active)
            {
                active_workspace = workspaces.len();
                active_space.clone_from(&ws.space);
            }
            workspaces.push(ws);
        }
        State {
            version: paneflow_config::schema::SESSION_SCHEMA_VERSION,
            workspaces,
            active_workspace,
            active_space,
        }
    }

    fn closes_the_shown_tab(&self) -> bool {
        let shown = self.rows.iter().find(|row| row.active);
        shown
            .and_then(|row| self.views.get(&row.workspace_id)?.active_tab_id)
            .is_some_and(|tab| self.closing_tabs.contains(&tab))
    }

    fn view_revision(&self) -> u64 {
        self.views
            .values()
            .map(|view| view.revision)
            .max()
            .unwrap_or_default()
    }
}

fn view_availabilities(view: &WorkspaceView) -> impl Iterator<Item = (u64, Availability)> + '_ {
    view.tabs
        .iter()
        .flat_map(|tab| tab.panes.iter())
        .filter_map(|pane| Some((pane.surface.surface_id, pane.surface.availability.clone()?)))
}

fn view_surfaces(view: &WorkspaceView) -> BTreeSet<u64> {
    view.tabs
        .iter()
        .flat_map(|tab| tab.panes.iter())
        .map(|pane| pane.surface.surface_id)
        .collect()
}

fn view_sessions(view: &WorkspaceView) -> impl Iterator<Item = String> + '_ {
    view.tabs
        .iter()
        .flat_map(|tab| tab.panes.iter())
        .filter_map(|pane| pane.surface.session.clone())
}

pub(crate) fn refusal_message(kind: &str, reason: &str, limit: Option<usize>) -> Option<String> {
    let reached = |ours: usize| limit.unwrap_or(ours);
    let message = match (kind, reason) {
        (_, "workspace_limit") => {
            format!("Workspace limit reached ({})", reached(limits().workspaces))
        }
        (_, "total_surface_limit") => format!(
            "This server holds the most surfaces it can ({})",
            reached(limits().surfaces)
        ),
        (
            "split" | "undo_close" | "launch_template" | "open_floating",
            "pane_limit" | "ids_exhausted",
        ) => pane_limit_message(reached(limits().panes_per_tab)),
        ("split", "zoomed") => "Unzoom before splitting panes".to_string(),
        ("undo_close" | "open_tab" | "move_pane_to_new_tab", "tab_limit") => {
            "Tab limit reached for this workspace".to_string()
        }
        ("add_surface" | "move_surface", "surface_limit") => {
            "This pane holds the most tabs it can".to_string()
        }
        ("undo_close", _) => "No closed pane to restore".to_string(),
        (_, paneflow_api::methods::layout::UNSAVED) => {
            "Another Paneflow window has unsaved files here".to_string()
        }
        ("close_tab", _) => "The tab could not be closed".to_string(),
        ("float_pane", "invalid") => crate::app::floating_panes::ONLY_PANE_MESSAGE.to_string(),
        ("float_pane", _) => "The pane could not be floated".to_string(),
        ("dock_pane", _) => "The pane could not be docked".to_string(),
        _ => return None,
    };
    Some(message)
}

impl PaneFlowApp {
    pub(crate) fn start_layout_client(&mut self, probes_folders: bool, cx: &mut Context<Self>) {
        if self.layout.sync.link.is_some() {
            return;
        }
        let Some(endpoint) = crate::control_link::current_endpoint() else {
            return;
        };
        crate::layout_ids::claim(PLACEHOLDER_FLOOR - 1);
        let preferred = self
            .local_workspace()
            .and_then(|ws| self.layout.workspace_id(ws.id))
            .map(|id| id.0);
        let Some(link) =
            super::client::LayoutLink::start(endpoint, preferred, Some(self.app_wake.clone()))
        else {
            return;
        };
        self.layout.sync.attach_link(link);
        self.layout.sync.opening = Some(Opening { probes_folders });
        let deadline = Instant::now() + BOOTSTRAP_WAIT;
        while self.layout.sync.phase == Phase::Connecting && Instant::now() < deadline {
            let first = self
                .layout
                .sync
                .link
                .as_ref()
                .and_then(LayoutLink::try_recv);
            match first {
                Some(incoming) => self.handle_layout_incoming(incoming, cx),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
            if matches!(self.layout.sync.phase, Phase::Away) {
                break;
            }
        }
    }

    pub(crate) fn layout_is_attached(&self) -> bool {
        self.layout.sync.is_live()
    }

    pub(crate) fn layout_sync_drained(&self) -> bool {
        !self.layout.sync.is_live() || self.layout.sync.is_drained()
    }

    pub(crate) fn process_layout_client(&mut self, cx: &mut Context<Self>) {
        let mut received = Vec::new();
        if let Some(link) = self.layout.sync.link.as_ref() {
            while received.len() < DRAIN_MAX_PER_TICK {
                let Some(incoming) = link.try_recv() else {
                    break;
                };
                received.push(incoming);
            }
        }
        if received.len() == DRAIN_MAX_PER_TICK {
            self.app_wake.notify();
        }
        for incoming in received {
            self.handle_layout_incoming(incoming, cx);
        }
        self.sync_unsaved_hold(cx);
        if self.remote_hosts.process(&self.app_wake) {
            self.remote_hosts.label_new_shortcuts(cx);
            cx.notify();
        }
        if self.remote_hosts.take_local_only() {
            self.show_toast(super::remote_grid::LOCAL_ONLY, cx);
        }
        for message in self.remote_hosts.take_refusals() {
            self.show_toast(message, cx);
        }
        self.open_the_pages_asked_by_hosts(cx);
        self.tell_the_forward_news(cx);
        if let Some(until) = self.remote_hosts.action_to_watch() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            cx.spawn(async move |app, cx| {
                cx.background_executor().timer(left).await;
                let _ = app.update(cx, |app, cx| {
                    app.remote_hosts.action_timer_ended();
                    app.process_layout_client(cx);
                });
            })
            .detach();
        }
        if let Some(asked) = self.remote_hosts.take_close_asked() {
            self.close_remote_workspace(asked, cx);
        }
        self.layout.sync.converge();
        if self.layout.sync.render_due && !self.layout.sync.rendering_waits() {
            self.layout.sync.render_due = false;
            self.render_layout_views(cx);
        }
        if self.layout.sync.holds_every_view() {
            self.layout.sync.settling_after_a_cut = false;
            self.decide_onboarding(cx);
        }
    }

    fn keep_the_focus_after_a_cut(&mut self) {
        self.layout.sync.settling_after_a_cut = self.layout.sync.phase == Phase::Away;
        self.layout.focus_sent = None;
    }

    pub(in crate::app::layout_bridge) fn focus_the_shown_layout_pane(&mut self) {
        self.pending_pane_focus = self.focused_local_pane();
    }

    pub(crate) fn open_terminal_on(&mut self, host: &str, cx: &mut Context<Self>) {
        let state = self.layout.model.state();
        let beside = model_focus(state)
            .and_then(|(_, slot)| state.slot(slot))
            .and_then(|slot| slot.active_surface())
            .map(|surface| surface.id.0);
        if let Err(message) = self.request_terminal_on(host, beside, None, cx) {
            self.show_toast(message, cx);
        }
    }

    pub(crate) fn open_terminal_in_pane_on(
        &mut self,
        host: &str,
        target: &gpui::Entity<crate::pane_group::PaneGroup>,
        direction: Option<crate::layout::SplitDirection>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let tab = self
            .local_workspace()
            .ok_or("No active project")?
            .active_tab();
        if direction.is_some() && tab.zoom_covers(target) {
            return Err("Unzoom before splitting panes");
        }
        let surface = self
            .layout_pane_id(target)
            .filter(|_| tab.contains_pane(target))
            .and_then(|slot| self.layout.model.state().slot(slot))
            .and_then(|slot| slot.active_surface())
            .ok_or("That pane no longer exists")?;
        use paneflow_api::methods::surface::SplitDirection;
        let direction = direction.map(|direction| match direction {
            crate::layout::SplitDirection::Horizontal => SplitDirection::Horizontal,
            crate::layout::SplitDirection::Vertical => SplitDirection::Vertical,
        });
        self.request_terminal_on(host, Some(surface.id.0), direction, cx)
    }

    fn request_terminal_on(
        &mut self,
        host: &str,
        beside: Option<u64>,
        direction: Option<paneflow_api::methods::surface::SplitDirection>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !self.layout.sync.push(Request::TerminalOn {
            host: host.to_owned(),
            beside,
            direction,
        }) {
            return Err("The Paneflow server is not connected.");
        }
        self.remote_hosts.local();
        cx.notify();
        Ok(())
    }

    pub(crate) fn focused_layout_pane(&self) -> Option<gpui::Entity<crate::pane_group::PaneGroup>> {
        if !self.remote_hosts.active() {
            return self.focused_local_pane();
        }
        let tab = self.shown_remote_workspace()?.active_tab().id;
        let pane = self.layout.focused_pane_of_app_tab(tab)?;
        self.shown_tab()?
            .collect_panes()
            .into_iter()
            .find(|held| held.entity_id() == pane)
    }

    pub(crate) fn focused_local_pane(&self) -> Option<gpui::Entity<crate::pane_group::PaneGroup>> {
        model_focus(self.layout.model.state()).and_then(|(_, pane)| self.layout.pane(pane))
    }

    pub(crate) fn handle_layout_incoming(&mut self, incoming: Incoming, cx: &mut Context<Self>) {
        match incoming {
            Incoming::Unavailable | Incoming::Disconnected => {
                if self.layout.sync.phase == Phase::Live {
                    self.layout.sync.phase = Phase::Away;
                }
                self.host_agents_disconnected("the server link dropped", cx);
            }
            Incoming::RemoteAction { .. }
            | Incoming::RemoteError(_)
            | Incoming::AccessRemoved
            | Incoming::PageAsked(_)
            | Incoming::SessionOpened(_)
            | Incoming::SessionNotOpened(_)
            | Incoming::Programs(_)
            | Incoming::Keymap { .. } => {
                unreachable!()
            }
            Incoming::HostsChanged => {
                self.layout.sync.push(Request::Hosts);
            }
            Incoming::SurfaceCatalogChanged => {
                self.layout.sync.push(Request::SurfaceCatalog);
            }
            Incoming::SurfaceCatalog(catalog) => {
                self.surface_catalog = catalog.types;
                cx.notify();
            }
            Incoming::TerminalNotOpened(message) => self.show_toast(message, cx),
            Incoming::Hosts(list) => {
                self.remote_hosts.replace(list);
                self.remote_hosts.connect_the_saved(&self.app_wake);
                self.project_host_labels(cx);
                cx.notify();
            }
            Incoming::Resumed => {
                self.keep_the_focus_after_a_cut();
                self.layout.sync.push(Request::Hosts);
                self.layout.sync.push(Request::SurfaceCatalog);
                self.layout.sync.phase = Phase::Live;
                self.layout.sync.unsaved_resumed();
                self.layout.sync.list_wanted = true;
                self.layout.sync.status_reread = true;
                self.layout.sync.ask_for_the_ports();
                self.reread_surface_states(cx);
            }
            Incoming::Connected(connected) => {
                self.layout.sync.push(Request::Hosts);
                self.layout.sync.push(Request::SurfaceCatalog);
                self.layout_connected(*connected, cx);
            }
            Incoming::Applied { token, ids } => {
                let Some(pending) = self.layout.sync.settle(token) else {
                    return;
                };
                let mut surfaces = self.layout.rekey_placeholders(&pending.placeholders, &ids);
                surfaces.extend(pending.offered_surfaces().map(|id| (id, id)));
                self.launch_surfaces_named(&surfaces, cx);
                if let Some(workspace) = pending.workspace {
                    self.layout.sync.wanted.insert(workspace);
                }
            }
            Incoming::Refused {
                token,
                not_found: _,
                reason,
                limit,
                message,
            } => {
                let Some(pending) = self.layout.sync.settle(token) else {
                    return;
                };
                self.layout.drop_placeholders(&pending.placeholders);
                log::debug!(
                    "layout: the server refused {}: {reason}: {message}",
                    pending.kind
                );
                self.layout.sync.reread(pending.workspace);
                let text = match reason.as_str() {
                    paneflow_api::methods::layout::NOT_SAVED => Some(message),
                    _ => refusal_message(pending.kind, &reason, limit),
                };
                if let Some(text) = text {
                    self.show_toast(text, cx);
                }
                if pending.closing_tab.is_some() {
                    self.render_layout_views(cx);
                }
            }
            Incoming::UnsavedAnswered { refused } => {
                if let Some(message) = refused {
                    log::debug!("layout: the server did not hold the unsaved tabs: {message}");
                }
                self.layout.sync.unsaved_answered();
            }
            Incoming::LayerAnswered => self.layout.sync.layer_answered(),
            Incoming::Viewed(view) => {
                if self.layout.sync.absorb_view(*view) {
                    self.layout.sync.render_due = true;
                }
            }
            Incoming::ViewGone { workspace } => {
                self.layout.sync.forget_view(workspace);
                self.layout.sync.render_due = true;
            }
            Incoming::Listed(rows) => {
                self.layout.sync.list_reading = false;
                let before = self.layout.sync.views.len();
                let order_before: Vec<(u64, usize, bool)> = self
                    .layout
                    .sync
                    .rows
                    .iter()
                    .map(|row| (row.workspace_id, row.index, row.active))
                    .collect();
                self.layout.sync.absorb_list(rows);
                let order_after: Vec<(u64, usize, bool)> = self
                    .layout
                    .sync
                    .rows
                    .iter()
                    .map(|row| (row.workspace_id, row.index, row.active))
                    .collect();
                if before != self.layout.sync.views.len() || order_before != order_after {
                    self.layout.sync.render_due = true;
                }
            }
            Incoming::ViewChanged {
                workspace,
                revision,
            } => self.layout.sync.note_changed(workspace, revision),
            Incoming::ListChanged => self.layout.sync.list_wanted = true,
            Incoming::Ports { session, ports } => {
                let closed = self.layout.sync.absorb_the_ports_read(&session, &ports);
                self.forget_closed_ports(&session, &closed, cx);
                cx.notify();
            }
            Incoming::Surface(event) => {
                if let Some((session, closed)) = self.layout.sync.absorb_port_event(&event) {
                    self.forget_closed_ports(&session, &closed, cx);
                    cx.notify();
                } else {
                    self.apply_surface_event(&event, cx);
                }
            }
            Incoming::Agent(event) => self.apply_agent_change(&event, cx),
            Incoming::Usage(usage) => self.apply_worker_usage(&usage, cx),
        }
    }

    fn layout_connected(&mut self, connected: Connected, cx: &mut Context<Self>) {
        self.keep_the_focus_after_a_cut();
        crate::layout::follow_limits(connected.limits);
        self.layout.model.set_limits(connected.limits);
        let sync = &mut self.layout.sync;
        sync.phase = Phase::Live;
        sync.pending.clear();
        sync.closing_tabs.clear();
        sync.divider = Divider::default();
        sync.layer_drag = LayerDrag::default();
        sync.unsaved.in_flight = false;
        sync.unsaved.sent.clear();
        sync.wanted.clear();
        sync.reading.clear();
        sync.list_wanted = false;
        sync.list_reading = false;
        sync.render_due = false;
        sync.rereads.clear();
        sync.list_reread = None;
        sync.views = connected
            .views
            .into_iter()
            .map(|view| (view.workspace_id, view))
            .collect();
        sync.rows = connected.rows;
        sync.ask_for_the_ports();
        self.draw_layout_views(UnstartedTerminals::Offer, cx);
        if let Some(opening) = self.layout.sync.opening.take() {
            self.settle_the_opened_layout(opening.probes_folders, cx);
        }
        for notice in connected.notices {
            self.show_layout_notice(notice, cx);
        }
        if let Some(cause) = connected.write_error {
            self.show_toast(
                format!("Paneflow cannot save your layout ({cause}). Changes to it are refused until it can."),
                cx,
            );
        }
        self.reread_surface_states(cx);
        self.refresh_owned_sessions(cx);
    }

    pub(crate) fn render_layout_views(&mut self, cx: &mut Context<Self>) {
        self.draw_layout_views(UnstartedTerminals::LeaveToTheServer, cx);
    }

    fn draw_layout_views(&mut self, unstarted: UnstartedTerminals, cx: &mut Context<Self>) {
        let state = self.layout.sync.view_state();
        let revision = self.layout.sync.view_revision();
        let gives_the_focus =
            self.layout.focus_awaits_a_close && !self.layout.sync.closes_the_shown_tab();
        if unstarted == UnstartedTerminals::LeaveToTheServer
            && state == *self.layout.model.state()
            && !gives_the_focus
        {
            self.layout.model.set_revision(revision);
            self.show_availabilities(cx);
            return;
        }
        self.reconcile_layout_with(Snapshot { revision, state }, unstarted, cx);
        self.show_availabilities(cx);
    }

    fn show_availabilities(&self, cx: &mut Context<Self>) {
        let told: HashMap<u64, Availability> = self
            .layout
            .sync
            .views
            .values()
            .flat_map(view_availabilities)
            .filter_map(|(surface, availability)| {
                let view = self.layout.surface(SurfaceId(surface))?;
                crate::surface_ui::hides_the_view(&view, &availability)
                    .then(|| (view.entity_id(), availability))
            })
            .collect();
        for pane in crate::workspace::panes_across(&self.workspaces) {
            let told_here: Vec<Option<Availability>> = pane
                .read(cx)
                .surfaces()
                .map(|surface| told.get(&surface.entity_id()).cloned())
                .collect();
            pane.update(cx, |group, cx| group.show_availabilities(told_here, cx));
        }
    }

    fn adopt_surface_names(&mut self, cx: &mut Context<Self>) {
        let unsupported: Vec<_> = self
            .layout
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(paneflow_layout::Workspace::panes)
            .filter_map(|pane| match self.layout.surface(pane.surface.id)? {
                crate::pane::PaneSurface::Unsupported(view) => {
                    Some((view, pane.surface.definition.clone()))
                }
                _ => None,
            })
            .collect();
        for (view, definition) in unsupported {
            if view.read(cx).definition != definition {
                view.update(cx, |view, cx| {
                    view.definition = definition;
                    cx.notify();
                });
            }
        }
        let named: Vec<_> = self
            .layout
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(|ws| ws.tabs.iter())
            .flat_map(paneflow_layout::Tab::panes)
            .map(|pane| &pane.surface)
            .filter_map(|surface| match self.layout.surface(surface.id)? {
                crate::pane::PaneSurface::Terminal(view) => {
                    Some((view, surface.definition.custom_name.clone()))
                }
                crate::pane::PaneSurface::Markdown(_)
                | crate::pane::PaneSurface::Unsupported(_) => None,
            })
            .collect();
        for (view, name) in named {
            if view.read(cx).terminal.custom_name != name {
                view.update(cx, |view, cx| {
                    view.terminal.custom_name = name;
                    cx.notify();
                });
            }
        }
    }

    fn follow_replaced_sessions(
        &mut self,
        shown_before: &HashMap<SurfaceId, SessionId>,
        cx: &mut Context<Self>,
    ) {
        for (surface, session) in shown_sessions(self.layout.model.state()) {
            if shown_before.get(&surface) == Some(&session) {
                continue;
            }
            if let Some(crate::pane::PaneSurface::Terminal(view)) = self.layout.surface(surface) {
                view.update(cx, |view, cx| view.follow_session(session, cx));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn open_layout_for_test(&mut self, view: Snapshot, cx: &mut Context<Self>) {
        self.reconcile_layout_with(view, UnstartedTerminals::Offer, cx);
        self.settle_the_opened_layout(false, cx);
    }

    fn show_layout_notice(&mut self, notice: LayoutNotice, cx: &mut Context<Self>) {
        self.emit_session_corrupted(&notice);
        self.set_aside_dialog.tell(notice);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn reconcile_layout(&mut self, view: Snapshot, cx: &mut Context<Self>) {
        self.reconcile_layout_with(view, UnstartedTerminals::LeaveToTheServer, cx);
    }

    fn reconcile_layout_with(
        &mut self,
        view: Snapshot,
        unstarted: UnstartedTerminals,
        cx: &mut Context<Self>,
    ) {
        let focused_before = model_focus(self.layout.model.state());
        let shown_before = shown_sessions(self.layout.model.state());
        self.layout.model.restore(view);
        self.follow_replaced_sessions(&shown_before, cx);
        crate::terminal::note_ownership_scope_change();
        let linked = self.layout.sync.is_live();
        let missing: Vec<(SurfaceId, Option<paneflow_config::schema::SessionId>, bool)> = self
            .layout
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(|ws| ws.tabs.iter())
            .flat_map(paneflow_layout::Tab::panes)
            .map(|pane| &pane.surface)
            .filter(|surface| self.layout.surface(surface.id).is_none())
            .map(|surface| {
                (
                    surface.id,
                    surface.session().cloned(),
                    surface.has_session(),
                )
            })
            .collect();
        for (surface, session, terminal) in missing {
            match session {
                Some(session) => {
                    self.layout.staged_surfaces.remove(&surface);
                    self.reattach_layout_surface(surface, session, cx);
                }
                None if linked && terminal => {
                    if unstarted == UnstartedTerminals::Offer {
                        self.offer_layout_surface(surface, cx);
                    }
                }
                None => self.spawn_layout_surface(surface, cx),
            }
        }
        self.adopt_surface_names(cx);
        self.project_layout(cx);
        self.layout.prune();
        let focused_after = model_focus(self.layout.model.state());
        if self.layout.sync.closes_the_shown_tab() {
            self.layout.focus_awaits_a_close = true;
            self.pending_pane_focus = None;
        } else if std::mem::take(&mut self.layout.focus_awaits_a_close)
            || (focused_after != focused_before && !self.layout.sync.settling_after_a_cut)
        {
            self.pending_pane_focus = focused_after.and_then(|(_, pane)| self.layout.pane(pane));
        }
        cx.notify();
    }
}

fn shown_sessions(state: &paneflow_layout::State) -> HashMap<SurfaceId, SessionId> {
    state
        .workspaces
        .iter()
        .flat_map(paneflow_layout::Workspace::panes)
        .map(|pane| &pane.surface)
        .filter_map(|surface| Some((surface.id, surface.session()?.clone())))
        .collect()
}

fn model_focus(
    state: &paneflow_layout::State,
) -> Option<(paneflow_layout::WorkspaceId, paneflow_layout::SlotId)> {
    let ws = state.workspaces.get(state.active_workspace)?;
    Some((ws.id, ws.active_tab()?.focused?))
}

#[cfg(test)]
mod tests {
    use paneflow_api::methods::workspace::ModelWorkspace;
    use serde_json::json;

    use super::*;

    fn view(workspace: u64, revision: u64) -> WorkspaceView {
        WorkspaceView {
            revision,
            workspace_id: workspace,
            title: format!("ws {workspace}"),
            active_tab_id: None,
            tabs: Vec::new(),
            layout: ModelWorkspace::default(),
        }
    }

    fn live() -> LayoutSync {
        LayoutSync {
            phase: Phase::Live,
            ..LayoutSync::default()
        }
    }

    #[test]
    fn only_a_revision_above_the_held_one_asks_for_the_view() {
        let mut sync = live();
        sync.views.insert(4, view(4, 50));
        sync.note_changed(4, 50);
        sync.note_changed(4, 49);
        assert!(
            sync.wanted.is_empty(),
            "a revision at or below 50 reads nothing"
        );
        sync.note_changed(4, 51);
        assert_eq!(sync.wanted, BTreeSet::from([4]));
    }

    #[test]
    fn only_a_complete_list_says_that_a_port_closed() {
        let mut sync = live();
        let list = |status: &str, truncated: bool, ports: &[u16]| {
            let ports: Vec<Value> = ports
                .iter()
                .map(|port| {
                    json!({"port": port, "address": "::1", "protocol": "tcp", "first_seen_at_ms": 1})
                })
                .collect();
            json!({"type": TERMINAL_PORTS_CHANGED, "session": "one", "payload": {
                "status": status, "ports": ports, "processes": [], "truncated": truncated,
            }})
        };
        for (status, truncated, closed) in [
            ("partial", false, vec![]),
            ("later", false, vec![]),
            ("ok", true, vec![]),
            ("ok", false, vec![80]),
            ("unsupported", false, vec![80]),
        ] {
            sync.absorb_port_event(&list("ok", false, &[80]));
            let told = sync.absorb_port_event(&list(status, truncated, &[]));
            assert_eq!(told, Some(("one".into(), closed)), "{status} {truncated}");
            assert!(sync.ports_of("one").is_empty());
        }
    }

    #[test]
    fn a_pane_that_a_later_view_brings_has_its_ports_read_once() {
        let mut sync = live();
        let showing = |workspace, revision, session: &str| {
            let mut shown = holding(workspace, revision, &[workspace]);
            shown.tabs[0].panes[0].surface.session = Some(session.into());
            shown
        };
        let nothing_open = json!({"status": "ok", "ports": [], "processes": []});
        let nothing_open: TerminalPorts = serde_json::from_value(nothing_open).unwrap();
        sync.absorb_view(showing(1, 10, "held"));
        sync.ask_for_the_ports();
        sync.absorb_the_ports_read("held", &nothing_open);
        sync.absorb_view(showing(2, 10, "opened during the cut"));
        let asked = BTreeSet::from(["opened during the cut".to_string()]);
        assert_eq!(sync.ports_asked, asked);
        sync.absorb_the_ports_read("opened during the cut", &nothing_open);
        sync.absorb_view(showing(2, 11, "opened during the cut"));
        assert!(sync.ports_asked.is_empty());
    }

    #[test]
    fn a_view_older_than_the_held_one_is_ignored() {
        let mut sync = live();
        assert!(sync.absorb_view(view(4, 50)));
        assert!(!sync.absorb_view(view(4, 50)));
        assert!(!sync.absorb_view(view(4, 40)));
        assert!(sync.absorb_view(view(4, 51)));
    }

    #[test]
    fn a_divider_keeps_one_request_in_flight_and_only_the_newest_ratio_waits() {
        let mut sync = live();
        let ratios = |value: f32| Op::SetRatios {
            split: paneflow_layout::SplitId(9),
            ratios: vec![value, 1.0 - value],
        };
        sync.submit_ratios(&ratios(0.3), Some(1));
        sync.submit_ratios(&ratios(0.4), Some(1));
        sync.submit_ratios(&ratios(0.6), Some(1));
        assert_eq!(sync.pending.len(), 1, "one request in flight");
        let first = sync.divider.in_flight.unwrap();
        let queued = sync.divider.queued.clone().unwrap().0;
        assert_eq!(
            queued["ratios"][0].as_f64().map(|v| (v * 10.0).round()),
            Some(6.0)
        );
        sync.settle(first);
        assert_eq!(
            sync.pending.len(),
            1,
            "the newest ratio is sent once the first answers"
        );
        assert!(sync.divider.queued.is_none());
    }

    #[test]
    fn reads_wait_until_the_server_names_the_new_ids() {
        let mut sync = live();
        sync.pending.insert(
            1,
            Pending {
                kind: "split",
                placeholders: vec![PLACEHOLDER_FLOOR],
                workspace: Some(1),
                closing_tab: None,
                divider: false,
            },
        );
        sync.wanted.insert(1);
        sync.converge();
        assert!(sync.reading.is_empty());
        sync.settle(1);
        sync.converge();
        assert!(sync.wanted.is_empty());
    }

    #[test]
    fn a_closing_tab_is_hidden_from_the_rendered_view_until_its_request_settles() {
        let mut sync = live();
        let layout: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": 1, "title": "one", "cwd": "", "space": null, "active_tab": 1,
            "tabs": [
                {"id": 2, "name": null, "root": null, "focused": null, "zoomed": null, "worktree": null,
                 "extras": {"worktree_raw": null, "muted": false, "pull_request": null, "dock": null}},
                {"id": 3, "name": null, "root": null, "focused": null, "zoomed": null, "worktree": null,
                 "extras": {"worktree_raw": null, "muted": false, "pull_request": null, "dock": null}}
            ],
            "extras": {"durable_id": null, "legacy_layout": null, "custom_buttons": [], "expanded_paths": [],
                       "managed_worktrees": [], "sidebar_collapsed": false, "muted": false}
        }))
        .unwrap();
        let mut shown = view(1, 10);
        shown.layout = ModelWorkspace(layout);
        sync.views.insert(1, shown);
        assert_eq!(sync.view_state().workspaces[0].tabs.len(), 2);
        let token = sync
            .submit(
                &Op::CloseTab {
                    tab: Some(paneflow_layout::TabId(3)),
                    workspace: None,
                    undoable_for_secs: 0,
                },
                Some(1),
            )
            .unwrap();
        let state = sync.view_state();
        assert_eq!(state.workspaces[0].tabs.len(), 1);
        assert_eq!(state.workspaces[0].active_tab, 0);
        sync.settle(token);
        assert_eq!(sync.view_state().workspaces[0].tabs.len(), 2);
    }

    fn holding(workspace: u64, revision: u64, surfaces: &[u64]) -> WorkspaceView {
        let mut shown = view(workspace, revision);
        shown.tabs = vec![paneflow_api::methods::workspace::ViewTab {
            tab_id: workspace * 10,
            name: None,
            focused_pane_id: None,
            zoomed_pane_id: None,
            zoomed_floating_pane_id: None,
            floating: Vec::new(),
            root: None,
            panes: surfaces
                .iter()
                .map(|id| paneflow_api::methods::workspace::ViewPane {
                    pane_id: workspace * 100 + id,
                    slot_id: workspace * 10 + 1,
                    surface: paneflow_api::methods::workspace::ViewSurface {
                        surface_id: *id,
                        type_name: "terminal".to_string(),
                        variant: "terminal.shell".to_string(),
                        name: None,
                        owner: None,
                        session: None,
                        ui: vec!["terminal".to_string()],
                        drag: Vec::new(),
                        drop: Vec::new(),
                        live: None,
                        availability: None,
                        host: None,
                    },
                })
                .collect(),
        }];
        shown
    }

    #[test]
    fn a_view_that_loses_a_surface_holds_the_render_until_every_other_view_is_read_after_it() {
        let mut sync = live();
        assert!(sync.absorb_view(holding(1, 10, &[5, 6])));
        assert!(sync.absorb_view(holding(2, 11, &[7])));
        assert!(!sync.rendering_waits());
        assert!(sync.absorb_view(holding(1, 12, &[5])));
        assert!(sync.rendering_waits());
        assert!(sync.wanted.contains(&2));
        assert!(sync.absorb_view(holding(2, 12, &[6, 7])));
        assert!(
            sync.rendering_waits(),
            "a view read before the loss was seen cannot tell where the surface went"
        );
        sync.rereads.insert(2, Reread::Sent);
        sync.list_reread = None;
        assert!(!sync.absorb_view(holding(2, 12, &[6, 7])));
        assert!(!sync.rendering_waits());
    }

    #[test]
    fn a_view_that_shows_a_surface_another_view_still_holds_waits_for_that_view() {
        let mut sync = live();
        assert!(sync.absorb_view(holding(1, 10, &[5, 6])));
        assert!(sync.absorb_view(holding(2, 11, &[7])));
        assert!(sync.absorb_view(holding(2, 12, &[6, 7])));
        assert!(sync.rendering_waits());
        assert_eq!(sync.rereads.keys().copied().collect::<Vec<_>>(), [1]);
        sync.rereads.insert(1, Reread::Sent);
        sync.list_reread = Some(Reread::Sent);
        assert!(sync.absorb_view(holding(1, 13, &[5])));
        assert!(
            sync.rendering_waits(),
            "the list read after the move is still due"
        );
        let row = |workspace: u64, revision: u64, index: usize| WorkspaceRow {
            workspace_id: workspace,
            revision,
            index,
            title: String::new(),
            cwd: String::new(),
            panes: 1,
            active: index == 0,
            space: None,
        };
        sync.absorb_list(vec![row(1, 13, 0), row(2, 12, 1)]);
        assert!(!sync.rendering_waits());
    }

    #[test]
    fn a_refused_split_at_the_pane_limit_names_the_limit() {
        assert_eq!(
            refusal_message("split", "pane_limit", None).as_deref(),
            Some("Maximum pane count reached (32)")
        );
        for (kind, reason, shown) in [
            ("split", "pane_limit", "Maximum pane count reached (4)"),
            (
                "create_workspace",
                "workspace_limit",
                "Workspace limit reached (4)",
            ),
            (
                "undo_close",
                "total_surface_limit",
                "This server holds the most surfaces it can (4)",
            ),
        ] {
            assert_eq!(
                refusal_message(kind, reason, Some(4)).as_deref(),
                Some(shown)
            );
        }
    }
}
