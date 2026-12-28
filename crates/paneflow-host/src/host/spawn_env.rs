use super::*;

pub(super) fn resolve_cwd(requested: Option<&str>) -> PathBuf {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(raw);
        if path.is_dir() {
            return path;
        }
        log::warn!(
            "paneflow-host: requested cwd {raw:?} is not a directory; using the home directory"
        );
    }
    account_home().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub(super) fn launch_cwd(requested: Option<&str>, sandboxed: bool) -> PathBuf {
    if cfg!(windows)
        && sandboxed
        && let Some(asked) = requested.map(str::trim).filter(|asked| !asked.is_empty())
    {
        return PathBuf::from(asked);
    }
    resolve_cwd(requested)
}

pub fn account_home() -> Option<PathBuf> {
    #[cfg(windows)]
    let raw = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let raw = std::env::var_os("HOME");
    raw.map(PathBuf::from).filter(|p| p.is_dir())
}

pub fn default_shell() -> (String, Vec<String>) {
    use paneflow_config::schema::ShellInvocation;

    match paneflow_config::loader::load_config().shell_invocation(None, usable_executable) {
        ShellInvocation::Found { program, args } => (program, args),
        ShellInvocation::PlatformDefault => (platform_default_shell(), Vec::new()),
        ShellInvocation::Missing { command } => {
            log::warn!(
                "paneflow-host: configured default_shell {command:?} is not usable; falling back"
            );
            (platform_default_shell(), Vec::new())
        }
    }
}

fn usable_executable(candidate: &str) -> Option<String> {
    let path = PathBuf::from(candidate);
    if path.is_absolute() {
        return path.is_file().then(|| candidate.to_string());
    }
    which::which_all(candidate)
        .ok()?
        .find(|program| paneflow_process::may_run(program))
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn platform_default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| usable_executable(&s))
        .unwrap_or_else(|| "/bin/sh".to_string())
}

#[cfg(windows)]
fn platform_default_shell() -> String {
    ["pwsh.exe", "powershell.exe"]
        .iter()
        .find_map(|name| usable_executable(name))
        .or_else(|| {
            std::env::var("COMSPEC")
                .ok()
                .filter(|s| PathBuf::from(s).is_file())
        })
        .unwrap_or_else(|| "cmd.exe".to_string())
}

pub fn launch_env(
    session: &SessionId,
    generation: SessionGeneration,
    workspace: Option<&WorkspaceId>,
    home: &Path,
    endpoint: &Path,
    helper_dir: Option<&Path>,
    user: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    const PROTECTED: &[&str] = &[
        "TERM",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "SHLVL",
        "PANEFLOW_SESSION_ID",
        "PANEFLOW_SESSION_DIR",
        "PANEFLOW_WORKSPACE_UUID",
        "PANEFLOW_HOST_ENDPOINT",
        "PANEFLOW_RUNTIME_GENERATION",
        "PANEFLOW_HOME",
        paneflow_home::SERVER_ENV,
        paneflow_home::PANE_HOST_ENDPOINT_ENV,
        paneflow_config::schema::SANDBOX_REQUEST_ENV,
        paneflow_config::schema::SANDBOX_FOLDER_ENV,
    ];
    let mut env = BTreeMap::new();
    for (key, value) in user {
        #[cfg(windows)]
        let key = key.to_uppercase();
        #[cfg(not(windows))]
        let key = key.clone();
        if !crate::env::is_valid_env_name(&key)
            || crate::env::is_forbidden_child_env_key(&key)
            || crate::env::is_inherited_host_terminal_env_key(&key)
            || PROTECTED.contains(&key.as_str())
        {
            continue;
        }
        env.insert(key, value.clone());
    }
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    env.insert("COLORTERM".to_string(), "truecolor".to_string());
    env.insert("TERM_PROGRAM".to_string(), "ghostty".to_string());
    env.insert(
        "TERM_PROGRAM_VERSION".to_string(),
        paneflow_terminal_ghostty::GHOSTTY_APP_VERSION.to_string(),
    );
    env.insert("SHLVL".to_string(), "0".to_string());
    if std::env::var("LANG").map_or(true, |v| v.is_empty()) {
        env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
    }
    env.insert("PANEFLOW_SESSION_ID".to_string(), session.to_string());
    env.insert(
        "PANEFLOW_SESSION_DIR".to_string(),
        paneflow_home::host_session_data_dir_in(home, session.as_str())
            .display()
            .to_string(),
    );
    if let Some(workspace) = workspace {
        env.insert("PANEFLOW_WORKSPACE_UUID".to_string(), workspace.to_string());
    }
    env.insert(
        "PANEFLOW_HOST_ENDPOINT".to_string(),
        endpoint.display().to_string(),
    );
    env.insert(
        paneflow_home::SERVER_ENV.to_string(),
        paneflow_home::server_url(endpoint),
    );
    env.insert(
        "PANEFLOW_RUNTIME_GENERATION".to_string(),
        generation.to_string(),
    );
    env.insert("PANEFLOW_HOME".to_string(), home.display().to_string());
    if let Some(helper_dir) = helper_dir {
        let retired = env
            .insert(
                "PANEFLOW_BIN_DIR".to_string(),
                helper_dir.display().to_string(),
            )
            .map(PathBuf::from);
        let inherited = std::env::var("PATH").ok();
        let existing = env.get("PATH").map(String::as_str).or(inherited.as_deref());
        let retired: Vec<&Path> = retired
            .iter()
            .map(PathBuf::as_path)
            .chain([helper_dir])
            .collect();
        let pruned =
            existing.and_then(|path| crate::helpers::without_helper_dirs(path, home, &retired));
        if let Some(path) = crate::helpers::prepend_to_path(pruned.as_deref(), helper_dir) {
            env.insert("PATH".to_string(), path);
        }
    }
    env
}

pub fn sandbox_env(env: &mut BTreeMap<String, String>, home: &Path, session: &SessionId) {
    let endpoint = paneflow_home::pane_endpoint_path(home, session.as_str());
    env.insert(
        paneflow_home::SERVER_ENV.to_string(),
        paneflow_home::server_url(&endpoint),
    );
    let endpoint = endpoint.display().to_string();
    env.insert("PANEFLOW_HOST_ENDPOINT".to_string(), endpoint.clone());
    env.insert(paneflow_home::PANE_HOST_ENDPOINT_ENV.to_string(), endpoint);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_terminal_names_the_server_it_was_started_by_and_a_user_value_cannot_replace_it() {
        let home = tempfile::tempdir().expect("a home");
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let session = SessionId::new();
        let user = BTreeMap::from([(
            paneflow_home::SERVER_ENV.to_string(),
            "unix:///elsewhere.sock".to_string(),
        )]);
        let env = launch_env(
            &session,
            SessionGeneration::FIRST,
            None,
            home.path(),
            &endpoint,
            None,
            &user,
        );
        let named = env
            .get(paneflow_home::SERVER_ENV)
            .expect("the terminal names its server");
        assert_eq!(named, &paneflow_home::server_url(&endpoint));
        assert_eq!(
            paneflow_home::server_endpoint_from_url(named),
            Some(endpoint)
        );
        assert!(paneflow_home::PANE_CONTEXT_ENV.contains(&paneflow_home::SERVER_ENV));
    }

    #[test]
    fn a_sandboxed_pane_names_its_server_and_never_the_retired_window_socket() {
        let home = tempfile::tempdir().expect("a home");
        let session = SessionId::new();
        let mut env = BTreeMap::new();
        sandbox_env(&mut env, home.path(), &session);
        let host = paneflow_home::pane_endpoint_path(home.path(), session.as_str());
        assert_eq!(
            env.get(paneflow_home::SERVER_ENV),
            Some(&paneflow_home::server_url(&host)),
            "{env:?}"
        );
        assert!(!env.contains_key(paneflow_home::SOCKET_PATH_ENV), "{env:?}");
    }
}
