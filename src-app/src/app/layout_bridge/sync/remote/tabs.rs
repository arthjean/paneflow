use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use paneflow_agents::host_row::HostAgentRow;
use paneflow_config::schema::SessionId;
use paneflow_host::pane_facts::ProgramRecord;
use paneflow_layout::{
    NewTab, Op, SlotId, Surface, SurfaceId, Tab, TabExtras, TabId, WINDOW_UNDOABLE_SECS, Workspace,
    WorkspaceExtras, WorkspaceId,
};

use super::{RemoteHost, RemoteHosts, RemoteWorkspace, view};
use crate::app::layout_bridge::sync::PLACEHOLDER_FLOOR;

#[derive(Default)]
pub(super) struct Layouts(BTreeMap<u64, (u64, Workspace)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RemoteTabKey {
    host: u64,
    pub(crate) workspace: u64,
    pub(crate) tab: TabId,
}

impl RemoteTabKey {
    pub(crate) fn of(at: &RemoteWorkspace, tab: TabId) -> Self {
        Self {
            host: hash_of(&at.host),
            workspace: at.workspace,
            tab,
        }
    }

    pub(crate) fn id(self, part: u64) -> u64 {
        hash_of(&(self, part))
    }
}

impl RemoteWorkspace {
    pub(crate) fn machine_id(&self) -> u64 {
        hash_of(self.host.as_str())
    }

    pub(crate) fn id(&self) -> u64 {
        hash_of(&(self.host.as_str(), self.workspace))
    }
}

fn hash_of(value: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RemoteChange {
    NewTab,
    RenameSession(String),
    MuteSession,
    MoveSession { to: usize },
    RenameTab(TabId, Option<String>),
    MuteTab(TabId),
    MoveTab { tab: TabId, to: usize },
    SendTab { tab: TabId, to: u64, at: usize },
    CloseTab(TabId),
    CloseOtherTabs(TabId),
    ShowPane(SlotId, SurfaceId),
}

fn updated(layout: &Workspace, extras: WorkspaceExtras, tabs: Vec<(TabId, TabExtras)>) -> Op {
    Op::UpdateWorkspace {
        workspace: layout.id,
        space: layout.space.clone(),
        extras: Box::new(extras),
        tabs,
    }
}

fn close(tab: TabId) -> Op {
    Op::CloseTab {
        tab: Some(tab),
        workspace: None,
        undoable_for_secs: WINDOW_UNDOABLE_SECS,
    }
}

impl RemoteHost {
    pub(super) fn read_the_layout_again(&mut self, workspace: u64) {
        self.layouts.0.remove(&workspace);
        self.read_the_layouts();
    }

    pub(super) fn read_the_layouts(&mut self) {
        let views = &self.sync.views;
        let held = &mut self.layouts.0;
        held.retain(|workspace, _| views.contains_key(workspace));
        for (workspace, view) in views {
            let is_read = held
                .get(workspace)
                .is_some_and(|(revision, _)| *revision == view.revision || view.revision == 0);
            if is_read {
                continue;
            }
            let layout = serde_json::Value::Object(view.layout.0.clone());
            match serde_json::from_value(layout) {
                Ok(layout) => held.insert(*workspace, (view.revision, layout)),
                Err(error) => {
                    log::debug!("paneflow: a remote workspace did not parse: {error}");
                    held.remove(workspace)
                }
            };
        }
    }

    pub(super) fn layouts(&self) -> impl Iterator<Item = &Workspace> {
        self.layouts.0.values().map(|(_, layout)| layout)
    }

    pub(crate) fn layout(&self, workspace: u64) -> Option<&Workspace> {
        self.layouts.0.get(&workspace).map(|(_, layout)| layout)
    }

    pub(crate) fn program_of(&self, surface: &Surface) -> Option<&HostAgentRow> {
        self.programs.rows.get(surface.session()?)
    }

    fn ops_of(&self, workspace: u64, change: RemoteChange) -> Vec<Op> {
        let Some(layout) = self.layout(workspace) else {
            return Vec::new();
        };
        match change {
            RemoteChange::NewTab => vec![Op::OpenTab {
                workspace: layout.id,
                tab: NewTab {
                    id: TabId(PLACEHOLDER_FLOOR),
                    name: None,
                    worktree: None,
                    root: Some(
                        view::terminal_pane(PLACEHOLDER_FLOOR + 1, PLACEHOLDER_FLOOR + 2).into(),
                    ),
                },
                fill_empty_active: true,
                focus: true,
            }],
            RemoteChange::RenameSession(title) => vec![Op::RenameWorkspace {
                workspace: layout.id,
                title,
            }],
            RemoteChange::MuteSession => {
                let extras = WorkspaceExtras {
                    muted: !layout.extras.muted,
                    ..layout.extras.clone()
                };
                vec![updated(layout, extras, Vec::new())]
            }
            RemoteChange::MoveSession { to } => vec![Op::ReorderWorkspace {
                workspace: layout.id,
                to: Some(to),
                before: None,
            }],
            RemoteChange::RenameTab(tab, name) => vec![Op::RenameTab { tab, name }],
            RemoteChange::MuteTab(tab) => layout
                .tabs
                .iter()
                .find(|held| held.id == tab)
                .map(|held| {
                    let extras = TabExtras {
                        muted: !held.extras.muted,
                        ..held.extras.clone()
                    };
                    updated(layout, layout.extras.clone(), vec![(tab, extras)])
                })
                .into_iter()
                .collect(),
            RemoteChange::MoveTab { tab, to } => vec![Op::ReorderTab { tab, to }],
            RemoteChange::SendTab { tab, to, at } => vec![Op::MoveTab {
                tab,
                workspace: WorkspaceId(to),
                index: Some(at),
                before: None,
                focus: true,
            }],
            RemoteChange::CloseTab(tab) => vec![close(tab)],
            RemoteChange::CloseOtherTabs(kept) => layout
                .tabs
                .iter()
                .filter(|tab| tab.id != kept)
                .map(|tab| close(tab.id))
                .collect(),
            RemoteChange::ShowPane(pane, surface) => vec![
                Op::SelectSurface { surface },
                Op::ShowPane { pane, raise: true },
            ],
        }
    }
}

impl RemoteHosts {
    pub(crate) fn layout_at(&self, at: &RemoteWorkspace) -> Option<(&RemoteHost, &Workspace)> {
        let item = self.host_of(at)?;
        Some((item, item.layout(at.workspace)?))
    }

    pub(crate) fn tab_at(&self, at: &RemoteWorkspace, tab: TabId) -> Option<(&RemoteHost, &Tab)> {
        let (item, layout) = self.layout_at(at)?;
        let tab = layout.tabs.iter().find(|held| held.id == tab)?;
        Some((item, tab))
    }

    pub(crate) fn resolve(&self, key: RemoteTabKey) -> Option<(RemoteWorkspace, TabId)> {
        let item = self
            .iter()
            .find(|item| hash_of(item.host.id.as_str()) == key.host)?;
        let at = RemoteWorkspace {
            host: item.host.id.clone(),
            workspace: key.workspace,
        };
        Some((at, key.tab))
    }

    pub(crate) fn workspace_with(&self, id: u64) -> Option<RemoteWorkspace> {
        self.iter().find_map(|item| {
            item.rows()
                .iter()
                .map(|row| RemoteWorkspace {
                    host: item.host.id.clone(),
                    workspace: row.workspace_id,
                })
                .find(|at| at.id() == id)
        })
    }

    pub(crate) fn place_of(&self, at: &RemoteWorkspace) -> Option<usize> {
        self.host_of(at)?
            .rows()
            .iter()
            .position(|row| row.workspace_id == at.workspace)
    }

    pub(crate) fn tabs_of(&self, at: &RemoteWorkspace) -> Vec<TabId> {
        self.layout_at(at)
            .map(|(_, layout)| layout.tabs.iter().map(|tab| tab.id).collect())
            .unwrap_or_default()
    }

    pub(crate) fn tab_with(&self, id: u64) -> Option<(RemoteWorkspace, TabId)> {
        self.iter().find_map(|item| {
            item.layouts().find_map(|layout| {
                let at = RemoteWorkspace {
                    host: item.host.id.clone(),
                    workspace: layout.id.0,
                };
                let mut tabs = layout.tabs.iter().map(|tab| tab.id);
                let tab = tabs.find(|tab| RemoteTabKey::of(&at, *tab).id(0) == id)?;
                Some((at, tab))
            })
        })
    }

    pub(crate) fn awaits_changes(&self, at: &RemoteWorkspace) -> bool {
        self.host_of(at)
            .is_some_and(|item| item.is_live() && !item.sync.holds_every_view())
    }

    pub(crate) fn shows_tab(&self, at: &RemoteWorkspace, tab: TabId) -> bool {
        self.selected(&at.host, at.workspace)
            && self
                .layout_at(at)
                .and_then(|(_, layout)| layout.active_tab())
                .is_some_and(|shown| shown.id == tab)
    }

    pub(crate) fn select_tab(&mut self, at: &RemoteWorkspace, tab: TabId) -> bool {
        if self.shows_tab(at, tab) {
            return true;
        }
        self.show(at);
        self.submit_at(at, &Op::SelectTab { tab })
    }

    fn show(&mut self, at: &RemoteWorkspace) {
        if !self.selected(&at.host, at.workspace) {
            self.select(&at.host, at.workspace);
        }
    }

    pub(crate) fn change(&mut self, at: &RemoteWorkspace, change: RemoteChange) -> bool {
        if self.live(&at.host).is_none() {
            return false;
        }
        if matches!(change, RemoteChange::NewTab | RemoteChange::ShowPane(..)) {
            self.show(at);
        }
        if let RemoteChange::SendTab { to, .. } = change {
            self.show(&RemoteWorkspace {
                host: at.host.clone(),
                workspace: to,
            });
        }
        let ops = self
            .host_of(at)
            .map(|item| item.ops_of(at.workspace, change))
            .unwrap_or_default();
        ops.iter().all(|op| self.submit_at(at, op))
    }

    pub(crate) fn records_on_screen(&self) -> Vec<(SessionId, Vec<ProgramRecord>)> {
        self.sessions_on_screen()
            .map(|(item, session)| {
                let row = item.programs.rows.get(session);
                let records = row.map(|row| row.pane_facts.program_records.clone());
                (session.clone(), records.unwrap_or_default())
            })
            .collect()
    }

    pub(crate) fn records_in(&self, at: &RemoteWorkspace, tab: Option<TabId>) -> SessionRecords {
        let Some((item, layout)) = self.layout_at(at) else {
            return Vec::new();
        };
        layout
            .tabs
            .iter()
            .filter(|held| tab.is_none_or(|tab| held.id == tab))
            .flat_map(Tab::panes)
            .filter_map(|pane| item.program_of(&pane.surface))
            .map(|row| (row.session.clone(), row.pane_facts.program_records.clone()))
            .collect()
    }

    pub(crate) fn every_record(&self) -> impl Iterator<Item = (&SessionId, &[ProgramRecord])> {
        self.iter()
            .flat_map(|item| item.programs.rows.values())
            .map(|row| (&row.session, row.pane_facts.program_records.as_slice()))
    }

    pub(crate) fn some_sessions_are_unknown(&self) -> bool {
        self.iter()
            .any(|item| !item.is_live() || !item.programs.is_read())
    }
}

pub(crate) type SessionRecords = Vec<(SessionId, Vec<ProgramRecord>)>;
