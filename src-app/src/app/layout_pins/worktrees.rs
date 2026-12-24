use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::TestAppContext;

use super::Rig;
use crate::PaneFlowApp;
use crate::workspace::worktree::{ManagedWorktree, TeardownPolicy};

const PATIENCE: Duration = Duration::from_secs(60);
const HELD_FOR: Duration = Duration::from_millis(800);

struct Repo {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a repository directory");
        let root = dir.path().join("repo");
        paneflow_git::fixture::committed_repo(&root, &[("README.md", "init\n")]);
        Self { _dir: dir, root }
    }

    fn checkout(&self, branch: &str) -> PathBuf {
        paneflow_git::worktree::create_branch_checkout(&self.root, branch, None)
            .expect("a managed worktree")
            .path
    }

    fn managed(&self, path: &Path, branch: &str) -> ManagedWorktree {
        ManagedWorktree {
            path: path.to_path_buf(),
            repo_root: self.root.clone(),
            branch: branch.to_string(),
            teardown: TeardownPolicy::Auto,
        }
    }
}

fn listed(rig: &mut Rig<'_>) -> Vec<(String, PathBuf)> {
    let app = rig.app.clone();
    rig.cx.update(|_, cx| {
        let app = app.read(cx);
        app.managed_worktrees_snapshot()
            .into_iter()
            .filter_map(|(ws_id, wt)| {
                let ws = app.workspaces.iter().find(|ws| Some(ws.id) == ws_id)?;
                Some((ws.title.clone(), wt.path))
            })
            .collect()
    })
}

fn wait_until(rig: &mut Rig<'_>, what: &str, done: impl Fn(&mut Rig<'_>) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(rig) {
        assert!(
            Instant::now() < deadline,
            "{what} never happened, toasts {:?}",
            rig.toasts()
        );
        rig.act(|_, _, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn close(rig: &mut Rig<'_>, title: &str) {
    rig.act(|app: &mut PaneFlowApp, window, cx| {
        let idx = app
            .workspaces
            .iter()
            .position(|ws| ws.title == title)
            .expect("the workspace to close");
        app.remove_workspace(idx, 0, Some(window), cx);
    });
}

#[gpui::test]
fn pin_closing_a_workspace_keeps_the_worktree_a_tab_of_another_workspace_uses(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_a_workspace_keeps_the_worktree_a_tab_of_another_workspace_uses,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let repo = Repo::new();
    let shared = repo.checkout("feat/shared");
    let spare = repo.checkout("feat/spare");
    let alpha = rig.workspace("alpha");
    let beta = rig.workspace("beta");
    let managed = vec![
        repo.managed(&shared, "feat/shared"),
        repo.managed(&spare, "feat/spare"),
    ];
    let bound = shared.clone();
    rig.act(move |app, _, cx| {
        app.set_tab_worktree(alpha, 0, Some(bound.clone()), cx);
        app.set_tab_worktree(beta, 0, Some(bound), cx);
        app.workspaces[beta].managed_worktrees = managed;
    });

    close(&mut rig, "beta");
    wait_until(&mut rig, "the unused worktree is removed", |_| {
        !spare.exists()
    });

    assert!(
        shared.join("README.md").is_file(),
        "the worktree the tab of alpha uses is still on disk"
    );
}

#[gpui::test]
fn pin_opening_the_worktrees_settings_lists_the_snapshots_already_on_disk(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_opening_the_worktrees_settings_lists_the_snapshots_already_on_disk,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let repo = Repo::new();
    let dirty = repo.checkout("feat/dirty");
    std::fs::write(dirty.join("wip.txt"), "unsaved work\n").expect("a dirty file");
    paneflow_git::worktree::snapshot_and_remove(&repo.root, &dirty)
        .expect("the worktree is removed")
        .expect("its changes are snapshotted");
    let alpha = rig.workspace("alpha");
    let root = repo.root.clone();
    rig.act(move |app, _, _| {
        app.workspaces[alpha].cwd = root.display().to_string();
        app.workspaces[alpha].repo_root = Some(root);
    });
    assert!(
        rig.cx
            .update(|_, cx| rig.app.read(cx).worktree_snapshots().is_empty()),
        "nothing listed the repository yet"
    );

    rig.act(|app, window, cx| {
        app.open_settings_at(crate::SettingsSection::Worktrees, window, cx);
    });
    wait_until(&mut rig, "the snapshot is listed", |rig| {
        let app = rig.app.clone();
        rig.cx
            .update(|_, cx| app.read(cx).worktree_snapshots().len() == 1)
    });
}

#[gpui::test]
fn pin_closing_a_workspace_lets_its_sessions_end_before_removing_its_worktree(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_a_workspace_lets_its_sessions_end_before_removing_its_worktree,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let repo = Repo::new();
    let owned = repo.checkout("feat/owned");
    rig.workspace("alpha");
    let beta = rig.workspace("beta");
    let managed = vec![repo.managed(&owned, "feat/owned")];
    let bound = owned.clone();
    rig.act(move |app, _, cx| {
        app.set_tab_worktree(beta, 0, Some(bound), cx);
        app.workspaces[beta].managed_worktrees = managed;
    });
    rig.requests();

    close(&mut rig, "beta");
    wait_until(
        &mut rig,
        "the worktree of the closed workspace is removed",
        |_| !owned.exists(),
    );

    assert_eq!(
        rig.requests(),
        ["stop b"],
        "the session of beta was stopped"
    );
    assert!(listed(&mut rig).is_empty(), "nothing is left to list");
}

#[gpui::test]
fn pin_a_worktree_another_process_holds_while_its_workspace_closes_is_removed_once_released(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_worktree_another_process_holds_while_its_workspace_closes_is_removed_once_released,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let repo = Repo::new();
    let held = repo.checkout("feat/held");
    rig.workspace("alpha");
    let beta = rig.workspace("beta");
    let managed = vec![repo.managed(&held, "feat/held")];
    let bound = held.clone();
    rig.act(move |app, _, cx| {
        app.set_tab_worktree(beta, 0, Some(bound), cx);
        app.workspaces[beta].managed_worktrees = managed;
    });

    let holder = paneflow_git::fixture::hold_checkout_for(&held, HELD_FOR);
    close(&mut rig, "beta");
    wait_until(
        &mut rig,
        "the held worktree of the closed workspace is removed",
        |rig| !held.exists() && listed(rig).is_empty(),
    );
    drop(holder);

    let named = held.display().to_string();
    assert!(
        rig.toasts().iter().all(|toast| !toast.contains(&named)),
        "no worktree was reported kept"
    );
}

#[gpui::test]
fn pin_a_listed_worktree_another_process_holds_is_removed_by_hand_once_released(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_listed_worktree_another_process_holds_is_removed_by_hand_once_released,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let repo = Repo::new();
    let kept = repo.checkout("feat/held-kept");
    rig.workspace("alpha");
    let beta = rig.workspace("beta");
    let managed = vec![repo.managed(&kept, "feat/held-kept")];
    let bound = kept.clone();
    rig.act(move |app, _, cx| {
        app.cached_config.worktrees.auto_remove = Some(false);
        app.set_tab_worktree(beta, 0, Some(bound), cx);
        app.workspaces[beta].managed_worktrees = managed;
    });
    close(&mut rig, "beta");
    wait_until(&mut rig, "the kept worktree is listed by alpha", |rig| {
        listed(rig) == [("alpha".to_string(), kept.clone())]
    });

    let holder = paneflow_git::fixture::hold_checkout_for(&kept, HELD_FOR);
    let path = kept.clone();
    rig.act(move |app, _, cx| app.remove_managed_worktree(path, cx));
    wait_until(&mut rig, "the held worktree is removed by hand", |rig| {
        !kept.exists() && listed(rig).is_empty()
    });
    drop(holder);

    let named = kept.display().to_string();
    assert!(
        rig.toasts().iter().all(|toast| !toast.contains(&named)),
        "no removal error was shown"
    );
}

#[gpui::test]
fn pin_a_restricted_workspace_is_marked_until_two_clicks_trust_its_folder(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_restricted_workspace_is_marked_until_two_clicks_trust_its_folder,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the test's own home");
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let host =
        paneflow_host::SessionHost::open(&home, &endpoint, paneflow_host::HostTimings::default())
            .expect("a session host");
    let server = paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint)
        .expect("its server");
    let project = tempfile::tempdir().expect("a project folder");
    paneflow_home::record_sandboxed_folder(&home, project.path()).expect("a restricted folder");
    let restricted = || paneflow_home::sandboxed_folders_in(&home).expect("a readable list");
    let mut rig = Rig::mount_rendered(cx);
    let alpha = rig.workspace("alpha");
    let cwd = project.path().display().to_string();
    let id = rig.act(move |app, _, cx| {
        app.workspaces[alpha].cwd = cwd;
        cx.notify();
        app.workspaces[alpha].id
    });
    let mark: &'static str = Box::leak(format!("ws-restricted-{id}").into_boxed_str());
    wait_until(&mut rig, "the workspace is marked", |rig| {
        rig.cx.debug_bounds(mark).is_some()
    });

    rig.act(|app, window, cx| {
        app.open_settings_at(crate::SettingsSection::Worktrees, window, cx);
    });
    wait_until(&mut rig, "the folder is listed", |rig| {
        rig.cx.debug_bounds("restricted-folder-trust-0").is_some()
    });
    for already_asked in [false, true] {
        let app = rig.app.clone();
        let armed = rig
            .cx
            .update(|_, cx| app.read(cx).folder_trust_armed.is_some());
        assert_eq!(armed, already_asked);
        assert_eq!(restricted().len(), 1, "one click trusts nothing");
        let button = rig
            .cx
            .debug_bounds("restricted-folder-trust-0")
            .expect("the button");
        rig.cx
            .simulate_click(button.center(), gpui::Modifiers::none());
    }

    wait_until(&mut rig, "the folder is trusted", |_| {
        restricted().is_empty()
    });
    rig.act(|app, _, cx| app.close_settings(cx));
    wait_until(&mut rig, "the mark goes away", |rig| {
        rig.cx.debug_bounds(mark).is_none()
    });
    let _ = host.request_shutdown(true);
    server.stop().expect("the server stops");
}
