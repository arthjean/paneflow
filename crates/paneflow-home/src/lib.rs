use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(all(test, windows))]
#[path = "../../test_support/administrator_files.rs"]
mod administrator_files;
mod claims;
mod endpoint;
pub mod held;
mod left_behind;
pub mod links;
mod pane;
mod places;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../paneflow-peer/src/process_list.rs"]
mod process_list;
mod read;
mod refused;
mod rights;
mod sandboxed;
mod write;

pub use claims::{ClaimError, Claimant, FolderClaim, claim_folders_placed_by};
#[cfg(target_os = "linux")]
pub use endpoint::runtime_dirs_of_this_user;
pub use endpoint::{
    RETIRED_ENDPOINT_ENV, SERVER_ENV, SOCKET_PATH_ENV, honored_endpoint_override,
    retired_socket_notice, retired_socket_notice_from_process, same_endpoint,
    server_endpoint_from_url, server_url,
};
#[cfg(unix)]
pub use endpoint::{RUNTIME_DIR_ENV, runtime_dir};

pub use left_behind::{
    EarlierPrograms, LeftBehind, Program, program_of_a_sandboxed_folder, this_boot,
};
pub use pane::{
    PANE_CONTEXT_ENV, PANE_HOST_ENDPOINT_ENV, PANES_DIR_NAME, SANDBOX_SID_PREFIX,
    folder_sandbox_sid, is_pane_session_name, pane_dir_in, pane_endpoint_for_current_home,
    pane_endpoint_from, pane_endpoint_path, pane_sandbox_sid, panes_dir_in,
};
pub use places::{
    FolderIdentity, FolderPlace, folder_holds, folders_overlap, is_spelled_inside,
    is_the_same_folder, strip_verbatim_prefix,
};
pub use read::{
    create_private_dir_all, not_regular_file, open_for_reading, open_lock_file,
    open_regular_for_reading, read_regular_capped, read_regular_string_capped, secure_home_dir,
    too_large,
};
pub use refused::{NoStateHome, RefusedHome, refused_after, refused_home, state_home};
pub use rights::{
    MissingRights, Remedy, explained, make_writable, missing_rights, same_in_every_shell,
};
pub use sandboxed::{
    keep_sandboxed_folder, record_sandboxed_folder, sandbox_can_write, sandboxed_folders_in,
    sandboxed_folders_path_in, trust_sandboxed_folder,
};
pub use write::{
    StagedWrite, delete_unfinished_writes, fill_temporary, resolve_write_target, stage_write,
    temporary_name_for, write_atomically, writer_of_a_temporary,
};

pub const HOME_DIR_NAME: &str = if cfg!(debug_assertions) {
    ".paneflow-dev"
} else {
    ".paneflow"
};

pub const HOME_ENV: &str = "PANEFLOW_HOME";

const RELEASE_HOME_DIR_NAME: &str = ".paneflow";

const RESERVED_HOME_DIR_NAME: Option<&str> = if cfg!(debug_assertions) {
    Some(RELEASE_HOME_DIR_NAME)
} else {
    None
};

const LEGACY_SUBDIR: &str = if cfg!(debug_assertions) {
    "paneflow-dev"
} else {
    "paneflow"
};

static HOME_OF_THIS_PROCESS: OnceLock<PathBuf> = OnceLock::new();

static UNSAVED_SESSIONS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

static CONFIG_OF_THIS_PROCESS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

pub const CONFIG_ENV: &str = "PANEFLOW_CONFIG";

const UNSAVED_PREFIX: &str = "unsaved-";

fn chosen_for(choice: &OnceLock<(PathBuf, PathBuf)>, home: &Path) -> Option<PathBuf> {
    choice
        .get()
        .filter(|(chosen_home, _)| same_home(chosen_home, home))
        .map(|(_, path)| path.clone())
}

pub fn requested_config() -> Result<Option<PathBuf>, String> {
    let Some(path) = std::env::var_os(CONFIG_ENV).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok(Some(path))
    } else {
        Err(format!(
            "{CONFIG_ENV} must be an absolute path, not {}",
            path.display()
        ))
    }
}

pub fn protected_config(home: &Path, chosen: &Path) -> Result<PathBuf, String> {
    let refused = |why: &str| {
        format!(
            "cannot load {}: {why}, so a sandboxed pane could change it. Put the file directly in {} or in its {LUA_DIR_NAME} folder",
            chosen.display(),
            home.display()
        )
    };
    let unread = |error: std::io::Error| format!("cannot load {}: {error}", chosen.display());
    let file = std::fs::canonicalize(chosen).map_err(unread)?;
    let kept = std::fs::canonicalize(home).map_err(unread)?;
    let below = file
        .strip_prefix(&kept)
        .map_err(|_| refused("it is outside the state home"))?;
    let directly = below.components().count() == 1;
    if !directly && !below.starts_with(LUA_DIR_NAME) {
        return Err(refused("this folder of the state home is not protected"));
    }
    let opened = std::fs::File::open(&file).map_err(unread)?;
    if !opened.metadata().map_err(unread)?.is_file() {
        return Err(format!(
            "cannot load {}: it is not a file",
            chosen.display()
        ));
    }
    if names_of(&opened).map_err(unread)? != 1 {
        return Err(refused("the file has another name elsewhere (a hard link)"));
    }
    Ok(file)
}

#[cfg(unix)]
fn names_of(file: &std::fs::File) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(file.metadata()?.nlink())
}

#[cfg(windows)]
fn names_of(file: &std::fs::File) -> std::io::Result<u64> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut facts: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut facts) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(u64::from(facts.nNumberOfLinks))
}

pub fn serve_config(home: &Path, init_lua: &Path) {
    let _ = CONFIG_OF_THIS_PROCESS.set((home.to_path_buf(), init_lua.to_path_buf()));
}

pub fn serve_without_saved_sessions(home: &Path) -> PathBuf {
    let apart = host_dir_in(home).join(format!("{UNSAVED_PREFIX}{}", std::process::id()));
    let _ = UNSAVED_SESSIONS.set((home.to_path_buf(), apart.clone()));
    apart
}

pub fn delete_unsaved_sessions(home: &Path) {
    let kept = chosen_for(&UNSAVED_SESSIONS, home);
    let Ok(entries) = std::fs::read_dir(host_dir_in(home)) else {
        return;
    };
    for entry in entries.flatten() {
        let unsaved = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(UNSAVED_PREFIX));
        if unsaved && kept.as_deref() != Some(entry.path().as_path()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub fn delete_saved_sessions(home: &Path) -> std::io::Result<()> {
    let gone = |result: std::io::Result<()>| match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let mut layouts: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(home)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(holds_a_saved_layout) {
            layouts.push(entry.path());
        }
    }
    layouts.sort_by_key(|path| path.ends_with(STATE_DATABASE_NAME));
    for layout in layouts {
        gone(std::fs::remove_file(layout))?;
    }
    let host = host_dir_in(home);
    for folder in [HOST_SESSIONS_DIR_NAME, HOST_SESSION_DATA_DIR_NAME] {
        gone(std::fs::remove_dir_all(host.join(folder)))?;
    }
    gone(std::fs::remove_dir_all(home.join(SURFACE_STATES_DIR_NAME)))
}

pub fn serve_from(home: &Path) {
    let _ = HOME_OF_THIS_PROCESS.set(home.to_path_buf());
}

pub fn paneflow_home() -> Option<PathBuf> {
    state_home().ok()
}

#[derive(Debug, PartialEq, Eq)]
struct StateHome {
    path: PathBuf,
    requested: bool,
}

fn state_home_of_this_process() -> Result<StateHome, NoStateHome> {
    if let Some(home) = HOME_OF_THIS_PROCESS.get() {
        return Ok(StateHome {
            path: home.clone(),
            requested: false,
        });
    }
    state_home_of_the_environment()
}

fn state_home_of_the_environment() -> Result<StateHome, NoStateHome> {
    resolve_home(
        std::env::var_os(HOME_ENV),
        user_home(),
        RESERVED_HOME_DIR_NAME,
    )
}

fn resolve_home(
    requested: Option<std::ffi::OsString>,
    user_home: Option<PathBuf>,
    reserved_dir_name: Option<&str>,
) -> Result<StateHome, NoStateHome> {
    if let Some(value) = requested.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(&value);
        if !path.is_absolute() {
            return Err(NoStateHome::Refused(RefusedHome::not_absolute(value)));
        }
        let reserved = reserved_dir_name.and_then(|name| Some(user_home.as_ref()?.join(name)));
        if !reserved.is_some_and(|reserved| same_home(&path, &reserved)) {
            return Ok(StateHome {
                requested: !pane::was_given_the_home(&path),
                path,
            });
        }
    }
    let user_home = user_home.ok_or(NoStateHome::NoUserHome)?;
    Ok(StateHome {
        path: user_home.join(HOME_DIR_NAME),
        requested: false,
    })
}

#[cfg(debug_assertions)]
pub const TEST_USER_HOME_ENV: &str = "PANEFLOW_TEST_USER_HOME";

#[cfg(debug_assertions)]
fn user_home_of_a_test() -> Option<PathBuf> {
    std::env::var_os(TEST_USER_HOME_ENV).map(PathBuf::from)
}

#[cfg(not(debug_assertions))]
fn user_home_of_a_test() -> Option<PathBuf> {
    None
}

fn user_home() -> Option<PathBuf> {
    user_home_of_a_test().or_else(dirs::home_dir)
}

pub fn is_default_home(home: &Path) -> bool {
    user_home().is_some_and(|user| same_home(home, &user.join(HOME_DIR_NAME)))
}

fn same_home(left: &Path, right: &Path) -> bool {
    normalized_home(left) == normalized_home(right)
}

pub fn config_path() -> Option<PathBuf> {
    paneflow_home().map(|home| config_path_in(&home))
}

pub fn config_path_in(home: &Path) -> PathBuf {
    home.join("paneflow.json")
}

const SESSION_FILE_NAME: &str = "session.json";

const STATE_DATABASE_NAME: &str = "state.db";

fn saved_layout_dir_in(home: &Path) -> PathBuf {
    chosen_for(&UNSAVED_SESSIONS, home).unwrap_or_else(|| home.to_path_buf())
}

pub fn session_path_in(home: &Path) -> PathBuf {
    saved_layout_dir_in(home).join(SESSION_FILE_NAME)
}

const SURFACE_STATES_DIR_NAME: &str = "surfaces";

pub fn surface_states_dir_in(home: &Path) -> PathBuf {
    saved_layout_dir_in(home).join(SURFACE_STATES_DIR_NAME)
}

pub fn state_database_path_in(home: &Path) -> PathBuf {
    saved_layout_dir_in(home).join(STATE_DATABASE_NAME)
}

fn holds_a_saved_layout(name: &str) -> bool {
    let of_the_database = name.strip_prefix(STATE_DATABASE_NAME).is_some_and(|rest| {
        matches!(rest, "" | "-wal" | "-shm" | "-journal")
            || matches!(rest, ".new" | ".new-wal" | ".new-journal")
            || rest.starts_with(".damaged-")
            || rest.starts_with(".newer-")
    });
    let of_the_session = name.strip_prefix(SESSION_FILE_NAME).is_some_and(|rest| {
        rest.is_empty()
            || rest == ".pending"
            || rest.starts_with(".partial-")
            || rest.starts_with(".unreadable-")
    });
    of_the_database || of_the_session
}

pub fn window_state_path_in(home: &Path) -> PathBuf {
    home.join("window-state.json")
}

pub fn session_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("session.json"))
}

pub fn recents_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("recents.json"))
}

pub fn window_state_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("window-state.json"))
}

pub fn seen_records_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("seen.json"))
}

pub fn star_prompt_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("star-prompt.json"))
}

pub fn language_server_trust_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("language-server-trust.json"))
}

pub fn cache_dir() -> Option<PathBuf> {
    paneflow_home().map(|home| cache_dir_in(&home))
}

pub fn cache_dir_in(home: &Path) -> PathBuf {
    home.join("cache")
}

pub fn kept_worktrees_path() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("kept-worktrees.json"))
}

pub fn worktrees_dir_in(home: &Path) -> PathBuf {
    home.join("worktrees")
}

pub fn worktrees_dir() -> Option<PathBuf> {
    paneflow_home().map(|home| worktrees_dir_in(&home))
}

pub fn space_avatars_dir() -> Option<PathBuf> {
    paneflow_home().map(|home| home.join("avatars"))
}

pub const HOST_DIR_NAME: &str = "host";

pub const HOST_SESSIONS_DIR_NAME: &str = "sessions";

pub const HOST_SESSION_DATA_DIR_NAME: &str = "session-data";

pub const HOST_INSTANCE_FILE_NAME: &str = "instance.json";

pub fn pairing_dir_in(home: &Path) -> PathBuf {
    home.join("pairing")
}

pub fn server_dir_in(home: &Path) -> PathBuf {
    home.join("server")
}

pub fn server_build_dir_in(home: &Path, version: &str, build_id: &str) -> PathBuf {
    server_dir_in(home).join(format!("{version}-{build_id}"))
}

pub fn host_dir_in(home: &Path) -> PathBuf {
    home.join(HOST_DIR_NAME)
}

pub fn saved_sessions_dir_in(home: &Path) -> PathBuf {
    host_dir_in(home).join(HOST_SESSIONS_DIR_NAME)
}

fn sessions_root_in(home: &Path) -> PathBuf {
    chosen_for(&UNSAVED_SESSIONS, home).unwrap_or_else(|| host_dir_in(home))
}

pub fn host_sessions_dir_in(home: &Path) -> PathBuf {
    sessions_root_in(home).join(HOST_SESSIONS_DIR_NAME)
}

pub fn host_session_manifest_path_in(home: &Path, session_id: &str) -> PathBuf {
    host_sessions_dir_in(home).join(format!("{session_id}.json"))
}

pub fn host_session_data_root_in(home: &Path) -> PathBuf {
    sessions_root_in(home).join(HOST_SESSION_DATA_DIR_NAME)
}

pub fn host_session_data_dir_in(home: &Path, session_id: &str) -> PathBuf {
    host_session_data_root_in(home).join(session_id)
}

pub fn host_instance_record_path_in(home: &Path) -> PathBuf {
    host_dir_in(home).join(HOST_INSTANCE_FILE_NAME)
}

fn normalized_home(home: &Path) -> String {
    let normalized: String = home
        .to_string_lossy()
        .chars()
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    let normalized = if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    };
    normalized.trim_end_matches('/').to_string()
}

pub fn home_fingerprint(home: &Path) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let normalized = normalized_home(home);
    let mut hash = FNV_OFFSET;
    for byte in normalized.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

const HOST_ENDPOINT_PREFIX: &str = "paneflow-host-";

#[cfg(windows)]
pub fn host_endpoint_path(home: &Path) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\{HOST_ENDPOINT_PREFIX}{}",
        home_fingerprint(home)
    ))
}

#[cfg(unix)]
pub fn host_endpoint_path(home: &Path) -> PathBuf {
    runtime_dir().join(format!(
        "{HOST_ENDPOINT_PREFIX}{}.sock",
        home_fingerprint(home)
    ))
}

pub fn host_endpoint_path_for_current_home() -> Option<PathBuf> {
    pane_endpoint_for_current_home()
        .or_else(|| paneflow_home().map(|home| host_endpoint_path(&home)))
}

pub fn reserved_host_endpoint() -> Option<PathBuf> {
    let reserved = RESERVED_HOME_DIR_NAME?;
    Some(host_endpoint_path(&user_home()?.join(reserved)))
}

pub const USAGE_DIR_NAME: &str = "usage";

pub fn usage_dir_in(home: &Path) -> PathBuf {
    home.join(USAGE_DIR_NAME)
}

pub fn usage_plans_path_in(home: &Path) -> PathBuf {
    usage_dir_in(home).join("plans.json")
}

pub fn usage_ledger_path_in(home: &Path) -> PathBuf {
    usage_dir_in(home).join("ledger.json")
}

pub const WINDOW_LOCK_FILE_NAME: &str = "window.lock";

pub fn window_lock_path_in(home: &Path) -> PathBuf {
    home.join(WINDOW_LOCK_FILE_NAME)
}

pub const SERVE_DIR_NAME: &str = "serve";

pub const SERVE_OWNER_LOCK_FILE_NAME: &str = "owner.lock";

pub const SERVE_INSTANCE_FILE_NAME: &str = "instance.json";

pub const SERVE_LOG_FILE_NAME: &str = "serve.log";

pub const SERVE_RUNTIME_DIR_NAME: &str = "runtime";

pub fn serve_dir_in(home: &Path) -> PathBuf {
    home.join(SERVE_DIR_NAME)
}

pub fn serve_owner_lock_path_in(home: &Path) -> PathBuf {
    serve_dir_in(home).join(SERVE_OWNER_LOCK_FILE_NAME)
}

pub fn serve_instance_record_path_in(home: &Path) -> PathBuf {
    serve_dir_in(home).join(SERVE_INSTANCE_FILE_NAME)
}

pub fn serve_closed_worktrees_path_in(home: &Path) -> PathBuf {
    serve_dir_in(home).join("closed-worktrees.json")
}

pub fn hosts_path_in(home: &Path) -> PathBuf {
    home.join("hosts.json")
}

pub fn serve_log_path_in(home: &Path) -> PathBuf {
    serve_dir_in(home).join(SERVE_LOG_FILE_NAME)
}

pub fn serve_runtime_dir_in(home: &Path) -> PathBuf {
    serve_dir_in(home).join(SERVE_RUNTIME_DIR_NAME)
}

pub const LUA_DIR_NAME: &str = "lua";

pub fn lua_dir_in(home: &Path) -> PathBuf {
    home.join(LUA_DIR_NAME)
}

pub fn lua_dir() -> Option<PathBuf> {
    paneflow_home().map(|home| lua_dir_in(&home))
}

pub const INIT_LUA_FILE_NAME: &str = "init.lua";

pub fn init_lua_path_in(home: &Path) -> PathBuf {
    chosen_for(&CONFIG_OF_THIS_PROCESS, home).unwrap_or_else(|| home.join(INIT_LUA_FILE_NAME))
}

pub fn init_lua_to_load(home: &Path) -> Result<PathBuf, String> {
    match chosen_for(&CONFIG_OF_THIS_PROCESS, home) {
        Some(chosen) => protected_config(home, &chosen),
        None => Ok(home.join(INIT_LUA_FILE_NAME)),
    }
}

pub fn init_lua_path() -> Option<PathBuf> {
    paneflow_home().map(|home| init_lua_path_in(&home))
}

pub fn legacy_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(LEGACY_SUBDIR).join("paneflow.json"))
}

pub fn legacy_session_path() -> Option<PathBuf> {
    let filename = if cfg!(debug_assertions) {
        "session-dev.json"
    } else {
        "session.json"
    };
    dirs::cache_dir().map(|dir| dir.join(LEGACY_SUBDIR).join(filename))
}

pub fn legacy_window_state_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("paneflow").join("window-state.json"))
}

pub fn legacy_data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join(LEGACY_SUBDIR))
}

pub fn migrate_legacy_home() -> Vec<PathBuf> {
    let Some(home) = paneflow_home().filter(|_| user_home_of_a_test().is_none()) else {
        return Vec::new();
    };
    let legacy_session = legacy_session_path().filter(|_| !state_database_path_in(&home).exists());
    let pairs: Vec<(PathBuf, PathBuf)> = [
        (legacy_config_path(), home.join("paneflow.json")),
        (legacy_session, home.join("session.json")),
        (legacy_window_state_path(), home.join("window-state.json")),
        (
            legacy_data_dir().map(|dir| dir.join("telemetry_id")),
            home.join("telemetry_id"),
        ),
    ]
    .into_iter()
    .filter_map(|(legacy, target)| legacy.map(|legacy| (legacy, target)))
    .collect();
    migrate_legacy_files_into(is_default_home(&home), &pairs)
}

fn migrate_legacy_files_into(default_home: bool, pairs: &[(PathBuf, PathBuf)]) -> Vec<PathBuf> {
    if !default_home {
        return Vec::new();
    }
    migrate_files(pairs)
}

pub fn migrate_files(pairs: &[(PathBuf, PathBuf)]) -> Vec<PathBuf> {
    let mut migrated = Vec::new();
    for (legacy, target) in pairs {
        if target.exists() || !legacy.is_file() {
            continue;
        }
        if let Some(parent) = target.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            continue;
        }
        if copy_private(legacy, target).is_ok() {
            migrated.push(target.clone());
        }
    }
    migrated
}

fn copy_private(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_home_never_imports_the_legacy_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let legacy = tmp.path().join("legacy");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join("window-state.json"), "{}").expect("window state");
        let pairs = vec![(
            legacy.join("window-state.json"),
            home.join("window-state.json"),
        )];

        assert!(migrate_legacy_files_into(false, &pairs).is_empty());
        assert!(!home.join("window-state.json").exists());
        assert_eq!(
            migrate_legacy_files_into(true, &pairs),
            vec![home.join("window-state.json")]
        );
    }

    #[test]
    fn migration_copies_only_what_is_missing_at_the_target() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let legacy = tmp.path().join("legacy");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join("paneflow.json"), "{\"theme\":\"x\"}").expect("config");
        std::fs::write(legacy.join("session.json"), "{}").expect("session");
        std::fs::create_dir_all(&home).expect("home dir");
        std::fs::write(home.join("session.json"), "{\"kept\":true}").expect("existing");

        let pairs = vec![
            (legacy.join("paneflow.json"), home.join("paneflow.json")),
            (legacy.join("session.json"), home.join("session.json")),
            (legacy.join("missing.json"), home.join("missing.json")),
        ];
        let migrated = migrate_files(&pairs);

        assert_eq!(migrated, vec![home.join("paneflow.json")]);
        assert_eq!(
            std::fs::read_to_string(home.join("paneflow.json")).expect("copied"),
            "{\"theme\":\"x\"}"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("session.json")).expect("kept"),
            "{\"kept\":true}",
            "an existing file at the new home is never overwritten"
        );
        assert!(
            legacy.join("paneflow.json").exists(),
            "the legacy file stays as a fallback for older builds"
        );
        assert!(!home.join("missing.json").exists());
    }

    #[test]
    fn home_layout_hangs_off_one_directory() {
        let home = paneflow_home().expect("home resolves on the test host");
        assert!(
            home.file_name().and_then(|n| n.to_str()) == Some(HOME_DIR_NAME)
                || std::env::var_os(HOME_ENV).is_some()
        );
        assert_eq!(config_path().expect("config"), home.join("paneflow.json"));
        assert_eq!(session_path().expect("session"), home.join("session.json"));
        assert_eq!(cache_dir().expect("cache"), home.join("cache"));
        assert_eq!(
            language_server_trust_path().expect("language server trust"),
            home.join("language-server-trust.json")
        );
        assert_eq!(worktrees_dir().expect("worktrees"), home.join("worktrees"));
        assert_eq!(init_lua_path().expect("init.lua"), home.join("init.lua"));
        assert_eq!(init_lua_path_in(&home), home.join("init.lua"));
        assert_eq!(lua_dir().expect("lua"), home.join("lua"));
        assert_eq!(host_dir_in(&home), home.join("host"));
        assert_eq!(
            host_sessions_dir_in(&home),
            home.join("host").join("sessions")
        );
    }

    #[test]
    fn host_records_hang_off_the_home_that_owns_them() {
        let home = Path::new("/srv/home/.paneflow-dev");
        assert_eq!(
            host_session_manifest_path_in(home, "550e8400-e29b-41d4-a716-446655440000"),
            home.join("host")
                .join("sessions")
                .join("550e8400-e29b-41d4-a716-446655440000.json")
        );
        assert_eq!(
            host_instance_record_path_in(home),
            home.join("host").join("instance.json")
        );
        assert_eq!(
            host_session_data_dir_in(home, "550e8400-e29b-41d4-a716-446655440000"),
            home.join("host")
                .join("session-data")
                .join("550e8400-e29b-41d4-a716-446655440000")
        );
    }

    #[test]
    fn a_dev_build_never_adopts_the_release_home_it_inherits() {
        let user = PathBuf::from(if cfg!(windows) {
            r"C:\Users\arthur"
        } else {
            "/home/arthur"
        });
        let own = user.join(HOME_DIR_NAME);
        let release = user.join(RELEASE_HOME_DIR_NAME);
        let isolated = user.join(".paneflow-dev-review");

        let resolved = |requested: Option<PathBuf>, reserved: Option<&str>| {
            resolve_home(
                requested.map(PathBuf::into_os_string),
                Some(user.clone()),
                reserved,
            )
            .map(|home| home.path)
        };

        assert_eq!(
            resolved(Some(release.clone()), Some(RELEASE_HOME_DIR_NAME)),
            Ok(own.clone()),
            "a pane of the installed app exports its home; a dev build falls back to its own"
        );
        let mut release_with_separator = release.clone().into_os_string();
        release_with_separator.push(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(
            resolved(
                Some(release_with_separator.into()),
                Some(RELEASE_HOME_DIR_NAME)
            ),
            Ok(own)
        );
        assert_eq!(
            resolved(Some(isolated.clone()), Some(RELEASE_HOME_DIR_NAME)),
            Ok(isolated),
            "an explicit isolated home is honored"
        );
        assert_eq!(
            resolved(Some(release.clone()), None),
            Ok(release),
            "a release build keeps honoring its own home"
        );
        assert_eq!(
            resolve_home(None, None, Some(RELEASE_HOME_DIR_NAME)),
            Err(NoStateHome::NoUserHome)
        );
    }

    #[test]
    fn a_home_that_is_not_a_full_path_is_refused_and_never_replaced_by_the_default_one() {
        let user = tempfile::tempdir().expect("a user folder");
        let resolved = |requested: Option<&str>| {
            resolve_home(
                requested.map(Into::into),
                Some(user.path().to_path_buf()),
                RESERVED_HOME_DIR_NAME,
            )
        };
        let foreign = if cfg!(windows) {
            ["/c/Users/you/home", r"\home", "C:home"]
        } else {
            [r"C:\Users\you\home", "~/home", "$HOME/home"]
        };
        for value in ["home", "./home", "../home", ".", " "]
            .into_iter()
            .chain(foreign)
        {
            let said = resolved(Some(value)).expect_err(value).to_string();
            assert!(
                said.starts_with(&format!("{HOME_ENV} is \"{value}\", ")),
                "{said}"
            );
            assert!(
                said.contains("Set it to the full path of a folder"),
                "{said}"
            );
        }
        for unset in [None, Some("")] {
            assert_eq!(
                resolved(unset),
                Ok(StateHome {
                    path: user.path().join(HOME_DIR_NAME),
                    requested: false,
                }),
                "an absent or empty variable keeps the default home"
            );
        }
    }

    #[test]
    fn an_isolated_home_owns_a_host_endpoint_the_default_one_does_not_share() {
        let first = Path::new("/tmp/paneflow-dev-alpha");
        let second = Path::new("/tmp/paneflow-dev-beta");
        assert_ne!(host_endpoint_path(first), host_endpoint_path(second));
        assert!(
            host_endpoint_path(first)
                .to_string_lossy()
                .contains(&home_fingerprint(first))
        );
        assert!(!is_default_home(first));
        if let Some(user) = dirs::home_dir() {
            assert!(is_default_home(&user.join(HOME_DIR_NAME)));
        }
    }

    #[test]
    fn distinct_homes_have_distinct_fingerprints_and_a_home_has_one() {
        let normal = home_fingerprint(Path::new("/home/arthur/.paneflow"));
        let dev = home_fingerprint(Path::new("/home/arthur/.paneflow-dev"));
        let isolated = home_fingerprint(Path::new("/tmp/paneflow-exercise"));
        assert_eq!(normal.len(), 16);
        assert_ne!(normal, dev);
        assert_ne!(normal, isolated);
        assert_ne!(dev, isolated);
        assert_eq!(
            home_fingerprint(Path::new("/home/arthur/.paneflow/")),
            normal,
            "a trailing separator does not change the home"
        );
        assert_eq!(
            home_fingerprint(Path::new("/home/arthur/.paneflow")),
            home_fingerprint(Path::new("/home/arthur/.paneflow")),
        );
        if cfg!(windows) {
            assert_eq!(
                home_fingerprint(Path::new(r"C:\Users\Arthur\.paneflow")),
                home_fingerprint(Path::new("c:/users/arthur/.paneflow")),
            );
        }
    }

    #[test]
    fn only_a_dev_build_reserves_the_release_host_endpoint() {
        let reserved = reserved_host_endpoint();
        if cfg!(debug_assertions) {
            let user = dirs::home_dir().expect("user home");
            assert_eq!(
                reserved,
                Some(host_endpoint_path(&user.join(RELEASE_HOME_DIR_NAME)))
            );
            assert_ne!(
                reserved,
                Some(host_endpoint_path(&user.join(HOME_DIR_NAME)))
            );
        } else {
            assert_eq!(reserved, None);
        }
    }
}
