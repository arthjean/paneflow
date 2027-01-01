use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use paneflow_host::bootstrap::{LEGACY_HOST_EXECUTABLE_FILE_NAME, SERVER_EXECUTABLE_FILE_NAME};
use paneflow_host::helpers::{AI_HOOK_STEM, file_name};
use sha2::{Digest, Sha256};

use crate::protocol::executable_build_id;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LEASE: &str = "server.lock";
const SHIM: &str = "paneflow-shim";
const RETIRED: &str = ".retired-";
const ASIDE: &str = "copy";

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

pub fn published_at_ms(executable: &Path) -> Result<u64, String> {
    let lease = executable.with_file_name(LEASE);
    let modified = lease
        .metadata()
        .and_then(|metadata| metadata.modified())
        .map_err(at(&lease))?;
    Ok(modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |age| u64::try_from(age.as_millis()).unwrap_or(u64::MAX)))
}

fn is_published(
    target: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
) -> Result<bool, String> {
    let lease = target.join(LEASE);
    match lease.symlink_metadata() {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Err(format!("invalid server lock at {}", lease.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(at(&lease)(error)),
    }
    let helpers = target.join("bin");
    let expected = files
        .iter()
        .map(|(_, file, _)| target.join(file))
        .chain(aliases.iter().map(|alias| helpers.join(alias)));
    for path in expected {
        match path.symlink_metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(at(&path)(error)),
        }
    }
    Ok(true)
}

fn publish_files(
    root: &Path,
    target: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
) -> Result<(), String> {
    if is_published(target, files, aliases)? {
        return fill_or_check(target, files, aliases, false);
    }
    let lock = unused_copy(target).map_err(at(target))?;
    #[cfg(not(windows))]
    {
        if target.try_exists().map_err(at(target))? {
            retire(root, target, lock).map_err(at(target))?;
        }
        let stage = tempfile::tempdir_in(root).map_err(at(root))?;
        fill_or_check(stage.path(), files, aliases, true)?;
        fs::rename(stage.path(), target).map_err(at(target))
    }
    #[cfg(windows)]
    {
        let _ = root;
        keep_only_whole_files(target, files, aliases, lock)?;
        fill_or_check(target, files, aliases, true)
    }
}

#[cfg(windows)]
fn keep_only_whole_files(
    target: &Path,
    files: &[(PathBuf, PathBuf, String)],
    aliases: &[String],
    lock: Option<fs::File>,
) -> Result<(), String> {
    let helpers = target.join("bin");
    fs::create_dir_all(&helpers).map_err(at(&helpers))?;
    check_directory(target)?;
    check_directory(&helpers)?;
    let lease = target.join(LEASE);
    if lease.try_exists().map_err(at(&lease))? {
        fs::remove_file(&lease).map_err(at(&lease))?;
    }
    drop(lock);
    let shim = Path::new("bin").join(file_name(SHIM));
    let expected = |path: &Path| {
        let relative = path.strip_prefix(target).ok()?;
        let is_alias = aliases
            .iter()
            .any(|alias| relative == Path::new("bin").join(alias));
        let source = if is_alias { &shim } else { relative };
        files
            .iter()
            .find(|(_, file, _)| file == source)
            .map(|(_, _, hash)| hash)
    };
    for folder in [target, &helpers] {
        for entry in fs::read_dir(folder).map_err(at(folder))? {
            let path = entry.map_err(at(folder))?.path();
            if path == helpers {
                continue;
            }
            let is_whole = expected(&path)
                .is_some_and(|hash| fingerprint(&path).is_ok_and(|found| found == *hash));
            if is_whole {
                continue;
            }
            if path.symlink_metadata().map_err(at(&path))?.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            }
            .map_err(at(&path))?;
        }
    }
    Ok(())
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
        fs::create_dir_all(&helpers).map_err(at(&helpers))?;
    }
    check_directory(&helpers)?;
    for (source, relative, hash) in files {
        let path = dir.join(relative);
        if is_new && !path.try_exists().map_err(at(&path))? {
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
        if is_new && !alias.try_exists().map_err(at(&alias))? {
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
    let (active, lease) = hold_running_copy()?;
    prune_inactive(home, &active);
    Some(lease)
}

pub fn hold_running_copy() -> Option<(PathBuf, fs::File)> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let active = exe.parent()?;
    let lease = fs::File::open(active.join(LEASE)).ok()?;
    lease.try_lock_shared().ok()?;
    Some((active.to_path_buf(), lease))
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
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if active.file_name() == Some(&name) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let copy = entry.path();
        let removed = if name.to_str().is_some_and(|name| name.starts_with(RETIRED)) {
            finish(&copy)
        } else if is_a_copy(&copy) {
            match unused_copy(&copy) {
                Ok(lock) => retire(&root, &copy, lock),
                Err(_) => continue,
            }
        } else {
            continue;
        };
        if let Err(error) = removed {
            if error.kind() == ErrorKind::ExecutableFileBusy {
                log::info!("{} still runs a program and is kept", copy.display());
                continue;
            }
            log::warn!(
                "cannot retire {}: {}",
                copy.display(),
                paneflow_home::explained(&copy.join(LEASE), error)
            );
        }
    }
}

fn is_a_copy(path: &Path) -> bool {
    let is_named_as_one = path
        .file_name()
        .and_then(|name| name.to_str()?.rsplit_once('-'))
        .is_some_and(|(version, hash)| {
            version.starts_with(|c: char| c.is_ascii_digit())
                && hash.len() == 64
                && hash.bytes().all(|c| c.is_ascii_hexdigit())
        });
    let servers = [
        SERVER_EXECUTABLE_FILE_NAME,
        LEGACY_HOST_EXECUTABLE_FILE_NAME,
    ];
    let holds_only_what_is_left_of_one = || {
        fs::read_dir(path).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|entry| {
                    let name = entry.file_name();
                    name == "bin" || name == LEASE
                })
            })
        })
    };
    is_named_as_one
        && (servers.iter().any(|name| path.join(name).is_file())
            || holds_only_what_is_left_of_one())
}

fn unused_copy(copy: &Path) -> std::io::Result<Option<fs::File>> {
    match open_existing_lease(&copy.join(LEASE)) {
        Ok(lease) => {
            lease.try_lock()?;
            Ok(Some(lease))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn runs_a_program(copy: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    [copy, &copy.join("bin")]
        .into_iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .any(|path| {
            fs::File::options()
                .write(true)
                .open(path)
                .is_err_and(|error| error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
        })
}

#[cfg(windows)]
fn retire(root: &Path, copy: &Path, lock: Option<fs::File>) -> std::io::Result<()> {
    if runs_a_program(copy) {
        return Err(ErrorKind::ExecutableFileBusy.into());
    }
    drop(lock);
    let retired = tempfile::Builder::new().prefix(RETIRED).tempdir_in(root)?;
    let aside = retired.path().join(ASIDE);
    fs::rename(copy, &aside)?;
    let retired = retired.keep();
    if runs_a_program(&aside) {
        fs::rename(&aside, copy)?;
        fs::remove_dir(retired)?;
        return Err(ErrorKind::ExecutableFileBusy.into());
    }
    fs::remove_dir_all(retired)
}

#[cfg(windows)]
fn finish(retired: &Path) -> std::io::Result<()> {
    if runs_a_program(&retired.join(ASIDE)) {
        return Err(ErrorKind::ExecutableFileBusy.into());
    }
    fs::remove_dir_all(retired)
}

#[cfg(not(windows))]
fn retire(root: &Path, copy: &Path, lock: Option<fs::File>) -> std::io::Result<()> {
    let retired = tempfile::Builder::new().prefix(RETIRED).tempdir_in(root)?;
    fs::rename(copy, retired.path().join(ASIDE))?;
    drop(lock);
    finish(&retired.keep())
}

#[cfg(not(windows))]
fn finish(retired: &Path) -> std::io::Result<()> {
    fs::remove_dir_all(retired)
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

    #[cfg(windows)]
    #[test]
    fn a_copy_that_still_runs_without_its_lock_stays_whole() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        fs::copy(system.join("PING.EXE"), &host).unwrap();
        let old = publish(root, &host, root).unwrap();
        let whole = files_of(old.parent().unwrap());
        let mut running = Running(
            std::process::Command::new(&old)
                .args(["-n", "600", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        fs::write(&host, "changed").unwrap();
        let current = publish(root, &host, root).unwrap();
        let active = current.parent().unwrap().canonicalize().unwrap();
        prune_inactive(root, &active);
        let left = files_of(old.parent().unwrap());
        let still_runs = running.0.try_wait().unwrap().is_none();
        running.0.kill().unwrap();
        running.0.wait().unwrap();
        assert!(still_runs);
        assert_eq!(left, whole);
        fs::copy(system.join("PING.EXE"), &host).unwrap();
        assert_eq!(publish(root, &host, root).unwrap(), old);
        prune_inactive(root, &active);
        assert!(!old.exists());
    }

    #[cfg(windows)]
    struct Running(std::process::Child);

    #[cfg(windows)]
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn files_of(copy: &Path) -> Vec<PathBuf> {
        let listed = |folder: &Path| {
            fs::read_dir(folder)
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.is_file())
                .collect::<Vec<_>>()
        };
        let mut files = [listed(copy), listed(&copy.join("bin"))].concat();
        files.sort();
        files
    }

    #[test]
    fn a_copy_deleted_up_to_any_step_is_finished_by_a_cleanup_and_made_whole_by_a_publication() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let copy = publish(root, &host, root).unwrap();
        let dir = copy.parent().unwrap();
        let whole = files_of(dir);
        executable(&root.join(file_name(AI_HOOK_STEM)), true);
        let other = publish(root, &host, root).unwrap();
        let active = other.parent().unwrap().canonicalize().unwrap();
        for steps in 1..=whole.len() {
            for from_the_end in [false, true] {
                let damage = || {
                    executable(&root.join(file_name(AI_HOOK_STEM)), false);
                    assert_eq!(publish(root, &host, root).unwrap(), copy);
                    assert_eq!(files_of(dir), whole);
                    let mut order = whole.clone();
                    if from_the_end {
                        order.reverse();
                    }
                    for file in &order[..steps] {
                        fs::remove_file(file).unwrap();
                    }
                };
                damage();
                assert_eq!(publish(root, &host, root).unwrap(), copy);
                assert_eq!(files_of(dir), whole);
                damage();
                prune_inactive(root, &active);
                assert!(!dir.exists(), "{steps} deleted, {from_the_end}");
            }
        }
    }

    #[test]
    fn a_damaged_copy_in_use_is_neither_deleted_nor_taken_as_whole() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let copy = publish(root, &host, root).unwrap();
        let dir = copy.parent().unwrap();
        let lease = fs::File::open(dir.join(LEASE)).unwrap();
        lease.lock_shared().unwrap();
        fs::remove_file(dir.join("bin").join(file_name(AI_HOOK_STEM))).unwrap();
        let left = files_of(dir);
        assert!(publish(root, &host, root).is_err());
        prune_inactive(
            root,
            &root.join("server").canonicalize().unwrap().join("none"),
        );
        assert_eq!(files_of(dir), left);
    }

    #[test]
    fn a_cleanup_cut_after_it_set_a_copy_aside_is_finished_by_the_next() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let copy = publish(root, &host, root).unwrap();
        let aside = paneflow_home::server_dir_in(root).join(format!("{RETIRED}cut"));
        fs::create_dir_all(aside.join(ASIDE).join("bin")).unwrap();
        fs::write(aside.join(ASIDE).join("bin").join("left"), "left").unwrap();
        prune_inactive(root, &copy.parent().unwrap().canonicalize().unwrap());
        assert!(!aside.exists());
        assert!(copy.is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_that_runs_from_an_old_copy_never_breaks_the_return_to_it() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = package(root);
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let shim = root.join(shim_names().next().unwrap());
        fs::copy(system.join("PING.EXE"), &shim).unwrap();
        let old = publish(root, &host, root).unwrap();
        let dir = old.parent().unwrap();
        let whole = files_of(dir);
        let mut running = Running(
            std::process::Command::new(dir.join("bin").join(file_name(SHIM)))
                .args(["-n", "600", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        fs::write(&host, "changed").unwrap();
        let current = publish(root, &host, root).unwrap();
        let active = current.parent().unwrap().canonicalize().unwrap();
        for _ in 0..2 {
            prune_inactive(root, &active);
        }
        let after_the_cleanups = files_of(dir);
        executable(&host, false);
        let back = publish(root, &host, root);
        fs::remove_file(&old).unwrap();
        let after_an_older_cleanup = publish(root, &host, root);
        let made_whole = files_of(dir);
        let still_runs = running.0.try_wait().unwrap().is_none();
        running.0.kill().unwrap();
        running.0.wait().unwrap();
        assert!(still_runs);
        assert_eq!(after_the_cleanups, whole);
        assert_eq!(back.unwrap(), old);
        assert_eq!(after_an_older_cleanup.unwrap(), old);
        assert_eq!(made_whole, whole);
        prune_inactive(root, &active);
        assert!(!dir.exists());
        assert_eq!(
            fs::read_dir(paneflow_home::server_dir_in(root))
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().path().is_dir())
                .count(),
            1
        );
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
