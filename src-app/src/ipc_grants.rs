use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use paneflow_api::grants::{GrantSet, GrantView, PaneGrant};
use paneflow_api::methods::grant::GRANT_CHANGED;
use paneflow_api::{Policy, Principal};
use serde_json::{Value, json};

use crate::app::ipc_handler::Admission;

const RETRY: Duration = Duration::from_secs(2);
const EVENT_SLICE: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct MirrorState {
    held: Option<GrantSet>,
    announced: u64,
}

#[derive(Debug, Default)]
pub(crate) struct GrantMirror {
    state: Mutex<MirrorState>,
}

struct MirrorSnapshot {
    grants: Vec<PaneGrant>,
    synced: bool,
}

impl GrantMirror {
    fn lock(&self) -> std::sync::MutexGuard<'_, MirrorState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn install(&self, set: GrantSet) {
        let mut state = self.lock();
        if state
            .held
            .as_ref()
            .is_some_and(|held| held.revision > set.revision)
        {
            return;
        }
        state.announced = state.announced.max(set.revision);
        state.held = Some(set);
    }

    fn announce(&self, revision: u64) {
        let mut state = self.lock();
        state.announced = state.announced.max(revision);
    }

    #[cfg(test)]
    fn held_revision(&self) -> u64 {
        self.lock().held.as_ref().map_or(0, |held| held.revision)
    }

    fn snapshot(&self) -> MirrorSnapshot {
        let state = self.lock();
        let held = state.held.as_ref().map_or(0, |held| held.revision);
        MirrorSnapshot {
            grants: state
                .held
                .as_ref()
                .map(|held| held.grants.clone())
                .unwrap_or_default(),
            synced: held >= state.announced,
        }
    }
}

pub(crate) struct WindowGrants {
    mirror: Arc<GrantMirror>,
    home: Option<PathBuf>,
}

const EVENTS_FOLLOW: &str = "events.follow";

fn read_set(endpoint: &Path) -> Option<GrantSet> {
    let listed =
        crate::control_link::request(endpoint, "grant.list", json!({}), EVENT_SLICE).ok()?;
    serde_json::from_value(listed).ok()
}

fn sync(mirror: &GrantMirror, endpoint: &Path) {
    match read_set(endpoint) {
        Some(set) => mirror.install(set),
        None => log::debug!("paneflow: cannot read the worker's grant set yet"),
    }
}

fn follow(mirror: &GrantMirror, endpoint: &Path) {
    loop {
        let stream = match crate::control_link::follow(endpoint, EVENTS_FOLLOW, json!({})) {
            Ok((_, stream)) => stream,
            Err(_) => {
                std::thread::sleep(RETRY);
                continue;
            }
        };
        sync(mirror, endpoint);
        loop {
            match stream.recv_timeout(EVENT_SLICE) {
                Ok(
                    crate::control_link::StreamFrame::Restarted(_)
                    | crate::control_link::StreamFrame::Resumed,
                ) => sync(mirror, endpoint),
                Ok(crate::control_link::StreamFrame::Frame(event))
                    if event["type"] == GRANT_CHANGED =>
                {
                    if let Some(revision) = event["data"]["revision"].as_u64() {
                        mirror.announce(revision);
                    }
                    sync(mirror, endpoint);
                }
                Ok(crate::control_link::StreamFrame::Frame(event)) if event["type"] == "end" => {
                    break;
                }
                Ok(
                    crate::control_link::StreamFrame::Frame(_)
                    | crate::control_link::StreamFrame::Disconnected,
                )
                | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(stream);
        std::thread::sleep(RETRY);
    }
}

static FOLLOWED_HOMES: Mutex<Vec<(PathBuf, Arc<GrantMirror>)>> = Mutex::new(Vec::new());

fn followed_mirror(home: &Path) -> Arc<GrantMirror> {
    let mut followed = FOLLOWED_HOMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((_, mirror)) = followed.iter().find(|(known, _)| known == home) {
        return Arc::clone(mirror);
    }
    let mirror = Arc::new(GrantMirror::default());
    let endpoint = paneflow_home::host_endpoint_path(home);
    let follower = Arc::clone(&mirror);
    match std::thread::Builder::new()
        .name("paneflow-grant-follow".into())
        .spawn(move || follow(&follower, &endpoint))
    {
        Ok(_) => followed.push((home.to_path_buf(), Arc::clone(&mirror))),
        Err(error) => log::warn!("paneflow: cannot follow the worker's grants: {error}"),
    }
    mirror
}

impl WindowGrants {
    pub(crate) fn start(home: Option<PathBuf>) -> Arc<Self> {
        let mirror = match home.as_deref() {
            Some(home) => followed_mirror(home),
            None => Arc::new(GrantMirror::default()),
        };
        Arc::new(Self { mirror, home })
    }

    #[cfg(test)]
    pub(crate) fn detached(mirror: Arc<GrantMirror>, home: Option<PathBuf>) -> Self {
        Self { mirror, home }
    }

    fn generation_of(&self, principal: &Principal, holds: bool) -> Option<u64> {
        let Principal::Pane { session, .. } = principal else {
            return None;
        };
        if !holds {
            return None;
        }
        paneflow_host::pane_grants::manifest_generation(self.home.as_deref()?, session)
    }

    pub(crate) fn admit(
        &self,
        principal: &Principal,
        method: &str,
        params: &mut Value,
        policy: &Policy,
    ) -> Admission {
        let snapshot = self.mirror.snapshot();
        let holds = matches!(principal, Principal::Pane { session, .. }
            if snapshot.grants.iter().any(|grant| grant.holder.session == *session));
        let generation = self.generation_of(principal, holds);
        let view = GrantView {
            grants: &snapshot.grants,
            now_ms: paneflow_host::manifest::now_ms(),
            generation,
            synced: snapshot.synced,
        };
        crate::app::ipc_handler::admit_with(principal, method, params, policy, &view)
    }
}

#[cfg(test)]
pub(crate) fn detached_grants() -> WindowGrants {
    WindowGrants::detached(Arc::new(GrantMirror::default()), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::grants::{GrantHolder, GrantOrigin, GrantScope, Right};
    use std::time::Instant;

    fn pane(session: &str, workspace: Option<&str>) -> Principal {
        Principal::Pane {
            session: session.to_string(),
            workspace: workspace.map(str::to_string),
        }
    }

    fn write_grant(session: &str, generation: u64) -> PaneGrant {
        PaneGrant {
            id: "g-1".into(),
            holder: GrantHolder {
                session: session.to_string(),
                generation,
                workspace: None,
            },
            rights: vec![Right::Write],
            scope: GrantScope::Workspace,
            expires_at_ms: None,
            delegated_from: None,
            origin: GrantOrigin::Prompt,
            granted_at_ms: 0,
        }
    }

    fn real_session(home: &Path) -> (paneflow_config::schema::SessionId, Option<String>) {
        let host = paneflow_host::host::SessionHost::open(
            home,
            Path::new("ipc-grants-test"),
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::new());
        let created = host
            .create(paneflow_host::host::CreateSession {
                shell: Some(shell.to_string()),
                args,
                workspace: Some(paneflow_config::schema::WorkspaceId::new()),
                cwd: Some(home.display().to_string()),
                ..Default::default()
            })
            .unwrap();
        let workspace = created.manifest.workspace.map(|w| w.to_string());
        let _ = host.request_shutdown(true);
        (created.manifest.session, workspace)
    }

    fn refusal_reason(admission: &Admission) -> Option<String> {
        match admission {
            Admission::Refused { data, .. } => data["reason"].as_str().map(str::to_string),
            Admission::Allowed(_) => None,
        }
    }

    #[test]
    fn a_window_mirror_is_stale_until_it_holds_the_announced_revision_and_keeps_the_newest() {
        let mirror = GrantMirror::default();
        assert!(mirror.snapshot().synced);
        mirror.announce(3);
        assert!(!mirror.snapshot().synced);
        mirror.install(GrantSet {
            revision: 3,
            grants: vec![write_grant("s-1", 1)],
        });
        let snapshot = mirror.snapshot();
        assert!(snapshot.synced);
        assert_eq!(snapshot.grants.len(), 1);
        mirror.install(GrantSet {
            revision: 2,
            grants: Vec::new(),
        });
        assert_eq!(mirror.held_revision(), 3);
        assert_eq!(mirror.snapshot().grants.len(), 1);
    }

    #[test]
    fn a_window_holding_an_older_set_refuses_a_request_that_needs_a_grant_and_answers_the_rest() {
        let mirror = Arc::new(GrantMirror::default());
        let grants = WindowGrants::detached(Arc::clone(&mirror), None);
        mirror.announce(5);
        let caller = pane("s-1", Some("w-1"));
        let refused = grants.admit(
            &caller,
            "surface.send_text",
            &mut json!({"text": "x"}),
            &Policy::default(),
        );
        assert_eq!(
            refusal_reason(&refused).as_deref(),
            Some("grants_unsynced"),
            "{refused:?}"
        );
        let Admission::Refused { code, message, .. } = refused else {
            panic!("refused");
        };
        assert_eq!(code, -32601);
        assert_eq!(message, "Grants are being synchronized; retry the call");
        let listed = grants.admit(&caller, "surface.list", &mut json!({}), &Policy::default());
        assert!(matches!(listed, Admission::Allowed(_)), "{listed:?}");
        mirror.install(GrantSet {
            revision: 5,
            grants: Vec::new(),
        });
        let closed = grants.admit(
            &caller,
            "surface.send_text",
            &mut json!({"text": "x"}),
            &Policy::default(),
        );
        let Admission::Allowed(gates) = closed else {
            panic!("a closed gate is decided on the app thread: {closed:?}");
        };
        assert!(!gates.scripting && !gates.stale_grants);
    }

    #[test]
    fn a_grant_file_left_in_the_home_has_no_say_in_what_a_window_admits() {
        let home = tempfile::tempdir().unwrap();
        let leftover = home.path().join("serve").join("grants.json");
        std::fs::create_dir_all(leftover.parent().unwrap()).unwrap();
        std::fs::write(&leftover, r#"{"revision": 7, "grants": []}"#).unwrap();
        let grants = WindowGrants::start(Some(home.path().to_path_buf()));
        let admitted = grants.admit(
            &pane("s-1", Some("w-1")),
            "surface.send_text",
            &mut json!({"text": "x"}),
            &Policy::default(),
        );
        let Admission::Allowed(gates) = admitted else {
            panic!(
                "a closed gate is decided on the app thread, not left to a grant file: {admitted:?}"
            );
        };
        assert!(!gates.scripting && !gates.stale_grants);
    }

    #[test]
    fn a_grant_of_the_pane_at_its_current_generation_opens_its_write_gate_in_the_window() {
        let home = tempfile::tempdir().unwrap();
        let (session, workspace) = real_session(home.path());
        let mirror = Arc::new(GrantMirror::default());
        let grants = WindowGrants::detached(Arc::clone(&mirror), Some(home.path().to_path_buf()));
        let caller = pane(session.as_str(), workspace.as_deref());
        for (generation, opens) in [(1, true), (2, false)] {
            mirror.install(GrantSet {
                revision: generation,
                grants: vec![write_grant(session.as_str(), generation)],
            });
            let admitted = grants.admit(
                &caller,
                "surface.send_text",
                &mut json!({"text": "x"}),
                &Policy::default(),
            );
            let Admission::Allowed(gates) = admitted else {
                panic!("admitted: {admitted:?}");
            };
            assert_eq!(gates.scripting, opens, "generation {generation}");
            assert!(!gates.reach);
        }
    }

    #[test]
    fn an_instance_write_grant_reaches_every_workspace_in_the_window_without_opening_a_spawn() {
        let home = tempfile::tempdir().unwrap();
        let (session, workspace) = real_session(home.path());
        let mirror = Arc::new(GrantMirror::default());
        let grants = WindowGrants::detached(Arc::clone(&mirror), Some(home.path().to_path_buf()));
        let caller = pane(session.as_str(), workspace.as_deref());
        let everywhere = |scope| {
            mirror.install(GrantSet {
                revision: 1,
                grants: vec![PaneGrant {
                    scope,
                    ..write_grant(session.as_str(), 1)
                }],
            });
            let admitted = grants.admit(
                &caller,
                "surface.send_text",
                &mut json!({"text": "x", "scope": "all"}),
                &Policy::default(),
            );
            let Admission::Allowed(gates) = admitted else {
                panic!("admitted: {admitted:?}");
            };
            assert!(gates.scripting && !gates.orchestration);
            gates.reach
        };
        assert!(!everywhere(GrantScope::Workspace));
        assert!(everywhere(GrantScope::Instance));
    }

    #[test]
    fn windows_beyond_the_worker_connection_cap_share_one_grant_follower_and_read_each_grant_change()
     {
        let home = tempfile::tempdir().unwrap();
        let running = crate::test_server::TestServer::start(home.path());
        let windows: Vec<Arc<WindowGrants>> = (0..paneflow_host::server::MAX_CONNECTIONS + 32)
            .map(|_| WindowGrants::start(Some(home.path().to_path_buf())))
            .collect();
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline
            && windows
                .iter()
                .any(|window| window.mirror.held_revision() == 0)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let answered = crate::test_server::call(
            &running.endpoint,
            "grant.list",
            json!({}),
            Duration::from_secs(30),
        );
        assert!(
            answered["revision"].is_u64(),
            "connection cap case: the server answers another client: {answered}"
        );
        let unsynced = windows
            .iter()
            .filter(|window| window.mirror.held_revision() == 0)
            .count();
        assert_eq!(
            unsynced, 0,
            "connection cap case: every window read the grant set"
        );

        let worker = running.worker().worker();
        let (_, change) = worker.pane_grants.create(
            paneflow_serve::pane_grants::NewGrant {
                holder: GrantHolder {
                    session: "s-1".into(),
                    generation: 1,
                    workspace: None,
                },
                rights: vec![Right::Write],
                scope: GrantScope::Workspace,
                expires_at_ms: None,
                delegated_from: None,
                origin: GrantOrigin::Prompt,
            },
            paneflow_host::manifest::now_ms(),
        );
        let revision = change.revision;
        worker.publish_grant_change(change);
        let deadline = Instant::now() + Duration::from_secs(60);
        while windows
            .iter()
            .any(|window| window.mirror.held_revision() < revision)
        {
            assert!(
                Instant::now() < deadline,
                "grant changed case: a window never read revision {revision}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            worker.events.follower_count(),
            1,
            "connection cap case: one follower serves every window of the process"
        );
        running.stop();
    }
}
