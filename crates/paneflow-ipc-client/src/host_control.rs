use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::IpcTransport;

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

type HostRequest = dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync;

pub struct HostTransport {
    send: Box<HostRequest>,
    calls: AtomicU64,
    listed_sessions: Mutex<Vec<(u64, String)>>,
}

impl HostTransport {
    pub fn through(
        send: impl Fn(&str, Value) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            send: Box::new(send),
            calls: AtomicU64::new(0),
            listed_sessions: Mutex::new(Vec::new()),
        }
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let result = (self.send)(method, params)?;
        if method == SURFACE_LIST {
            *self.lock_listed_sessions() = listed_sessions(&result);
        }
        Ok(result)
    }

    fn lock_listed_sessions(&self) -> std::sync::MutexGuard<'_, Vec<(u64, String)>> {
        self.listed_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn listed_session(&self, surface_id: u64) -> Option<String> {
        self.lock_listed_sessions()
            .iter()
            .find(|(listed, _)| *listed == surface_id)
            .map(|(_, session)| session.clone())
    }

    fn session_for(&self, surface_id: u64) -> Result<String, String> {
        if let Some(session) = self.listed_session(surface_id) {
            return Ok(session);
        }
        self.request(SURFACE_LIST, json!({}))?;
        self.listed_session(surface_id)
            .ok_or_else(|| format!("Surface not found: no pane {surface_id} on this host"))
    }

    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

const SURFACE_LIST: &str = "surface.list";

fn listed_sessions(result: &Value) -> Vec<(u64, String)> {
    result
        .get("surfaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|surface| {
            Some((
                surface.get("surface_id")?.as_u64()?,
                surface.get("session")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn addressed_surface(method: &str, params: &Value) -> Option<u64> {
    if !method.starts_with("surface.") || method == SURFACE_LIST || params.get("session").is_some()
    {
        return None;
    }
    params.get("surface_id")?.as_u64()
}

impl IpcTransport for HostTransport {
    fn call(&self, method: &str, mut params: Value) -> Result<Value, String> {
        let Some(surface_id) = addressed_surface(method, &params) else {
            return self.request(method, params);
        };
        let session = self.session_for(surface_id)?;
        if let Some(object) = params.as_object_mut() {
            object.insert("session".into(), Value::String(session.clone()));
        }
        self.request(method, params).map_err(|message| {
            if message.starts_with(&format!("paneflow error {ERR_SESSION_NOT_FOUND}:")) {
                format!(
                    "Surface not found: pane {surface_id} (session {session}) has left this host"
                )
            } else {
                message
            }
        })
    }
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
    fn only_surface_calls_by_alias_are_readdressed_to_their_session() {
        assert_eq!(
            addressed_surface("surface.read", &json!({"surface_id": 2})),
            Some(2)
        );
        assert_eq!(
            addressed_surface("surface.read", &json!({"surface_id": 2, "session": "s"})),
            None
        );
        assert_eq!(
            addressed_surface("surface.list", &json!({"surface_id": 2})),
            None
        );
        assert_eq!(
            addressed_surface("fleet.list", &json!({"surface_id": 2})),
            None
        );
        assert_eq!(addressed_surface("surface.read", &json!({})), None);
    }

    #[test]
    fn a_surface_list_maps_each_alias_to_its_session() {
        let listed = listed_sessions(&json!({"surfaces": [
            {"surface_id": 1, "session": "a"},
            {"surface_id": 2, "session": "b"},
            {"surface_id": 3},
        ]}));
        assert_eq!(listed, vec![(1, "a".to_string()), (2, "b".to_string())]);
        assert!(listed_sessions(&json!({})).is_empty());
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
