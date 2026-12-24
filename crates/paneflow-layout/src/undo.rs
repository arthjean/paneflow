use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

use paneflow_config::schema::{LayoutNode, SessionId, SpaceId};

use crate::ids::{LayerId, SlotId, TabId, WorkspaceId};
use crate::model::{Bounds, Group, Pane, WorkspaceExtras};

pub const MAX_CLOSED_RECORDS: usize = 32;
pub const CLOSED_SESSION_GRACE_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldSession {
    pub session: SessionId,
    pub until_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupedAt {
    pub index: usize,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedPane {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub worktree: Option<String>,
    pub place: Group,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouped: Option<GroupedAt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<(LayerId, Bounds)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedLayer {
    pub id: LayerId,
    pub bounds: Bounds,
    pub minimized: bool,
    pub layout: LayoutNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedTab {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub index: usize,
    #[serde(default)]
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub layout: Option<LayoutNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<ClosedLayer>,
    pub places: Vec<Group>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_workspace: Option<Box<ClosedWorkspace>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedWorkspace {
    pub index: usize,
    pub title: String,
    pub cwd: String,
    pub space: Option<SpaceId>,
    pub extras: WorkspaceExtras,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClosedRecord {
    Pane(ClosedPane),
    Tab(ClosedTab),
}

impl ClosedRecord {
    pub fn places(&self) -> &[Group] {
        match self {
            Self::Pane(record) => std::slice::from_ref(&record.place),
            Self::Tab(record) => &record.places,
        }
    }

    fn places_mut(&mut self) -> &mut [Group] {
        match self {
            Self::Pane(record) => std::slice::from_mut(&mut record.place),
            Self::Tab(record) => &mut record.places,
        }
    }

    fn settle_place(&mut self) {
        match self {
            Self::Pane(record) => {
                if let Some((_, bounds)) = &mut record.layer {
                    bounds.settle();
                }
            }
            Self::Tab(record) => record
                .floating
                .iter_mut()
                .for_each(|layer| layer.bounds.settle()),
        }
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.places().iter().flat_map(|place| &place.panes)
    }

    pub fn sessions(&self) -> Vec<SessionId> {
        self.panes()
            .filter_map(|pane| pane.surface.session().cloned())
            .collect()
    }

    fn can_come_back(&self, held: &[HeldSession]) -> bool {
        self.panes().any(|pane| {
            !pane.surface.is_terminal()
                || pane
                    .surface
                    .session()
                    .is_some_and(|session| held.iter().any(|kept| &kept.session == session))
        })
    }

    pub fn slot_ids(&self) -> Vec<SlotId> {
        self.places().iter().map(|place| place.id).collect()
    }

    fn layer_ids(&self) -> Vec<u64> {
        match self {
            Self::Pane(record) => record.layer.iter().map(|(id, _)| id.get()).collect(),
            Self::Tab(record) => record.floating.iter().map(|layer| layer.id.get()).collect(),
        }
    }

    fn contains_id(&self, id: u64) -> bool {
        let owned = match self {
            Self::Pane(_) => false,
            Self::Tab(record) => {
                record.tab.get() == id
                    || (record.removed_workspace.is_some() && record.workspace.get() == id)
            }
        };
        owned
            || self.layer_ids().contains(&id)
            || self.panes().any(|pane| pane.owned_ids().contains(&id))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UndoHistory {
    records: VecDeque<ClosedRecord>,
    held: Vec<HeldSession>,
}

impl UndoHistory {
    pub(crate) fn settle_places(&mut self) {
        self.records.iter_mut().for_each(ClosedRecord::settle_place);
    }

    pub fn records(&self) -> impl Iterator<Item = &ClosedRecord> {
        self.records.iter()
    }

    pub fn contains_id(&self, id: u64) -> bool {
        self.records.iter().any(|record| record.contains_id(id))
    }

    pub fn highest_id(&self) -> u64 {
        self.records
            .iter()
            .flat_map(|record| {
                let tab = match record {
                    ClosedRecord::Pane(_) => None,
                    ClosedRecord::Tab(closed) => Some(closed.tab.get()),
                };
                tab.into_iter()
                    .chain(record.layer_ids())
                    .chain(record.panes().flat_map(Pane::owned_ids))
            })
            .max()
            .unwrap_or(0)
    }

    pub fn newest(&self) -> Option<&ClosedRecord> {
        self.records.back()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn held(&self) -> &[HeldSession] {
        &self.held
    }

    pub fn held_sessions(&self) -> Vec<SessionId> {
        self.held.iter().map(|held| held.session.clone()).collect()
    }

    pub fn holds(&self, session: &SessionId) -> bool {
        self.held.iter().any(|held| &held.session == session)
    }

    pub(crate) fn push(&mut self, record: ClosedRecord) -> Vec<SessionId> {
        let mut evicted = Vec::new();
        if self.records.len() >= MAX_CLOSED_RECORDS
            && let Some(oldest) = self.records.pop_front()
        {
            for session in oldest.sessions() {
                if self.release(&session) {
                    evicted.push(session);
                }
            }
        }
        self.records.push_back(record);
        evicted
    }

    pub(crate) fn hold(&mut self, session: SessionId, until_ms: u64) {
        self.held.retain(|held| held.session != session);
        self.held.push(HeldSession { session, until_ms });
    }

    pub(crate) fn release(&mut self, session: &SessionId) -> bool {
        let before = self.held.len();
        self.held.retain(|held| &held.session != session);
        before != self.held.len()
    }

    pub(crate) fn expire(&mut self, now_ms: u64) -> Vec<SessionId> {
        let expired: Vec<SessionId> = self
            .held
            .iter()
            .filter(|held| held.until_ms <= now_ms)
            .map(|held| held.session.clone())
            .collect();
        self.held.retain(|held| held.until_ms > now_ms);
        self.forget_what_cannot_come_back();
        expired
    }

    fn forget_what_cannot_come_back(&mut self) {
        let held = &self.held;
        self.records.retain(|record| record.can_come_back(held));
    }

    pub(crate) fn pop(&mut self) -> Option<ClosedRecord> {
        self.records.pop_back()
    }

    pub(crate) fn take_tab(&mut self, tab: TabId) -> Option<ClosedRecord> {
        let position = self
            .records
            .iter()
            .rposition(|record| matches!(record, ClosedRecord::Tab(closed) if closed.tab == tab))?;
        self.records.remove(position)
    }

    pub(crate) fn take_workspace(&mut self, workspace: WorkspaceId) -> Vec<ClosedRecord> {
        let (taken, kept) = std::mem::take(&mut self.records)
            .into_iter()
            .partition(|record| match record {
                ClosedRecord::Pane(closed) => closed.workspace == workspace,
                ClosedRecord::Tab(closed) => {
                    closed.workspace == workspace && closed.removed_workspace.is_none()
                }
            });
        self.records = kept;
        taken.into_iter().collect()
    }

    pub(crate) fn superseded_by(&mut self, sessions: &HashSet<SessionId>) {
        for record in &mut self.records {
            let panes = record
                .places_mut()
                .iter_mut()
                .flat_map(|place| &mut place.panes);
            for surface in panes.map(|pane| &mut pane.surface) {
                if surface
                    .definition
                    .session
                    .as_ref()
                    .is_some_and(|session| sessions.contains(session))
                {
                    surface.definition.session = None;
                }
            }
        }
        self.held.retain(|held| !sessions.contains(&held.session));
        self.forget_what_cannot_come_back();
    }
}
