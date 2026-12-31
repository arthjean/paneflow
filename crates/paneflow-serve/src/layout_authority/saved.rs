use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use paneflow_config::schema::SessionId;
use paneflow_home::held::Folder;
use paneflow_launch::cwd::SpawnCwd;
use paneflow_layout::SurfaceId;

use super::{LayoutAuthority, SetAside, StateStore, shown_terminals};
use crate::conversations::{NotOpened, Waiting};
use crate::launcher::LaunchError;
use crate::state_store::SavedSurfaces;
use crate::surface_states::{NotSaved, StateKey, StatePart, SurfaceStates, Unnamed};

pub(super) type SharedStore = Arc<Mutex<Option<StateStore>>>;

pub(super) struct Saved {
    states: SurfaceStates,
    conversations: Waiting,
}

fn change_store<E: From<String>>(
    store: &Mutex<Option<StateStore>>,
    change: impl FnOnce(&mut StateStore) -> Result<(), E>,
) -> Result<(), E> {
    match store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        Some(store) => change(store),
        None => Err("the server is stopping".to_string().into()),
    }
}

impl Saved {
    pub(super) fn open(
        home: &Path,
        saved: SavedSurfaces,
        set_aside: &[SetAside],
        store: &mut StateStore,
    ) -> Self {
        let kept_layouts: Vec<&SetAside> = set_aside
            .iter()
            .filter(|aside| aside.holds_a_lost_part && aside.is_kept())
            .collect();
        let their_copies = kept_layouts
            .iter()
            .map(|aside| aside.copies_then.clone())
            .collect::<Option<Vec<_>>>()
            .map(|copies| copies.into_iter().flatten().collect());
        let states = SurfaceStates::open(
            home,
            &paneflow_home::surface_states_dir_in(home),
            &saved.states,
            if saved.states_unread {
                Unnamed::KeptUnread
            } else if kept_layouts.is_empty() {
                Unnamed::Removed
            } else {
                Unnamed::Kept
            },
            their_copies,
        );
        for (surface, part) in saved.states.keys() {
            if matches!(states.saved((*surface, *part)), Ok(None))
                && let Err(error) = store.forget_state((*surface, *part))
            {
                log::warn!("paneflow-serve: a missing saved state is noted later: {error}");
            }
        }
        Self {
            states,
            conversations: Waiting::of(saved.conversations),
        }
    }
}

impl LayoutAuthority {
    pub fn saved_state(&self, surface: u64, part: StatePart) -> std::io::Result<Option<Folder>> {
        self.saved.states.saved((surface, part))
    }

    pub fn save_state(
        &self,
        key: StateKey,
        write: impl FnOnce(Arc<Folder>) -> Result<bool, NotSaved>,
        committed: impl FnOnce(),
    ) -> Result<bool, NotSaved> {
        self.saved.states.save(key, write, |version| {
            change_store(&self.store, |store| {
                if !self.held_surfaces().contains(&key.0) {
                    return Err(NotSaved::Refused("the surface was closed".into()));
                }
                store.name_state(key, version).map_err(NotSaved::from)
            })?;
            committed();
            Ok(())
        })
    }

    pub(crate) fn held_surfaces(&self) -> HashSet<u64> {
        let core = self.lock();
        core.model
            .state()
            .surfaces()
            .chain(core.model.undo_history().surfaces())
            .map(|surface| surface.id.get())
            .collect()
    }

    pub fn terminals(&self) -> Vec<(u64, SessionId)> {
        shown_terminals(self.lock().model.state())
            .map(|(surface, session)| (surface.id.get(), session.clone()))
            .collect()
    }

    pub(crate) fn knows_every_surface(&self) -> bool {
        self.saved.states.removes_unnamed()
    }

    pub(crate) fn forget_the_states_of_closed_surfaces(&self) {
        let held = self.held_surfaces();
        let gone: HashSet<u64> = self
            .saved
            .states
            .known()
            .into_iter()
            .filter(|surface| !held.contains(surface))
            .chain(self.saved.conversations.drop_all_but(&held))
            .collect();
        for surface in gone {
            match change_store(&self.store, |store| store.forget_surface(surface)) {
                Ok(()) => self.saved.states.forget(surface),
                Err(error) => {
                    log::warn!(
                        "paneflow-serve: the saved state of closed surface {surface} stays for now: {error}"
                    );
                }
            }
        }
    }

    pub(crate) fn folder_of_its_conversation(&self, surface: u64) -> Option<PathBuf> {
        self.saved
            .conversations
            .folder_for(surface)
            .map(PathBuf::from)
            .filter(|folder| folder.is_dir())
    }

    pub(crate) fn describe_lost_terminal(
        &self,
        surface: u64,
        session: &SessionId,
    ) -> Result<Option<paneflow_host::CreateSession>, LaunchError> {
        let state = self.lock().model.state().clone();
        let id = SurfaceId(surface);
        let runs_here = state
            .surface(id)
            .is_some_and(|known| known.is_terminal() && known.definition.host.is_none());
        let Some(mut inputs) = crate::launcher::inputs_from_model(&state, id).filter(|_| runs_here)
        else {
            return Ok(None);
        };
        let recorded = SpawnCwd {
            cwd: inputs.cwd.take(),
            confine_to: inputs.confine_to.take(),
            fallback: inputs.fallback.take(),
        };
        inputs.cwd = self
            .folder_of_its_conversation(surface)
            .or_else(|| recorded.recorded_folder());
        let prepared = crate::launcher::prepare(
            &self.home,
            &self.support,
            &state,
            id,
            session.clone(),
            inputs,
        )?;
        Ok(prepared.map(|prepared| prepared.request))
    }

    pub(crate) fn continue_conversation(&self, surface: u64, session: &SessionId) {
        let Some(conversation) = self.saved.conversations.take(surface) else {
            return;
        };
        let host = self.host.host();
        let config = paneflow_config::loader::load_config_from_path(
            &paneflow_home::config_path_in(&self.home),
        );
        let store = Arc::clone(&self.store);
        let its_folder_is_gone = conversation
            .folder
            .as_ref()
            .is_some_and(|folder| !Path::new(folder).is_dir());
        if its_folder_is_gone
            || host.resumes_a_program(session)
            || !crate::conversations::may_start(&config)
        {
            forget_conversation(&store, surface);
            return;
        }
        let Some(created) = host.running_session(session) else {
            self.saved.conversations.put_back(conversation);
            return;
        };
        let (core, waiting) = (self.host.clone(), self.saved.conversations.clone());
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-conversation".into())
            .spawn(move || {
                let write =
                    || crate::typing::write_command(&core, &created, &conversation.command);
                let typed = crate::typing::wait_for_the_prompt(&core, &created)
                    .map_err(NotOpened::from)
                    .and_then(|()| {
                        change_store(&store, |store| store.hand_over(&conversation, write))
                    });
                match typed {
                    Ok(()) => {}
                    Err(NotOpened::Waits(cause)) => {
                        log::warn!(
                            "paneflow-serve: the conversation of surface {surface} is not open again yet: {cause}"
                        );
                        waiting.put_back(conversation);
                    }
                    Err(NotOpened::GivenUp(cause)) => log::warn!(
                        "paneflow-serve: the conversation of surface {surface} may not be open, and it is never opened twice. Run `{}` if it is missing: {cause}",
                        conversation.command
                    ),
                }
            });
        if let Err(error) = spawned {
            log::warn!(
                "paneflow-serve: the conversation of surface {surface} waits for the next start: {error}"
            );
        }
    }
}

fn forget_conversation(store: &Mutex<Option<StateStore>>, surface: u64) {
    if let Err(error) = change_store(store, |store| store.forget_conversation(surface)) {
        log::warn!(
            "paneflow-serve: the conversation of surface {surface} is still recorded: {error}"
        );
    }
}
