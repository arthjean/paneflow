use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub type Env = Arc<[(String, String)]>;

const REAL_PATH_PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Root {
    named: PathBuf,
    real: Arc<RealPath>,
    env: Env,
}

type DirectoryEnvs = Vec<Root>;

#[cfg(not(any(test, feature = "test-support")))]
fn with_directory_envs<R>(f: impl FnOnce(&mut DirectoryEnvs) -> R) -> R {
    static DIRECTORY_ENVS: Mutex<DirectoryEnvs> = Mutex::new(Vec::new());
    f(&mut lock(&DIRECTORY_ENVS))
}

#[cfg(any(test, feature = "test-support"))]
fn with_directory_envs<R>(f: impl FnOnce(&mut DirectoryEnvs) -> R) -> R {
    thread_local! {
        static DIRECTORY_ENVS: std::cell::RefCell<DirectoryEnvs> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    DIRECTORY_ENVS.with(|envs| f(&mut envs.borrow_mut()))
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Running,
    Answered,
    Failed,
}

struct Known {
    search: Search,
    real: Option<PathBuf>,
}

struct RealPath {
    known: Mutex<Known>,
    is_over: Condvar,
    patient_until: Instant,
}

impl RealPath {
    fn to_search(earlier: Option<&Self>) -> Arc<Self> {
        let (has_failed, last_known) = earlier.map_or((false, None), |earlier| {
            let known = lock(&earlier.known);
            (known.search == Search::Failed, known.real.clone())
        });
        let patience = if has_failed {
            Duration::ZERO
        } else {
            REAL_PATH_PATIENCE
        };
        Arc::new(Self {
            known: Mutex::new(Known {
                search: Search::Running,
                real: last_known,
            }),
            is_over: Condvar::new(),
            patient_until: Instant::now() + patience,
        })
    }

    fn finish(&self, found: Option<PathBuf>) {
        let mut known = lock(&self.known);
        if found.is_some() {
            known.search = Search::Answered;
            known.real = found;
        } else {
            known.search = Search::Failed;
        }
        self.is_over.notify_all();
    }

    fn is_running(&self) -> bool {
        lock(&self.known).search == Search::Running
    }

    fn known_with_patience(&self) -> Option<PathBuf> {
        let patience = self.patient_until.saturating_duration_since(Instant::now());
        let (known, _) = self
            .is_over
            .wait_timeout_while(lock(&self.known), patience, |known| {
                known.search == Search::Running
            })
            .unwrap_or_else(PoisonError::into_inner);
        known.real.clone()
    }
}

fn in_the_background(real: &Arc<RealPath>, search: impl FnOnce() + Send + 'static) {
    let started = std::thread::Builder::new()
        .name("paneflow-git-real-path".into())
        .spawn(search);
    if let Err(error) = started {
        log::warn!("git: the real path of a workspace folder stays unknown: {error}");
        real.finish(None);
    }
}

fn search_each(
    roots: Vec<(PathBuf, Arc<RealPath>)>,
    resolve: impl Fn(&Path) -> Option<PathBuf> + Clone + Send + 'static,
) {
    for (named, real) in roots {
        let (found, resolve) = (Arc::clone(&real), resolve.clone());
        in_the_background(&real, move || found.finish(resolve(&named)));
    }
}

fn real_path(named: &Path) -> Option<PathBuf> {
    crate::pointers::canonical(named)
        .map(crate::repo::strip_verbatim_prefix)
        .ok()
}

pub fn publish(entries: Vec<(PathBuf, Vec<(String, String)>)>) {
    publish_resolving(entries, real_path);
}

fn publish_resolving(
    entries: Vec<(PathBuf, Vec<(String, String)>)>,
    resolve: impl Fn(&Path) -> Option<PathBuf> + Clone + Send + 'static,
) {
    let entries = if entries.iter().all(|(_, env)| env.is_empty()) {
        Vec::new()
    } else {
        entries
    };
    let mut to_search = Vec::new();
    with_directory_envs(|published| {
        let roots = entries
            .into_iter()
            .map(|(named, env)| {
                let earlier = published.iter().find(|root| root.named == named);
                let real = match earlier {
                    Some(root) if root.real.is_running() => Arc::clone(&root.real),
                    earlier => {
                        let real = RealPath::to_search(earlier.map(|root| &*root.real));
                        to_search.push((named.clone(), Arc::clone(&real)));
                        real
                    }
                };
                Root {
                    named,
                    real,
                    env: Env::from(env),
                }
            })
            .collect();
        *published = roots;
    });
    if to_search.is_empty() {
        return;
    }
    let unsearched: Vec<_> = to_search.iter().map(|(_, real)| Arc::clone(real)).collect();
    let started = std::thread::Builder::new()
        .name("paneflow-git-real-paths".into())
        .spawn(move || search_each(to_search, resolve));
    if let Err(error) = started {
        log::warn!("git: the real paths of the workspace folders stay unknown: {error}");
        unsearched.iter().for_each(|real| real.finish(None));
    }
}

pub fn directory_env(dir: &Path) -> Option<Env> {
    let roots = with_directory_envs(|roots| roots.clone());
    if let Some(root) = roots.iter().rfind(|root| root.named == dir) {
        return Some(Env::clone(&root.env)).filter(|env| !env.is_empty());
    }
    let named = roots
        .iter()
        .filter(|root| dir.starts_with(&root.named))
        .map(|root| (root.named.components().count(), true, &root.env));
    let real = roots.iter().filter_map(|root| {
        let real = root.real.known_with_patience()?;
        dir.starts_with(&real)
            .then(|| (real.components().count(), false, &root.env))
    });
    named
        .chain(real)
        .max_by_key(|(depth, is_named, _)| (*depth, *is_named))
        .map(|(_, _, env)| Env::clone(env))
        .filter(|env| !env.is_empty())
}

pub fn apply(command: &mut std::process::Command) {
    if let Some(env) = command.get_current_dir().and_then(directory_env) {
        command.envs(env.iter().map(|(key, value)| (key, value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    fn value_in(dir: &Path) -> Option<String> {
        directory_env(dir).map(|env| env[0].1.clone())
    }

    fn env(value: &str) -> Vec<(String, String)> {
        vec![("NAME".to_string(), value.to_string())]
    }

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn an_environment_named_through_a_link_applies_to_the_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::repo::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let (real, link) = (root.join("real"), root.join("link"));
        std::fs::create_dir_all(real.join("below")).unwrap();
        paneflow_home::links::link_directory(&real, &link).unwrap();

        publish(vec![(link.clone(), env("link"))]);
        assert_eq!(value_in(&link.join("below")).as_deref(), Some("link"));
        assert_eq!(value_in(&real.join("below")).as_deref(), Some("link"));

        publish(vec![(real.clone(), env("real")), (link, env("link"))]);
        assert_eq!(value_in(&real.join("below")).as_deref(), Some("real"));
    }

    #[test]
    fn publishing_waits_for_no_slow_folder_and_keeps_the_newest_environment() {
        let share = Arc::new(RwLock::new(()));
        let share_is_down = share.write().unwrap();
        let answers = Arc::clone(&share);
        let resolve = move |named: &Path| {
            if named.ends_with("slow") {
                drop(answers.read());
            }
            Some(named.with_extension("real"))
        };
        let entries =
            |value: &str| vec![(folder("slow"), env(value)), (folder("near"), env(value))];

        publish_resolving(entries("older"), resolve.clone());
        assert_eq!(value_in(&folder("slow")).as_deref(), Some("older"));
        assert_eq!(value_in(&folder("near.real")).as_deref(), Some("older"));
        assert_eq!(value_in(&folder("slow.real")), None);

        publish_resolving(entries("newer"), resolve);
        assert_eq!(value_in(&folder("slow")).as_deref(), Some("newer"));
        drop(share_is_down);
        let real = with_directory_envs(|roots| Arc::clone(&roots[0].real));
        while real.is_running() {
            std::thread::yield_now();
        }

        assert_eq!(value_in(&folder("slow.real")).as_deref(), Some("newer"));
        assert_eq!(value_in(&folder("slow")).as_deref(), Some("newer"));
    }

    #[test]
    fn a_folder_that_stops_answering_keeps_the_real_path_it_had() {
        let share = Arc::new(RwLock::new(()));
        let answers = Arc::clone(&share);
        let resolve = move |named: &Path| {
            drop(answers.read());
            Some(named.with_extension("real"))
        };
        publish_resolving(vec![(folder("slow"), env("older"))], resolve.clone());
        assert_eq!(value_in(&folder("slow.real")).as_deref(), Some("older"));

        let _share_is_down = share.write().unwrap();
        publish_resolving(vec![(folder("slow"), env("newer"))], resolve);

        assert_eq!(value_in(&folder("slow.real")).as_deref(), Some("newer"));
    }

    #[test]
    fn a_published_folder_gets_its_environment_without_waiting_for_the_others() {
        let share = Arc::new(RwLock::new(()));
        let _share_is_down = share.write().unwrap();
        let answers = Arc::clone(&share);
        publish_resolving(
            vec![(folder("slow"), env("slow")), (folder("near"), env("near"))],
            move |named: &Path| {
                drop(answers.read());
                Some(named.to_path_buf())
            },
        );

        assert_eq!(value_in(&folder("near")).as_deref(), Some("near"));

        let still_patient = with_directory_envs(|roots| {
            roots
                .iter()
                .all(|root| root.real.patient_until > Instant::now())
        });
        assert!(still_patient, "the lookup waited for a real path");
    }

    #[test]
    fn a_failed_search_keeps_the_real_path_and_is_not_waited_for_again() {
        let searched = |value: &str, found: Option<PathBuf>| {
            publish_resolving(vec![(folder("share"), env(value))], move |_: &Path| {
                found.clone()
            });
            let real = with_directory_envs(|roots| Arc::clone(&roots[0].real));
            while real.is_running() {
                std::thread::yield_now();
            }
            real
        };
        let in_real_path = || value_in(&folder("share.real").join("below"));

        searched("read", Some(folder("share.real")));
        assert_eq!(in_real_path().as_deref(), Some("read"));

        let failed = searched("down", None);
        assert_eq!(in_real_path().as_deref(), Some("down"));
        assert!(RealPath::to_search(Some(&failed)).patient_until <= Instant::now());

        let answered = searched("back", Some(folder("share.real")));
        assert_eq!(in_real_path().as_deref(), Some("back"));
        assert!(RealPath::to_search(Some(&answered)).patient_until > Instant::now());
    }
}
