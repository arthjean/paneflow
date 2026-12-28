use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_api::Principal;
use paneflow_api::methods::host::PeerClass;
use paneflow_peer::{Membership, PaneLeader, PeerIdentity, PeerRead};

use crate::genuine::GenuineCallers;
use serde_json::json;

use crate::manifest::{list_manifest_paths, read_manifest};
use crate::protocol::ClientHello;

pub const METHOD_PEER_CLASSIFY: &str =
    <paneflow_api::methods::host::PeerClassify as paneflow_api::Method>::SPEC.name;

pub const WORKER_CLIENT_PREFIX: &str = "paneflow-serve";

pub const WINDOW_CLIENT_PREFIX: &str = "paneflow-desktop";

const CLASSIFY_DEADLINE: Duration = Duration::from_secs(4);

const _: () = assert!(
    CLASSIFY_DEADLINE.as_millis() > crate::host::PEER_LAUNCH_SETTLE_DEADLINE.as_millis(),
    "a caller of peer.classify must outwait the host's launch settle wait, or it classifies from manifests that do not name the pane being launched"
);

#[derive(Debug, Default)]
pub(crate) struct PaneContainment {
    pub(crate) process_session: Option<u32>,
    #[cfg(windows)]
    pub(crate) job: Option<std::sync::Arc<paneflow_peer::PaneJob>>,
}

#[cfg(windows)]
static JOB_FAILURE_LOGGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) struct PaneStart {
    pub(crate) child: Box<dyn portable_pty::Child + Send + Sync>,
    pub(crate) pid: u32,
    pub(crate) containment: PaneContainment,
}

#[cfg(not(windows))]
pub(crate) fn start_contained(
    pty: &portable_pty::PtyPair,
    command: portable_pty::CommandBuilder,
    _session: Option<&paneflow_config::schema::SessionId>,
    _generation: paneflow_config::schema::SessionGeneration,
    _sandboxed: bool,
) -> Result<PaneStart, String> {
    let child = pty
        .slave
        .spawn_command(command)
        .map_err(|error| error.to_string())?;
    let pid = child.process_id().unwrap_or(0);
    Ok(PaneStart {
        child,
        pid,
        containment: PaneContainment {
            process_session: (pid != 0)
                .then(|| paneflow_peer::process_session(pid))
                .flatten(),
        },
    })
}

#[cfg(windows)]
pub(crate) fn start_contained(
    pty: &portable_pty::PtyPair,
    command: portable_pty::CommandBuilder,
    session: Option<&paneflow_config::schema::SessionId>,
    generation: paneflow_config::schema::SessionGeneration,
    sandboxed: bool,
) -> Result<PaneStart, String> {
    use std::os::windows::io::AsHandle;
    let name = session
        .filter(|_| !sandboxed)
        .map(|session| paneflow_peer::pane_job_name(session.as_str(), generation.get()));
    let job = paneflow_peer::PaneJob::that_ends_its_programs(name.as_deref());
    let every_program = crate::console_guard::every_program().filter(|_| !sandboxed);
    let born_inside = job.as_ref().ok().and_then(|job| {
        let outermost_first: Vec<_> = every_program
            .into_iter()
            .chain([job])
            .map(AsHandle::as_handle)
            .collect();
        crate::pty::start_in_jobs(pty, command.clone(), &outermost_first)
    });
    let (child, job) = match born_inside {
        Some(child) => (child, job),
        None => {
            let child = pty
                .slave
                .spawn_command(command)
                .map_err(|error| error.to_string())?;
            let pid = child.process_id().unwrap_or(0);
            if let Some(Err(error)) = every_program.map(|programs| programs.adopt(pid)) {
                log::debug!("paneflow-host: the console guard cannot follow {pid}: {error}");
            }
            let job = job.and_then(|job| {
                job.adopt(pid)?;
                Ok(job)
            });
            (child, job)
        }
    };
    let pid = child.process_id().unwrap_or(0);
    let job = job
        .inspect_err(|error| report_an_uncontained_pane(pid, error))
        .ok()
        .map(std::sync::Arc::new);
    if let Some(job) = job.as_ref().filter(|_| !sandboxed) {
        let_go_once_started(pid, job);
    }
    Ok(PaneStart {
        child,
        pid,
        containment: PaneContainment {
            process_session: None,
            job,
        },
    })
}

#[cfg(windows)]
fn report_an_uncontained_pane(pid: u32, error: &std::io::Error) {
    if !JOB_FAILURE_LOGGED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        log::warn!(
            "paneflow-host: pane process {pid} could not be placed in a Job Object ({error}); its pane membership falls back to the parent chain"
        );
    }
}

#[cfg(windows)]
fn let_go_once_started(pid: u32, job: &std::sync::Arc<paneflow_peer::PaneJob>) {
    let let_go = move |job: &paneflow_peer::PaneJob| {
        if let Err(error) = job.let_programs_outlive_this_process() {
            log::warn!(
                "paneflow-host: the programs of pane process {pid} end with this server: {error}"
            );
        }
    };
    if !paneflow_peer::uses_a_console(pid).unwrap_or(false) {
        let_go(job);
        return;
    }
    let starting = std::sync::Arc::clone(job);
    let watched = std::thread::Builder::new()
        .name("paneflow-host-pane-start".into())
        .spawn(move || {
            if let Err(error) = paneflow_peer::wait_until_started(pid) {
                log::debug!("paneflow-host: the start of pane process {pid} is not seen: {error}");
            }
            let_go(&starting);
        });
    if let Err(error) = watched {
        log::warn!("paneflow-host: the start of pane process {pid} is not watched: {error}");
        let_go(job);
    }
}

pub fn membership_reply(membership: &Membership) -> PeerClass {
    let mut class = PeerClass {
        in_pane: false,
        session: None,
        workspace: None,
        stale: None,
        unverified: None,
    };
    match membership {
        Membership::Pane { session, workspace } => {
            class.in_pane = true;
            class.session = Some(session.clone());
            class.workspace = workspace.clone();
        }
        Membership::NotInPane => {}
        Membership::Stale => class.stale = Some(true),
        Membership::Unverified { reason } => class.unverified = Some(reason.clone()),
    }
    class
}

fn membership_of(class: &PeerClass) -> Membership {
    if let Some(reason) = &class.unverified {
        return Membership::Unverified {
            reason: reason.clone(),
        };
    }
    if class.stale == Some(true) {
        return Membership::Stale;
    }
    match (&class.in_pane, &class.session) {
        (true, Some(session)) => Membership::Pane {
            session: session.clone(),
            workspace: class.workspace.clone(),
        },
        (true, None) => Membership::Unverified {
            reason: "the host named a pane without its session".into(),
        },
        (false, _) => Membership::NotInPane,
    }
}

fn not_in_pane_or(membership: Membership, otherwise: Principal) -> Principal {
    match membership {
        Membership::Pane { session, workspace } => Principal::Pane { session, workspace },
        Membership::NotInPane => otherwise,
        Membership::Stale => Principal::Unverified {
            reason: "the calling process exited while it was classified".into(),
        },
        Membership::Unverified { reason } => Principal::Unverified { reason },
    }
}

pub fn claimed_principal(hello: &ClientHello) -> Principal {
    if hello.client.starts_with(WORKER_CLIENT_PREFIX) {
        Principal::Worker
    } else if hello.attaches() || hello.client.starts_with(WINDOW_CLIENT_PREFIX) {
        Principal::Window
    } else {
        Principal::External
    }
}

pub fn host_principal(
    membership: Membership,
    hello: &ClientHello,
    genuine: &GenuineCallers,
    caller: Option<&PeerIdentity>,
) -> Principal {
    if membership != Membership::NotInPane {
        return not_in_pane_or(membership, Principal::External);
    }
    let claimed = claimed_principal(hello);
    if claimed == Principal::External || genuine.vouches_for("host", claimed.kind(), caller) {
        claimed
    } else {
        Principal::External
    }
}

pub fn leaders_from_manifests(home: &Path) -> Result<Vec<PaneLeader>, String> {
    let paths = list_manifest_paths(home)
        .map_err(|error| format!("cannot list the session manifests: {error}"))?;
    let mut leaders = Vec::new();
    for path in paths {
        let manifest = read_manifest(&path).map_err(|error| {
            format!(
                "the session manifest {} cannot be read: {error}",
                path.display()
            )
        })?;
        let leader = manifest
            .process
            .and_then(|process| Some((process.pid, process.started_at?)));
        let Some((pid, started_at)) = leader else {
            if manifest.lifecycle.is_running() {
                return Err(format!(
                    "the running session {} records no pane leader yet",
                    manifest.session
                ));
            }
            continue;
        };
        leaders.push(PaneLeader {
            session: manifest.session.to_string(),
            workspace: manifest.workspace.as_ref().map(ToString::to_string),
            pid,
            started_at,
            process_session: manifest.process_session,
            #[cfg(windows)]
            job: None,
        });
    }
    Ok(leaders)
}

#[cfg(windows)]
pub fn leaders_from_named_jobs(home: &Path) -> Result<Vec<PaneLeader>, String> {
    let paths = list_manifest_paths(home)
        .map_err(|error| format!("cannot list the session manifests: {error}"))?;
    let mut leaders = Vec::new();
    for path in paths {
        let manifest = read_manifest(&path).map_err(|error| {
            format!(
                "the session manifest {} cannot be read: {error}",
                path.display()
            )
        })?;
        let name =
            paneflow_peer::pane_job_name(manifest.session.as_str(), manifest.generation.get());
        let job = paneflow_peer::PaneJob::open(&name).map_err(|error| {
            format!(
                "the pane job of session {} cannot be opened: {error}",
                manifest.session
            )
        })?;
        match job {
            Some(job) => leaders.push(PaneLeader {
                session: manifest.session.to_string(),
                workspace: manifest.workspace.as_ref().map(ToString::to_string),
                pid: 0,
                started_at: 0,
                process_session: None,
                job: Some(std::sync::Arc::new(job)),
            }),
            None if may_hold_live_processes(&manifest.lifecycle) => {
                return Err(format!(
                    "the {} session {} has no named pane job, so its pane cannot be read without the host",
                    manifest.lifecycle.label(),
                    manifest.session
                ));
            }
            None => {}
        }
    }
    Ok(leaders)
}

#[cfg(windows)]
fn may_hold_live_processes(lifecycle: &crate::manifest::SessionLifecycle) -> bool {
    !matches!(
        lifecycle,
        crate::manifest::SessionLifecycle::Exited { .. }
            | crate::manifest::SessionLifecycle::Failed { .. }
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifiedBy {
    Local,
    Host,
    Manifests,
    NamedJobs,
    UnidentifiedPeer,
}

impl ClassifiedBy {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "the host's pane leaders",
            Self::Host => "peer.classify",
            Self::Manifests => "session manifests",
            Self::NamedJobs => "named pane jobs",
            Self::UnidentifiedPeer => "peer read",
        }
    }
}

#[derive(Clone)]
pub struct PeerClassifier {
    host_endpoint: Option<PathBuf>,
    home: Option<PathBuf>,
}

impl std::fmt::Debug for PeerClassifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerClassifier")
            .field("host_endpoint", &self.host_endpoint)
            .field("home", &self.home)
            .finish()
    }
}

impl PeerClassifier {
    pub fn new(host_endpoint: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        Self {
            host_endpoint,
            home,
        }
    }

    fn ask_host(&self, pid: u32, started_at: u64) -> Result<Membership, String> {
        let endpoint = self
            .host_endpoint
            .as_deref()
            .ok_or_else(|| "no host endpoint resolves".to_string())?;
        let reply = paneflow_ipc_client::call_lane::call_once(
            endpoint,
            METHOD_PEER_CLASSIFY,
            &json!({"pid": pid, "started_at": started_at}),
            CLASSIFY_DEADLINE,
        )
        .map_err(|failure| failure.to_string())?;
        let class: PeerClass = serde_json::from_value(reply)
            .map_err(|error| format!("the host's peer.classify reply is malformed: {error}"))?;
        Ok(membership_of(&class))
    }

    fn membership_from_manifests(&self, pid: u32, started_at: u64) -> Membership {
        let Some(home) = self.home.as_deref() else {
            return Membership::Unverified {
                reason: "the host is unreachable and no Paneflow home resolves".into(),
            };
        };
        #[cfg(windows)]
        let leaders = leaders_from_named_jobs(home);
        #[cfg(not(windows))]
        let leaders = leaders_from_manifests(home);
        match leaders {
            Ok(leaders) => paneflow_peer::classify(pid, started_at, &leaders),
            Err(reason) => Membership::Unverified { reason },
        }
    }

    pub fn membership(&self, read: &PeerRead) -> (Membership, ClassifiedBy) {
        let identity = match read {
            PeerRead::Identified(identity) => identity,
            PeerRead::Unverified { reason } => {
                return (
                    Membership::Unverified {
                        reason: reason.clone(),
                    },
                    ClassifiedBy::UnidentifiedPeer,
                );
            }
        };
        match self.ask_host(identity.pid(), identity.started_at()) {
            Ok(membership) => (membership, ClassifiedBy::Host),
            Err(error) => {
                log::debug!(
                    "paneflow: peer.classify unavailable ({error}); classifying process {} from the session manifests",
                    identity.pid()
                );
                let membership =
                    self.membership_from_manifests(identity.pid(), identity.started_at());
                let by = if cfg!(windows) {
                    ClassifiedBy::NamedJobs
                } else {
                    ClassifiedBy::Manifests
                };
                (membership, by)
            }
        }
    }

    pub fn principal(&self, read: &PeerRead, server: &str) -> Principal {
        let started = Instant::now();
        let (membership, by) = self.membership(read);
        let principal = not_in_pane_or(membership, Principal::External);
        log_classification(server, read, &principal, by, started.elapsed());
        principal
    }
}

pub fn log_classification(
    server: &str,
    read: &PeerRead,
    principal: &Principal,
    by: ClassifiedBy,
    took: Duration,
) {
    if let PeerRead::Identified(identity) = read
        && identity.pid() == std::process::id()
    {
        crate::work_counters::OWN_PROCESS_CONNECTIONS.increment();
    }
    log::debug!("{}", classification_line(server, read, principal, by, took));
}

fn classification_line(
    server: &str,
    read: &PeerRead,
    principal: &Principal,
    by: ClassifiedBy,
    took: Duration,
) -> String {
    match read {
        PeerRead::Identified(identity) => format!(
            "paneflow {server}: process {} ({}) classified {} through {} in {} us",
            identity.pid(),
            identity.source().label(),
            principal.kind(),
            by.label(),
            took.as_micros()
        ),
        PeerRead::Unverified { reason } => format!(
            "paneflow {server}: caller classified {} in {} us: {reason}",
            principal.kind(),
            took.as_micros()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{SessionManifest, write_manifest};

    fn manifest_naming_this_process(home: &Path) -> SessionManifest {
        let pid = std::process::id();
        let session = paneflow_config::schema::SessionId::new();
        let workspace = paneflow_config::schema::WorkspaceId::new();
        let mut manifest: SessionManifest = serde_json::from_value(json!({
            "schema": crate::manifest::MANIFEST_SCHEMA_VERSION,
            "session": session,
            "workspace": workspace,
            "generation": 1,
            "host_instance": paneflow_config::schema::HostInstanceToken::new(),
            "cwd": "/",
            "launch": {"shell": "sh", "cols": 80, "rows": 24},
            "lifecycle": {"state": "running"},
            "created_at_ms": 1,
            "updated_at_ms": 1
        }))
        .unwrap();
        manifest.process = Some(crate::process::ProcessIdentity::capture(pid));
        #[cfg(unix)]
        {
            manifest.process_session = paneflow_peer::process_session(pid);
        }
        write_manifest(home, &manifest).unwrap();
        manifest
    }

    #[cfg(unix)]
    fn identified_self() -> PeerRead {
        use std::os::fd::AsFd;
        let (client, _server) = std::os::unix::net::UnixStream::pair().unwrap();
        paneflow_peer::read_unix_peer(client.as_fd())
    }

    #[test]
    fn an_unidentified_peer_is_unverified_whatever_the_host_says() {
        let classifier = PeerClassifier::new(None, None);
        let read = PeerRead::Unverified {
            reason: "the peer exited".into(),
        };
        assert_eq!(
            classifier.principal(&read, "test"),
            Principal::Unverified {
                reason: "the peer exited".into()
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn with_the_host_unreachable_the_session_manifests_decide_membership() {
        let home = tempfile::tempdir().unwrap();
        let unreachable = Some(home.path().join("no-host.sock"));
        let classifier = PeerClassifier::new(unreachable, Some(home.path().to_path_buf()));
        let read = identified_self();
        assert_eq!(classifier.principal(&read, "test"), Principal::External);
        let manifest = manifest_naming_this_process(home.path());
        assert_eq!(
            classifier.principal(&read, "test"),
            Principal::Pane {
                session: manifest.session.to_string(),
                workspace: manifest.workspace.as_ref().map(ToString::to_string),
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_that_cannot_name_its_running_pane_leader_leaves_the_peer_unverified() {
        let read = identified_self();
        for break_manifest in [
            (|home: &Path, manifest: &mut SessionManifest| {
                manifest.process = None;
                write_manifest(home, manifest).unwrap();
            }) as fn(&Path, &mut SessionManifest),
            |home, manifest| {
                let path = paneflow_home::host_sessions_dir_in(home)
                    .join(format!("{}.json", manifest.session));
                std::fs::write(path, b"{").unwrap();
            },
        ] {
            let home = tempfile::tempdir().unwrap();
            let classifier = PeerClassifier::new(
                Some(home.path().join("no-host.sock")),
                Some(home.path().to_path_buf()),
            );
            let mut manifest = manifest_naming_this_process(home.path());
            break_manifest(home.path(), &mut manifest);
            let principal = classifier.principal(&read, "test");
            assert!(
                matches!(principal, Principal::Unverified { .. }),
                "{principal:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_session_that_ended_without_a_leader_does_not_block_the_manifest_fallback() {
        let home = tempfile::tempdir().unwrap();
        let classifier = PeerClassifier::new(
            Some(home.path().join("no-host.sock")),
            Some(home.path().to_path_buf()),
        );
        let mut manifest = manifest_naming_this_process(home.path());
        manifest.process = None;
        manifest.lifecycle = crate::manifest::SessionLifecycle::Lost;
        write_manifest(home.path(), &manifest).unwrap();
        assert_eq!(
            classifier.principal(&identified_self(), "test"),
            Principal::External
        );
    }

    #[cfg(windows)]
    #[test]
    fn with_the_host_unreachable_a_running_session_without_a_named_job_leaves_a_windows_peer_unverified()
     {
        let home = tempfile::tempdir().unwrap();
        let classifier = PeerClassifier::new(
            Some(std::path::PathBuf::from(
                r"\\.\pipe\paneflow-no-host-for-this-test",
            )),
            Some(home.path().to_path_buf()),
        );
        manifest_naming_this_process(home.path());
        let me = std::process::id();
        let membership = classifier
            .membership_from_manifests(me, crate::process::process_start_time(me).unwrap());
        assert!(
            matches!(membership, Membership::Unverified { .. }),
            "{membership:?}"
        );
    }

    fn unreachable_classifier(home: &Path) -> PeerClassifier {
        PeerClassifier::new(
            Some(home.join("no-host-answers-here")),
            Some(home.to_path_buf()),
        )
    }

    #[test]
    fn with_the_host_unreachable_and_no_session_recorded_a_caller_is_outside_every_pane() {
        let home = tempfile::tempdir().unwrap();
        let me = std::process::id();
        let membership = unreachable_classifier(home.path())
            .membership_from_manifests(me, crate::process::process_start_time(me).unwrap());
        assert_eq!(membership, Membership::NotInPane);
    }

    #[cfg(windows)]
    struct Sleeper(std::process::Child);

    #[cfg(windows)]
    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(windows)]
    fn sleeper() -> Sleeper {
        Sleeper(
            std::process::Command::new("ping")
                .args(["-n", "60", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    #[cfg(windows)]
    #[test]
    fn with_the_host_unreachable_the_named_job_of_a_running_session_decides_membership() {
        let home = tempfile::tempdir().unwrap();
        let manifest = manifest_naming_this_process(home.path());
        let pane = sleeper();
        let pid = pane.0.id();
        let started = crate::process::process_start_time(pid).unwrap();
        let name =
            paneflow_peer::pane_job_name(manifest.session.as_str(), manifest.generation.get());
        let _job = paneflow_peer::PaneJob::contain(pid, Some(&name)).unwrap();
        let classifier = unreachable_classifier(home.path());
        assert_eq!(
            classifier.membership_from_manifests(pid, started),
            Membership::Pane {
                session: manifest.session.to_string(),
                workspace: manifest.workspace.as_ref().map(ToString::to_string),
            }
        );
        let me = std::process::id();
        assert_eq!(
            classifier
                .membership_from_manifests(me, crate::process::process_start_time(me).unwrap()),
            Membership::NotInPane
        );
    }

    #[cfg(windows)]
    #[test]
    fn with_the_host_unreachable_an_ended_session_without_a_job_does_not_block_a_windows_peer() {
        let home = tempfile::tempdir().unwrap();
        let mut manifest = manifest_naming_this_process(home.path());
        manifest.lifecycle = crate::manifest::SessionLifecycle::Exited {
            code: 0,
            signal: None,
        };
        write_manifest(home.path(), &manifest).unwrap();
        let me = std::process::id();
        assert_eq!(
            unreachable_classifier(home.path())
                .membership_from_manifests(me, crate::process::process_start_time(me).unwrap()),
            Membership::NotInPane
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_hello_names_a_genuine_peer_outside_every_pane_and_never_overrides_a_pane() {
        let read = identified_self();
        let me = read.identity();
        let genuine = GenuineCallers::of_this_installation();
        let pane = Membership::Pane {
            session: "s".into(),
            workspace: None,
        };
        let engine = ClientHello::local("paneflow-desktop");
        assert_eq!(
            host_principal(pane.clone(), &engine, &genuine, me),
            Principal::Pane {
                session: "s".into(),
                workspace: None
            }
        );
        assert_eq!(
            host_principal(Membership::NotInPane, &engine, &genuine, me),
            Principal::Window
        );
        assert_eq!(
            host_principal(
                Membership::NotInPane,
                &ClientHello::local("paneflow-serve-launch"),
                &genuine,
                me
            ),
            Principal::Worker
        );
        assert_eq!(
            host_principal(
                Membership::NotInPane,
                &ClientHello::control("cli"),
                &genuine,
                me
            ),
            Principal::External
        );
        assert_eq!(
            host_principal(
                Membership::NotInPane,
                &ClientHello::control("paneflow-desktop-bootstrap"),
                &genuine,
                me
            ),
            Principal::Window
        );
        assert_eq!(
            host_principal(
                pane,
                &ClientHello::control("paneflow-desktop"),
                &genuine,
                me
            ),
            Principal::Pane {
                session: "s".into(),
                workspace: None
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_peer_whose_executable_is_not_paneflow_claims_the_window_or_the_worker_in_vain() {
        let read = identified_self();
        let me = read.identity();
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("paneflow");
        std::fs::write(&elsewhere, b"another installation").unwrap();
        let foreign = GenuineCallers::of([elsewhere], None);
        let claims = [
            ClientHello::local("paneflow-desktop"),
            ClientHello::local("any-client-with-an-engine"),
            ClientHello::control("paneflow-desktop-bootstrap"),
            ClientHello::control("paneflow-serve-launch"),
        ];
        for hello in &claims {
            assert_eq!(
                host_principal(Membership::NotInPane, hello, &foreign, me),
                Principal::External,
                "{}",
                hello.client
            );
            assert_eq!(
                host_principal(Membership::NotInPane, hello, &foreign, None),
                Principal::External,
                "{} without a resolved executable",
                hello.client
            );
        }
        assert_eq!(
            host_principal(
                Membership::Unverified {
                    reason: "no peer".into()
                },
                &ClientHello::local("paneflow-desktop"),
                &GenuineCallers::of_this_installation(),
                me
            ),
            Principal::Unverified {
                reason: "no peer".into()
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_pane_without_its_job_starts_uncontained_and_is_logged_once() {
        use std::os::windows::io::FromRawHandle as _;
        use windows_sys::Win32::System::Threading::CreateEventW;
        let session = paneflow_config::schema::SessionId::new();
        let generation = paneflow_config::schema::SessionGeneration::FIRST;
        let name = paneflow_peer::pane_job_name(session.as_str(), generation.get());
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let taken = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        assert!(!taken.is_null(), "{}", std::io::Error::last_os_error());
        let _taken = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(taken) };
        let pty = crate::pty::open(portable_pty::PtySize::default()).unwrap();
        for _ in 0..2 {
            let mut command = portable_pty::CommandBuilder::new("cmd.exe");
            command.args(["/D", "/C", "exit"]);
            let started = start_contained(&pty, command, Some(&session), generation, false);
            let PaneStart {
                mut child,
                containment,
                ..
            } = started.unwrap();
            assert!(containment.job.is_none());
            assert!(JOB_FAILURE_LOGGED.load(std::sync::atomic::Ordering::Acquire));
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    #[test]
    fn a_classification_line_records_the_principal_and_how_long_it_took() {
        let unverified = PeerRead::Unverified {
            reason: "no peer".into(),
        };
        let line = classification_line(
            "worker",
            &unverified,
            &Principal::Unverified {
                reason: "no peer".into(),
            },
            ClassifiedBy::UnidentifiedPeer,
            Duration::from_micros(1234),
        );
        assert!(line.contains("classified unverified in 1234 us"), "{line}");
    }

    #[cfg(unix)]
    #[test]
    fn a_classification_line_names_the_process_and_its_identity_source() {
        let read = identified_self();
        let line = classification_line(
            "host",
            &read,
            &Principal::External,
            ClassifiedBy::Local,
            Duration::from_micros(42),
        );
        let pid = std::process::id();
        assert!(line.contains(&format!("process {pid} (")), "{line}");
        assert!(line.contains("classified external through"), "{line}");
        assert!(line.ends_with("in 42 us"), "{line}");
    }
}
