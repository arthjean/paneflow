use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

use paneflow_config::schema::SessionId;

use crate::ids::{LayerId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::model::{Bounds, Direction, Group, Layer, Node, Pane, State, Surface, Tab, Workspace};

pub const MAX_CLOSED_RECORDS: usize = 32;
pub const MAX_UNDOABLE_SECS: i64 = 600;
pub const WINDOW_UNDOABLE_SECS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Closer(pub u64);

#[derive(Debug, Clone, Copy, Default)]
pub struct AskedBy<'a> {
    pub closer: Option<Closer>,
    pub visited: &'a [SurfaceId],
}

impl From<Option<Closer>> for AskedBy<'_> {
    fn from(closer: Option<Closer>) -> Self {
        Self {
            closer,
            visited: &[],
        }
    }
}

impl Closer {
    pub const LOCAL: Self = Self(u64::MAX);
}

pub(crate) fn held_for_ms(undoable_for_secs: i64) -> Option<u64> {
    u64::try_from(undoable_for_secs.min(MAX_UNDOABLE_SECS))
        .ok()
        .filter(|secs| *secs > 0)
        .map(|secs| secs * 1_000)
}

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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FloatedAt {
    pub id: LayerId,
    pub index: usize,
    pub bounds: Bounds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Frame {
    Leaf(SlotId),
    Split {
        id: SplitId,
        direction: Direction,
        children: Vec<(Self, f32)>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedPane {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub worktree: Option<String>,
    pub place: Group,
    pub grouped: Option<GroupedAt>,
    pub layer: Option<FloatedAt>,
    pub before: Option<Frame>,
    pub after: Option<Frame>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedLayer {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub worktree: Option<String>,
    pub index: usize,
    pub layer: Layer,
    pub zoomed: Option<SlotId>,
    pub focused: Option<SlotId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedTab {
    pub workspace: WorkspaceId,
    pub index: usize,
    pub tab: Tab,
    pub emptied: Option<Box<ClosedWorkspace>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedWorkspace {
    pub index: usize,
    pub workspace: Workspace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedDetached {
    pub workspace: WorkspaceId,
    pub index: usize,
    pub surface: Surface,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClosedRecord {
    Detached(Box<ClosedDetached>),
    Pane(ClosedPane),
    Layer(ClosedLayer),
    Tab(ClosedTab),
    Workspace(ClosedWorkspace),
}

impl ClosedRecord {
    pub fn surfaces(&self) -> Vec<&Surface> {
        match self {
            Self::Detached(record) => vec![&record.surface],
            Self::Pane(record) => surfaces_of(record.place.panes.iter()),
            Self::Layer(record) => surfaces_of(
                record
                    .layer
                    .root
                    .slots()
                    .into_iter()
                    .flat_map(|slot| slot.panes),
            ),
            Self::Tab(record) => surfaces_of(record.tab.panes()),
            Self::Workspace(record) => record.workspace.surfaces().collect(),
        }
    }

    fn surfaces_mut(&mut self) -> Vec<&mut Surface> {
        fn within<'a>(roots: impl Iterator<Item = &'a mut Node>) -> Vec<&'a mut Surface> {
            roots
                .flat_map(Node::panes_mut)
                .map(|pane| pane.surface.as_mut())
                .collect()
        }
        match self {
            Self::Detached(record) => vec![&mut record.surface],
            Self::Pane(record) => record
                .place
                .panes
                .iter_mut()
                .map(|pane| pane.surface.as_mut())
                .collect(),
            Self::Layer(record) => within(std::iter::once(&mut record.layer.root)),
            Self::Tab(record) => within(record.tab.roots_mut()),
            Self::Workspace(record) => {
                let Workspace { tabs, detached, .. } = &mut record.workspace;
                let mut found = within(tabs.iter_mut().flat_map(Tab::roots_mut));
                found.extend(detached);
                found
            }
        }
    }

    fn checkouts(&self) -> Vec<&str> {
        match self {
            Self::Detached(_) => Vec::new(),
            Self::Pane(record) => record.worktree.as_deref().into_iter().collect(),
            Self::Layer(record) => record.worktree.as_deref().into_iter().collect(),
            Self::Tab(record) => record
                .tab
                .worktree
                .as_deref()
                .into_iter()
                .chain(
                    record
                        .emptied
                        .iter()
                        .flat_map(|emptied| emptied.workspace.checkouts()),
                )
                .collect(),
            Self::Workspace(record) => record.workspace.checkouts().collect(),
        }
    }

    pub fn sessions(&self) -> Vec<SessionId> {
        self.surfaces()
            .into_iter()
            .filter_map(|surface| surface.session().cloned())
            .collect()
    }

    pub(crate) fn can_come_back(&self) -> bool {
        let surfaces = self.surfaces();
        let held_nothing = surfaces.is_empty() && matches!(self, Self::Workspace(_));
        held_nothing
            || surfaces
                .iter()
                .any(|surface| !surface.has_session() || surface.session().is_some())
    }

    pub fn workspace(&self) -> WorkspaceId {
        match self {
            Self::Detached(record) => record.workspace,
            Self::Pane(record) => record.workspace,
            Self::Layer(record) => record.workspace,
            Self::Tab(record) => record.workspace,
            Self::Workspace(record) => record.workspace.id,
        }
    }

    fn brings_back_its_workspace(&self) -> bool {
        match self {
            Self::Detached(_) | Self::Pane(_) | Self::Layer(_) => false,
            Self::Tab(record) => record.emptied.is_some(),
            Self::Workspace(_) => true,
        }
    }

    fn ids(&self) -> Vec<u64> {
        match self {
            Self::Detached(record) => vec![record.surface.id.get()],
            Self::Pane(record) => {
                let mut ids: Vec<u64> = record
                    .place
                    .panes
                    .iter()
                    .flat_map(Pane::owned_ids)
                    .collect();
                ids.push(record.place.id.get());
                ids.extend(record.layer.iter().map(|layer| layer.id.get()));
                if let Some(frame) = &record.before {
                    ids.extend(frame.split_ids().into_iter().map(SplitId::get));
                }
                ids
            }
            Self::Layer(record) => {
                let mut ids = vec![record.layer.id.get()];
                ids.extend(crate::root_ids(&record.layer.root));
                ids
            }
            Self::Tab(record) => {
                let mut ids = crate::tab_ids(&record.tab);
                ids.extend(record.emptied.iter().map(|held| held.workspace.id.get()));
                ids
            }
            Self::Workspace(record) => crate::workspace_ids(&record.workspace),
        }
    }
}

fn surfaces_of<'a>(panes: impl Iterator<Item = &'a Pane>) -> Vec<&'a Surface> {
    panes.map(|pane| pane.surface.as_ref()).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Closed {
    by: Closer,
    until_ms: u64,
    record: ClosedRecord,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UndoHistory {
    closed: VecDeque<Closed>,
}

impl UndoHistory {
    pub fn records(&self) -> impl Iterator<Item = &ClosedRecord> {
        self.closed.iter().map(|closed| &closed.record)
    }

    pub fn records_of(&self, closer: Closer) -> impl Iterator<Item = &ClosedRecord> {
        self.closed
            .iter()
            .filter(move |closed| closed.by == closer)
            .map(|closed| &closed.record)
    }

    pub fn contains_id(&self, id: u64) -> bool {
        self.records().any(|record| record.ids().contains(&id))
    }

    pub fn highest_id(&self) -> u64 {
        self.records()
            .flat_map(ClosedRecord::ids)
            .max()
            .unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.closed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.closed.is_empty()
    }

    pub fn held(&self) -> Vec<HeldSession> {
        self.closed
            .iter()
            .flat_map(|closed| {
                let until_ms = closed.until_ms;
                closed
                    .record
                    .sessions()
                    .into_iter()
                    .map(move |session| HeldSession { session, until_ms })
            })
            .collect()
    }

    pub fn held_sessions(&self) -> Vec<SessionId> {
        self.records().flat_map(ClosedRecord::sessions).collect()
    }

    pub fn holds(&self, session: &SessionId) -> bool {
        self.held_sessions().contains(session)
    }

    pub fn checkouts(&self) -> impl Iterator<Item = &str> {
        self.records().flat_map(ClosedRecord::checkouts)
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.closed.iter().map(|closed| closed.until_ms).min()
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.records().flat_map(ClosedRecord::surfaces)
    }

    pub(crate) fn push(
        &mut self,
        by: Closer,
        until_ms: u64,
        record: ClosedRecord,
    ) -> Vec<SessionId> {
        self.closed.push_back(Closed {
            by,
            until_ms,
            record,
        });
        if self.records_of(by).count() <= MAX_CLOSED_RECORDS {
            return Vec::new();
        }
        let oldest = self.closed.iter().position(|closed| closed.by == by);
        oldest
            .and_then(|index| self.closed.remove(index))
            .map(|closed| closed.record.sessions())
            .unwrap_or_default()
    }

    fn free(&mut self, frees: impl Fn(&Closed) -> bool) -> Vec<SessionId> {
        let mut freed = Vec::new();
        self.closed.retain(|closed| {
            let goes = frees(closed);
            if goes {
                freed.extend(closed.record.sessions());
            }
            !goes
        });
        freed
    }

    pub(crate) fn expire(&mut self, now_ms: u64) -> Vec<SessionId> {
        self.free(|closed| closed.until_ms <= now_ms)
    }

    pub(crate) fn release(&mut self, closer: Closer) -> Vec<SessionId> {
        self.free(|closed| closed.by == closer)
    }

    pub(crate) fn free_the_homeless(&mut self, state: &State) -> Vec<SessionId> {
        let mut freed = Vec::new();
        loop {
            let homeless = (0..self.closed.len()).find(|index| {
                let closed = &self.closed[*index];
                let home = closed.record.workspace();
                state.workspace_index(home).is_none()
                    && !self.closed.iter().skip(*index).any(|later| {
                        later.by == closed.by
                            && later.record.workspace() == home
                            && later.record.brings_back_its_workspace()
                    })
            });
            let Some(gone) = homeless.and_then(|index| self.closed.remove(index)) else {
                return freed;
            };
            freed.extend(gone.record.sessions());
        }
    }

    pub(crate) fn newest(&self, closer: Closer, tab: Option<TabId>) -> Option<usize> {
        self.closed.iter().rposition(|closed| {
            closed.by == closer
                && tab.is_none_or(
                    |tab| matches!(&closed.record, ClosedRecord::Tab(held) if held.tab.id == tab),
                )
        })
    }

    pub(crate) fn needs_its_workspace_first(&self, index: usize, state: &State) -> bool {
        self.closed.get(index).is_some_and(|closed| {
            state.workspace_index(closed.record.workspace()).is_none()
                && !closed.record.brings_back_its_workspace()
        })
    }

    pub(crate) fn take(&mut self, index: usize) -> Option<ClosedRecord> {
        self.closed.remove(index).map(|closed| closed.record)
    }

    pub(crate) fn superseded_by(&mut self, sessions: &HashSet<SessionId>) {
        for closed in &mut self.closed {
            for surface in closed.record.surfaces_mut() {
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
        self.closed.retain(|closed| closed.record.can_come_back());
    }
}
