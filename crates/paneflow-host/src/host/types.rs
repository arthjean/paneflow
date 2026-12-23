use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryUnavailable {
    NotStarted,
    Exited,
    Timeout,
}

pub(super) enum ResourceSource {
    Runtime(Arc<SessionRuntime>),
    Absent(SessionGeneration, MemoryUnavailable),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionResources {
    pub session: SessionId,
    pub generation: SessionGeneration,
    pub runtime: Option<crate::runtime::RuntimeResources>,
    pub memory: Option<crate::runtime::SessionMemory>,
    pub memory_unavailable: Option<MemoryUnavailable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceReport {
    pub persistence: QueueReport,
    pub checkpoints: StagingReport,
    pub live_runtimes: usize,
    pub pending_launches: usize,
    pub sessions: Vec<SessionResources>,
    pub sessions_omitted: usize,
}

pub fn validate_dimensions(cols: u16, rows: u16) -> Result<(), HostError> {
    if cols == 0 || rows == 0 {
        return Err(HostError::InvalidRequest(
            "terminal dimensions must be non-zero".to_string(),
        ));
    }
    let cells = u32::from(cols)
        .checked_mul(u32::from(rows))
        .ok_or_else(|| HostError::InvalidRequest("terminal dimensions overflow".to_string()))?;
    if cells > MAX_TERMINAL_CELLS {
        return Err(HostError::InvalidRequest(format!(
            "a {cols}x{rows} terminal exceeds the {MAX_TERMINAL_CELLS} cell limit"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InheritedSandbox {
    pub profile: paneflow_config::schema::ProfileSandbox,
    pub folder: Option<PathBuf>,
}

impl InheritedSandbox {
    pub fn default_cwd(&self) -> Option<String> {
        self.folder
            .as_ref()
            .map(|folder| folder.display().to_string())
    }

    pub fn folder_request(&self) -> String {
        self.default_cwd().unwrap_or_default()
    }

    pub(super) fn of(launch: &crate::manifest::SessionLaunch) -> Option<Self> {
        launch.sandbox.then(|| Self {
            profile: paneflow_config::schema::ProfileSandbox {
                unix_scope: launch.sandbox_unix_scope,
            },
            folder: launch.sandbox_folder.clone(),
        })
    }

    pub(super) fn is_as_wide_as(&self, other: &Self, home: &Path) -> bool {
        let profile = other.profile.unix_scope || !self.profile.unix_scope;
        profile
            && self
                .folder
                .as_deref()
                .zip(other.folder.as_deref())
                .is_some_and(|(own, other)| crate::sandbox::folder_opens_all_of(home, own, other))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WriteTarget<'a> {
    pub writer: &'a paneflow_api::Principal,
    pub session: &'a SessionId,
    pub generation: Option<SessionGeneration>,
}

#[derive(Debug, Clone)]
pub struct CreatedSession {
    pub(super) session: SessionId,
    pub(super) record: std::sync::Weak<std::sync::Mutex<crate::manifest::SessionManifest>>,
}

impl CreatedSession {
    pub fn session(&self) -> &SessionId {
        &self.session
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<SessionAppearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellSize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox_unix_scope: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeRequest>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<paneflow_program_resume::RecordId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum ResumeRefusal {
    #[error("the directory the program reported no longer exists")]
    DirGone,
    #[error("this shell cannot resume programs")]
    ShellUnsupported,
    #[error("the sandbox changed since the program reported")]
    SandboxChanged,
    #[error("the record belongs to the pane's first process")]
    FirstProcess,
    #[error("the previous resume of this record did not complete, so it is not tried again")]
    AlreadyTried,
    #[error("the program ran as another user")]
    UserDiffers,
    #[error("terminal.program_resume.mode is off")]
    ResumeOff,
    #[error("no resume rule trusts the command: {0}")]
    Untrusted(paneflow_program_resume::rules::UntrustedReason),
    #[error("no resume record has this id")]
    UnknownRecord,
    #[error("no pending resume attempt has this id")]
    UnknownAttempt,
    #[error("the resume launcher is not installed beside the host's helpers")]
    LauncherMissing,
    #[error(
        "the resume command is not a program with absolute or bare name and an absolute directory"
    )]
    InvalidCommand,
    #[error("the handoff file could not be written")]
    HandoffUnwritable,
    #[error("the reported process is not a live process of this pane")]
    NotInPane,
    #[error(
        "Paneflow runs elevated and resumes no reported program unless terminal.program_resume.accept_elevated is true"
    )]
    Elevated,
    #[error(
        "another pane holds a program detected by the same rule in the same folder, so its fixed command would reopen the same session in both"
    )]
    SharedFolder,
}

impl ResumeRefusal {
    pub fn reason(self) -> &'static str {
        match self {
            Self::DirGone => "dir_gone",
            Self::ShellUnsupported => "shell_unsupported",
            Self::SandboxChanged => "sandbox_changed",
            Self::FirstProcess => "first_process",
            Self::AlreadyTried => "already_tried",
            Self::UserDiffers => "user_differs",
            Self::ResumeOff => "resume_off",
            Self::Untrusted(reason) => reason.as_str(),
            Self::UnknownRecord => "unknown_record",
            Self::UnknownAttempt => "unknown_attempt",
            Self::LauncherMissing => "launcher_missing",
            Self::InvalidCommand => "invalid_command",
            Self::HandoffUnwritable => "handoff_unwritable",
            Self::NotInPane => "not_in_pane",
            Self::Elevated => "elevated",
            Self::SharedFolder => "shared_folder",
        }
    }

    pub fn drops_the_record(self) -> bool {
        matches!(self, Self::AlreadyTried | Self::DirGone)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRecordView {
    pub session: SessionId,
    pub record: paneflow_program_resume::RecordId,
    pub owner: u32,
    pub program: String,
    pub program_path: Option<String>,
    pub cwd: String,
    pub reported_at: u64,
    pub chosen: bool,
    pub trusted: bool,
    pub rule: Option<String>,
    pub command: Option<Vec<String>>,
    pub reported_command: Vec<String>,
    pub untrusted_reason: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeCandidate {
    pub record: paneflow_program_resume::RecordId,
    pub argv: Vec<String>,
    pub cwd: String,
    pub cwd_source: paneflow_program_resume::CwdSource,
    pub owner_pid: u32,
    pub accepted_at_ms: u64,
    pub settled: bool,
    pub blocked: Option<ResumeRefusal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Prepared,
    Started,
    Settled,
    Failed,
    Refused,
}

impl AttemptOutcome {
    pub(super) fn is_open(self) -> bool {
        matches!(self, Self::Prepared | Self::Started)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeAttemptReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<paneflow_program_resume::AttemptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<paneflow_program_resume::RecordId>,
    pub outcome: AttemptOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedResume {
    pub attempt: paneflow_program_resume::AttemptId,
    pub launcher: String,
    pub handoff: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<paneflow_program_resume::RecordId>,
}

pub const APPEARANCE_PALETTE_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAppearance {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub cursor: [u8; 3],
    pub palette: Vec<[u8; 3]>,
    pub dark: bool,
}

impl SessionAppearance {
    pub fn validate(&self) -> Result<(), HostError> {
        if self.palette.len() != APPEARANCE_PALETTE_LEN {
            return Err(HostError::InvalidRequest(format!(
                "the appearance palette must hold {APPEARANCE_PALETTE_LEN} colors, got {}",
                self.palette.len()
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellSize {
    pub width: u16,
    pub height: u16,
}

impl CellSize {
    pub fn validate(self) -> Result<(), HostError> {
        if self.width == 0 || self.height == 0 {
            return Err(HostError::InvalidRequest(
                "cell dimensions must be non-zero".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    #[serde(flatten)]
    pub manifest: SessionManifest,
    pub live: bool,
    pub owned: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_launch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_operation: Option<OperationId>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub descendants_unresolved: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durability_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_candidate: Option<ResumeCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_attempt: Option<ResumeAttemptReport>,
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionReconnection {
    Live,
    Starting,
    Exited {
        code: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
    Failed {
        reason: String,
    },
    HostReplaced {
        previous_owner: HostInstanceToken,
        current_owner: HostInstanceToken,
    },
    Lost,
    Unverified {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovedAfterStop {
    Removed,
    RecordKept(HostError),
}

impl SessionSummary {
    pub(super) fn launch_failure(&self) -> Option<String> {
        let SessionLifecycle::Failed { reason } = &self.manifest.lifecycle else {
            return None;
        };
        Some(match &self.durability_error {
            Some(unsaved) => format!("{reason}; {unsaved}"),
            None => reason.clone(),
        })
    }

    pub fn reconnection(&self, current_owner: &HostInstanceToken) -> SessionReconnection {
        if self.owned
            && let SessionLifecycle::Unverified { reason } = &self.manifest.lifecycle
        {
            return SessionReconnection::Unverified {
                reason: reason.clone(),
            };
        }
        if self.owned && (self.pending_launch || self.live) {
            return match self.manifest.lifecycle {
                SessionLifecycle::Starting => SessionReconnection::Starting,
                _ => SessionReconnection::Live,
            };
        }
        match &self.manifest.lifecycle {
            SessionLifecycle::Exited { code, signal } => SessionReconnection::Exited {
                code: *code,
                signal: signal.clone(),
            },
            SessionLifecycle::Failed { reason } => SessionReconnection::Failed {
                reason: self.launch_failure().unwrap_or_else(|| reason.clone()),
            },
            SessionLifecycle::Lost
            | SessionLifecycle::Starting
            | SessionLifecycle::Running
            | SessionLifecycle::Unverified { .. }
                if &self.manifest.host_instance != current_owner =>
            {
                SessionReconnection::HostReplaced {
                    previous_owner: self.manifest.host_instance.clone(),
                    current_owner: current_owner.clone(),
                }
            }
            SessionLifecycle::Unverified { reason } => SessionReconnection::Unverified {
                reason: reason.clone(),
            },
            SessionLifecycle::Lost | SessionLifecycle::Starting | SessionLifecycle::Running => {
                SessionReconnection::Lost
            }
        }
    }

    pub fn owns_process(&self) -> bool {
        self.pending_launch
            || self.live
            || self.descendants_unresolved > 0
            || matches!(self.manifest.lifecycle, SessionLifecycle::Unverified { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedSession {
    pub session: SessionId,
    pub reason: String,
}

fn unresolved_reasons(sessions: &[UnresolvedSession]) -> String {
    let reasons: Vec<_> = sessions
        .iter()
        .map(|entry| format!("session {}: {}", entry.session, entry.reason))
        .collect();
    reasons.join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownReport {
    pub ended: Vec<SessionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<UnresolvedSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("session {0} is not known to this host")]
    SessionNotFound(SessionId),
    #[error("session {session} already exists")]
    SessionExists { session: SessionId },
    #[error("session {session} is at generation {current}, request named {requested}")]
    GenerationMismatch {
        session: SessionId,
        current: SessionGeneration,
        requested: SessionGeneration,
    },
    #[error("session {0} is not running")]
    SessionNotLive(SessionId),
    #[error("session {0} is still running; stop it first")]
    SessionLive(SessionId),
    #[error("{count} live session(s) remain; stop them before stopping the host")]
    SessionsLive { count: usize },
    #[error("{} session(s) could not be confirmed stopped: {}. The server is still running and still owns them. End the named processes, then stop the server again", .sessions.len(), unresolved_reasons(.sessions))]
    SessionsUnresolved { sessions: Vec<UnresolvedSession> },
    #[error("session {0} is still starting; its process is being checked")]
    LaunchPending(SessionId),
    #[error("session {session} has unresolved process ownership: {reason}")]
    OwnershipUnresolved { session: SessionId, reason: String },
    #[error("the host is at capacity: {0}")]
    Busy(String),
    #[error("the host is shutting down and accepts no new process")]
    ShuttingDown,
    #[error("{0}")]
    OwnerBusy(String),
    #[error("session {0} has no owned process handle in this host instance; nothing was signaled")]
    ProcessUnverified(SessionId),
    #[error("session {session} could not start: {reason}")]
    SpawnFailed { session: SessionId, reason: String },
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("{0}")]
    Runtime(#[from] RuntimeError),
    #[error("host storage error: {0}")]
    Storage(String),
    #[error("persistence failed: {0}")]
    Durability(#[from] PersistError),
    #[error("resume refused: {0}")]
    ResumeRefused(ResumeRefusal),
    #[error("surface {surface} shows session {session}")]
    SurfaceTaken { surface: u64, session: SessionId },
    #[error("surface {0} is no longer a terminal of the layout")]
    SurfaceGone(u64),
    #[error(
        "this pane is sandboxed and cannot write to session {0}: that pane is not sandboxed, or its sandbox is wider. A sandboxed pane writes only to itself and to panes with the same or a stricter sandbox. To write there, type in that pane yourself"
    )]
    WiderSandbox(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionText {
    pub text: String,
    pub live: bool,
    pub available: bool,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    pub session: SessionId,
    pub generation: SessionGeneration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub shell: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandboxed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox_unix_scope: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_folder: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub lifecycle: SessionLifecycle,
    pub reconnection: SessionReconnection,
    pub live: bool,
    pub owned: bool,
    #[serde(default)]
    pub host_protocol_version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_build_id: String,
    pub updated_at_ms: u64,
}

impl SessionRow {
    pub(super) fn of(summary: SessionSummary, owner: &HostInstanceToken) -> Self {
        let reconnection = summary.reconnection(owner);
        let SessionSummary {
            manifest,
            live,
            owned,
            ..
        } = summary;
        Self {
            session: manifest.session,
            generation: manifest.generation,
            workspace: manifest.workspace,
            title: manifest.title,
            cwd: manifest.current_cwd.unwrap_or(manifest.cwd),
            agent: manifest.last_hook.map(|hook| hook.tool),
            sandboxed: manifest.launch.sandbox,
            sandbox_unix_scope: manifest.launch.sandbox && manifest.launch.sandbox_unix_scope,
            sandbox_folder: manifest.launch.sandbox_folder,
            shell: manifest.launch.shell,
            pid: manifest.process.map(|process| process.pid),
            lifecycle: manifest.lifecycle,
            reconnection,
            live,
            owned,
            host_protocol_version: manifest.host_protocol_version,
            host_build_id: manifest.host_build_id,
            updated_at_ms: manifest.updated_at_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandbox_covers_only_an_equal_or_stricter_one() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let worktree = paneflow_home::worktrees_dir_in(&home)
            .join("repository")
            .join("branch");
        std::fs::create_dir_all(&worktree).unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let worktree = std::fs::canonicalize(worktree).unwrap();
        let sandbox = |unix_scope, folder: Option<&Path>| InheritedSandbox {
            profile: paneflow_config::schema::ProfileSandbox { unix_scope },
            folder: folder.map(Path::to_path_buf),
        };
        let (project, inside) = (root.join("project"), root.join("project").join("inside"));
        let sibling = root.join("project-two");
        let cases = [
            (
                sandbox(false, Some(&project)),
                sandbox(false, Some(&project)),
                true,
            ),
            (
                sandbox(false, Some(&project)),
                sandbox(true, Some(&project)),
                true,
            ),
            (
                sandbox(false, Some(&project)),
                sandbox(false, Some(&inside)),
                true,
            ),
            (
                sandbox(true, Some(&project)),
                sandbox(false, Some(&project)),
                false,
            ),
            (
                sandbox(false, Some(&inside)),
                sandbox(false, Some(&project)),
                false,
            ),
            (
                sandbox(false, Some(&project)),
                sandbox(false, Some(&sibling)),
                false,
            ),
            (sandbox(false, Some(&project)), sandbox(false, None), false),
            (sandbox(false, None), sandbox(false, None), false),
            (
                sandbox(false, Some(&root)),
                sandbox(false, Some(&worktree)),
                false,
            ),
            (
                sandbox(false, Some(&worktree)),
                sandbox(false, Some(&worktree)),
                true,
            ),
        ];
        for (own, other, covered) in cases {
            assert_eq!(
                own.is_as_wide_as(&other, &home),
                covered,
                "{own:?} over {other:?}"
            );
        }
    }
}
