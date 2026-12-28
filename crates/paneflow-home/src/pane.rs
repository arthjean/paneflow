use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest as _, Sha256};

pub const PANES_DIR_NAME: &str = "panes";

pub const PANE_HOST_ENDPOINT_ENV: &str = "PANEFLOW_PANE_HOST_ENDPOINT";

const PANE_ENDPOINT_STEM: &str = "host";

const SESSION_DIR_ENV: &str = "PANEFLOW_SESSION_DIR";

pub(crate) fn was_given_the_home(home: &Path) -> bool {
    std::env::var_os(SESSION_DIR_ENV)
        .is_some_and(|session| Path::new(&session).starts_with(crate::host_dir_in(home)))
}

pub const PANE_CONTEXT_ENV: &[&str] = &[
    "PANEFLOW_SURFACE_ID",
    "PANEFLOW_WORKSPACE_ID",
    "PANEFLOW_WORKSPACE_UUID",
    "PANEFLOW_SESSION_ID",
    SESSION_DIR_ENV,
    "PANEFLOW_HOST_ENDPOINT",
    crate::endpoint::SERVER_ENV,
    "PANEFLOW_RUNTIME_GENERATION",
    "PANEFLOW_BIN_DIR",
    "PANEFLOW_AI_TOOL",
    "PANEFLOW_AI_PID",
    "PANEFLOW_TMUX_TEAM",
    PANE_HOST_ENDPOINT_ENV,
];

pub const SANDBOX_SID_PREFIX: &str = "S-1-9-1347";

pub fn panes_dir_in(home: &Path) -> PathBuf {
    home.join(PANES_DIR_NAME)
}

pub fn pane_dir_in(home: &Path, session: &str) -> PathBuf {
    panes_dir_in(home).join(pane_dir_name(session))
}

fn leading_digest_bits(identity: &[u8]) -> u128 {
    Sha256::digest(identity)
        .iter()
        .take(16)
        .fold(0, |bits, byte| bits << 8 | u128::from(*byte))
}

fn pane_dir_name(session: &str) -> String {
    const CASE_INSENSITIVE_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let digest = leading_digest_bits(session.as_bytes());
    (1..=16)
        .map(|letter| digest >> (128 - 5 * letter) & 31)
        .map(|index| char::from(CASE_INSENSITIVE_ALPHABET[index as usize]))
        .collect()
}

pub fn is_pane_session_name(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 64
        && session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(unix)]
pub fn pane_endpoint_path(home: &Path, session: &str) -> PathBuf {
    pane_dir_in(home, session).join(format!("{PANE_ENDPOINT_STEM}.sock"))
}

#[cfg(windows)]
pub fn pane_endpoint_path(home: &Path, session: &str) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\{}{session}-{PANE_ENDPOINT_STEM}",
        pane_pipe_prefix(home)
    ))
}

#[cfg(windows)]
fn pane_pipe_prefix(home: &Path) -> String {
    format!("paneflow-pane-{}-", crate::home_fingerprint(home))
}

#[cfg(unix)]
fn is_pane_endpoint_of(home: &Path, path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    let Ok(rest) = path.strip_prefix(panes_dir_in(home)) else {
        return false;
    };
    let mut parts = rest.components();
    let (Some(Component::Normal(dir)), Some(Component::Normal(file)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    dir.to_str().is_some_and(is_pane_session_name)
        && file == OsStr::new(&format!("{PANE_ENDPOINT_STEM}.sock"))
}

#[cfg(windows)]
fn is_pane_endpoint_of(home: &Path, path: &Path) -> bool {
    endpoint_session(home, path)
        .is_some_and(|session| crate::same_endpoint(&pane_endpoint_path(home, &session), path))
}

#[cfg(windows)]
fn endpoint_session(home: &Path, path: &Path) -> Option<String> {
    let mut components = path.components();
    let (Some(Component::Prefix(_)), Some(Component::RootDir), Some(Component::Normal(name)), None) = (
        components.next(),
        components.next(),
        components.next(),
        components.next(),
    ) else {
        return None;
    };
    let name = name.to_str()?;
    let prefix = pane_pipe_prefix(home);
    let session = name
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(&prefix))
        .and_then(|_| name.get(prefix.len()..))?
        .strip_suffix(&format!("-{PANE_ENDPOINT_STEM}"))?;
    is_pane_session_name(session).then(|| session.to_string())
}

pub fn pane_endpoint_from(home: &Path, raw: Option<&OsStr>) -> Option<PathBuf> {
    let path = PathBuf::from(raw.filter(|raw| !raw.is_empty())?);
    is_pane_endpoint_of(home, &path).then_some(path)
}

pub fn pane_endpoint_for_current_home() -> Option<PathBuf> {
    let home = crate::paneflow_home()?;
    pane_endpoint_from(&home, std::env::var_os(PANE_HOST_ENDPOINT_ENV).as_deref())
}

pub fn pane_sandbox_sid(session: &str) -> String {
    sandbox_sid(1, session.as_bytes())
}

pub fn folder_sandbox_sid(identity: &[u8]) -> String {
    sandbox_sid(2, identity)
}

fn sandbox_sid(kind: u32, identity: &[u8]) -> String {
    let digest = leading_digest_bits(identity);
    let [a, b, c, d] = [96, 64, 32, 0].map(|shift| (digest >> shift) as u32);
    format!("{SANDBOX_SID_PREFIX}-{kind}-{a}-{b}-{c}-{d}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from(if cfg!(windows) {
            r"C:\Users\someone\.paneflow-dev"
        } else {
            "/home/someone/.paneflow-dev"
        })
    }

    const SESSION: &str = "0b5f3c1e-7d1a-4f0e-9a4b-2c8d6e1f3a5b";

    #[test]
    fn each_session_has_its_own_endpoint_and_its_home_honors_it() {
        let path = pane_endpoint_path(&home(), SESSION);
        assert_ne!(
            path,
            pane_endpoint_path(&home(), "0b5f3c1e-7d1a-4f0e-9a4b-2c8d6e1f3a5c")
        );
        assert_eq!(
            pane_endpoint_from(&home(), Some(path.as_os_str())),
            Some(path)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pane_endpoint_in_a_home_under_the_macos_temporary_directory_fits_its_sun_path() {
        const MACOS_SUN_PATH_BYTES: usize = 104;
        let home = Path::new("/var/folders/q5/xlpmsm3s0x30clpb_kxky0lr0000gn/T/.tmpqF8gmf");
        let longest_session = "s".repeat(64);
        for session in [SESSION, &longest_session] {
            let endpoint = pane_endpoint_path(home, session);
            let bytes = endpoint.as_os_str().len();
            assert!(
                bytes < MACOS_SUN_PATH_BYTES,
                "{bytes} bytes: {}",
                endpoint.display()
            );
        }
    }

    #[test]
    fn sessions_built_to_share_a_home_fingerprint_share_no_directory_and_no_sid() {
        let aimed = "d4e3cc6a-bf33-727d-6682-21932bf2f92b";
        assert_eq!(
            crate::home_fingerprint(Path::new(SESSION)),
            crate::home_fingerprint(Path::new(aimed))
        );
        assert_ne!(pane_dir_in(&home(), SESSION), pane_dir_in(&home(), aimed));
        assert_ne!(pane_sandbox_sid(SESSION), pane_sandbox_sid(aimed));
    }

    #[test]
    fn a_pane_name_and_sid_are_the_leading_bits_of_the_sha_256_of_the_session() {
        assert_eq!(pane_dir_name("abc"), "xj4bnp4pahh6uqkb");
        assert_eq!(
            pane_sandbox_sid("abc"),
            "S-1-9-1347-1-3128432319-2399260650-1094795486-1571693091"
        );
    }

    #[test]
    fn an_endpoint_of_another_home_or_a_retired_server_is_not_honored() {
        let host = pane_endpoint_path(&home(), SESSION);
        for retired in ["serve", "window"] {
            let name = host.to_string_lossy().replace(PANE_ENDPOINT_STEM, retired);
            assert_eq!(
                pane_endpoint_from(&home(), Some(OsStr::new(&name))),
                None,
                "{name}"
            );
        }
        let other = PathBuf::from(if cfg!(windows) {
            r"C:\Users\someone\.paneflow-other"
        } else {
            "/home/someone/.paneflow-other"
        });
        assert_eq!(pane_endpoint_from(&other, Some(host.as_os_str())), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_pane_endpoint_must_lie_under_the_home_panes_directory() {
        let honored = |raw: &str| pane_endpoint_from(&home(), Some(raw.as_ref()));
        assert!(
            honored(&format!(
                "/home/someone/.paneflow-dev/panes/{SESSION}/host.sock"
            ))
            .is_some()
        );
        for refused in [
            "/run/user/1000/paneflow-host-0123.sock".to_string(),
            format!("/home/someone/.paneflow-dev/panes/{SESSION}/../x/host.sock"),
            format!("/home/someone/.paneflow-dev/panes/{SESSION}/sub/host.sock"),
            "/home/someone/.paneflow-dev/panes/host.sock".to_string(),
            format!("panes/{SESSION}/host.sock"),
            "/home/someone/.paneflow-dev/panes/a b/host.sock".to_string(),
            String::new(),
        ] {
            assert_eq!(honored(&refused), None, "{refused}");
        }
        assert_eq!(pane_endpoint_from(&home(), None), None);
    }

    #[test]
    fn a_session_name_is_one_plain_token() {
        assert!(is_pane_session_name(SESSION));
        for refused in ["", "..", "a/b", r"a\b", "a b", &"x".repeat(65)] {
            assert!(!is_pane_session_name(refused), "{refused}");
        }
    }

    #[test]
    fn each_session_has_its_own_sandbox_sid_under_the_paneflow_authority() {
        let sid = pane_sandbox_sid(SESSION);
        assert!(
            sid.starts_with(&format!("{SANDBOX_SID_PREFIX}-1-")),
            "{sid}"
        );
        assert_eq!(sid, pane_sandbox_sid(SESSION));
        assert_ne!(sid, pane_sandbox_sid("another-session"));
        assert_ne!(sid, folder_sandbox_sid(SESSION.as_bytes()));
    }
}
