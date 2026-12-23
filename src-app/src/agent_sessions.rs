use paneflow_agent_config::RuntimeSessionReader;

use crate::agent_launcher::TerminalAgent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionAgent {
    agent: TerminalAgent,
    reader: RuntimeSessionReader,
}

impl SessionAgent {
    pub fn of(agent: TerminalAgent) -> Option<SessionAgent> {
        agent.runtime().sessions.map(|sessions| SessionAgent {
            agent,
            reader: sessions.reader,
        })
    }

    pub fn all() -> impl Iterator<Item = SessionAgent> {
        TerminalAgent::all().filter_map(SessionAgent::of)
    }

    pub(crate) fn index(self) -> usize {
        SessionAgent::all()
            .position(|agent| agent == self)
            .unwrap_or_default()
    }

    pub(crate) fn reader(self) -> RuntimeSessionReader {
        self.reader
    }

    pub(crate) fn terminal_agent(self) -> TerminalAgent {
        self.agent
    }

    pub(crate) fn label(self) -> &'static str {
        self.agent.display_name()
    }
}

#[cfg(test)]
pub(crate) fn session_agent_of(agent: TerminalAgent) -> SessionAgent {
    SessionAgent::of(agent).expect("the runtime declares a session reader")
}

pub(crate) const SESSION_AGENT_COUNT: usize = paneflow_agent_config::SESSION_RUNTIME_COUNT;
pub(crate) const MAX_SESSION_ID_CHARS: usize = 128;

pub mod cache {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, SystemTime};

    use super::{SessionAgent, SessionMeta};

    pub const MAX_CACHE_ENTRIES: usize = 10;

    fn next_access_seq() -> u64 {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        SEQ.fetch_add(1, Ordering::Relaxed)
    }

    const MTIME_FUZZ: Duration = Duration::from_millis(1);

    struct Entry {
        mtime: SystemTime,
        sessions: Vec<SessionMeta>,
        omitted: usize,
        access_seq: u64,
    }

    fn store() -> &'static Mutex<HashMap<(SessionAgent, String), Entry>> {
        static CACHE: OnceLock<Mutex<HashMap<(SessionAgent, String), Entry>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn within_fuzz(cached: SystemTime, observed: SystemTime) -> bool {
        match observed.duration_since(cached) {
            Ok(delta) => delta < MTIME_FUZZ,
            Err(_) => false,
        }
    }

    pub fn lookup_with_mtime(
        agent: SessionAgent,
        cwd: &str,
        observed: SystemTime,
    ) -> Option<(Vec<SessionMeta>, usize)> {
        let mut guard = match store().lock() {
            Ok(g) => g,
            Err(p) => {
                tracing::warn!(
                    target: "paneflow_app::agent_sessions",
                    "session cache mutex poisoned on lookup; using potentially stale data \
                     (a previous thread panicked while holding the lock)"
                );
                p.into_inner()
            }
        };
        let entry = guard.get_mut(&(agent, cwd.to_string()))?;
        if within_fuzz(entry.mtime, observed) {
            entry.access_seq = next_access_seq();
            Some((entry.sessions.clone(), entry.omitted))
        } else {
            None
        }
    }

    pub fn store_result_with_mtime(
        agent: SessionAgent,
        cwd: &str,
        mtime: SystemTime,
        sessions: &[SessionMeta],
        omitted: usize,
    ) {
        let mut guard = match store().lock() {
            Ok(g) => g,
            Err(p) => {
                tracing::warn!(
                    target: "paneflow_app::agent_sessions",
                    "session cache mutex poisoned on store_result; overwriting entry \
                     (a previous thread panicked while holding the lock)"
                );
                p.into_inner()
            }
        };
        let key = (agent, cwd.to_string());
        if guard.len() >= MAX_CACHE_ENTRIES
            && !guard.contains_key(&key)
            && let Some((victim_key, victim_seq)) = guard
                .iter()
                .map(|(k, v)| (k.clone(), v.access_seq))
                .min_by_key(|(_, seq)| *seq)
        {
            tracing::debug!(
                target: "paneflow_app::agent_sessions",
                "session cache LRU eviction: (agent={:?}, cwd={}) seq={}",
                victim_key.0, victim_key.1, victim_seq,
            );
            guard.remove(&victim_key);
        }
        guard.insert(
            key,
            Entry {
                mtime,
                sessions: sessions.to_vec(),
                omitted,
                access_seq: next_access_seq(),
            },
        );
    }

    #[cfg(test)]
    pub fn clear() {
        let cache = store();
        match cache.lock() {
            Ok(mut g) => g.clear(),
            Err(p) => p.into_inner().clear(),
        }
        cache.clear_poison();
    }

    #[cfg(test)]
    mod tests {
        use super::{MTIME_FUZZ, within_fuzz};
        use std::time::{Duration, SystemTime};
        use tracing_test::traced_test;

        fn serial() -> std::sync::MutexGuard<'static, ()> {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            LOCK.lock().unwrap_or_else(|e| e.into_inner())
        }

        #[test]
        fn within_fuzz_accepts_subms_drift() {
            let cached = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
            let observed = cached + Duration::from_micros(500);
            assert!(
                within_fuzz(cached, observed),
                "{:?} sub-ms drift should be tolerated",
                MTIME_FUZZ,
            );
        }

        #[test]
        fn within_fuzz_rejects_real_change() {
            let cached = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
            let observed = cached + Duration::from_millis(5);
            assert!(
                !within_fuzz(cached, observed),
                "5 ms drift (well past {:?}) should invalidate",
                MTIME_FUZZ,
            );
        }

        #[test]
        fn within_fuzz_accepts_exact_match() {
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
            assert!(within_fuzz(t, t));
        }

        #[test]
        fn within_fuzz_rejects_backwards_drift() {
            let cached = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
            let observed = cached - Duration::from_millis(10);
            assert!(!within_fuzz(cached, observed));
        }

        #[test]
        fn session_cache_evicts_lru() {
            use super::Entry;
            let _serial = serial();
            super::clear();
            {
                let mut guard = super::store().lock().expect("lock");
                for i in 0..super::MAX_CACHE_ENTRIES {
                    let key = (
                        crate::agent_sessions::session_agent_of(
                            crate::agent_launcher::TerminalAgent::ClaudeCode,
                        ),
                        format!("/proj-{i}"),
                    );
                    guard.insert(
                        key,
                        Entry {
                            mtime: SystemTime::UNIX_EPOCH,
                            sessions: Vec::new(),
                            omitted: 0,
                            access_seq: super::next_access_seq(),
                        },
                    );
                }
                assert_eq!(guard.len(), super::MAX_CACHE_ENTRIES);
                assert!(guard.contains_key(&(
                    crate::agent_sessions::session_agent_of(
                        crate::agent_launcher::TerminalAgent::ClaudeCode
                    ),
                    "/proj-0".to_string()
                )));
            }
            super::store_result_with_mtime(
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                "/proj-N",
                SystemTime::UNIX_EPOCH,
                &[],
                0,
            );
            {
                let guard = super::store().lock().expect("lock");
                assert_eq!(
                    guard.len(),
                    super::MAX_CACHE_ENTRIES,
                    "cache must stay at cap after store_result eviction"
                );
                assert!(
                    guard.contains_key(&(
                        crate::agent_sessions::session_agent_of(
                            crate::agent_launcher::TerminalAgent::ClaudeCode
                        ),
                        "/proj-N".to_string()
                    )),
                    "new entry must be present"
                );
                assert!(
                    !guard.contains_key(&(
                        crate::agent_sessions::session_agent_of(
                            crate::agent_launcher::TerminalAgent::ClaudeCode
                        ),
                        "/proj-0".to_string()
                    )),
                    "LRU victim (proj-0) must have been evicted"
                );
            }
            super::clear();
        }

        #[test]
        #[traced_test]
        fn poisoned_session_cache_logs_warning() {
            let _serial = serial();
            super::clear();
            let _ = std::thread::spawn(|| {
                let _guard = super::store().lock().expect("lock cache for poison");
                panic!("force session cache poison");
            })
            .join();

            super::store_result_with_mtime(
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                "/poisoned",
                SystemTime::UNIX_EPOCH,
                &[],
                0,
            );

            assert!(
                logs_contain("session cache mutex poisoned on store_result"),
                "poison recovery warning should be emitted"
            );
            super::clear();
        }

        #[test]
        fn lookup_with_mtime_invalidates_on_leaf_file_advance() {
            use super::super::SessionMeta;

            let _serial = serial();
            super::clear();
            let cached = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
            let advanced = cached + Duration::from_secs(1);
            let sessions = vec![SessionMeta {
                agent: crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                session_id: "s1".into(),
                timestamp: "2026-07-03T10:00:00Z".into(),
                cwd: "/repo".into(),
                summary: Some("old".into()),
            }];

            super::store_result_with_mtime(
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                "/repo",
                cached,
                &sessions,
                7,
            );
            let (hit, omitted) = super::lookup_with_mtime(
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                "/repo",
                cached,
            )
            .expect("same fingerprint should hit");
            assert_eq!(hit.len(), 1);
            assert_eq!(hit[0].session_id, "s1");
            assert_eq!(omitted, 7);
            assert!(
                super::lookup_with_mtime(
                    crate::agent_sessions::session_agent_of(
                        crate::agent_launcher::TerminalAgent::ClaudeCode
                    ),
                    "/repo",
                    advanced
                )
                .is_none(),
                "advanced leaf-file fingerprint should invalidate"
            );
            super::clear();
        }
    }
}

pub fn enabled_session_agents_from_config(
    cfg: &paneflow_config::schema::PaneFlowConfig,
) -> Vec<SessionAgent> {
    crate::agent_launcher::TerminalAgent::visible(cfg)
        .into_iter()
        .filter_map(SessionAgent::of)
        .collect()
}

pub(crate) fn read_sessions_for_cwd_with_omitted(
    agent: SessionAgent,
    cwd: &str,
    claude: Option<&paneflow_agent_config::ClaudePaths>,
) -> (Vec<SessionMeta>, usize) {
    match agent.reader() {
        RuntimeSessionReader::Claude => {
            crate::claude_sessions::read_sessions_for_cwd_with_omitted(agent, cwd, claude)
        }
        RuntimeSessionReader::Codex => {
            crate::codex_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::OpenCode => {
            crate::opencode_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::Pi => {
            crate::pi_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::Gemini => {
            crate::command_sessions::read_gemini_sessions_for_cwd(agent, cwd)
        }
        RuntimeSessionReader::Grok => {
            crate::grok_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::Vibe => {
            crate::vibe_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::Goose => {
            crate::goose_sessions::read_sessions_for_cwd_with_omitted(agent, cwd)
        }
        RuntimeSessionReader::Fx => crate::command_sessions::read_fx_sessions_for_cwd(agent, cwd),
    }
}

pub(crate) const SIDEBAR_SESSION_RETAINED_PER_SOURCE: usize = 100;

pub(crate) fn clean_session_label(raw: &str, max_chars: usize) -> Option<String> {
    let filtered: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = filtered.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }

    let mut chars = collapsed.chars();
    let mut label: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    Some(label)
}

pub(crate) fn is_valid_session_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_SESSION_ID_CHARS {
        return false;
    }
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn trim_trailing_path_separators(path: &str) -> &str {
    let mut end = path.len();
    while end > 0 {
        let current = &path[..end];
        let Some(ch) = current.chars().next_back() else {
            break;
        };
        if ch != '/' && ch != '\\' {
            break;
        }
        if end <= 1 || (end == 3 && path.as_bytes().get(1) == Some(&b':')) {
            break;
        }
        end -= ch.len_utf8();
    }
    &path[..end]
}

pub(crate) fn cwd_matches(recorded: &str, scanned: &str) -> bool {
    #[cfg(windows)]
    {
        fn normalize(path: &str) -> String {
            trim_trailing_path_separators(path)
                .replace('/', "\\")
                .to_ascii_lowercase()
        }
        normalize(recorded) == normalize(scanned)
    }
    #[cfg(not(windows))]
    {
        trim_trailing_path_separators(recorded) == trim_trailing_path_separators(scanned)
    }
}

#[derive(Debug, Clone)]
pub struct SessionMeta {
    pub agent: SessionAgent,
    pub session_id: String,
    pub timestamp: String,
    pub cwd: String,
    pub summary: Option<String>,
}

pub(crate) fn collect_recent_sessions<I>(sessions: I, cap: usize) -> (Vec<SessionMeta>, usize)
where
    I: IntoIterator<Item = SessionMeta>,
{
    let mut collector = RecentSessionCollector::new(cap);
    for session in sessions {
        collector.push(session);
    }
    collector.finish()
}

pub(crate) struct RecentSessionCollector {
    retained: Vec<SessionMeta>,
    omitted: usize,
    cap: usize,
    sorted: bool,
}

impl RecentSessionCollector {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            retained: Vec::with_capacity(cap),
            omitted: 0,
            cap,
            sorted: false,
        }
    }

    pub(crate) fn push(&mut self, session: SessionMeta) {
        let cap = self.cap;
        let retained = &mut self.retained;
        let omitted = &mut self.omitted;
        if cap == 0 {
            *omitted = omitted.saturating_add(1);
            return;
        }

        if retained.len() < cap {
            retained.push(session);
            if retained.len() == cap {
                retained.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
                self.sorted = true;
            }
            return;
        }

        if !self.sorted {
            retained.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
            self.sorted = true;
        }

        if retained
            .last()
            .is_some_and(|oldest| session.timestamp > oldest.timestamp)
        {
            let insert_at =
                retained.partition_point(|existing| existing.timestamp >= session.timestamp);
            retained.insert(insert_at, session);
            retained.pop();
        }
        *omitted = omitted.saturating_add(1);
    }

    pub(crate) fn finish(mut self) -> (Vec<SessionMeta>, usize) {
        if !self.sorted {
            self.retained.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        }
        self.retained.shrink_to_fit();
        (self.retained, self.omitted)
    }
}

pub fn format_relative_time(iso8601: &str) -> String {
    let now_secs = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => return iso8601_safe_fallback(iso8601),
    };

    match parse_iso8601_to_unix_secs(iso8601) {
        Some(ts_secs) => {
            let delta = now_secs.saturating_sub(ts_secs);
            relative_label(delta)
        }
        None => iso8601_safe_fallback(iso8601),
    }
}

fn iso8601_safe_fallback(iso8601: &str) -> String {
    iso8601
        .split('T')
        .next()
        .unwrap_or(iso8601)
        .chars()
        .take(10)
        .collect()
}

fn relative_label(delta_secs: i64) -> String {
    if delta_secs < 60 {
        return "just now".to_string();
    }
    if delta_secs < 3_600 {
        return format!("{}m ago", delta_secs / 60);
    }
    if delta_secs < 86_400 {
        return format!("{}h ago", delta_secs / 3_600);
    }
    if delta_secs < 30 * 86_400 {
        return format!("{}d ago", delta_secs / 86_400);
    }
    if delta_secs < 365 * 86_400 {
        return format!("{}mo ago", delta_secs / (30 * 86_400));
    }
    format!("{}y ago", delta_secs / (365 * 86_400))
}

fn parse_iso8601_to_unix_secs(iso: &str) -> Option<i64> {
    let (date, rest) = iso.split_once('T')?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;

    let time = rest
        .split_once(['Z', '+', '-'])
        .map(|(t, _)| t)
        .unwrap_or(rest);
    let time = time.split('.').next().unwrap_or(time);
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: i64 = time_parts.next().unwrap_or("0").parse().ok()?;

    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y.div_euclid(400);
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let month_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = 153_i64
        .checked_mul(month_adj)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let doe = (yoe * 365 + yoe / 4 - yoe / 100).checked_add(doy)?;
    let days_since_epoch = era
        .checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)?;

    let hms = hour
        .checked_mul(3_600)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?;

    days_since_epoch.checked_mul(86_400)?.checked_add(hms)
}

pub(crate) fn unix_millis_to_iso8601(millis: u64) -> String {
    let secs = millis / 1_000;
    let seconds_of_day = secs % 86_400;
    let days_since_epoch = (secs / 86_400) as i64;
    let shifted = days_since_epoch + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_index = (5 * doy + 2) / 153;
    let day = doy - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds_of_day / 3_600,
        seconds_of_day % 3_600 / 60,
        seconds_of_day % 60,
        millis % 1_000
    )
}

pub(crate) enum CappedLine {
    Eof,
    Oversized(u64),
    Line(String, u64),
}

pub(crate) fn read_capped_line<R: std::io::BufRead>(
    reader: &mut R,
    skip_limit: u64,
) -> std::io::Result<CappedLine> {
    use std::io::{BufRead, Read};

    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take(crate::limits::MAX_LINE_BYTES)
        .read_until(b'\n', &mut bytes)? as u64;
    if read == 0 {
        return Ok(CappedLine::Eof);
    }
    if read == crate::limits::MAX_LINE_BYTES
        && bytes.last() != Some(&b'\n')
        && !reader.fill_buf()?.is_empty()
    {
        return Ok(CappedLine::Oversized(
            read + skip_rest_of_line(reader, skip_limit)?,
        ));
    }
    Ok(CappedLine::Line(
        String::from_utf8_lossy(&bytes).into_owned(),
        read,
    ))
}

fn skip_rest_of_line<R: std::io::BufRead>(reader: &mut R, limit: u64) -> std::io::Result<u64> {
    let mut skipped = 0u64;
    while skipped < limit {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let allowed = usize::try_from(limit - skipped).unwrap_or(usize::MAX);
        if let Some(newline) = chunk.iter().take(allowed).position(|&byte| byte == b'\n') {
            reader.consume(newline + 1);
            return Ok(skipped + newline as u64 + 1);
        }
        let consumed = chunk.len().min(allowed);
        reader.consume(consumed);
        skipped += consumed as u64;
    }
    Ok(skipped)
}

pub(crate) fn open_session_file(path: &std::path::Path) -> Option<std::fs::File> {
    std::fs::File::open(path)
        .inspect_err(|error| log_unreadable_session(path, error))
        .ok()
}

pub(crate) fn log_unreadable_session(path: &std::path::Path, error: &std::io::Error) {
    log::warn!(
        target: "paneflow_app::agent_sessions",
        "skipped unreadable session file {}: {error}",
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_session_agents_from_config_uses_visible_session_capable_agents() {
        let cfg: paneflow_config::schema::PaneFlowConfig =
            serde_json::from_value(serde_json::json!({
                "claude_code_button_visible": true,
                "codex_button_visible": false,
                "opencode_button_visible": true,
                "pi_button_visible": false,
                "hermes_agent_button_visible": false,
                "grok_button_visible": false,
                "gemini_button_visible": false,
                "amp_button_visible": true,
                "fx_button_visible": false,
            }))
            .unwrap();

        let expected: Vec<SessionAgent> = [
            crate::agent_launcher::TerminalAgent::ClaudeCode,
            crate::agent_launcher::TerminalAgent::Opencode,
        ]
        .into_iter()
        .filter(|agent| agent.supports_current_platform())
        .map(crate::agent_sessions::session_agent_of)
        .collect();
        assert_eq!(
            enabled_session_agents_from_config(&cfg),
            expected,
            "visible agents without session readers must not create sidebar groups"
        );
    }

    #[test]
    fn relative_label_under_minute() {
        assert_eq!(relative_label(15), "just now");
    }

    #[test]
    fn relative_label_minutes() {
        assert_eq!(relative_label(125), "2m ago");
    }

    #[test]
    fn relative_label_hours() {
        assert_eq!(relative_label(7_400), "2h ago");
    }

    #[test]
    fn relative_label_days() {
        assert_eq!(relative_label(3 * 86_400 + 100), "3d ago");
    }

    #[test]
    fn iso8601_parses_z() {
        let secs = parse_iso8601_to_unix_secs("2025-01-15T12:30:45Z").unwrap();
        assert_eq!(secs, 1_736_944_245);
    }

    #[test]
    fn unix_millis_format_as_iso8601_the_parser_reads_back() {
        assert_eq!(unix_millis_to_iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            unix_millis_to_iso8601(1_736_944_245_123),
            "2025-01-15T12:30:45.123Z"
        );
        let leap_day = unix_millis_to_iso8601(1_709_251_199_000);
        assert_eq!(leap_day, "2024-02-29T23:59:59.000Z");
        assert_eq!(parse_iso8601_to_unix_secs(&leap_day), Some(1_709_251_199));
        assert!(
            unix_millis_to_iso8601(1_709_251_199_000) < unix_millis_to_iso8601(1_736_944_245_123)
        );
    }

    #[test]
    fn iso8601_absurd_year_returns_none_not_panic() {
        assert_eq!(
            parse_iso8601_to_unix_secs("999999999999-01-01T00:00:00Z"),
            None
        );
    }

    #[test]
    fn iso8601_absurd_time_field_returns_none_not_panic() {
        assert_eq!(
            parse_iso8601_to_unix_secs("2025-01-15T9999999999999999:00:00Z"),
            None
        );
    }

    #[test]
    fn iso8601_absurd_month_or_day_returns_none_not_panic() {
        assert_eq!(
            parse_iso8601_to_unix_secs("2025-99999999999999999-01T00:00:00Z"),
            None,
            "absurd month must overflow-guard to None"
        );
        assert_eq!(
            parse_iso8601_to_unix_secs("2025-01-9223372036854775807T00:00:00Z"),
            None,
            "absurd day (i64::MAX) must overflow-guard to None"
        );
    }

    #[test]
    fn valid_session_id_accepts_every_agent_format() {
        assert!(is_valid_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_valid_session_id("019dc9ea-38d7-7372-9cc4-253ce944d41b"));
        assert!(is_valid_session_id("ses_1f80d49aeffeaKV4Lq4mc0c3cu"));
        assert!(is_valid_session_id("s"));
        assert!(is_valid_session_id(&"a".repeat(MAX_SESSION_ID_CHARS)));
    }

    #[test]
    fn valid_session_id_rejects_injection_and_control_chars() {
        assert!(!is_valid_session_id(""));
        assert!(!is_valid_session_id("ses_x; rm -rf ~"));
        assert!(!is_valid_session_id("$(reboot)"));
        assert!(!is_valid_session_id("id with space"));
        assert!(!is_valid_session_id("a/b"));
        assert!(!is_valid_session_id("`id`"));
        assert!(!is_valid_session_id("abc\r\nrm -rf ~"));
        assert!(!is_valid_session_id(&"a".repeat(MAX_SESSION_ID_CHARS + 1)));
    }

    #[test]
    fn valid_session_id_rejects_leading_dash_argument_injection() {
        assert!(!is_valid_session_id("--dangerously-skip-permissions"));
        assert!(!is_valid_session_id("-x"));
        assert!(!is_valid_session_id("-"));
        assert!(is_valid_session_id("a-b-c"));
        assert!(is_valid_session_id("_internal"));
    }

    #[test]
    fn clean_session_label_collapses_controls_and_caps_chars() {
        assert_eq!(
            clean_session_label("  hello\n\tworld\u{1b}  ", 20).as_deref(),
            Some("hello world")
        );
        assert_eq!(clean_session_label("abcdef", 3).as_deref(), Some("abc…"));
        assert_eq!(clean_session_label("\n\t", 10), None);
    }

    #[test]
    fn cwd_matches_ignores_trailing_separators() {
        assert!(cwd_matches("/repo/", "/repo"));
        assert!(cwd_matches("/", "/"));
    }

    #[cfg(windows)]
    #[test]
    fn cwd_matches_normalizes_windows_case_and_separators() {
        assert!(cwd_matches("C:/Dev/Paneflow/", "c:\\dev\\paneflow"));
        assert!(cwd_matches("C:\\", "c:/"));
    }

    #[test]
    fn iso8601_parses_fractional_seconds() {
        let secs = parse_iso8601_to_unix_secs("2025-01-15T12:30:45.123Z").unwrap();
        assert_eq!(secs, 1_736_944_245);
    }

    #[test]
    fn iso8601_unparseable_falls_back_to_date_prefix() {
        let label = format_relative_time("not a real timestamp");
        assert_eq!(label, "not a real");
    }

    fn meta(id: &str, ts: &str) -> SessionMeta {
        SessionMeta {
            agent: crate::agent_sessions::session_agent_of(
                crate::agent_launcher::TerminalAgent::ClaudeCode,
            ),
            session_id: id.into(),
            timestamp: ts.into(),
            cwd: "/repo".into(),
            summary: None,
        }
    }

    fn sortable_test_ts(i: usize) -> String {
        format!("2026-06-01T{:02}:{:02}:00Z", i / 60, i % 60)
    }

    #[test]
    fn sidebar_cap_keeps_newest_rows_and_reports_omitted() {
        let sessions: Vec<SessionMeta> = (0..(SIDEBAR_SESSION_RETAINED_PER_SOURCE + 3))
            .map(|i| meta(&format!("s-{i:03}"), &sortable_test_ts(i)))
            .collect();

        let (capped, omitted) =
            collect_recent_sessions(sessions, SIDEBAR_SESSION_RETAINED_PER_SOURCE);

        assert_eq!(capped.len(), SIDEBAR_SESSION_RETAINED_PER_SOURCE);
        assert_eq!(omitted, 3);
        assert_eq!(capped[0].session_id, "s-102");
        assert_eq!(capped.last().map(|s| s.session_id.as_str()), Some("s-003"));
    }

    #[test]
    fn iso8601_date_trims_to_10_chars() {
        let well = format_relative_time("definitely-not-a-timestamp-2025");
        assert_eq!(well.chars().count(), 10);

        let malicious = format_relative_time("2026-05-28\n<script>alert(1)</script>");
        assert!(!malicious.contains('\n'));
        assert!(malicious.chars().count() <= 10);

        let multi = format_relative_time("café-timestamp-very-long");
        assert_eq!(multi.chars().count(), 10);
    }

    #[test]
    fn catalog_tables_match_the_pre_catalog_reference() {
        let reference: [(&str, &str, Option<&str>); 16] = [
            (
                "com.anthropic.claude-code",
                "claude_code_button_visible",
                Some("claude"),
            ),
            ("com.openai.codex", "codex_button_visible", Some("codex")),
            (
                "ai.opencode.cli",
                "opencode_button_visible",
                Some("opencode"),
            ),
            ("dev.mariozechner.pi", "pi_button_visible", Some("pi")),
            ("ai.hermes.agent", "hermes_agent_button_visible", None),
            ("ai.x.grok-cli", "grok_button_visible", Some("grok")),
            ("com.sourcegraph.amp", "amp_button_visible", None),
            ("ai.mistral.vibe", "vibe_button_visible", Some("vibe")),
            (
                "com.google.gemini-cli",
                "gemini_button_visible",
                Some("gemini"),
            ),
            ("org.aaif.goose", "goose_button_visible", Some("goose")),
            ("com.github.copilot-cli", "copilot_button_visible", None),
            ("com.factory.droid", "factory_button_visible", None),
            ("ai.openclaw.cli", "openclaw_button_visible", None),
            ("com.muse.code", "muse_button_visible", None),
            ("sh.fx.cli", "fx_button_visible", Some("fx")),
            ("com.google.antigravity", "antigravity_button_visible", None),
        ];
        let generated = TerminalAgent::all()
            .map(|agent| {
                (
                    agent.runtime().id,
                    agent.visibility_config_key(),
                    SessionAgent::of(agent).map(|session| session.reader().name()),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(generated, reference);

        let everything_visible: paneflow_config::schema::PaneFlowConfig =
            serde_json::from_value(serde_json::Value::Object(
                reference
                    .iter()
                    .map(|(_, key, _)| (key.to_string(), serde_json::Value::Bool(true)))
                    .collect(),
            ))
            .unwrap();
        assert_eq!(
            TerminalAgent::visible(&everything_visible)
                .into_iter()
                .map(|agent| agent.runtime().id)
                .collect::<Vec<_>>(),
            reference
                .iter()
                .map(|(id, _, _)| *id)
                .filter(|id| paneflow_agent_config::runtime_by_id(id)
                    .is_some_and(paneflow_agent_config::Runtime::supports_current_platform))
                .collect::<Vec<_>>(),
            "launcher order"
        );
        assert_eq!(
            SessionAgent::all()
                .map(|session| session.terminal_agent().runtime().id)
                .collect::<Vec<_>>(),
            [
                "com.anthropic.claude-code",
                "com.openai.codex",
                "ai.opencode.cli",
                "dev.mariozechner.pi",
                "ai.x.grok-cli",
                "ai.mistral.vibe",
                "com.google.gemini-cli",
                "org.aaif.goose",
                "sh.fx.cli",
            ],
            "session sidebar groups keep the order of the former SessionAgent enum"
        );
    }
}
