use std::collections::{BTreeMap, BTreeSet};

use paneflow_agents::host_row::{HostAgentRow, row_from_event};
use paneflow_config::schema::SessionId;
use paneflow_layout::{Op, Place, SlotId, Surface, SurfaceId, TabId, WorkspaceId};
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
    pub(super) rows: BTreeMap<SessionId, HostAgentRow>,
    asked_about: BTreeSet<SessionId>,
    wanted: bool,
    reading: bool,
}

impl Programs {
    pub(super) fn connected(&mut self) {
        self.wanted = true;
        self.reading = false;
        self.asked_about.clear();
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

    pub(super) fn is_read(&self) -> bool {
        !self.wanted && !self.reading
    }

    fn ended(&self, session: &SessionId) -> bool {
        self.rows.get(session).is_some_and(|row| !row.live)
    }
}

fn reads_the_same(held: &HostAgentRow, next: &HostAgentRow) -> bool {
    let text = |row| crate::pane_text::of_session(Some(row), None, None, true);
    held.shows_the_same(next) && text(held) == text(next)
}

fn session_named(event: &Value) -> Option<SessionId> {
    SessionId::parse(event["session"].as_str()?).ok()
}

impl RemoteHost {
    fn holds(&self, session: &SessionId) -> bool {
        self.layouts().any(|layout| {
            layout
                .surfaces()
                .any(|surface| surface.session() == Some(session))
        })
    }

    pub(super) fn note_viewed(&mut self, workspace: u64) {
        let unknown = self.layout(workspace).is_some_and(|layout| {
            layout
                .surfaces()
                .filter_map(Surface::session)
                .any(|session| {
                    !self.programs.rows.contains_key(session)
                        && !self.programs.asked_about.contains(session)
                })
        });
        self.programs.wanted |= unknown;
    }

    pub(super) fn note_lifecycle(&mut self, event: &Value) {
        self.programs.wanted |= event["type"]
            .as_str()
            .is_some_and(|kind| LIFECYCLE_EVENTS.contains(&kind))
            && session_named(event).is_some_and(|session| self.holds(&session));
    }

    pub(super) fn note_agent(&mut self, event: &Value) -> bool {
        if event["type"] != paneflow_api::methods::events::AGENT_PROJECTION {
            return false;
        }
        let frame = &event["payload"];
        let Some(session) = session_named(frame) else {
            return false;
        };
        if self.programs.ended(&session) || !self.holds(&session) {
            return false;
        }
        match row_from_event(&session, frame).filter(|_| event_keeps_row(frame)) {
            Some(row) => {
                let held = self.programs.rows.insert(session.clone(), row);
                let next = self.programs.rows.get(&session);
                !held
                    .as_ref()
                    .zip(next)
                    .is_some_and(|(held, next)| reads_the_same(held, next))
            }
            None => self.programs.rows.remove(&session).is_some(),
        }
    }

    pub(super) fn ask_for_the_programs(&mut self) {
        if self.sync.phase != Phase::Live || !self.programs.wanted || self.programs.reading {
            return;
        }
        self.programs.wanted = false;
        let held: BTreeSet<SessionId> = self
            .layouts()
            .flat_map(paneflow_layout::Workspace::surfaces)
            .filter_map(Surface::session)
            .cloned()
            .collect();
        if !held.is_empty() {
            self.programs.reading = self.sync.push(Request::Programs);
        }
        self.programs.asked_about = held;
    }

    pub(crate) fn detached(&self, workspace: u64) -> Vec<(Surface, Option<&HostAgentRow>)> {
        self.layout(workspace)
            .map_or(&[][..], |layout| &layout.detached)
            .iter()
            .map(|surface| (surface.clone(), self.program_of(surface)))
            .collect()
    }

    fn sessions_in_tabs(&self, workspace: u64) -> usize {
        let Some(layout) = self.layout(workspace) else {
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
    pub(super) fn host_of(&self, at: &RemoteWorkspace) -> Option<&RemoteHost> {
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

    pub(crate) fn workspaces_beside(&self, kept: &RemoteWorkspace) -> Vec<RemoteWorkspace> {
        let Some(item) = self.host_of(kept) else {
            return Vec::new();
        };
        item.rows()
            .iter()
            .filter(|row| row.workspace_id != kept.workspace)
            .map(|row| RemoteWorkspace {
                host: kept.host.clone(),
                workspace: row.workspace_id,
            })
            .collect()
    }

    pub(in crate::app::layout_bridge) fn take_close_asked(&mut self) -> Option<RemoteWorkspace> {
        self.close_asked.take()
    }

    pub(crate) fn shown(&self) -> Option<RemoteWorkspace> {
        let route = self.current.as_ref()?;
        Some(route.shows())
    }

    pub(super) fn submit_at(&mut self, at: &RemoteWorkspace, op: &Op) -> bool {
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
