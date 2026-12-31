use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use paneflow_host::helpers::{HELPER_VERSION, prune_versioned_helper_dirs};

pub fn refresh(home: &Path, controller: &Path) {
    if let Err(error) = crate::extract::extract_home_helpers_in(home) {
        log::warn!("paneflow: AI hook extraction failed ({error:#})");
    }
    match crate::extract::remove_retired_bridge_in_home(home) {
        Ok(None) => {}
        Ok(Some(path)) => log::info!("paneflow: removed the retired bridge at {}", path.display()),
        Err(error) => log::warn!("paneflow: cannot remove the retired bridge ({error:#})"),
    }
    let recorded = paneflow_host::bootstrap::read_instance_record(home);
    prune_helpers(
        home,
        recorded
            .as_ref()
            .map_or(HELPER_VERSION, |identity| &identity.version),
    );
    #[cfg(unix)]
    link_commands(home, controller);
    #[cfg(windows)]
    let _ = controller;
}

pub fn prune_helpers(home: &Path, live_server_version: &str) {
    for removed in prune_versioned_helper_dirs(home, &[HELPER_VERSION, live_server_version]) {
        log::info!(
            "paneflow: removed the retired helper directory {}",
            removed.display()
        );
    }
}

pub fn link_commands(home: &Path, controller: &Path) {
    let tmux = tmux_in(home);
    if let Err(error) = replace_link(&tmux, controller, controller) {
        log::warn!(
            "paneflow: tmux-compat link {} failed ({error}); Claude Code teams cannot open panes",
            tmux.display()
        );
    }
    let open = paneflow_host::pages::program_in(home);
    if let Err(error) = replace_link(&open, controller, &tmux) {
        log::warn!(
            "paneflow: link {} failed ({error}); programs open pages on this machine",
            open.display()
        );
    }
}

fn tmux_in(home: &Path) -> PathBuf {
    use paneflow_host::tmux_compat::{SHIM_NAME, compat_dir_in};
    compat_dir_in(home).join(format!("{SHIM_NAME}{}", std::env::consts::EXE_SUFFIX))
}

fn folder_and_name(link: &Path) -> std::io::Result<(&Path, &OsStr)> {
    link.parent()
        .zip(link.file_name())
        .ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
}

#[cfg(windows)]
fn replace_link(link: &Path, controller: &Path, copied: &Path) -> std::io::Result<()> {
    let (dir, name) = folder_and_name(link)?;
    std::fs::create_dir_all(dir)?;
    let staging = tempfile::tempdir_in(dir)?;
    let next = staging.path().join(name);
    if std::os::windows::fs::symlink_file(controller, &next).is_err()
        && std::fs::hard_link(controller, &next).is_err()
        && std::fs::hard_link(copied, &next).is_err()
    {
        std::fs::copy(controller, &next)?;
    }
    std::fs::rename(next, link)
}

#[cfg(unix)]
fn replace_link(link: &Path, controller: &Path, _: &Path) -> std::io::Result<()> {
    let (dir, name) = folder_and_name(link)?;
    std::fs::create_dir_all(dir)?;
    if std::fs::read_link(link).is_ok_and(|current| current == controller) {
        return Ok(());
    }
    let staged = dir.join(format!(
        ".{}.{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&staged);
    std::os::unix::fs::symlink(controller, &staged)?;
    std::fs::rename(&staged, link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_service_refreshes_its_commands_after_an_update() {
        let home = tempfile::tempdir().unwrap();
        let open = paneflow_host::pages::program_in(home.path());
        for version in ["first", "second"] {
            let controller = home.path().join(version);
            std::fs::write(&controller, version).unwrap();
            link_commands(home.path(), &controller);
            for link in [&tmux_in(home.path()), &open] {
                assert_eq!(std::fs::read_to_string(link).unwrap(), version);
            }
        }
    }

    #[test]
    fn a_home_left_by_an_older_version_gets_the_helpers_of_this_one() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let hook = crate::extract::extract_home_helpers_in(home).unwrap();
        let current = std::fs::read(&hook).unwrap();
        std::fs::write(&hook, b"the hook of an older version").unwrap();
        let bridge = crate::paths::retired_bridge_path_in(home);
        std::fs::write(&bridge, b"retired bridge").unwrap();
        let versions = home.join("cache").join("bin");
        for version in ["0.1.0", HELPER_VERSION] {
            std::fs::create_dir_all(versions.join(version)).unwrap();
        }
        let controller = home.join("paneflow");

        refresh(home, &controller);

        assert_eq!(std::fs::read(&hook).unwrap(), current);
        assert!(!bridge.exists());
        assert!(!versions.join("0.1.0").exists());
        assert!(versions.join(HELPER_VERSION).is_dir());
        #[cfg(unix)]
        {
            let links = [tmux_in(home), paneflow_host::pages::program_in(home)];
            let lead_to = |program: &Path| {
                links
                    .iter()
                    .all(|link| std::fs::read_link(link).unwrap() == program)
            };
            assert!(lead_to(&controller));
            let moved = home.join("elsewhere/paneflow");
            refresh(home, &moved);
            assert!(lead_to(&moved));
        }
    }
}
