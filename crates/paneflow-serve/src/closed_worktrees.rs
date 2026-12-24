use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use paneflow_config::schema::{ManagedWorktreeDef, SessionId};
use paneflow_git::worktree::{self, ManagedWorktree, TeardownPolicy};
use paneflow_home::FolderIdentity;
use paneflow_layout::{State, Surface, Workspace, WorkspaceId};
use serde::{Deserialize, Serialize};

use crate::layout_authority::LayoutAuthority;
use crate::server::Worker;
use crate::structural::{load_config, record_unlisted_worktree};

const HOST_CLIENT: &str = "paneflow-serve-worktrees";
const SHORTEST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
const LEDGER_CAP: u64 = 1 << 20;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    #[serde(default)]
    worktrees: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    record: ManagedWorktreeDef,
    #[serde(default)]
    remove: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

impl Entry {
    fn new(record: ManagedWorktreeDef, remove: bool) -> Self {
        let folder = FolderIdentity::of(Path::new(&record.path)).ok();
        Self {
            record,
            remove,
            folder: folder.map(|folder| folder.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Closed {
    entry: Entry,
    names: Vec<PathBuf>,
    programs: Vec<SessionId>,
    pause: Duration,
    not_before: Instant,
}

impl Closed {
    fn new(entry: Entry, programs: Vec<SessionId>) -> Self {
        Self {
            names: worktree::names_of(Path::new(&entry.record.path)),
            entry,
            programs,
            pause: SHORTEST_PAUSE,
            not_before: Instant::now(),
        }
    }

    fn holds(&self, dir: &str) -> bool {
        self.names
            .iter()
            .any(|name| Path::new(dir).starts_with(name))
    }

    fn is_shown_by(&self, workspace: &Workspace) -> bool {
        workspace
            .checkouts()
            .chain(workspace.surfaces().filter_map(cwd_of))
            .any(|dir| self.holds(dir))
    }

    fn managed(&self) -> ManagedWorktree {
        ManagedWorktree {
            path: PathBuf::from(&self.entry.record.path),
            repo_root: PathBuf::from(&self.entry.record.repo_root),
            branch: self.entry.record.branch.clone(),
            teardown: TeardownPolicy::from_record(&self.entry.record.teardown),
        }
    }

    fn folder(&self) -> Option<FolderIdentity> {
        self.entry.folder.as_deref()?.parse().ok()
    }
}

fn cwd_of(surface: &Surface) -> Option<&str> {
    surface.definition.cwd.as_deref()
}

pub(crate) fn listed_by_a_workspace(state: &State, path: &str) -> bool {
    state
        .workspaces
        .iter()
        .flat_map(|ws| ws.extras.managed_worktrees.iter())
        .any(|known| known.path == path)
}

#[derive(Debug, Default)]
pub(crate) struct ClosedWorktrees {
    waiting: Vec<Closed>,
    ahead: Vec<Closed>,
    unsaved: bool,
}

pub(crate) enum Next {
    Due(Closed),
    In(Option<Duration>),
}

impl ClosedWorktrees {
    pub(crate) fn read(path: &Path) -> Self {
        let read = paneflow_home::read_regular_string_capped(path, LEDGER_CAP)
            .and_then(|raw| serde_json::from_str::<Ledger>(&raw).map_err(std::io::Error::other));
        let ledger = match read {
            Ok(ledger) => ledger,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(error) => {
                log::warn!("paneflow-serve: cannot read {}: {error}", path.display());
                Ledger::default()
            }
        };
        let mut read = Self::default();
        for entry in ledger.worktrees {
            read.add(Closed::new(entry, Vec::new()));
        }
        read.unsaved = false;
        read
    }

    pub(crate) fn save(&mut self, path: &Path) {
        if !self.unsaved {
            return;
        }
        let saved = if self.waiting.is_empty() && self.ahead.is_empty() {
            std::fs::remove_file(path).or_else(|error| match error.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            })
        } else {
            let all = self.waiting.iter().chain(&self.ahead);
            let worktrees = all.map(|closed| closed.entry.clone());
            serde_json::to_vec_pretty(&Ledger {
                worktrees: worktrees.collect(),
            })
            .map_err(std::io::Error::other)
            .and_then(|json| paneflow_home::write_atomically(path, &json))
        };
        match saved {
            Ok(()) => self.unsaved = false,
            Err(error) => log::warn!("paneflow-serve: cannot write {}: {error}", path.display()),
        }
    }

    pub(crate) fn note_those_of_workspaces_gone(
        &mut self,
        before: &State,
        after: &State,
        closed_by_name: &[WorkspaceId],
    ) {
        self.ahead.clear();
        let gone = before
            .workspaces
            .iter()
            .filter(|ws| after.workspace_index(ws.id).is_none());
        for workspace in gone {
            let programs: Vec<SessionId> = workspace
                .surfaces()
                .filter_map(|surface| surface.session().cloned())
                .collect();
            let remove = closed_by_name.contains(&workspace.id);
            for record in &workspace.extras.managed_worktrees {
                let entry = Entry::new(record.clone(), remove);
                self.ahead.push(Closed::new(entry, programs.clone()));
                self.unsaved = true;
            }
        }
    }

    pub(crate) fn take_in_those_ahead(&mut self) {
        for closed in std::mem::take(&mut self.ahead) {
            self.add(closed);
        }
    }

    pub(crate) fn forget_those_ahead(&mut self) {
        self.unsaved |= !self.ahead.is_empty();
        self.ahead.clear();
    }

    fn add(&mut self, mut closed: Closed) {
        if let Some(known) = self.position(&closed.entry.record.path) {
            closed.programs.extend(self.waiting.remove(known).programs);
        }
        self.waiting.push(closed);
        self.unsaved = true;
    }

    fn position(&self, path: &str) -> Option<usize> {
        self.waiting
            .iter()
            .position(|closed| closed.entry.record.path == path)
    }

    pub(crate) fn next(&mut self, model: &paneflow_layout::Model) -> Next {
        let state = model.state();
        let waiting = self.waiting.len();
        self.waiting
            .retain(|closed| !listed_by_a_workspace(state, &closed.entry.record.path));
        self.unsaved |= self.waiting.len() != waiting;
        let undo = model.undo_history();
        let now = Instant::now();
        let free = self.waiting.iter().filter(|closed| {
            let held = undo
                .checkouts()
                .chain(undo.surfaces().filter_map(cwd_of))
                .any(|dir| closed.holds(dir));
            !held && (closed.entry.remove || !state.workspaces.is_empty())
        });
        match free.min_by_key(|closed| closed.not_before) {
            Some(closed) if closed.not_before <= now => Next::Due(closed.clone()),
            soonest => Next::In(soonest.map(|closed| closed.not_before - now)),
        }
    }

    pub(crate) fn settle(&mut self, closed: &Closed, outcome: Outcome) {
        let Some(index) = self.position(&closed.entry.record.path) else {
            return;
        };
        match outcome {
            Outcome::Removed => {
                self.waiting.remove(index);
                self.unsaved = true;
            }
            Outcome::Later { keep } => {
                let known = &mut self.waiting[index];
                self.unsaved |= keep && known.entry.remove;
                known.entry.remove &= !keep;
                known.not_before = Instant::now() + known.pause;
                known.pause = (known.pause * 2).min(LONGEST_PAUSE);
            }
        }
    }
}

pub(crate) enum Outcome {
    Removed,
    Later { keep: bool },
}

pub(crate) fn start(worker: &Arc<Worker>) {
    let layout = Arc::clone(&worker.layout);
    let worker = Arc::downgrade(worker);
    let spawned = std::thread::Builder::new()
        .name("paneflow-serve-closed-worktrees".into())
        .spawn(move || run(&layout, &worker));
    if let Err(error) = spawned {
        log::warn!("paneflow-serve: cannot start the worktree removal: {error}");
    }
}

fn run(layout: &LayoutAuthority, worker: &Weak<Worker>) {
    while let Some(closed) = layout.next_closed_worktree() {
        let Some(worker) = worker.upgrade() else {
            return;
        };
        let outcome = remove_or_hand_over(&worker, &closed);
        layout.settle_closed_worktree(&closed, outcome);
    }
}

fn remove_or_hand_over(worker: &Arc<Worker>, closed: &Closed) -> Outcome {
    let later = Outcome::Later { keep: false };
    let live = match live_programs(&worker.core) {
        Ok(live) => live,
        Err(error) => {
            log::warn!(
                "paneflow-serve: {} waits, the live programs are unknown: {error}",
                closed.entry.record.path
            );
            return later;
        }
    };
    let state = worker.layout.current_state();
    let shows = |session: &SessionId| {
        state
            .surfaces()
            .any(|surface| surface.session() == Some(session))
    };
    let inside: Vec<&SessionId> = live
        .iter()
        .filter(|(_, cwd)| closed.holds(cwd))
        .map(|(session, _)| session)
        .collect();
    let user = state.workspaces.iter().find(|ws| {
        closed.is_shown_by(ws)
            || ws
                .surfaces()
                .filter_map(Surface::session)
                .any(|session| inside.contains(&session))
    });
    if let Some(user) = user {
        return hand_over(worker, closed, user.id);
    }
    let ending = live
        .iter()
        .any(|(session, _)| closed.programs.contains(session) && !shows(session));
    if ending || !inside.is_empty() {
        return later;
    }
    if closed.entry.remove
        && !worker.layout.may_have_lost_a_part()
        && load_config(worker).worktrees.auto_remove_enabled()
    {
        let outcome = worktree::teardown_known(closed.managed(), closed.folder());
        for message in &outcome.messages {
            log::warn!("paneflow-serve: {message}");
        }
        if outcome.kept.is_empty() {
            return Outcome::Removed;
        }
    }
    match heir(&worker.layout.current_state(), closed) {
        Some(heir) => hand_over(worker, closed, heir),
        None => Outcome::Later { keep: true },
    }
}

fn hand_over(worker: &Arc<Worker>, closed: &Closed, workspace: WorkspaceId) -> Outcome {
    record_unlisted_worktree(worker, workspace, &closed.entry.record);
    Outcome::Later { keep: false }
}

fn heir(state: &State, closed: &Closed) -> Option<WorkspaceId> {
    let repo = Path::new(&closed.entry.record.repo_root);
    state
        .workspaces
        .iter()
        .find(|ws| !ws.cwd.is_empty() && Path::new(&ws.cwd).starts_with(repo))
        .or_else(|| state.workspaces.get(state.active_workspace))
        .or_else(|| state.workspaces.first())
        .map(|ws| ws.id)
}

fn live_programs(core: &crate::core::Core) -> Result<Vec<(SessionId, String)>, String> {
    let hello = paneflow_host::protocol::ClientHello::control(HOST_CLIENT);
    let rows = core
        .connect(&hello)
        .and_then(|mut client| client.list(None))
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|row| row.live)
        .map(|row| (row.session, row.cwd))
        .collect())
}
