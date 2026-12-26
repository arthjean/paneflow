use std::path::PathBuf;
use std::time::Duration;

pub const HOST_PROTOCOL_VERSION: u32 = 1;

pub const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;

pub const MAX_REPLY_FRAME_BYTES: usize = 1024 * 1024;

pub const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

pub const ENV_HOST_ENDPOINT: &str = "PANEFLOW_HOST_ENDPOINT";

pub const METHOD_HOST_HELLO: &str = "host.hello";

pub const METHOD_AGENT_EVENT: &str = "agent.event";

pub const METHOD_AGENT_SNAPSHOT: &str = "agent.snapshot";

pub const METHOD_AGENT_FOLLOW: &str = "agent.follow";

pub const ERR_NO_CONTROLLER: i64 = -32030;

pub const ERR_SESSION_NOT_FOUND: i64 = -32020;

pub fn host_endpoint_from(raw: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    raw.filter(|value| !value.is_empty()).map(PathBuf::from)
}

pub fn host_endpoint_from_env() -> Option<PathBuf> {
    host_endpoint_from(std::env::var_os(ENV_HOST_ENDPOINT).as_deref())
}

pub fn session_id_from(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub const FIRST_ANSWER_WINDOW: Duration = Duration::from_secs(1);
pub const SHORTEST_PROBE: Duration = Duration::from_millis(100);

pub fn answer_windows(first: Duration, patience: Duration) -> impl Iterator<Item = Duration> {
    let patience = patience.max(SHORTEST_PROBE);
    let mut granted = Duration::ZERO;
    let mut next = first.max(SHORTEST_PROBE);
    std::iter::from_fn(move || {
        let left = patience.saturating_sub(granted);
        if left.is_zero() {
            return None;
        }
        let window = next.min(left);
        granted += window;
        next = next.saturating_mul(2);
        Some(window)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_windows_start_at_one_second_double_and_spend_exactly_the_patience() {
        let windows = |patience| answer_windows(FIRST_ANSWER_WINDOW, patience).collect::<Vec<_>>();
        assert_eq!(
            windows(REQUEST_DEADLINE),
            [1, 2, 4, 3].map(Duration::from_secs),
            "the former single 10 s deadline, split so a slow peer still gets 4 s"
        );
        assert_eq!(
            windows(Duration::from_secs(5)),
            [1, 2, 2].map(Duration::from_secs)
        );
        assert_eq!(
            windows(Duration::from_millis(400)),
            [Duration::from_millis(400)]
        );
        assert_eq!(
            windows(Duration::ZERO),
            [SHORTEST_PROBE],
            "an exhausted caller still looks once"
        );
    }

    #[test]
    fn a_shorter_first_window_doubles_from_itself_and_never_drops_below_the_shortest_probe() {
        let windows = |first, patience| answer_windows(first, patience).collect::<Vec<_>>();
        assert_eq!(
            windows(Duration::from_millis(100), Duration::from_secs(1)),
            [100, 200, 400, 300].map(Duration::from_millis)
        );
        assert_eq!(
            windows(Duration::ZERO, Duration::from_millis(300)),
            [SHORTEST_PROBE, Duration::from_millis(200)]
        );
    }

    #[test]
    fn endpoint_and_session_ignore_blank_environment_values() {
        use std::ffi::OsStr;

        assert_eq!(host_endpoint_from(None), None);
        assert_eq!(host_endpoint_from(Some(OsStr::new(""))), None);
        assert_eq!(
            host_endpoint_from(Some(OsStr::new("/tmp/paneflow-host.sock"))),
            Some(PathBuf::from("/tmp/paneflow-host.sock"))
        );

        assert_eq!(session_id_from(None), None);
        assert_eq!(session_id_from(Some("   ")), None);
        assert_eq!(session_id_from(Some(" abc ")), Some("abc".to_string()));
    }
}
