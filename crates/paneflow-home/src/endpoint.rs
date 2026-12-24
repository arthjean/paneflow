use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const SOCKET_PATH_ENV: &str = "PANEFLOW_SOCKET_PATH";

pub const RETIRED_ENDPOINT_ENV: [&str; 3] = [
    SOCKET_PATH_ENV,
    "PANEFLOW_PANE_SERVE_ENDPOINT",
    "PANEFLOW_PANE_WINDOW_ENDPOINT",
];

#[cfg(unix)]
pub const RUNTIME_DIR_ENV: &str = "PANEFLOW_RUNTIME_DIR";

#[cfg(any(unix, test))]
const FALLBACK_RUNTIME_DIR: &str = "/tmp";

pub fn same_endpoint(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.as_os_str().eq_ignore_ascii_case(right.as_os_str())
    } else {
        left == right
    }
}

pub fn honored_endpoint_override(
    requested: Option<PathBuf>,
    reserved: Option<&Path>,
) -> Option<PathBuf> {
    requested
        .filter(|requested| !reserved.is_some_and(|reserved| same_endpoint(reserved, requested)))
}

#[cfg(unix)]
pub fn runtime_dir() -> PathBuf {
    runtime_dir_from(
        std::env::var_os(RUNTIME_DIR_ENV).as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("TMPDIR").as_deref(),
        runtime_dir_is_usable,
    )
}

#[cfg(target_os = "linux")]
pub fn runtime_dirs_of_this_user() -> Vec<PathBuf> {
    let session = std::env::var_os("XDG_RUNTIME_DIR");
    let unchosen = runtime_dir_from(
        None,
        session.as_deref(),
        std::env::var_os("TMPDIR").as_deref(),
        runtime_dir_is_usable,
    );
    let own = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
    let mut dirs = vec![runtime_dir(), unchosen];
    dirs.extend(
        session
            .map(PathBuf::from)
            .into_iter()
            .chain([own])
            .filter(|dir| dir.is_absolute() && dir.is_dir()),
    );
    dirs
}

#[cfg(any(unix, test))]
fn runtime_dir_from(
    chosen: Option<&OsStr>,
    xdg_runtime_dir: Option<&OsStr>,
    tmpdir: Option<&OsStr>,
    usable: impl Fn(&Path) -> bool,
) -> PathBuf {
    let xdg_runtime_dir = xdg_runtime_dir.filter(|_| !cfg!(target_os = "macos"));
    [chosen, xdg_runtime_dir, tmpdir]
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .find(|dir| dir.is_absolute() && usable(dir))
        .unwrap_or_else(|| PathBuf::from(FALLBACK_RUNTIME_DIR))
}

#[cfg(unix)]
fn runtime_dir_is_usable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    if !dir.is_dir() {
        return false;
    }
    let Ok(raw) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(raw.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

pub const SERVER_ENV: &str = "PANEFLOW_SERVER";

pub fn retired_socket_notice(
    socket_path: Option<&OsStr>,
    server: Option<&OsStr>,
) -> Option<String> {
    let socket = socket_path.filter(|value| !value.is_empty())?;
    if server.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    Some(format!(
        "paneflow: {SOCKET_PATH_ENV}={} is retired and ignored: the window no longer listens. \
         Set {SERVER_ENV} to reach a Paneflow server instead: unix:///path/to/server.sock, \
         npipe://pipe-name, or the label of a saved host.",
        Path::new(socket).display()
    ))
}

pub fn retired_socket_notice_from_process() -> Option<String> {
    retired_socket_notice(
        std::env::var_os(SOCKET_PATH_ENV).as_deref(),
        std::env::var_os(SERVER_ENV).as_deref(),
    )
}

const PIPE_PREFIX: &str = r"\\.\pipe\";

const NPIPE_SCHEME: &str = "npipe://";

const UNIX_SCHEME: &str = "unix://";

pub fn server_url(endpoint: &Path) -> String {
    let text = endpoint.to_string_lossy();
    match text.strip_prefix(PIPE_PREFIX) {
        Some(name) => format!("{NPIPE_SCHEME}{name}"),
        None => format!("{UNIX_SCHEME}{text}"),
    }
}

pub fn server_endpoint_from_url(url: &str) -> Option<PathBuf> {
    let url = url.trim();
    if let Some(name) = url.strip_prefix(NPIPE_SCHEME) {
        let name = name.trim_start_matches(['/', '\\']);
        return (!name.is_empty() && !name.contains(['/', '\\']))
            .then(|| PathBuf::from(format!("{PIPE_PREFIX}{name}")));
    }
    let path = url.strip_prefix(UNIX_SCHEME)?;
    path.starts_with('/').then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\{name}"))
        } else {
            PathBuf::from(format!("/run/user/1000/{name}.sock"))
        }
    }

    #[test]
    fn the_chosen_runtime_dir_comes_first_when_it_is_absolute_and_usable() {
        let folder = tempfile::tempdir().expect("tempdir");
        let chosen = folder.path().join("sockets");
        let session = folder.path().join("session");
        let resolve = |chosen: &OsStr, usable: bool| {
            runtime_dir_from(Some(chosen), None, Some(session.as_os_str()), |dir| {
                usable || dir == session
            })
        };
        assert_eq!(resolve(chosen.as_os_str(), true), chosen);
        assert_eq!(resolve(chosen.as_os_str(), false), session);
        assert_eq!(resolve(OsStr::new("relative"), true), session);
        assert_eq!(resolve(OsStr::new(""), true), session);
    }

    #[test]
    fn a_build_that_is_not_the_release_never_binds_the_release_socket() {
        let release = endpoint("paneflow");
        assert_eq!(
            honored_endpoint_override(Some(release.clone()), Some(&release)),
            None,
            "a pane of the installed app exports its socket; a dev build must not claim it"
        );
        assert_eq!(
            honored_endpoint_override(Some(release.clone()), None),
            Some(release.clone()),
            "the release build keeps honoring its own socket"
        );
        let other = endpoint("paneflow-host-0123456789abcdef");
        assert_eq!(
            honored_endpoint_override(Some(other.clone()), Some(&release)),
            Some(other)
        );
        assert_eq!(honored_endpoint_override(None, Some(&release)), None);
    }

    #[test]
    fn named_pipe_endpoints_compare_without_case() {
        let upper = PathBuf::from(r"\\.\pipe\Paneflow-IPC-ABC");
        let lower = PathBuf::from(r"\\.\pipe\paneflow-ipc-abc");
        assert_eq!(same_endpoint(&upper, &lower), cfg!(windows));
        assert!(same_endpoint(&lower, &lower));
    }

    #[cfg(unix)]
    #[test]
    fn the_runtime_dir_prefers_a_usable_xdg_dir_then_tmpdir_then_tmp() {
        let xdg = OsStr::new("/run/user/1000");
        let tmp = OsStr::new("/var/folders/xy/T");
        let all = |_: &Path| true;
        let expected_with_xdg = if cfg!(target_os = "macos") {
            PathBuf::from("/var/folders/xy/T")
        } else {
            PathBuf::from("/run/user/1000")
        };
        assert_eq!(
            runtime_dir_from(None, Some(xdg), Some(tmp), all),
            expected_with_xdg
        );
        assert_eq!(
            runtime_dir_from(None, None, Some(tmp), all),
            PathBuf::from("/var/folders/xy/T")
        );
        assert_eq!(
            runtime_dir_from(None, Some(OsStr::new("relative")), None, all),
            PathBuf::from(FALLBACK_RUNTIME_DIR)
        );
        assert_eq!(
            runtime_dir_from(None, Some(OsStr::new("")), Some(OsStr::new("")), all),
            PathBuf::from(FALLBACK_RUNTIME_DIR)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_ignores_xdg_runtime_dir() {
        let xdg = OsStr::new("/run/user/501");
        assert_eq!(
            runtime_dir_from(None, Some(xdg), None, |_| true),
            PathBuf::from(FALLBACK_RUNTIME_DIR)
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unusable_xdg_runtime_dir_falls_back_like_a_missing_one() {
        let usable_tmp = tempfile::tempdir().expect("tempdir");
        let missing = usable_tmp.path().join("missing");
        let file = usable_tmp.path().join("file");
        std::fs::write(&file, b"").expect("file");
        let tmp = usable_tmp.path().as_os_str();
        for unusable in [missing.as_os_str(), file.as_os_str(), OsStr::new("/")] {
            if unusable == OsStr::new("/") && runtime_dir_is_usable(Path::new("/")) {
                continue;
            }
            assert_eq!(
                runtime_dir_from(None, Some(unusable), Some(tmp), runtime_dir_is_usable),
                usable_tmp.path(),
                "{} is unusable",
                Path::new(unusable).display()
            );
            assert_eq!(
                runtime_dir_from(None, Some(unusable), None, runtime_dir_is_usable),
                PathBuf::from(FALLBACK_RUNTIME_DIR)
            );
        }
    }

    #[test]
    fn a_named_pipe_and_a_unix_socket_round_trip_through_their_server_url() {
        let pipe = PathBuf::from(r"\\.\pipe\paneflow-host-abc");
        assert_eq!(server_url(&pipe), "npipe://paneflow-host-abc");
        assert_eq!(
            server_endpoint_from_url("npipe://paneflow-host-abc"),
            Some(pipe)
        );
        assert_eq!(
            server_url(Path::new("/run/user/1000/paneflow-host-abc.sock")),
            "unix:///run/user/1000/paneflow-host-abc.sock"
        );
        assert_eq!(
            server_endpoint_from_url("unix:///run/user/1000/paneflow-host-abc.sock"),
            Some(PathBuf::from("/run/user/1000/paneflow-host-abc.sock"))
        );
    }

    #[test]
    fn the_retired_socket_variable_points_to_paneflow_server_unless_a_server_is_named() {
        let socket = OsStr::new("/run/user/1000/paneflow.sock");
        let notice = retired_socket_notice(Some(socket), None).expect("a notice");
        assert!(notice.contains(SOCKET_PATH_ENV), "{notice}");
        assert!(notice.contains(SERVER_ENV), "{notice}");
        assert!(notice.contains("/run/user/1000/paneflow.sock"), "{notice}");
        assert_eq!(
            retired_socket_notice(Some(socket), Some(OsStr::new(""))),
            Some(notice)
        );
        assert_eq!(
            retired_socket_notice(Some(socket), Some(OsStr::new("npipe://paneflow-host-abc"))),
            None
        );
        assert_eq!(retired_socket_notice(Some(OsStr::new("")), None), None);
        assert_eq!(retired_socket_notice(None, None), None);
    }

    #[test]
    fn a_url_without_a_known_scheme_or_target_names_no_endpoint() {
        for url in [
            "",
            "unix://",
            "unix://relative.sock",
            "npipe://",
            "npipe://a/b",
            "http://x",
        ] {
            assert_eq!(server_endpoint_from_url(url), None, "{url}");
        }
    }
}
