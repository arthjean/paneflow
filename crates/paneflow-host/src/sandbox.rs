use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod marks;
#[cfg(windows)]
mod neighbors;
#[cfg(windows)]
mod objects;
#[cfg(any(target_os = "macos", test))]
mod seatbelt;
#[cfg(windows)]
mod windows;
mod workdir;

const GIT_ACTION_PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

pub const SANDBOX_EXEC_SUBCOMMAND: &str = "sandbox-exec";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPlan {
    pub home: PathBuf,
    pub session: String,
    pub pane_sid: String,
    pub pane_dir: PathBuf,
    pub session_data_dir: PathBuf,
    pub shared_endpoints: Vec<PathBuf>,
    #[cfg(target_os = "linux")]
    pub runtime_dirs: Vec<PathBuf>,
    pub cwd: PathBuf,
    pub stays_in: Vec<PathBuf>,
    pub helper: Result<PathBuf, String>,
    pub scope_pathname_unix: bool,
    pub ssh_agent: Option<PathBuf>,
    pub user_home: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapped {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub folder: PathBuf,
    pub folder_sid: Option<String>,
}

impl SandboxPlan {
    pub fn new(
        home: &Path,
        session: &str,
        cwd: &Path,
        shared_endpoints: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        let mut endpoints: Vec<PathBuf> = Vec::new();
        for endpoint in shared_endpoints {
            if endpoint.is_absolute() && !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        Self {
            home: home.to_path_buf(),
            session: session.to_string(),
            pane_sid: paneflow_home::pane_sandbox_sid(session),
            pane_dir: paneflow_home::pane_dir_in(home, session),
            session_data_dir: paneflow_home::host_session_data_dir_in(home, session),
            shared_endpoints: endpoints,
            #[cfg(target_os = "linux")]
            runtime_dirs: paneflow_home::runtime_dirs_of_this_user(),
            cwd: cwd.to_path_buf(),
            stays_in: Vec::new(),
            helper: host_executable(),
            scope_pathname_unix: false,
            ssh_agent: ssh_agent_socket(),
            user_home: std::env::home_dir().filter(|home| home.is_absolute()),
        }
    }

    pub fn wrap(&self, shell: &str, args: &[String]) -> Result<Wrapped, String> {
        #[cfg(target_os = "linux")]
        {
            linux::wrap(&self.opened()?, shell, args)
        }
        #[cfg(target_os = "macos")]
        {
            macos::wrap(&self.opened()?, shell, args)
        }
        #[cfg(windows)]
        {
            let workdir = workdir::admit(self)?;
            self.record(&workdir)?;
            windows::wrap(self, &workdir, shell, args)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (shell, args);
            Err("Sandbox 'paneflow' is not available on this platform".into())
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn opened(&self) -> Result<Self, String> {
        let workdir = workdir::admit(self)?;
        self.record(&workdir)?;
        Ok(Self {
            cwd: workdir.path().to_path_buf(),
            ..self.clone()
        })
    }

    pub fn keep_admitted_folder(&self) -> Result<(), String> {
        let workdir = workdir::admit(self)?;
        paneflow_home::keep_sandboxed_folder(&self.home, &self.writable_in(&workdir))
            .map_err(|error| error.to_string())
    }

    fn writable_in(&self, workdir: &workdir::Workdir) -> PathBuf {
        self.writable_from(workdir.path())
    }

    fn writable_from(&self, folder: &Path) -> PathBuf {
        let writable = if cfg!(target_os = "linux") {
            workdir::worktree_holding(&self.home, folder)
        } else {
            None
        };
        writable.unwrap_or_else(|| folder.to_path_buf())
    }

    pub(crate) fn hold_folder(&self, wrapped: &Wrapped) -> Result<FolderHold, String> {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut hold = FolderHold {
            claim: Some(self.keep_git_actions_out_of(wrapped)?),
            #[cfg(windows)]
            presence: None,
            #[cfg(windows)]
            home: self.home.clone(),
        };
        #[cfg(windows)]
        {
            let workdir = workdir::admit(self)?;
            if wrapped.folder_sid.as_deref() != Some(workdir.sid()) {
                return Err(format!(
                    "a sandboxed pane cannot start: {} was replaced meanwhile. Try again",
                    self.cwd.display()
                ));
            }
            hold.presence = Some(marks::open_to_the_sandbox(&self.home, &workdir)?);
        }
        Ok(hold)
    }

    fn keep_git_actions_out_of(
        &self,
        wrapped: &Wrapped,
    ) -> Result<paneflow_home::FolderClaim, String> {
        let folder = self.writable_from(&wrapped.folder);
        #[cfg(windows)]
        let claimed = loop {
            marks::wait_for_the_release_of(&folder);
            match self.claim(wrapped, &folder) {
                Err(paneflow_home::ClaimError::Held(_)) if marks::is_being_released(&folder) => {}
                claimed => break claimed,
            }
        };
        #[cfg(not(windows))]
        let claimed = self.claim(wrapped, &folder);
        claimed.map_err(why_not_claimed)
    }

    fn claim(
        &self,
        wrapped: &Wrapped,
        folder: &Path,
    ) -> Result<paneflow_home::FolderClaim, paneflow_home::ClaimError> {
        crate::folder_claims::claim_folders(
            &self.home,
            paneflow_home::Claimant::SandboxedPane {
                session: &self.session,
                folder_sid: wrapped.folder_sid.as_deref(),
            },
            &[folder.to_path_buf()],
            GIT_ACTION_PATIENCE,
        )
    }

    #[cfg(all(test, windows))]
    pub(crate) fn claim_for_a_test(
        &self,
        folder: &Path,
    ) -> Result<paneflow_home::FolderClaim, paneflow_home::ClaimError> {
        let wrapped = Wrapped {
            program: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            folder: folder.to_path_buf(),
            folder_sid: None,
        };
        self.claim(&wrapped, folder)
    }

    fn record(&self, workdir: &workdir::Workdir) -> Result<(), String> {
        paneflow_home::record_sandboxed_folder(&self.home, &self.writable_in(workdir))
            .map_err(|error| format!("a sandboxed pane cannot start: {error}"))
    }

    pub fn staying_in(mut self, folder: Option<PathBuf>) -> Self {
        self.stays_in.extend(folder);
        self
    }

    pub fn with_pathname_unix_scope(mut self, scope: bool) -> Self {
        self.scope_pathname_unix = scope;
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn session_data(&self) -> Result<paneflow_home::held::Folder, String> {
        std::fs::create_dir_all(&self.session_data_dir)
            .and_then(|()| crate::session_data::folder(&self.session_data_dir))
            .map_err(|error| {
                format!(
                    "cannot prepare {} for the sandbox: {error}",
                    self.session_data_dir.display()
                )
            })
    }

    pub fn describe(&self) -> String {
        #[cfg(target_os = "linux")]
        {
            linux::describe(self.scope_pathname_unix)
        }
        #[cfg(not(target_os = "linux"))]
        {
            String::from(platform_mechanism())
        }
    }
}

fn why_not_claimed(error: paneflow_home::ClaimError) -> String {
    match error {
        paneflow_home::ClaimError::Held(changed) => format!(
            "a sandboxed pane cannot start while Paneflow changes files in {}. Try again when it is done",
            changed.display()
        ),
        paneflow_home::ClaimError::LeftBehind(left) => {
            format!("a sandboxed pane cannot start: {left}")
        }
        paneflow_home::ClaimError::Io(error) => {
            format!("a sandboxed pane cannot start: {error}")
        }
    }
}

pub(crate) struct FolderHold {
    claim: Option<paneflow_home::FolderClaim>,
    #[cfg(windows)]
    presence: Option<neighbors::Presence>,
    #[cfg(windows)]
    home: PathBuf,
}

impl Drop for FolderHold {
    fn drop(&mut self) {
        drop(self.claim.take());
        #[cfg(windows)]
        drop(self.presence.take());
        #[cfg(windows)]
        marks::close_folders_unless_a_pane_follows(&self.home);
    }
}

#[cfg(windows)]
pub use marks::{close_folders, close_folders_soon};

#[cfg(not(windows))]
pub fn close_folders(_home: &Path) {}

#[cfg(not(windows))]
pub fn close_folders_soon(_home: &Path, _earlier_versions: bool) {}

#[cfg(windows)]
pub(crate) use windows::PANE_INTEGRITY;

#[cfg(windows)]
pub fn current_user_sid() -> Result<String, String> {
    windows::current_user_sid()
}

pub fn landlock_abi() -> i64 {
    #[cfg(target_os = "linux")]
    {
        linux::landlock_abi()
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

fn ssh_agent_socket() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        linux::ssh_agent_from_process()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub const fn platform_mechanism() -> &'static str {
    if cfg!(target_os = "linux") {
        "bubblewrap"
    } else if cfg!(target_os = "macos") {
        "Seatbelt"
    } else if cfg!(windows) {
        "a write-restricted token"
    } else {
        "none"
    }
}

pub fn host_executable() -> Result<PathBuf, String> {
    let current = std::env::current_exe()
        .map_err(|error| format!("cannot locate the paneflow-server executable: {error}"))?;
    if current
        .file_stem()
        .is_some_and(|stem| stem == crate::bootstrap::SERVER_EXECUTABLE_STEM)
    {
        return Ok(current);
    }
    let name = crate::bootstrap::SERVER_EXECUTABLE_FILE_NAME;
    let sibling = current
        .ancestors()
        .skip(1)
        .take(2)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file());
    sibling.ok_or_else(|| {
        format!(
            "the sandbox helper is the paneflow-server executable, and none sits beside {}",
            current.display()
        )
    })
}

pub fn exec_main(args: Vec<std::ffi::OsString>) -> i32 {
    let parsed = match ExecArgs::parse(args) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("paneflow-server {SANDBOX_EXEC_SUBCOMMAND}: {message}");
            return 2;
        }
    };
    #[cfg(target_os = "linux")]
    {
        linux::exec(parsed)
    }
    #[cfg(windows)]
    {
        windows::exec(parsed)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = parsed;
        eprintln!("paneflow-server {SANDBOX_EXEC_SUBCOMMAND}: not used on this platform");
        2
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecArgs {
    pub scope_pathname_unix: bool,
    pub unix_allow: Vec<PathBuf>,
    pub session: Option<String>,
    pub folder_sid: Option<String>,
    pub command: Vec<std::ffi::OsString>,
}

impl ExecArgs {
    pub fn parse(args: Vec<std::ffi::OsString>) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--unix-allow") => parsed.unix_allow.push(PathBuf::from(
                    args.next().ok_or("--unix-allow needs a path")?,
                )),
                Some("--scope-pathname-unix") => parsed.scope_pathname_unix = true,
                Some("--session") => {
                    let session = args
                        .next()
                        .and_then(|value| value.into_string().ok())
                        .ok_or("--session needs a session id")?;
                    parsed.session = Some(session);
                }
                Some("--folder-sid") => {
                    let sid = args
                        .next()
                        .and_then(|value| value.into_string().ok())
                        .ok_or("--folder-sid needs a SID")?;
                    parsed.folder_sid = Some(sid);
                }
                Some("--") => {
                    parsed.command = args.collect();
                    break;
                }
                _ => return Err(format!("unexpected argument {arg:?}")),
            }
        }
        if parsed.command.is_empty() {
            return Err("no command follows --".into());
        }
        Ok(parsed)
    }

    pub fn to_args(&self) -> Vec<String> {
        let mut args = vec![SANDBOX_EXEC_SUBCOMMAND.to_string()];
        if self.scope_pathname_unix {
            args.push("--scope-pathname-unix".into());
        }
        for path in &self.unix_allow {
            args.push("--unix-allow".into());
            args.push(path.display().to_string());
        }
        if let Some(session) = &self.session {
            args.push("--session".into());
            args.push(session.clone());
        }
        if let Some(sid) = &self.folder_sid {
            args.push("--folder-sid".into());
            args.push(sid.clone());
        }
        args.push("--".into());
        args.extend(
            self.command
                .iter()
                .map(|part| part.to_string_lossy().into_owned()),
        );
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exec_arguments_survive_a_round_trip() {
        let args = ExecArgs {
            scope_pathname_unix: true,
            unix_allow: vec![PathBuf::from("/a/b")],
            session: Some("s-1".into()),
            folder_sid: Some("S-1-9-1347-2-1".into()),
            command: vec!["/bin/sh".into(), "-l".into()],
        };
        let rendered: Vec<std::ffi::OsString> =
            args.to_args().into_iter().skip(1).map(Into::into).collect();
        assert_eq!(ExecArgs::parse(rendered).unwrap(), args);
    }

    #[test]
    fn the_exec_arguments_need_a_command() {
        assert!(ExecArgs::parse(vec!["--".into()]).is_err());
        assert!(ExecArgs::parse(vec!["--bogus".into()]).is_err());
    }

    #[test]
    fn a_plan_keeps_each_shared_endpoint_once_and_only_absolute_ones() {
        let home = Path::new(if cfg!(windows) { r"C:\h" } else { "/h" });
        let shared = PathBuf::from(if cfg!(windows) {
            r"\\.\pipe\x"
        } else {
            "/run/x.sock"
        });
        let plan = SandboxPlan::new(
            home,
            "s-1",
            home,
            [
                shared.clone(),
                shared.clone(),
                PathBuf::from("relative.sock"),
            ],
        );
        assert_eq!(plan.shared_endpoints, vec![shared]);
        assert_eq!(plan.pane_dir, paneflow_home::pane_dir_in(home, "s-1"));
    }
}
