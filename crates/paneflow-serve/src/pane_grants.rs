use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

use paneflow_api::grants::{
    GrantHolder, GrantOrigin, GrantScope, GrantSet, MAX_GRANTS, MAX_GRANTS_PER_HOLDER, PaneGrant,
    Right,
};

#[derive(Debug, Default)]
struct StoreState {
    revision: u64,
    grants: Vec<PaneGrant>,
    spawned_by: BTreeMap<String, String>,
    revoked_profiles: Vec<(GrantHolder, GrantOrigin)>,
    issued: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub revision: u64,
    pub revoked: Vec<String>,
    pub set: GrantSet,
}

#[derive(Debug)]
pub struct PaneGrantStore {
    state: Mutex<StoreState>,
}

pub struct NewGrant {
    pub holder: GrantHolder,
    pub rights: Vec<Right>,
    pub scope: GrantScope,
    pub expires_at_ms: Option<u64>,
    pub delegated_from: Option<String>,
    pub origin: GrantOrigin,
}

fn descendants(grants: &[PaneGrant], roots: BTreeSet<String>) -> BTreeSet<String> {
    let mut gone = roots;
    loop {
        let before = gone.len();
        for grant in grants {
            if grant
                .delegated_from
                .as_ref()
                .is_some_and(|parent| gone.contains(parent))
            {
                gone.insert(grant.id.clone());
            }
        }
        if gone.len() == before {
            return gone;
        }
    }
}

impl StoreState {
    fn drop_with_delegations(&mut self, roots: BTreeSet<String>) -> Vec<String> {
        if roots.is_empty() {
            return Vec::new();
        }
        let gone = descendants(&self.grants, roots);
        let mut revoked = Vec::new();
        self.grants.retain(|grant| {
            let drop = gone.contains(&grant.id);
            if drop {
                revoked.push(grant.id.clone());
            }
            !drop
        });
        revoked
    }

    fn has_room_for(&self, holder: &GrantHolder) -> bool {
        self.grants.len() < MAX_GRANTS
            && self
                .grants
                .iter()
                .filter(|grant| grant.holder.session == holder.session)
                .count()
                < MAX_GRANTS_PER_HOLDER
    }

    fn set(&self) -> GrantSet {
        GrantSet {
            revision: self.revision,
            grants: self.grants.clone(),
        }
    }

    fn commit(&mut self, revoked: Vec<String>) -> Change {
        self.revision += 1;
        Change {
            revision: self.revision,
            revoked,
            set: self.set(),
        }
    }

    fn store(&mut self, grant: NewGrant, now_ms: u64) -> (PaneGrant, Change) {
        self.issued += 1;
        let created = PaneGrant {
            id: format!("g-{}-{}", self.revision + 1, self.issued),
            holder: grant.holder,
            rights: paneflow_api::grants::normalized_rights(&grant.rights),
            scope: grant.scope,
            expires_at_ms: grant.expires_at_ms,
            delegated_from: grant.delegated_from,
            origin: grant.origin,
            granted_at_ms: now_ms,
        };
        self.grants.push(created.clone());
        let change = self.commit(Vec::new());
        (created, change)
    }
}

impl PaneGrantStore {
    pub fn new(now_ms: u64) -> Self {
        Self {
            state: Mutex::new(StoreState {
                revision: now_ms,
                ..StoreState::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self) -> GrantSet {
        self.lock().set()
    }

    pub fn get(&self, id: &str) -> Option<PaneGrant> {
        self.lock()
            .grants
            .iter()
            .find(|grant| grant.id == id)
            .cloned()
    }

    pub fn has_room_for(&self, holder: &GrantHolder) -> bool {
        self.lock().has_room_for(holder)
    }

    pub fn issue(&self, grant: NewGrant, now_ms: u64) -> Option<(PaneGrant, Change)> {
        let mut state = self.lock();
        if !state.has_room_for(&grant.holder) {
            return None;
        }
        Some(state.store(grant, now_ms))
    }

    pub fn create(&self, grant: NewGrant, now_ms: u64) -> (PaneGrant, Change) {
        self.lock().store(grant, now_ms)
    }

    pub fn revoke(&self, id: &str) -> Option<Change> {
        let mut state = self.lock();
        if !state.grants.iter().any(|grant| grant.id == id) {
            return None;
        }
        let profile_grants: Vec<(GrantHolder, GrantOrigin)> = state
            .grants
            .iter()
            .filter(|grant| grant.id == id && matches!(grant.origin, GrantOrigin::Profile { .. }))
            .map(|grant| (grant.holder.clone(), grant.origin.clone()))
            .collect();
        state.revoked_profiles.extend(profile_grants);
        let revoked = state.drop_with_delegations(BTreeSet::from([id.to_string()]));
        Some(state.commit(revoked))
    }

    pub fn reconcile(
        &self,
        now_ms: u64,
        generation_of: impl Fn(&str) -> Option<u64>,
        wanted: Vec<NewGrant>,
    ) -> Option<Change> {
        let mut state = self.lock();
        let stale: BTreeSet<String> = state
            .grants
            .iter()
            .filter(|grant| {
                !grant.is_live_at(now_ms)
                    || generation_of(&grant.holder.session) != Some(grant.holder.generation)
            })
            .map(|grant| grant.id.clone())
            .collect();
        let revoked = state.drop_with_delegations(stale);
        let live_sessions: BTreeSet<String> = state
            .spawned_by
            .keys()
            .filter(|child| generation_of(child).is_some())
            .cloned()
            .collect();
        state
            .spawned_by
            .retain(|child, _| live_sessions.contains(child));
        state
            .revoked_profiles
            .retain(|(holder, _)| generation_of(&holder.session) == Some(holder.generation));
        let mut added = false;
        for grant in wanted {
            let rights = paneflow_api::grants::normalized_rights(&grant.rights);
            let declined = state
                .revoked_profiles
                .iter()
                .any(|(holder, origin)| *holder == grant.holder && *origin == grant.origin);
            let present = declined
                || state.grants.iter().any(|held| {
                    held.holder == grant.holder
                        && held.origin == grant.origin
                        && held.rights == rights
                        && held.scope == grant.scope
                });
            if present || !state.has_room_for(&grant.holder) {
                continue;
            }
            state.issued += 1;
            let id = format!("g-{}-{}", state.revision + 1, state.issued);
            state.grants.push(PaneGrant {
                id,
                holder: grant.holder,
                rights,
                scope: grant.scope,
                expires_at_ms: grant.expires_at_ms,
                delegated_from: grant.delegated_from,
                origin: grant.origin,
                granted_at_ms: now_ms,
            });
            added = true;
        }
        if revoked.is_empty() && !added {
            return None;
        }
        Some(state.commit(revoked))
    }

    pub fn record_spawn(&self, parent: &str, child: &str) {
        let mut state = self.lock();
        state
            .spawned_by
            .insert(child.to_string(), parent.to_string());
    }

    pub fn spawned_by(&self, child: &str) -> Option<String> {
        self.lock().spawned_by.get(child).cloned()
    }

    pub fn held_by(&self, session: &str, generation: Option<u64>, now_ms: u64) -> Vec<PaneGrant> {
        self.lock()
            .grants
            .iter()
            .filter(|grant| grant.is_held_by(session, generation) && grant.is_live_at(now_ms))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holder(session: &str, generation: u64) -> GrantHolder {
        GrantHolder {
            session: session.into(),
            generation,
            workspace: Some("w-1".into()),
        }
    }

    fn new_grant(session: &str, expires_at_ms: Option<u64>) -> NewGrant {
        NewGrant {
            holder: holder(session, 1),
            rights: vec![Right::Write],
            scope: GrantScope::Workspace,
            expires_at_ms,
            delegated_from: None,
            origin: GrantOrigin::Prompt,
        }
    }

    #[test]
    fn a_stored_grant_records_its_holder_rights_scope_expiry_and_parent() {
        let store = PaneGrantStore::new(10);
        let (parent, _) = store.create(new_grant("s-1", Some(500)), 10);
        let (child, change) = store.create(
            NewGrant {
                delegated_from: Some(parent.id.clone()),
                origin: GrantOrigin::Delegation,
                ..new_grant("s-2", Some(400))
            },
            20,
        );
        assert_eq!(child.holder, holder("s-2", 1));
        assert_eq!(child.rights, vec![Right::Write]);
        assert_eq!(child.scope, GrantScope::Workspace);
        assert_eq!(child.expires_at_ms, Some(400));
        assert_eq!(child.delegated_from.as_deref(), Some(parent.id.as_str()));
        assert_eq!(change.set.grants.len(), 2);
        let revoked = store.revoke(&parent.id).expect("revoked");
        assert_eq!(revoked.revoked, vec![parent.id, child.id]);
        assert!(store.set().grants.is_empty());
    }

    #[test]
    fn a_full_store_issues_no_grant_and_its_set_fits_one_control_message() {
        let store = PaneGrantStore::new(1_763_900_000_000);
        let sessions: Vec<String> = (0..MAX_GRANTS / MAX_GRANTS_PER_HOLDER + 1)
            .map(|_| paneflow_config::schema::SessionId::new().to_string())
            .collect();
        let workspace = paneflow_config::schema::WorkspaceId::new().to_string();
        let wanted = |session: &str, parent: Option<String>| NewGrant {
            holder: GrantHolder {
                session: session.to_string(),
                generation: u64::MAX,
                workspace: Some(workspace.clone()),
            },
            rights: Right::ALL.to_vec(),
            scope: GrantScope::Workspace,
            expires_at_ms: Some(u64::MAX),
            delegated_from: parent,
            origin: GrantOrigin::Profile {
                profile: "a-long-agent-profile-name".into(),
            },
        };
        let mut parent = None;
        for session in &sessions[..MAX_GRANTS / MAX_GRANTS_PER_HOLDER] {
            for _ in 0..MAX_GRANTS_PER_HOLDER {
                let (grant, _) = store
                    .issue(wanted(session, parent.clone()), u64::MAX)
                    .expect("room under both limits");
                parent = Some(grant.id);
            }
            assert!(store.issue(wanted(session, None), 0).is_none());
        }
        assert_eq!(store.set().grants.len(), MAX_GRANTS);
        let last = sessions.last().expect("a session");
        assert!(store.issue(wanted(last, None), 0).is_none());
        let reply = serde_json::to_vec(&serde_json::json!({
            "id": u64::MAX,
            "result": store.set(),
        }))
        .expect("a reply");
        assert!(
            reply.len() < paneflow_wire::ControlLimits::default().max_message_bytes,
            "{} bytes",
            reply.len()
        );
    }

    #[test]
    fn reconciling_drops_grants_of_ended_or_restarted_holders() {
        let store = PaneGrantStore::new(10);
        store.create(new_grant("s-ended", None), 10);
        store.create(new_grant("s-restarted", None), 10);
        let (kept, _) = store.create(new_grant("s-live", None), 10);
        let change = store
            .reconcile(
                20,
                |session| match session {
                    "s-live" => Some(1),
                    "s-restarted" => Some(2),
                    _ => None,
                },
                Vec::new(),
            )
            .expect("a change");
        assert_eq!(change.revoked.len(), 2);
        assert_eq!(change.set.grants, vec![kept]);
        assert!(store.reconcile(20, |_| Some(1), Vec::new()).is_none());
    }
}
