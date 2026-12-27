use std::fs::{File, TryLockError};
use std::path::Path;
use std::sync::OnceLock;

pub(crate) const ALLOW_MULTIPLE_ENV: &str = "PANEFLOW_ALLOW_MULTIPLE";

static HELD: OnceLock<File> = OnceLock::new();

#[derive(Debug)]
enum Claim {
    Claimed(File),
    HeldElsewhere,
    Unavailable(std::io::Error),
}

pub(crate) fn claim_or_exit() {
    if HELD.get().is_some()
        || multiple_instances_allowed(std::env::var(ALLOW_MULTIPLE_ENV).ok().as_deref())
    {
        return;
    }
    let Some(home) = paneflow_home::paneflow_home() else {
        return;
    };
    if let Some(refusal) = refusal(&home) {
        eprintln!("{refusal}");
        log::error!("instance guard: {refusal}");
        std::process::exit(1);
    }
}

fn refusal(home: &Path) -> Option<String> {
    let lock = paneflow_home::window_lock_path_in(home);
    match claim(&lock) {
        Claim::Claimed(file) => {
            let _ = HELD.set(file);
            None
        }
        Claim::HeldElsewhere => Some(refusal_message(home)),
        Claim::Unavailable(error) => {
            log::warn!(
                "instance guard: cannot take the window lock {} ({error})",
                lock.display()
            );
            None
        }
    }
}

fn refusal_message(home: &Path) -> String {
    format!(
        "paneflow: another Paneflow window is already open for {}.\n\
         Close the open window first, or set {ALLOW_MULTIPLE_ENV}=1 to override.",
        home.display()
    )
}

fn multiple_instances_allowed(value: Option<&str>) -> bool {
    value == Some("1")
}

fn claim(path: &Path) -> Claim {
    if let Some(parent) = path.parent()
        && let Err(error) = paneflow_home::create_private_dir_all(parent)
    {
        return Claim::Unavailable(error);
    }
    match open_lock(path).map(|file| (file.try_lock(), file)) {
        Ok((Ok(()), file)) => Claim::Claimed(file),
        Ok((Err(TryLockError::WouldBlock), _)) => Claim::HeldElsewhere,
        Ok((Err(TryLockError::Error(error)), _)) | Err(error) => Claim::Unavailable(error),
    }
}

#[cfg(unix)]
fn open_lock(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(not(unix))]
fn open_lock(path: &Path) -> std::io::Result<File> {
    paneflow_home::open_lock_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_window_lock_made_by_an_administrator_still_allows_one_window() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_window_lock_made_by_an_administrator_still_allows_one_window,
        )
        .unwrap()
        {
            return;
        }
        let home = tempfile::tempdir().expect("home");
        let lock = paneflow_home::window_lock_path_in(home.path());
        drop(claim(&lock));
        let _restored = crate::administrator_files::made_by_an_administrator(&lock);

        let first = claim(&lock);
        assert!(matches!(first, Claim::Claimed(_)), "{first:?}");
        let second = claim(&lock);
        assert!(matches!(second, Claim::HeldElsewhere), "{second:?}");
    }

    use std::time::{Duration, Instant};

    #[test]
    fn only_the_documented_value_allows_multiple_instances() {
        assert!(multiple_instances_allowed(Some("1")));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("yes"),
            Some(" 1"),
        ] {
            assert!(!multiple_instances_allowed(value), "{value:?}");
        }
    }

    #[test]
    fn two_launches_racing_for_the_window_lock_let_exactly_one_continue() {
        let home = tempfile::tempdir().expect("home");
        let lock = paneflow_home::window_lock_path_in(home.path());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let launches: Vec<_> = (0..2)
            .map(|_| {
                let lock = lock.clone();
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    claim(&lock)
                })
            })
            .collect();
        let claims: Vec<_> = launches
            .into_iter()
            .map(|launch| launch.join().expect("launch"))
            .collect();
        assert_eq!(
            claims
                .iter()
                .filter(|claim| matches!(claim, Claim::Claimed(_)))
                .count(),
            1,
            "{claims:?}"
        );
        assert_eq!(
            claims
                .iter()
                .filter(|claim| matches!(claim, Claim::HeldElsewhere))
                .count(),
            1,
            "{claims:?}"
        );
        drop(claims);
        let released_by = Instant::now() + Duration::from_secs(5);
        let reclaimed = loop {
            let claim = claim(&lock);
            if matches!(claim, Claim::Claimed(_)) || Instant::now() >= released_by {
                break claim;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            matches!(reclaimed, Claim::Claimed(_)),
            "an exited window never leaves a stale lock: {reclaimed:?}"
        );
    }

    #[test]
    fn a_held_lock_refuses_the_second_window_with_the_override_named() {
        let home = tempfile::tempdir().expect("home");
        let held = claim(&paneflow_home::window_lock_path_in(home.path()));
        assert!(matches!(held, Claim::Claimed(_)), "{held:?}");
        let refused = refusal(home.path()).expect("the second window is refused");
        assert!(
            refused.contains(&format!("{ALLOW_MULTIPLE_ENV}=1")),
            "{refused}"
        );
        assert!(
            refused.contains(&home.path().display().to_string()),
            "{refused}"
        );
        drop(held);
    }
}
