use std::collections::BTreeMap;

use paneflow_agents::host_row::{HostAgentRow, row_from_event};
use paneflow_config::schema::SessionId;
use paneflow_layout::{Op, Place, SlotId, Surface, SurfaceId, TabId, Workspace, WorkspaceId};
use serde_json::Value;

use super::{Phase, RemoteHost, RemoteHosts};
use crate::app::host_agents::{LIFECYCLE_EVENTS, event_keeps_row};
use crate::app::layout_bridge::client::Request;
use crate::app::layout_bridge::sync::PLACEHOLDER_FLOOR;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteWorkspace {
    pub(crate) host: String,
    pub(crate) workspace: u64,
}

#[derive(Default)]
pub(super) struct Programs {
    rows: BTreeMap<SessionId, HostAgentRow>,
    wanted: bool,
    reading: bool,
}

impl Programs {
    pub(super) fn connected(&mut self) {
        self.wanted = true;
        self.reading = false;
    }

    pub(super) fn read(&mut self, rows: Option<Vec<HostAgentRow>>) {
        self.reading = false;
        if let Some(rows) = rows {
            self.rows = rows
                .into_iter()
                .map(|row| (row.session.clone(), row))
                .collect();
        }
    }

    fn ended(&self, session: &SessionId) -> bool {
        self.rows.get(session).is_some_and(|row| !row.live)
    }
}

fn session_named(event: &Value) -> Option<SessionId> {
    SessionId::parse(event["session"].as_str()?).ok()
}

impl RemoteHost {
    fn detached_in(&self, workspace: u64) -> Vec<Surface> {
        self.sync
            .views
            .get(&workspace)
            .and_then(|view| view.layout.0.get("detached"))
            .and_then(|held| serde_json::from_value(held.clone()).ok())
            .unwrap_or_default()
    }

    fn holds_detached(&self, session: &SessionId) -> bool {
        self.sync
            .views
            .keys()
            .flat_map(|workspace| self.detached_in(*workspace))
            .any(|held| held.session() == Some(session))
    }

    pub(super) fn note_viewed(&mut self, workspace: u64) {
        let unknown = self
            .detached_in(workspace)
            .iter()
            .filter_map(Surface::session)
            .any(|session| !self.programs.rows.contains_key(session));
        self.programs.wanted |= unknown;
    }

    pub(super) fn note_lifecycle(&mut self, event: &Value) -> bool {
        let of_a_detached_one = event["type"]
            .as_str()
            .is_some_and(|kind| LIFECYCLE_EVENTS.contains(&kind))
            && session_named(event).is_some_and(|session| self.holds_detached(&session));
        self.programs.wanted |= of_a_detached_one;
        of_a_detached_one
    }

    pub(super) fn note_agent(&mut self, event: &Value) -> bool {
        if event["type"] != paneflow_api::methods::events::AGENT_PROJECTION {
            return false;
        }
        let frame = &event["payload"];
        let Some(session) = session_named(frame) else {
            return false;
        };
        if self.programs.ended(&session) || !self.holds_detached(&session) {
            return false;
        }
        match row_from_event(&session, frame).filter(|_| event_keeps_row(frame)) {
            Some(row) => self.programs.rows.insert(session, row),
            None => self.programs.rows.remove(&session),
        };
        true
    }

    pub(super) fn ask_for_the_programs(&mut self) {
        if self.sync.phase != Phase::Live || !self.programs.wanted || self.programs.reading {
            return;
        }
        self.programs.wanted = false;
        let holds_some = self
            .sync
            .views
            .keys()
            .any(|workspace| !self.detached_in(*workspace).is_empty());
        if holds_some {
            self.programs.reading = self.sync.push(Request::Programs);
        }
    }

    pub(crate) fn detached(&self, workspace: u64) -> Vec<(Surface, Option<&HostAgentRow>)> {
        self.detached_in(workspace)
            .into_iter()
            .map(|surface| {
                let row = surface
                    .session()
                    .and_then(|session| self.programs.rows.get(session));
                (surface, row)
            })
            .collect()
    }

    fn sessions_in_tabs(&self, workspace: u64) -> usize {
        let Some(view) = self.sync.views.get(&workspace) else {
            return 0;
        };
        let layout = Value::Object(view.layout.0.clone());
        let Ok(layout) = serde_json::from_value::<Workspace>(layout) else {
            return 0;
        };
        layout
            .panes()
            .filter_map(|pane| pane.surface.session())
            .filter(|session| !self.programs.ended(session))
            .count()
    }
}

impl RemoteHosts {
    fn host_of(&self, at: &RemoteWorkspace) -> Option<&RemoteHost> {
        self.hosts.iter().find(|item| {
            item.host.id == at.host
                && item
                    .rows()
                    .iter()
                    .any(|row| row.workspace_id == at.workspace)
        })
    }

    pub(crate) fn detached_at(
        &self,
        at: &RemoteWorkspace,
    ) -> Vec<(Surface, Option<&HostAgentRow>)> {
        self.host_of(at)
            .map(|item| item.detached(at.workspace))
            .unwrap_or_default()
    }

    pub(crate) fn sessions_in_tabs_of(&self, at: &RemoteWorkspace) -> usize {
        self.host_of(at)
            .map_or(0, |item| item.sessions_in_tabs(at.workspace))
    }

    pub(crate) fn names(&self, at: &RemoteWorkspace) -> Option<(String, String)> {
        let item = self.host_of(at)?;
        let row = item
            .rows()
            .iter()
            .find(|row| row.workspace_id == at.workspace)?;
        Some((item.host.label.clone(), row.title.clone()))
    }

    pub(in crate::app::layout_bridge) fn take_close_asked(&mut self) -> Option<RemoteWorkspace> {
        self.close_asked.take()
    }

    pub(crate) fn shown(&self) -> Option<RemoteWorkspace> {
        let route = self.current.as_ref()?;
        Some(route.shows())
    }

    fn submit_at(&mut self, at: &RemoteWorkspace, op: &Op) -> bool {
        let Some(item) = self.live(&at.host) else {
            return false;
        };
        item.sync.submit(op, Some(at.workspace)).is_some()
    }

    pub(crate) fn close_workspace(&mut self, at: &RemoteWorkspace) -> bool {
        self.submit_at(
            at,
            &Op::CloseWorkspace {
                workspace: WorkspaceId(at.workspace),
                focus: true,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            },
        )
    }

    pub(crate) fn show_detached(&mut self, at: &RemoteWorkspace, surface: SurfaceId) -> bool {
        if !self.selected(&at.host, at.workspace) {
            self.select(&at.host, at.workspace);
        }
        self.submit_at(
            at,
            &Op::PlaceSurface {
                surface,
                place: Place::NewTab {
                    workspace: WorkspaceId(at.workspace),
                    tab: TabId(PLACEHOLDER_FLOOR),
                    slot: SlotId(PLACEHOLDER_FLOOR + 1),
                },
                focus: true,
            },
        )
    }

    pub(crate) fn close_detached(&mut self, at: &RemoteWorkspace, surface: SurfaceId) -> bool {
        self.submit_at(
            at,
            &Op::CloseSurface {
                surface,
                keep_last: false,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            },
        )
    }
}
