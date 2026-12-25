use std::collections::{HashMap, VecDeque};

use paneflow_layout::{State, SurfaceId, TabId, WorkspaceId};

const KEPT_VISITS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) workspace: WorkspaceId,
    pub(crate) tab: TabId,
    pub(crate) surface: SurfaceId,
}

impl Place {
    pub(crate) fn shown(state: &State) -> Option<Self> {
        let workspace = state.workspaces.get(state.active_workspace)?;
        let tab = workspace.active_tab()?;
        let slot = tab.slot_with_the_focus()?;
        Some(Self {
            workspace: workspace.id,
            tab: tab.id,
            surface: tab.slot(slot)?.active_surface()?.id,
        })
    }

    pub(crate) fn of(state: &State, surface: SurfaceId) -> Option<Self> {
        let at = state.find_surface(surface)?;
        Some(Self {
            workspace: at.workspace,
            tab: at.tab,
            surface,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Visit {
    pub(crate) seq: u64,
    pub(crate) surface: SurfaceId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Walked {
    Back,
    Forward,
}

#[derive(Debug, Clone)]
pub(crate) struct Walk {
    path: Vec<SurfaceId>,
    at: usize,
}

impl Walk {
    pub(crate) fn step(&mut self, way: Walked) -> Option<SurfaceId> {
        let next = match way {
            Walked::Back => self.at.checked_sub(1)?,
            Walked::Forward => self.at + 1,
        };
        let surface = *self.path.get(next)?;
        self.at = next;
        Some(surface)
    }
}

#[derive(Debug, Default)]
struct Visits {
    kept: VecDeque<Visit>,
    newest: u64,
    walk: Option<Walk>,
}

impl Visits {
    fn record(&mut self, surface: SurfaceId) {
        if self.kept.back().is_some_and(|last| last.surface == surface) {
            return;
        }
        self.kept.retain(|visit| visit.surface != surface);
        if self.kept.len() == KEPT_VISITS {
            self.kept.pop_front();
        }
        self.newest += 1;
        self.kept.push_back(Visit {
            seq: self.newest,
            surface,
        });
        self.walk = None;
    }
}

#[derive(Debug, Default)]
pub(crate) struct FocusHistory {
    users: HashMap<String, Visits>,
}

impl FocusHistory {
    pub(crate) fn record(&mut self, user: &str, places: impl IntoIterator<Item = Place>) {
        let visits = self.users.entry(user.to_string()).or_default();
        for place in places {
            visits.record(place.surface);
        }
    }

    pub(crate) fn newest_first(&self, user: &str) -> Vec<SurfaceId> {
        self.users.get(user).map_or_else(Vec::new, |visits| {
            visits
                .kept
                .iter()
                .rev()
                .map(|visit| visit.surface)
                .collect()
        })
    }

    pub(crate) fn ends_with(&self, user: &str, places: &[Place]) -> bool {
        let newest = self.newest_first(user);
        let wanted = places.iter().rev().map(|place| place.surface);
        newest.into_iter().take(places.len()).eq(wanted)
    }

    pub(crate) fn before_the_last(&self, user: &str, cursor: Option<u64>) -> Vec<Visit> {
        let Some(visits) = self.users.get(user) else {
            return Vec::new();
        };
        visits
            .kept
            .iter()
            .rev()
            .skip(1)
            .filter(|visit| cursor.is_none_or(|cursor| visit.seq < cursor))
            .copied()
            .collect()
    }

    pub(crate) fn last_visit(&self, user: &str, surface: SurfaceId) -> Option<u64> {
        let visits = self.users.get(user)?;
        let visit = visits.kept.iter().find(|visit| visit.surface == surface)?;
        Some(visit.seq)
    }

    pub(crate) fn walk_from(&self, user: &str, shown: SurfaceId) -> Option<Walk> {
        let visits = self.users.get(user)?;
        let going_on = visits.walk.clone();
        going_on
            .filter(|walk| walk.path.get(walk.at) == Some(&shown))
            .or_else(|| {
                let kept = visits.kept.iter().map(|visit| visit.surface);
                let mut path: Vec<_> = kept.filter(|surface| *surface != shown).collect();
                path.push(shown);
                let at = path.len() - 1;
                Some(Walk { path, at })
            })
    }

    pub(crate) fn walk_on(&mut self, user: &str, walk: Walk) {
        if let Some(visits) = self.users.get_mut(user) {
            visits.walk = Some(walk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(surface: u64) -> Place {
        Place {
            workspace: WorkspaceId(1),
            tab: TabId(2),
            surface: SurfaceId(surface),
        }
    }

    fn older(history: &FocusHistory, user: &str, cursor: Option<u64>) -> Vec<u64> {
        history
            .before_the_last(user, cursor)
            .into_iter()
            .map(|visit| visit.surface.get())
            .collect()
    }

    #[test]
    fn a_pane_visited_again_is_kept_once_at_its_last_visit() {
        let mut history = FocusHistory::default();
        history.record("me", [1, 2, 2, 3, 1].map(place));
        assert_eq!(older(&history, "me", None), [3, 2]);
        assert_eq!(older(&history, "me", Some(3)), [2]);
        assert!(
            history.last_visit("me", SurfaceId(1)) > history.last_visit("me", SurfaceId(3)),
            "the last visit counts"
        );
        assert!(older(&history, "someone else", None).is_empty());
    }

    #[test]
    fn the_oldest_of_more_than_64_visits_goes() {
        let mut history = FocusHistory::default();
        history.record("me", (1..=65).map(place));
        let kept = older(&history, "me", None);
        assert_eq!(kept.len(), 63);
        assert_eq!((kept[0], kept[62]), (64, 2));
    }

    #[test]
    fn another_visit_ends_the_walk_of_the_key() {
        let mut history = FocusHistory::default();
        history.record("me", [1, 2, 3].map(place));
        let mut press = |way| {
            let shown = history.newest_first("me")[0];
            let mut walk = history.walk_from("me", shown).unwrap();
            let reached = walk.step(way);
            if let Some(surface) = reached {
                history.record("me", [place(surface.get())]);
                history.walk_on("me", walk);
            }
            reached.map(SurfaceId::get)
        };
        let (back, forward) = (Walked::Back, Walked::Forward);
        assert_eq!([back, back, back].map(&mut press), [Some(2), Some(1), None]);
        let there_and_back = [forward, back, forward, forward, forward];
        assert_eq!(
            there_and_back.map(&mut press),
            [Some(2), Some(1), Some(2), Some(3), None]
        );
        assert_eq!(press(back), Some(2));
        history.record("me", [place(2)]);
        let walk = |history: &FocusHistory| history.walk_from("me", SurfaceId(2)).unwrap();
        assert_eq!(walk(&history).step(forward), Some(SurfaceId(3)));
        history.record("me", [4, 2].map(place));
        assert_eq!(walk(&history).step(forward), None);
        assert_eq!(walk(&history).step(back), Some(SurfaceId(4)));
    }
}
