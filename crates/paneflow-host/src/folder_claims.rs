use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_home::{ClaimError, Claimant, FolderClaim, FolderPlace};
use paneflow_process::NoNetworkShares;

pub(crate) fn claim_folders(
    home: &Path,
    claimant: Claimant<'_>,
    folders: &[PathBuf],
    patience: Duration,
) -> Result<FolderClaim, ClaimError> {
    paneflow_home::claim_folders_placed_by(place_of, home, claimant, folders, patience)
}

pub(crate) fn folders_overlap(one: &Path, other: &Path) -> bool {
    let (one, other) = (place_of(one), place_of(other));
    one.holds(&other) || other.holds(&one)
}

fn place_of(folder: &Path) -> FolderPlace {
    let _refused = NoNetworkShares::on_this_thread()
        .inspect_err(|error| {
            log::error!("paneflow-host: it keeps its access to network shares: {error}");
        })
        .ok();
    FolderPlace::of(folder)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use paneflow_git::fixture::WatchedShare;

    type Claiming = fn(&Path, &Path);

    const PANE: Claimant<'_> = Claimant::SandboxedPane {
        session: "s-1",
        folder_sid: None,
    };

    const CLAIMS: [(&str, Claimant<'_>, Claiming); 2] = [
        (
            "a pane that starts reads the folders of an action",
            Claimant::GitAction,
            |home, folder| {
                let plan = crate::sandbox::SandboxPlan::new(home, "s-2", folder, []);
                drop(plan.claim_for_a_test(folder).unwrap());
            },
        ),
        (
            "a folder that is trusted reads the folders of the panes",
            PANE,
            |home, folder| {
                let endpoint = paneflow_home::host_endpoint_path(home);
                let host = crate::host::SessionHost::open(
                    home,
                    &endpoint,
                    crate::timings::HostTimings::default(),
                )
                .unwrap();
                host.trust_folder(folder).unwrap();
                let _ = host.request_shutdown(true);
            },
        ),
    ];

    #[test]
    fn a_claimed_folder_swapped_for_a_link_to_a_share_is_never_visited() {
        let share = WatchedShare::with_child("claimed");
        if !share.this_computer_serves_it() {
            eprintln!("skipped: this computer does not serve its own shares");
            return;
        }
        let on_the_share = PathBuf::from(share.path().replace('/', r"\"));
        let mut visited = Vec::new();
        for (what, holder, act) in CLAIMS {
            let root = tempfile::tempdir().unwrap();
            let [home, inner, other] = ["home", "pane/inner", "other"].map(|name| {
                let folder = root.path().join(name);
                std::fs::create_dir_all(&folder).unwrap();
                folder
            });
            paneflow_home::record_sandboxed_folder(&home, &other).unwrap();
            let claimed = inner.join("claimed");
            std::fs::create_dir(&claimed).unwrap();
            let held = claim_folders(&home, holder, &[claimed], Duration::ZERO).unwrap();
            std::fs::remove_dir_all(&inner).unwrap();
            std::os::windows::fs::symlink_dir(on_the_share.parent().unwrap(), &inner).unwrap();

            let visits = share.visits_during(|| act(&home, &other));

            if visits > 0 {
                visited.push((what, visits));
            }
            drop(held);
        }
        assert_eq!(visited, []);
    }
}
