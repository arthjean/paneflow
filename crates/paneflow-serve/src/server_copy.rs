use std::fs;
#[cfg(windows)]
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use paneflow_host::bootstrap::{LEGACY_HOST_EXECUTABLE_FILE_NAME, SERVER_EXECUTABLE_FILE_NAME};
use paneflow_host::helpers::{AI_HOOK_STEM, file_name};
use sha2::{Digest, Sha256};

use crate::protocol::executable_build_id;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LEASE: &str = "server.lock";
const SHIM: &str = "paneflow-shim";

fn shim_names() -> impl Iterator<Item = String> {
    paneflow_agent_config::RUNTIMES
        .iter()
        .filter(|runtime| runtime.has_launch_shim())
        .filter_map(|runtime| runtime.detection.command_aliases.first())
        .map(|name| file_name(name))
}

fn at(path: &Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

fn check_directory(path: &Path) -> Result<(), String> {
    if !path.symlink_metadata().map_err(at(path))?.is_dir() {
        return Err(format!("{} is not a directory", path.display()));
    }
    Ok(())
}

fn fingerprint(path: &Path) -> Result<String, String> {
    let metadata = path.symlink_metadata().map_err(at(path))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(format!("{} is not a nonempty executable", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(format!("{} is not executable", path.display()));
        }
    }
    executable_build_id(path).map_err(at(path))
}

fn verify(path: &Path, expected: &str) -> Result<(), String> {
    if fingerprint(path)? != expected {
        return Err(format!("{} differs from the package", path.display()));
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(path)
            .output()
            .map_err(at(path))?;
        if !output.status.success() {
            return Err(format!(
                "invalid signature at {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    Ok(())
}

fn publication_lock(root: &Path) -> Result<fs::File, String> {
    let path = root.join("publish.lock");
    let file = paneflow_home::open_lock_file(&path).map_err(at(&path))?;
    file.lock().map_err(at(&path))?;
    Ok(file)
}

pub fn publish(home: &Path, executable: &Path, helpers: &Path) -> Result<PathBuf, String> {
    let shim = helpers.join(
        shim_names()
            .next()
            .ok_or("missing launch shim in the runtime catalog")?,
    );
    let bin = Path::new("bin");
    let mut sources = vec![
        (
            executable.to_path_buf(),
            PathBuf::from(SERVER_EXECUTABLE_FILE_NAME),
        ),
        (
            helpers.join(file_name(AI_HOOK_STEM)),
            bin.join(file_name(AI_HOOK_STEM)),
        ),
        (
            helpers.join(file_name("paneflow-resume")),
            bin.join(file_name("paneflow-resume")),
        ),
        (shim, bin.join(file_name(SHIM))),
    ];
    let provider = file_name("paneflow-net-tailscale");
    let source = executable.with_file_name(&provider);
    if source.try_exists().map_err(at(&source))? {
        sources.push((source, bin.join(provider)));
    }
    let mut files = Vec::new();
    let mut digest = Sha256::new();
    for (source, relative) in sources {
        let hash = fingerprint(&source)?;
        digest.update(hash.as_bytes());
        files.push((source, relative, hash));
    }
    let aliases: Vec<_> = shim_names().collect();
    for alias in &aliases {
        digest.update(alias.as_bytes());
        digest.update([0]);
    }
    let root = paneflow_home::server_dir_in(home);
    fs::create_dir_all(&root).map_err(at(&root))?;
    check_directory(&root)?;
    let _publication = publication_lock(&root)?;
    let target =
        paneflow_home::server_build_dir_in(home, VERSION, &format!("{:x}", digest.finalize()));
    publish_files(&root, &target, &files, &aliases)?;
    Ok(target.join(SERVER_EXECUTABLE_FILE_NAME))
}

#[cfg(not(windows))]
fn publish_files(
    root: &Path,
    target: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
) -> Result<(), String> {
    if target.try_exists().map_err(at(target))? {
        fill_or_check(target, files, aliases, false)?;
        let lease = target.join(LEASE);
        if !lease.symlink_metadata().map_err(at(&lease))?.is_file() {
            return Err(format!("invalid server lock at {}", lease.display()));
        }
        return Ok(());
    }
    let stage = tempfile::tempdir_in(root).map_err(at(root))?;
    fill_or_check(stage.path(), files, aliases, true)?;
    fs::rename(stage.path(), target).map_err(at(target))
}

#[cfg(windows)]
fn publish_files(
    _: &Path,
    target: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
) -> Result<(), String> {
    let is_new = !is_published(target)?;
    if is_new {
        make_room_for(target)?;
    }
    let checked = fill_or_check(target, files, aliases, is_new);
    if is_new && checked.is_err() {
        let _ = fs::remove_dir_all(target);
    }
    checked
}

#[cfg(windows)]
fn is_published(target: &Path) -> Result<bool, String> {
    let lease = target.join(LEASE);
    match lease.symlink_metadata() {
        Ok(found) if found.is_file() => Ok(true),
        Ok(_) => Err(format!("invalid server lock at {}", lease.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(at(&lease)(error)),
    }
}

#[cfg(windows)]
fn make_room_for(target: &Path) -> Result<(), String> {
    match target.symlink_metadata() {
        Ok(_) => {
            check_directory(target)?;
            fs::remove_dir_all(target).map_err(at(target))?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(at(target)(error)),
    }
    fs::create_dir(target).map_err(at(target))
}

fn fill_or_check(
    dir: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
    is_new: bool,
) -> Result<(), String> {
    check_directory(dir)?;
    let helpers = dir.join("bin");
    if is_new {
        fs::create_dir(&helpers).map_err(at(&helpers))?;
    }
    check_directory(&helpers)?;
    for (source, relative, hash) in files {
        let path = dir.join(relative);
        if is_new {
            fs::copy(source, &path).map_err(at(&path))?;
            #[cfg(all(test, windows))]
            tests::copy_made(&path);
        }
        verify(&path, hash)?;
    }
    let shim = helpers.join(file_name(SHIM));
    let shim_hash = fingerprint(&shim)?;
    for name in aliases {
        let alias = helpers.join(name);
        if is_new {
            fs::hard_link(&shim, &alias)
                .or_else(|_| fs::copy(&shim, &alias).map(|_| ()))
                .map_err(at(&alias))?;
        }
        if fingerprint(&alias)? != shim_hash {
            return Err(format!(
                "{} differs from {}",
                alias.display(),
                shim.display()
            ));
        }
    }
    let packaged = files.iter().filter(|(_, file, _)| file.starts_with("bin"));
    if fs::read_dir(&helpers).map_err(at(&helpers))?.count() != aliases.len() + packaged.count() {
        return Err(format!("unexpected files in {}", helpers.display()));
    }
    if is_new {
        let lease = dir.join(LEASE);
        fs::File::create_new(&lease).map_err(at(&lease))?;
    }
    Ok(())
}

pub(crate) fn running_build_id(home: &Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let active = exe.parent()?;
    let id = active
        .file_name()?
        .to_str()?
        .strip_prefix(concat!(env!("CARGO_PKG_VERSION"), "-"))?;
    if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let copy =
        paneflow_home::server_build_dir_in(home, VERSION, id).join(SERVER_EXECUTABLE_FILE_NAME);
    (copy.canonicalize().ok()? == exe).then(|| id.to_owned())
}

pub fn retain_running_copy(home: &Path) -> Option<fs::File> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let active = exe.parent()?;
    let lease = fs::File::open(active.join(LEASE)).ok()?;
    lease.try_lock_shared().ok()?;
    prune_inactive(home, active);
    Some(lease)
}

fn open_existing_lease(path: &Path) -> std::io::Result<fs::File> {
    if cfg!(windows) {
        fs::File::open(path)
    } else {
        fs::File::options().read(true).write(true).open(path)
    }
}

fn prune_inactive(home: &Path, active: &Path) {
    let root = paneflow_home::server_dir_in(home);
    if check_directory(&root).is_err() || active.parent() != root.canonicalize().ok().as_deref() {
        return;
    }
    let Ok(_publication) = publication_lock(&root) else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((version, hash)) = name.to_str().and_then(|name| name.rsplit_once('-')) else {
            continue;
        };
        if active.file_name() == Some(&name)
            || !version.starts_with(|c: char| c.is_ascii_digit())
            || hash.len() != 64
            || !hash.bytes().all(|c| c.is_ascii_hexdigit())
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            || ![
                SERVER_EXECUTABLE_FILE_NAME,
                LEGACY_HOST_EXECUTABLE_FILE_NAME,
            ]
            .iter()
            .any(|name| entry.path().join(name).is_file())
        {
            continue;
        }
        let lease = entry.path().join(LEASE);
        let Ok(lock) = open_existing_lease(&lease) else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        if let Err(error) = fs::remove_dir_all(entry.path()) {
            drop(lock);
            log::warn!(
                "cannot retire {}: {}",
                entry.path().display(),
                paneflow_home::explained(&lease, error)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_copy_whose_lock_an_administrator_made_is_retired() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_copy_whose_lock_an_administrator_made_is_retired,
        )
        .unwrap()
        {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let old = publish(root, &host, root).unwrap();
        let lease = old.parent().unwrap().join(LEASE);
        let _restored = crate::administrator_files::made_by_an_administrator(&lease);
        executable(&root.join(file_name(AI_HOOK_STEM)), true);
        let current = publish(root, &host, root).unwrap();
        prune_inactive(root, &current.parent().unwrap().canonicalize().unwrap());
        assert!(!old.exists());
        assert!(current.is_file());
    }

    fn executable(path: &Path, updated: bool) {
        #[cfg(target_os = "macos")]
        fs::copy(if updated { "/bin/echo" } else { "/bin/cat" }, path).unwrap();
        #[cfg(not(target_os = "macos"))]
        fs::write(path, if updated { "changed" } else { "current" }).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn package(root: &Path) -> PathBuf {
        let host = root.join(SERVER_EXECUTABLE_FILE_NAME);
        executable(&host, false);
        executable(&root.join(file_name(AI_HOOK_STEM)), false);
        executable(&root.join(file_name("paneflow-resume")), false);
        executable(&root.join(shim_names().next().unwrap()), false);
        host
    }

    #[test]
    fn concurrent_publishers_reuse_one_verified_copy_and_reject_a_changed_alias() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let prepare = || publish(root, &host, root).unwrap();
        let copy = std::thread::scope(|scope| {
            let other = scope.spawn(prepare);
            let copy = prepare();
            assert_eq!(copy, other.join().unwrap());
            copy
        });
        let dir = copy.parent().unwrap();
        let alias = dir.join("bin").join(shim_names().next().unwrap());
        assert_eq!(
            fingerprint(&alias).unwrap(),
            fingerprint(&dir.join("bin").join(file_name(SHIM))).unwrap()
        );
        let marker = dir.join("reuse");
        fs::write(&marker, b"").unwrap();
        assert_eq!(prepare(), copy);
        assert!(marker.exists());
        fs::remove_file(&alias).unwrap();
        fs::write(&alias, b"bad").unwrap();
        assert!(
            publish(root, &host, root)
                .unwrap_err()
                .contains(&alias.display().to_string())
        );
    }

    #[cfg(windows)]
    type CopyObserver = Box<dyn FnOnce(&Path)>;

    #[cfg(windows)]
    thread_local! {
        static OBSERVE_COPY: std::cell::RefCell<Option<CopyObserver>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(windows)]
    pub(super) fn copy_made(path: &Path) {
        if let Some(observe) = OBSERVE_COPY.take() {
            observe(path);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_program_that_reads_each_new_file_never_stops_a_publication() {
        use std::cell::RefCell;
        use std::os::windows::fs::OpenOptionsExt as _;
        use std::rc::Rc;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let held = Rc::new(RefCell::new(None));
        let observer = Rc::clone(&held);
        OBSERVE_COPY.set(Some(Box::new(move |path| {
            assert_eq!(path.file_name().unwrap(), SERVER_EXECUTABLE_FILE_NAME);
            let file = fs::File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(path)
                .unwrap();
            *observer.borrow_mut() = Some(file);
        })));
        let copy = publish(root, &host, root).unwrap();
        assert!(held.borrow().is_some(), "nothing read the new copy");
        assert_eq!(fs::read(copy).unwrap(), fs::read(host).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_whose_publication_was_interrupted_is_published_again() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let copy = publish(root, &host, root).unwrap();
        let dir = copy.parent().unwrap();
        fs::remove_file(dir.join(LEASE)).unwrap();
        fs::remove_file(&copy).unwrap();
        fs::write(&copy, b"cut").unwrap();
        fs::remove_file(dir.join("bin").join(file_name(AI_HOOK_STEM))).unwrap();
        assert_eq!(publish(root, &host, root).unwrap(), copy);
        assert_eq!(fingerprint(&copy).unwrap(), fingerprint(&host).unwrap());
        assert!(dir.join(LEASE).is_file());
    }

    #[test]
    fn a_helper_only_update_retains_a_locked_copy_until_a_later_start() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let old = publish(root, &host, root).unwrap();
        let lease = fs::File::open(old.parent().unwrap().join(LEASE)).unwrap();
        lease.lock_shared().unwrap();
        executable(&root.join(file_name(AI_HOOK_STEM)), true);
        let current = publish(root, &host, root).unwrap();
        assert_ne!(old, current);
        let active = current.parent().unwrap().canonicalize().unwrap();
        prune_inactive(root, &active);
        assert!(old.is_file());
        drop(lease);
        prune_inactive(root, &active);
        assert!(!old.exists());
        assert!(current.is_file());
    }

    #[test]
    fn the_copy_runs_paneflow_server_and_retires_inactive_copies_of_either_name() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let current = publish(root, &host, root).unwrap();
        assert_eq!(
            current.file_name().unwrap(),
            format!("paneflow-server{}", std::env::consts::EXE_SUFFIX).as_str()
        );
        let retired = |id: char, name: &str| {
            let dir = paneflow_home::server_build_dir_in(root, "0.1.0", &id.to_string().repeat(64));
            fs::create_dir(&dir).unwrap();
            executable(&dir.join(name), false);
            fs::write(dir.join(LEASE), b"").unwrap();
            dir
        };
        let legacy = retired('1', LEGACY_HOST_EXECUTABLE_FILE_NAME);
        let previous = retired('2', SERVER_EXECUTABLE_FILE_NAME);
        let running = retired('3', LEGACY_HOST_EXECUTABLE_FILE_NAME);
        let foreign = retired('4', "other");
        let lease = fs::File::open(running.join(LEASE)).unwrap();
        lease.lock_shared().unwrap();
        prune_inactive(root, &current.parent().unwrap().canonicalize().unwrap());
        assert!(!legacy.exists());
        assert!(!previous.exists());
        assert!(running.join(LEGACY_HOST_EXECUTABLE_FILE_NAME).is_file());
        assert!(foreign.exists());
        assert!(current.is_file());
    }

    #[test]
    fn failed_publication_names_the_path_and_starts_nothing() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let server = paneflow_home::server_dir_in(root);
        fs::write(&server, b"occupied").unwrap();
        let error = paneflow_host::bootstrap::ensure_host_with(
            root,
            "copy-test",
            paneflow_host::HostLifetime::EndsWithCaller,
            || publish(root, &host, root).map_err(paneflow_host::BootstrapError::Prepare),
        )
        .unwrap_err();
        assert!(matches!(error, paneflow_host::BootstrapError::Prepare(_)));
        assert!(error.to_string().contains(&server.display().to_string()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn invalid_code_signature_prevents_publication() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        fs::write(&host, b"not a signed binary").unwrap();
        let error = publish(root, &host, root).unwrap_err();
        assert!(error.contains("invalid signature"));
        assert!(error.contains(SERVER_EXECUTABLE_FILE_NAME));
    }
}
