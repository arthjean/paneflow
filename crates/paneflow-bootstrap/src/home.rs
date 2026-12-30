use std::path::Path;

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
    link_tmux_shim(home, controller);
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

pub fn link_tmux_shim(home: &Path, controller: &Path) {
    if let Err(error) = replace_tmux_link(home, controller) {
        log::warn!(
            "paneflow: tmux-compat link in {} failed ({error}); Claude Code teams cannot open panes",
            paneflow_host::tmux_compat::compat_dir_in(home).display()
        );
    }
}

#[cfg(windows)]
fn replace_tmux_link(home: &Path, controller: &Path) -> std::io::Result<()> {
    let dir = paneflow_host::tmux_compat::compat_dir_in(home);
    std::fs::create_dir_all(&dir)?;
    let link = dir.join("tmux.exe");
    let staging = tempfile::tempdir_in(&dir)?;
    let next = staging.path().join("tmux.exe");
    if std::os::windows::fs::symlink_file(controller, &next).is_err()
        && std::fs::hard_link(controller, &next).is_err()
    {
        std::fs::copy(controller, &next)?;
    }
    std::fs::rename(next, link)
}

#[cfg(unix)]
fn replace_tmux_link(home: &Path, controller: &Path) -> std::io::Result<()> {
    use paneflow_host::tmux_compat::{SHIM_NAME, compat_dir_in};
    let dir = compat_dir_in(home);
    std::fs::create_dir_all(&dir)?;
    let link = dir.join(SHIM_NAME);
    if std::fs::read_link(&link).is_ok_and(|current| current == controller) {
        return Ok(());
    }
    let staged = dir.join(format!(".{SHIM_NAME}.{}", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    std::os::unix::fs::symlink(controller, &staged)?;
    std::fs::rename(&staged, &link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_service_refreshes_the_tmux_command_after_an_update() {
        let home = tempfile::tempdir().unwrap();
        let link = paneflow_host::tmux_compat::compat_dir_in(home.path()).join("tmux.exe");
        for version in ["first", "second"] {
            let controller = home.path().join(version);
            std::fs::write(&controller, version).unwrap();
            link_tmux_shim(home.path(), &controller);
            assert_eq!(std::fs::read_to_string(&link).unwrap(), version);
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
            let link = paneflow_host::tmux_compat::compat_dir_in(home).join("tmux");
            assert_eq!(std::fs::read_link(&link).unwrap(), controller);
            let moved = home.join("elsewhere/paneflow");
            refresh(home, &moved);
            assert_eq!(std::fs::read_link(&link).unwrap(), moved);
        }
    }
}
