use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use paneflow_host::SessionRow;
use paneflow_host::client::HostClient;
use paneflow_host::protocol::ClientHello;

const RECONCILE_INTERVAL: Duration = Duration::from_millis(500);

const PANES_CLIENT: &str = "paneflow-window-panes";

const REPOSITORY_RECHECK: Duration = Duration::from_secs(10);

const TRUST_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestrictedFolder {
    pub(crate) path: PathBuf,
    pub(crate) sandbox_open: bool,
}

static RESTRICTED: RwLock<Vec<RestrictedFolder>> = RwLock::new(Vec::new());

static WORKSPACES: RwLock<BTreeMap<String, Option<bool>>> = RwLock::new(BTreeMap::new());

pub(crate) fn restricted_folders() -> Vec<RestrictedFolder> {
    RESTRICTED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) fn is_restricted(workspace: &str) -> bool {
    let known = WORKSPACES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(workspace)
        .copied();
    if known.is_none() {
        WORKSPACES
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(workspace.to_string(), None);
    }
    known.flatten().unwrap_or_default()
}

pub(crate) fn trust(home: &Path, folder: &Path) -> Result<(), String> {
    let folder = folder.to_str().ok_or("its path is not UTF-8")?;
    crate::control_link::request(
        &paneflow_home::host_endpoint_path(home),
        paneflow_host::agent_write::METHOD_TRUST_FOLDER,
        serde_json::json!({ "folder": folder }),
        TRUST_DEADLINE,
    )
    .map(|_| ())
}

fn restrictions(folders: &[PathBuf], rows: &[SessionRow]) -> Vec<RestrictedFolder> {
    folders
        .iter()
        .map(|folder| RestrictedFolder {
            path: folder.clone(),
            sandbox_open: rows.iter().any(|row| {
                row.sandboxed
                    && row.live
                    && row
                        .sandbox_folder
                        .as_ref()
                        .is_none_or(|opened| paneflow_home::folders_overlap(folder, opened))
            }),
        })
        .collect()
}

fn remember_restrictions(found: Vec<RestrictedFolder>) -> bool {
    let mut known = RESTRICTED.write().unwrap_or_else(PoisonError::into_inner);
    let changed = *known != found;
    *known = found;
    changed
}

fn mark_workspaces(folders: &[PathBuf], recheck: bool) -> bool {
    let asked: Vec<String> = WORKSPACES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(_, known)| recheck || known.is_none())
        .map(|(workspace, _)| workspace.clone())
        .collect();
    let mut changed = false;
    for workspace in asked {
        let found = paneflow_git::hardening::is_restricted(Path::new(&workspace), folders);
        let known = WORKSPACES
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(workspace, Some(found));
        changed |= known.flatten().unwrap_or_default() != found;
    }
    changed
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SandboxRequest {
    pub(crate) profile: &'static str,
    pub(crate) folder: Option<String>,
}

impl SandboxRequest {
    pub(crate) fn of(launched: &paneflow_host::manifest::SessionManifest) -> Option<Self> {
        let launch = &launched.launch;
        launch.sandbox.then(|| Self {
            profile: paneflow_config::schema::ProfileSandbox {
                unix_scope: launch.sandbox_unix_scope,
            }
            .request_value(),
            folder: Some(launch.sandbox_folder.as_ref().map_or_else(
                || launched.cwd.clone(),
                |folder| folder.display().to_string(),
            )),
        })
    }
}

type SandboxRequests = std::collections::BTreeMap<String, SandboxRequest>;

static SANDBOXED: std::sync::RwLock<SandboxRequests> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn sandbox_request_of(session: &str) -> Option<SandboxRequest> {
    SANDBOXED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(session)
        .cloned()
}

fn remember_sandboxed(requests: SandboxRequests) {
    let mut known = SANDBOXED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *known != requests {
        *known = requests;
    }
}

pub(crate) fn unreadable_list_notice(home: &Path) -> Option<String> {
    let error = paneflow_home::sandboxed_folders_in(home).err()?;
    Some(format!(
        "{error}. Until then, sandboxed panes do not start and Paneflow's Git commands ignore the hooks of every repository. If you delete it, the folders of sandboxed panes you closed lose their protection"
    ))
}

pub(crate) fn start(wake: crate::app::wake::AppWake) {
    let Some(home) = paneflow_home::paneflow_home() else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("paneflow-sandbox-panes".into())
        .spawn(move || track_loop(&home, &wake));
    if let Err(error) = spawned {
        log::warn!("cannot start tracking the sandboxed panes: {error}");
    }
}

fn requests_in(rows: &[SessionRow]) -> SandboxRequests {
    rows.iter()
        .filter(|row| row.sandboxed)
        .map(|row| {
            let request = SandboxRequest {
                profile: paneflow_config::schema::ProfileSandbox {
                    unix_scope: row.sandbox_unix_scope,
                }
                .request_value(),
                folder: row
                    .sandbox_folder
                    .as_ref()
                    .map(|folder| folder.display().to_string()),
            };
            (row.session.to_string(), request)
        })
        .collect()
}

fn track_loop(home: &Path, wake: &crate::app::wake::AppWake) {
    let host = paneflow_home::host_endpoint_path(home);
    let mut client: Option<HostClient> = None;
    let mut rows = Vec::new();
    let mut checked: Option<(Instant, Vec<PathBuf>)> = None;
    loop {
        if client.is_none() {
            client = crate::control_link::client(&host, &ClientHello::control(PANES_CLIENT)).ok();
        }
        if let Some(connected) = client.as_mut() {
            match connected.list(None) {
                Ok(listed) => {
                    remember_sandboxed(requests_in(&listed));
                    rows = listed;
                }
                Err(error) => {
                    log::debug!("cannot list the sandboxed panes: {error}");
                    client = None;
                }
            }
        }
        if let Ok(folders) = paneflow_home::sandboxed_folders_in(home) {
            let recheck = checked.as_ref().is_none_or(|(at, known)| {
                *known != folders || (!folders.is_empty() && at.elapsed() > REPOSITORY_RECHECK)
            });
            let listed = remember_restrictions(restrictions(&folders, &rows));
            if mark_workspaces(&folders, recheck) || listed {
                wake.notify();
            }
            if recheck {
                checked = Some((Instant::now(), folders));
            }
        }
        std::thread::sleep(RECONCILE_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_says_which_list_it_cannot_read_and_what_stops_until_it_can() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(unreadable_list_notice(home.path()), None);
        let list = paneflow_home::sandboxed_folders_path_in(home.path());
        std::fs::write(&list, [0xff]).unwrap();

        let notice = unreadable_list_notice(home.path()).unwrap();

        for expected in [
            list.display().to_string().as_str(),
            "delete it",
            "sandboxed panes do not start",
            "restart the Paneflow server",
            "folders of sandboxed panes you closed lose their protection",
        ] {
            assert!(notice.contains(expected), "{expected}: {notice}");
        }
    }

    #[gpui::test]
    fn an_ended_sandboxed_pane_keeps_its_sandbox_in_the_tab_and_the_saved_layout(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        use paneflow_config::schema::{
            SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW,
        };

        let cx = cx.add_empty_window();
        let terminal = cx.new(|cx| crate::terminal::TerminalView::display_only_for_test(1, cx));
        let session = terminal.read_with(cx, |view, _| view.terminal.session_id.clone());
        let ended: SessionRow = serde_json::from_value(serde_json::json!({
            "session": session,
            "generation": 1,
            "cwd": "",
            "shell": "sh",
            "sandboxed": true,
            "sandbox_folder": "/work/app",
            "lifecycle": {"state": "exited", "code": 0},
            "reconnection": {"state": "exited", "code": 0},
            "live": false,
            "owned": false,
            "updated_at_ms": 0
        }))
        .unwrap();

        remember_sandboxed(requests_in(&[ended]));

        terminal.read_with(cx, |view, _| {
            assert_eq!(
                view.sandbox_request().as_deref(),
                Some(SANDBOX_REQUEST_PANEFLOW)
            );
            assert_eq!(
                view.persisted_env(),
                Some(std::collections::HashMap::from([
                    (
                        SANDBOX_REQUEST_ENV.to_string(),
                        SANDBOX_REQUEST_PANEFLOW.to_string()
                    ),
                    (SANDBOX_FOLDER_ENV.to_string(), "/work/app".to_string())
                ])),
                "a relaunch from the saved layout stays in the folder the pane had"
            );
        });
    }

    #[test]
    fn a_window_marks_a_restricted_workspace_until_the_user_trusts_its_folder() {
        let home = tempfile::Builder::new().prefix("pfp").tempdir().unwrap();
        let projects = tempfile::tempdir().unwrap();
        let restricted = projects.path().join("restricted");
        let other = projects.path().join("other");
        for folder in [&restricted, &other] {
            std::fs::create_dir(folder).unwrap();
        }
        paneflow_home::record_sandboxed_folder(home.path(), &restricted).unwrap();
        let folders = || paneflow_home::sandboxed_folders_in(home.path()).unwrap();
        let [workspace, beside] = [&restricted, &other].map(|path| path.display().to_string());
        assert!(!is_restricted(&workspace) && !is_restricted(&beside));
        assert!(mark_workspaces(&folders(), false));
        assert!(is_restricted(&workspace) && !is_restricted(&beside));

        let row = |folder: &Path, live: bool| -> SessionRow {
            serde_json::from_value(serde_json::json!({
                "session": paneflow_config::schema::SessionId::new(),
                "generation": 1,
                "cwd": "",
                "shell": "sh",
                "sandboxed": true,
                "sandbox_folder": folder,
                "lifecycle": {"state": "running"},
                "reconnection": {"state": "live"},
                "live": live,
                "owned": true,
                "updated_at_ms": 0
            }))
            .unwrap()
        };
        let opened = paneflow_git::repo::strip_verbatim_prefix(folders().remove(0));
        for (rows, open) in [
            (vec![row(&opened, true)], true),
            (vec![row(&opened.join("inside"), true)], true),
            (
                vec![
                    row(&opened, false),
                    row(projects.path().join("x").as_path(), true),
                ],
                false,
            ),
        ] {
            let found = restrictions(&folders(), &rows);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].sandbox_open, open, "{rows:?}");
        }

        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint).unwrap();
        trust(home.path(), &folders().remove(0)).unwrap();
        assert_eq!(folders(), Vec::<PathBuf>::new());
        assert!(mark_workspaces(&folders(), true));
        assert!(!is_restricted(&workspace));
        let _ = host.request_shutdown(true);
        server.stop().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_window_learns_which_panes_run_sandboxed_from_the_host_list() {
        let home = tempfile::Builder::new().prefix("pfp").tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            r#"{"shell_integration": false}"#,
        )
        .unwrap();
        let tools = tempfile::tempdir().unwrap();
        let helper = tools.path().join("paneflow-server");
        std::fs::write(
            &helper,
            "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        host.use_sandbox_helper(helper);
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let created = host.create(paneflow_host::CreateSession {
            cwd: Some(tools.path().display().to_string()),
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 60".into()],
            sandbox: true,
            sandbox_unix_scope: true,
            ..paneflow_host::CreateSession::default()
        });
        match created {
            Ok(summary) => {
                let session = summary.manifest.session.to_string();
                let mut client =
                    HostClient::connect(&endpoint, &ClientHello::control(PANES_CLIENT)).unwrap();
                let rows = requests_in(&client.list(None).unwrap());
                assert_eq!(
                    rows,
                    SandboxRequests::from([(
                        session.clone(),
                        SandboxRequest {
                            profile: paneflow_config::schema::SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE,
                            folder: Some(
                                tools.path().canonicalize().unwrap().display().to_string()
                            ),
                        }
                    )])
                );
                remember_sandboxed(rows);
                assert!(sandbox_request_of(&session).is_some());
            }
            Err(paneflow_host::HostError::SpawnFailed { reason, .. }) => {
                assert!(
                    std::env::var_os("PANEFLOW_SANDBOX_REQUIRED")
                        .is_none_or(|required| required != "1"),
                    "PANEFLOW_SANDBOX_REQUIRED=1 and the sandbox did not start: {reason}"
                );
                assert!(reason.contains("bwrap"), "{reason}");
                eprintln!(
                    "skipped the sandboxed pane check: bwrap could not start the sandbox here; PANEFLOW_SANDBOX_REQUIRED=1 makes this a failure"
                );
            }
            Err(other) => panic!("unexpected launch error: {other}"),
        }
        let _ = host.request_shutdown(true);
        server.stop().unwrap();
    }
}
