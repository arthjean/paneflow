mod detached;
mod events;
mod ids;
mod limits;
mod model;
mod navigate;
mod ops;
mod outcome;
mod reopen;
mod saved;
mod session;
mod tree;
mod undo;

use std::collections::BTreeSet;

use paneflow_config::schema::SessionId;

pub use detached::Place;
pub use events::{Event, EventScope};
pub use ids::{
    IdBlock, IdSource, LEASE_BLOCK, LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId,
};
pub use limits::Limits;
pub use model::{
    Bounds, Child, Direction, Group, Layer, MAX_GROUP_PANES, MAX_PANES, MAX_TABS_PER_WORKSPACE,
    Node, Pane, Slot, Split, State, Surface, SurfaceLocation, Tab, TabExtras, Workspace,
    WorkspaceExtras,
};
pub use navigate::{Step, Toward};
pub use ops::{
    Edge, MAX_LABEL_CHARS, NewNode, NewPane, NewSurface, NewTab, NewWorkspace, Op, Preset,
    explicit_name, numbered_label, workspace_title,
};
pub use outcome::{Outcome, Reopened, Zoomed};
pub use saved::{Resumed, resume};
pub use session::{Loaded, export, export_node, load};
pub use undo::{
    AskedBy, ClosedDetached, ClosedLayer, ClosedPane, ClosedRecord, ClosedTab, ClosedWorkspace,
    Closer, FloatedAt, Frame, GroupedAt, HeldSession, MAX_CLOSED_RECORDS, MAX_UNDOABLE_SECS,
    UndoHistory, WINDOW_UNDOABLE_SECS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpError {
    NotFound,
    Zoomed,
    PaneLimit,
    TabLimit,
    SurfaceLimit,
    NewGroupLimit,
    WorkspaceLimit,
    TotalSurfaceLimit,
    IdsExhausted,
    Invalid,
    LastPane,
}

impl OpError {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Zoomed => "zoomed",
            Self::PaneLimit => "pane_limit",
            Self::TabLimit => "tab_limit",
            Self::SurfaceLimit | Self::NewGroupLimit => "surface_limit",
            Self::WorkspaceLimit => "workspace_limit",
            Self::TotalSurfaceLimit => "total_surface_limit",
            Self::IdsExhausted => "ids_exhausted",
            Self::Invalid => "invalid",
            Self::LastPane => "last_pane",
        }
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for OpError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Spawn {
        surface: SurfaceId,
    },
    Reattach {
        surface: SurfaceId,
        session: SessionId,
    },
    Hold {
        session: SessionId,
        until_ms: u64,
    },
    Stop {
        session: SessionId,
    },
    Rehome {
        session: SessionId,
        workspace: WorkspaceId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub revision: u64,
    pub events: Vec<Event>,
    pub scopes: Vec<EventScope>,
    pub effects: Vec<Effect>,
    pub focus: Option<SlotId>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub revision: u64,
    pub state: State,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    state: State,
    counter: IdSource,
    reserved: BTreeSet<u64>,
    revision: u64,
    undo: UndoHistory,
    limits: Limits,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    pub fn new() -> Self {
        Self::from_parts(
            State {
                version: paneflow_config::schema::SESSION_SCHEMA_VERSION,
                workspaces: Vec::new(),
                active_workspace: 0,
                active_space: None,
            },
            IdSource::starting_at(1),
        )
    }

    pub(crate) fn from_parts(mut state: State, counter: IdSource) -> Self {
        state.settle_places();
        Self {
            state,
            counter,
            reserved: BTreeSet::new(),
            revision: 0,
            undo: UndoHistory::default(),
            limits: Limits::default(),
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn next_id(&self) -> u64 {
        self.counter.next_value()
    }

    pub fn ids(&self) -> IdSource {
        self.counter.clone()
    }

    pub fn with_ids(mut self, ids: IdSource) -> Self {
        ids.claim(self.counter.next_value().saturating_sub(1));
        self.counter = ids;
        self
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    pub fn undo_history(&self) -> &UndoHistory {
        &self.undo
    }

    pub fn reserve(&mut self) -> u64 {
        let id = self.counter.allocate();
        self.reserved.insert(id);
        id
    }

    pub fn reserve_exact(&mut self, id: u64) -> bool {
        if id == 0
            || self.reserved.contains(&id)
            || self.state.contains_id(id)
            || self.undo.contains_id(id)
        {
            return false;
        }
        self.counter.claim(id);
        self.reserved.insert(id);
        true
    }

    pub fn reserve_surface(
        &mut self,
        definition: paneflow_config::schema::SurfaceDefinition,
    ) -> NewSurface {
        NewSurface {
            id: SurfaceId(self.reserve()),
            definition,
        }
    }

    pub fn reserve_pane(
        &mut self,
        definitions: Vec<paneflow_config::schema::SurfaceDefinition>,
        active: usize,
    ) -> NewPane {
        let id = SlotId(self.reserve());
        NewPane {
            id,
            surfaces: definitions
                .into_iter()
                .map(|definition| self.reserve_surface(definition))
                .collect(),
            active,
        }
    }

    pub fn reserve_node(&mut self, layout: &paneflow_config::schema::LayoutNode) -> NewNode {
        match layout {
            paneflow_config::schema::LayoutNode::Pane { surfaces } => {
                let active = surfaces
                    .iter()
                    .position(|surface| surface.focus == Some(true))
                    .unwrap_or(0);
                let mut definitions = surfaces.clone();
                if definitions.is_empty() {
                    definitions.push(paneflow_config::schema::SurfaceDefinition::default());
                }
                NewNode::Pane(self.reserve_pane(definitions, active))
            }
            paneflow_config::schema::LayoutNode::Split {
                direction,
                children,
                ..
            } => NewNode::Split {
                direction: Direction::from_layout_str(direction),
                ratios: layout
                    .resolved_ratios()
                    .into_iter()
                    .map(|ratio| ratio as f32)
                    .collect(),
                children: children
                    .iter()
                    .map(|child| self.reserve_node(child))
                    .collect(),
            },
        }
    }

    pub fn apply(&mut self, op: Op, now_ms: u64) -> Result<Applied, OpError> {
        self.apply_for(Some(Closer::LOCAL), op, now_ms)
    }

    pub fn apply_for<'a>(
        &mut self,
        by: impl Into<AskedBy<'a>>,
        op: Op,
        now_ms: u64,
    ) -> Result<Applied, OpError> {
        let ids = self.counter.clone();
        self.apply_with_ids(by, op, now_ms, &ids)
    }

    pub fn apply_with_ids<'a>(
        &mut self,
        by: impl Into<AskedBy<'a>>,
        op: Op,
        now_ms: u64,
        ids: &IdSource,
    ) -> Result<Applied, OpError> {
        let AskedBy { closer, visited } = by.into();
        let mut scratch = ops::Scratch {
            state: self.state.clone(),
            counter: ids.fork(),
            reserved: self.reserved.clone(),
            undo: self.undo.clone(),
            effects: Vec::new(),
            focus: None,
            zoom: None,
            reopened: None,
            transferred: Vec::new(),
            closer,
            visited: visited.to_vec(),
            now_ms,
            limits: self.limits,
        };
        ops::run(&mut scratch, op)?;
        self.limits.check_growth(&self.state, &scratch.state)?;
        if !scratch.state.holds_only_sound_places() {
            return Err(OpError::Invalid);
        }
        scratch.state.settle_places();
        if scratch.counter.is_overdrawn() {
            return Err(OpError::IdsExhausted);
        }
        let unchanged = scratch.state == self.state
            && scratch.undo == self.undo
            && scratch.reserved == self.reserved
            && scratch.effects.is_empty();
        let outcome = Outcome {
            reopened: scratch.reopened,
            transferred: scratch.transferred,
            ..Outcome::between(&self.state, &scratch.state, scratch.zoom)
        };
        if unchanged {
            return Ok(Applied {
                revision: self.revision,
                events: Vec::new(),
                scopes: Vec::new(),
                effects: Vec::new(),
                focus: scratch.focus,
                outcome,
            });
        }
        let events = events::diff(&self.state, &scratch.state);
        let scopes = events
            .iter()
            .map(|event| event.scope(&self.state, &scratch.state))
            .collect();
        self.state = scratch.state;
        ids.adopt(&scratch.counter);
        if !ids.shares_with(&self.counter) {
            let highest = highest_id(&self.state);
            if highest >= self.counter.next_value() {
                self.counter.claim(highest);
            }
        }
        self.reserved = scratch.reserved;
        self.undo = scratch.undo;
        self.revision += 1;
        Ok(Applied {
            revision: self.revision,
            events,
            scopes,
            effects: scratch.effects,
            focus: scratch.focus,
            outcome,
        })
    }

    pub fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            state: self.state.clone(),
        }
    }

    pub fn restore(&mut self, mut snapshot: Snapshot) -> Vec<Event> {
        snapshot.state.settle_places();
        let highest = highest_id(&snapshot.state).max(self.undo.highest_id());
        if highest >= self.counter.next_value() {
            self.counter.claim(highest);
        }
        for id in collect_ids(&snapshot.state) {
            self.reserved.remove(&id);
        }
        let events = events::diff(&self.state, &snapshot.state);
        self.state = snapshot.state;
        self.settle_undo();
        self.revision = snapshot.revision;
        events
    }

    pub fn is_unused_id(&self, id: u64) -> bool {
        id != 0 && !self.state.contains_id(id) && !self.undo.contains_id(id)
    }

    pub fn resync(&mut self, mut state: State) -> Option<Vec<Event>> {
        state.settle_places();
        if self.state == state {
            return None;
        }
        let highest = highest_id(&state);
        if highest >= self.counter.next_value() {
            self.counter.claim(highest);
        }
        for id in collect_ids(&state) {
            self.reserved.remove(&id);
        }
        let events = events::diff(&self.state, &state);
        self.state = state;
        self.revision += 1;
        Some(events)
    }

    pub fn forget_sessions(&mut self, sessions: &std::collections::HashSet<SessionId>) {
        self.undo.superseded_by(sessions);
    }

    fn settle_undo(&mut self) -> Vec<SessionId> {
        let shown = self
            .state
            .surfaces()
            .filter_map(|surface| surface.session().cloned())
            .collect();
        self.undo.superseded_by(&shown);
        self.undo.free_the_homeless(&self.state)
    }

    pub fn expire_holds(&mut self, now_ms: u64) -> Vec<Effect> {
        let mut freed = self.undo.expire(now_ms);
        freed.extend(self.undo.free_the_homeless(&self.state));
        stops(freed)
    }

    pub fn release_closer(&mut self, closer: Closer) -> Vec<Effect> {
        let mut freed = self.undo.release(closer);
        freed.extend(self.undo.free_the_homeless(&self.state));
        stops(freed)
    }

    pub fn held_sessions(&self) -> Vec<SessionId> {
        self.undo.held_sessions()
    }
}

fn stops(sessions: Vec<SessionId>) -> Vec<Effect> {
    sessions
        .into_iter()
        .map(|session| Effect::Stop { session })
        .collect()
}

pub(crate) fn root_ids(root: &Node) -> Vec<u64> {
    let mut ids: Vec<u64> = root.split_ids().into_iter().map(SplitId::get).collect();
    for slot in root.slots() {
        ids.push(slot.id.get());
        ids.extend(slot.panes.iter().flat_map(Pane::owned_ids));
    }
    ids
}

pub(crate) fn tab_ids(tab: &Tab) -> Vec<u64> {
    let mut ids = vec![tab.id.get()];
    ids.extend(tab.floating.iter().map(|layer| layer.id.get()));
    ids.extend(tab.roots().flat_map(root_ids));
    ids
}

pub(crate) fn workspace_ids(ws: &Workspace) -> Vec<u64> {
    let mut ids = vec![ws.id.get()];
    ids.extend(ws.tabs.iter().flat_map(tab_ids));
    ids.extend(ws.detached.iter().map(|surface| surface.id.get()));
    ids
}

fn collect_ids(state: &State) -> Vec<u64> {
    state.workspaces.iter().flat_map(workspace_ids).collect()
}

impl State {
    pub fn contains_id(&self, id: u64) -> bool {
        collect_ids(self).contains(&id)
    }
}

fn highest_id(state: &State) -> u64 {
    collect_ids(state).into_iter().max().unwrap_or(0)
}
