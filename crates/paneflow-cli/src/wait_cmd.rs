use std::collections::HashMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use paneflow_ipc_client::IpcTransport;
use regex::Regex;
use serde_json::{Value, json};

use super::poll_profile::PollProfile;
use super::selector::{Pane, resolve_all_once_drawn, resolve_target_once_drawn};
use super::send_cmd::status_of;
use super::surface_read::{
    READ_WINDOW_LINES, ReadSnapshot, SurfaceRead, read_baseline, read_surface, text_after_baseline,
};
use super::worker_state::{ATTENTION, BLOCKED, IDLE, reduced_state, reports_turns};
use super::{CliError, EXIT_OK, EXIT_TIMEOUT};

#[derive(Debug, clap::Args)]
pub(super) struct WaitArgs {
    #[arg(value_name = "TARGET", required_unless_present = "selector")]
    target: Option<String>,
    #[arg(
        long = "match",
        value_name = "SELECTOR",
        conflicts_with = "target",
        help = "Select a terminal for output matching or idle detection"
    )]
    selector: Option<String>,
    #[arg(long, required_unless_present_any = ["idle", "target"], requires = "selector", help = "Match a regex against terminal output that arrives after the wait starts")]
    pub(super) pattern: Option<String>,
    #[arg(
        long,
        requires = "selector",
        help = "Wait for the declared agent turn to end or for unreported output to go quiet"
    )]
    pub(super) idle: bool,
    #[arg(
        long = "for",
        value_name = "DURATION",
        help = "Deadline for a target to end; with --idle, use the historical quiet time in milliseconds"
    )]
    pub(super) for_time: Option<String>,
    #[arg(
        long,
        help = "Maximum seconds to wait (historical output and idle modes default to 300)"
    )]
    timeout: Option<u64>,
    #[arg(
        long,
        conflicts_with = "all",
        requires = "selector",
        help = "Succeed when any selected terminal matches the pattern"
    )]
    any: bool,
    #[arg(
        long,
        requires = "selector",
        help = "Require all selected terminals to match the pattern"
    )]
    all: bool,
    #[arg(
        long,
        short = 's',
        requires = "target",
        help = "Resolve the target in this workspace"
    )]
    session: Option<String>,
    #[arg(
        long,
        short = 'w',
        requires = "target",
        help = "Resolve a surface in this tab"
    )]
    window: Option<String>,
    #[arg(
        long,
        requires = "target",
        help = "Print the terminating payload as JSON"
    )]
    json: bool,
}

pub(super) fn command(client: &super::server::Server, args: WaitArgs) -> Result<i32, CliError> {
    let timeout = args.timeout.map(Duration::from_secs);
    if let Some(target) = args.target {
        let duration = args
            .for_time
            .as_deref()
            .map(super::do_cmd::parse_duration)
            .transpose()?;
        if duration.is_some_and(|duration| duration.is_zero())
            || duration.is_some() && timeout.is_some()
        {
            return Err(CliError::runtime(
                "--for requires a positive duration and cannot be combined with --timeout",
            ));
        }
        let scope = super::run_cmd::Scope {
            session: args.session,
            window: args.window,
        };
        return super::wait_end_cmd::run(client, &target, &scope, duration.or(timeout), args.json);
    }

    let selector = args
        .selector
        .ok_or_else(|| CliError::runtime("wait needs a target or --match"))?;
    let poll = PollProfile::for_this_build();
    let for_ms = args
        .for_time
        .as_deref()
        .map(|value| {
            value
                .parse::<u64>()
                .map(Duration::from_millis)
                .map_err(|_| CliError::runtime("--for expects milliseconds with --match"))
        })
        .transpose()?;
    if args.idle {
        return wait_idle(
            client,
            &selector,
            for_ms,
            timeout,
            args.pattern.as_deref(),
            &poll,
        );
    }
    let pattern = args
        .pattern
        .ok_or_else(|| CliError::runtime("wait requires --pattern <regex> unless --idle is set"))?;
    let mode = if args.all {
        MatchMode::All
    } else if args.any {
        MatchMode::Any
    } else {
        MatchMode::Single
    };
    wait(client, &selector, &pattern, timeout, mode, &poll)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MatchMode {
    Single,
    Any,
    All,
}

enum PaneState {
    Matched(Vec<String>),
    NoMatch,
    Skipped,
    Gone,
}

pub fn wait(
    client: &impl IpcTransport,
    target: &str,
    pattern: &str,
    timeout: Option<Duration>,
    mode: MatchMode,
    poll: &PollProfile,
) -> Result<i32, CliError> {
    let re = Regex::new(pattern)
        .map_err(|e| CliError::runtime(format!("invalid regex '{pattern}': {e}")))?;

    let timeout = timeout.unwrap_or(poll.wait_timeout);
    let deadline = Instant::now() + timeout;
    let resolved = match mode {
        MatchMode::Single => {
            resolve_target_once_drawn(client, target, deadline, poll)?.map(|pane| vec![pane])
        }
        MatchMode::Any | MatchMode::All => resolve_all_once_drawn(client, target, deadline, poll)?,
    };
    let Some(panes) = resolved else {
        return Ok(never_drawn(target, timeout));
    };
    let mut baselines: HashMap<&Pane, Option<ReadSnapshot>> = HashMap::with_capacity(panes.len());
    for pane in &panes {
        let baseline =
            read_baseline(client, pane, READ_WINDOW_LINES, poll).map_err(CliError::runtime)?;
        baselines.insert(pane, baseline);
    }

    let mut all_matches: HashMap<&Pane, Vec<String>> = HashMap::new();

    loop {
        let mut matched_now: HashMap<&Pane, Vec<String>> = HashMap::new();
        let mut alive = 0usize;
        for pane in &panes {
            if mode == MatchMode::All && all_matches.contains_key(pane) {
                continue;
            }
            match read_matches_since(
                client,
                pane,
                &re,
                baselines.get(pane).and_then(|b| b.as_ref()),
                poll,
            )? {
                PaneState::Matched(lines) => {
                    alive += 1;
                    matched_now.insert(pane, lines.clone());
                    if mode == MatchMode::All {
                        all_matches.insert(pane, lines);
                    }
                }
                PaneState::NoMatch | PaneState::Skipped => alive += 1,
                PaneState::Gone => {}
            }
        }

        let matched_count = match mode {
            MatchMode::All => all_matches.len(),
            MatchMode::Single | MatchMode::Any => matched_now.len(),
        };
        if is_done(mode, matched_count, panes.len()) {
            let matched: Vec<&Pane> = match mode {
                MatchMode::All => panes
                    .iter()
                    .filter(|pane| all_matches.contains_key(pane))
                    .collect(),
                MatchMode::Single | MatchMode::Any => panes
                    .iter()
                    .filter(|pane| matched_now.contains_key(pane))
                    .collect(),
            };
            let matches_out: Vec<Value> = matched
                .iter()
                .map(|pane| {
                    let lines = match mode {
                        MatchMode::All => all_matches.get(pane),
                        MatchMode::Single | MatchMode::Any => matched_now.get(pane),
                    }
                    .cloned()
                    .unwrap_or_default();
                    pane.params_with(json!({ "lines": lines }))
                })
                .collect();
            let matched_ids: Vec<Value> = matched.iter().map(|pane| pane.json()).collect();
            super::print_json(
                &json!({ "matched": true, "panes": matched_ids, "matches": matches_out }),
            )?;
            return Ok(EXIT_OK);
        }

        if alive == 0 {
            return Err(CliError::runtime(
                "all target panes closed before the pattern appeared",
            ));
        }

        if Instant::now() >= deadline {
            eprintln!(
                "paneflow: timeout after {}s waiting for /{}/",
                timeout.as_secs(),
                pattern
            );
            return Ok(EXIT_TIMEOUT);
        }
        sleep(poll.wait_poll);
    }
}

fn never_drawn(target: &str, timeout: Duration) -> i32 {
    eprintln!(
        "paneflow: timeout after {}s: pane '{target}' was created but never appeared in the window",
        timeout.as_secs()
    );
    EXIT_TIMEOUT
}

fn is_done(mode: MatchMode, matched: usize, total: usize) -> bool {
    match mode {
        MatchMode::Single | MatchMode::Any => matched > 0,
        MatchMode::All => matched == total,
    }
}

fn read_snapshot(
    client: &impl IpcTransport,
    pane: &Pane,
    poll: &PollProfile,
) -> Result<SurfaceRead, CliError> {
    read_surface(client, pane, READ_WINDOW_LINES, poll)
        .map_err(|error| CliError::runtime(error.to_string()))
}

fn read_matches_since(
    client: &impl IpcTransport,
    pane: &Pane,
    re: &Regex,
    baseline: Option<&ReadSnapshot>,
    poll: &PollProfile,
) -> Result<PaneState, CliError> {
    let current = match read_snapshot(client, pane, poll)? {
        SurfaceRead::Snapshot(current) => current,
        SurfaceRead::Gone => return Ok(PaneState::Gone),
        SurfaceRead::Skipped => return Ok(PaneState::Skipped),
    };
    let text = match baseline {
        Some(base) => match text_after_baseline(base, &current) {
            Some(text) => text,
            None => return Ok(PaneState::NoMatch),
        },
        None => current.text,
    };
    Ok(if re.is_match(&text) {
        let hits = text
            .lines()
            .filter(|l| re.is_match(l))
            .map(str::to_string)
            .collect();
        PaneState::Matched(hits)
    } else {
        PaneState::NoMatch
    })
}

fn pane_matches_since(
    client: &impl IpcTransport,
    pane: &Pane,
    re: &Regex,
    baseline: Option<&ReadSnapshot>,
    poll: &PollProfile,
) -> bool {
    matches!(
        read_matches_since(client, pane, re, baseline, poll),
        Ok(PaneState::Matched(_))
    )
}

fn turn_settled(state: Option<&str>) -> bool {
    matches!(state, Some(IDLE | ATTENTION | BLOCKED))
}

fn follows_turns(status: &Value) -> bool {
    reports_turns(status) && status.get("state_seq").is_some()
}

fn wait_turn_end(
    client: &impl IpcTransport,
    pane: &Pane,
    status: Value,
    deadline: Instant,
    re: Option<&Regex>,
    poll: &PollProfile,
) -> Result<i32, CliError> {
    let baseline = match re {
        Some(_) => {
            read_baseline(client, pane, READ_WINDOW_LINES, poll).map_err(CliError::runtime)?
        }
        None => None,
    };
    let mut current = status;
    loop {
        let state = reduced_state(&current);
        if turn_settled(state) {
            super::print_json(&pane.params_with(json!({
                "idle": true,
                "matched": false,
                "state": state,
                "signal": "agent_state",
            })))?;
            return Ok(EXIT_OK);
        }
        if let Some(re) = re
            && pane_matches_since(client, pane, re, baseline.as_ref(), poll)
        {
            super::print_json(
                &pane.params_with(json!({ "idle": false, "matched": true, "state": state })),
            )?;
            return Ok(EXIT_OK);
        }
        if Instant::now() >= deadline {
            eprintln!("paneflow: timeout waiting for the agent in surface {pane} to end its turn");
            return Ok(EXIT_TIMEOUT);
        }
        sleep(poll.turn_poll);
        match status_of(client, pane) {
            Some(status) => current = status,
            None if matches!(read_snapshot(client, pane, poll)?, SurfaceRead::Gone) => {
                return Err(CliError::runtime("target pane closed before it went idle"));
            }
            None => {}
        }
    }
}

pub fn wait_idle(
    client: &impl IpcTransport,
    target: &str,
    idle_for: Option<Duration>,
    timeout: Option<Duration>,
    pattern: Option<&str>,
    poll: &PollProfile,
) -> Result<i32, CliError> {
    let re: Option<Regex> = match pattern {
        Some(p) => Some(
            Regex::new(p).map_err(|e| CliError::runtime(format!("invalid regex '{p}': {e}")))?,
        ),
        None => None,
    };
    let for_window = idle_for.unwrap_or(poll.idle_for);
    let timeout = timeout.unwrap_or(poll.wait_timeout);
    let deadline = Instant::now() + timeout;
    let Some(pane) = resolve_target_once_drawn(client, target, deadline, poll)? else {
        return Ok(never_drawn(target, timeout));
    };

    if let Some(status) = status_of(client, &pane).filter(follows_turns) {
        return wait_turn_end(client, &pane, status, deadline, re.as_ref(), poll);
    }
    let baseline =
        read_baseline(client, &pane, READ_WINDOW_LINES, poll).map_err(CliError::runtime)?;
    if baseline.is_none() {
        return Err(CliError::runtime(
            "target pane closed before idle wait started",
        ));
    }
    let _ = ctrlc::set_handler(|| std::process::exit(130));
    wait_idle_poll(
        client,
        &pane,
        for_window,
        timeout,
        re.as_ref(),
        baseline.as_ref(),
        poll,
    )
}

fn wait_idle_poll(
    client: &impl IpcTransport,
    pane: &Pane,
    for_window: Duration,
    timeout: Duration,
    re: Option<&Regex>,
    baseline: Option<&ReadSnapshot>,
    poll: &PollProfile,
) -> Result<i32, CliError> {
    let deadline = Instant::now() + timeout;
    let mut last_snapshot =
        match read_baseline(client, pane, READ_WINDOW_LINES, poll).map_err(CliError::runtime)? {
            Some(s) => s,
            None => {
                return Err(CliError::runtime(
                    "target pane closed before idle wait started",
                ));
            }
        };
    let mut since_change = Instant::now();
    loop {
        sleep(poll.idle_slice);
        let past_deadline = Instant::now() >= deadline;
        let current = match read_snapshot(client, pane, poll)? {
            SurfaceRead::Snapshot(current) => current,
            SurfaceRead::Gone => {
                return Err(CliError::runtime("target pane closed before it went idle"));
            }
            SurfaceRead::Skipped => continue,
        };
        let changed = match (current.output_generation, last_snapshot.output_generation) {
            (Some(current), Some(previous)) => current > previous,
            _ => current.text != last_snapshot.text,
        };
        if changed {
            last_snapshot = current;
            since_change = Instant::now();
            if let Some(re) = re
                && pane_matches_since(client, pane, re, baseline, poll)
            {
                super::print_json(&pane.params_with(json!({ "idle": false, "matched": true })))?;
                return Ok(EXIT_OK);
            }
        }
        if since_change.elapsed() >= for_window {
            super::print_json(&pane.params_with(json!({ "idle": true, "matched": false })))?;
            return Ok(EXIT_OK);
        }
        if past_deadline {
            eprintln!(
                "paneflow: timeout after {}s waiting for surface {pane} to go idle",
                timeout.as_secs()
            );
            return Ok(EXIT_TIMEOUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_ipc_client::IpcCallError;

    fn secs(seconds: u64) -> Option<Duration> {
        Some(Duration::from_secs(seconds))
    }

    fn millis(millis: u64) -> Option<Duration> {
        Some(Duration::from_millis(millis))
    }

    #[test]
    fn is_done_single_and_any_need_one_match() {
        assert!(!is_done(MatchMode::Single, 0, 1));
        assert!(is_done(MatchMode::Single, 1, 1));
        assert!(!is_done(MatchMode::Any, 0, 3));
        assert!(is_done(MatchMode::Any, 1, 3));
    }

    #[test]
    fn is_done_all_needs_every_pane() {
        assert!(!is_done(MatchMode::All, 2, 3));
        assert!(is_done(MatchMode::All, 3, 3));
    }

    struct NeverCalled;
    impl IpcTransport for NeverCalled {
        fn call(&self, _: &str, _: Value) -> Result<Value, String> {
            Err("transport should not be called".to_string())
        }
    }

    struct HookedAgent {
        statuses: std::cell::RefCell<Vec<Value>>,
        status_calls: std::cell::Cell<usize>,
    }
    impl IpcTransport for HookedAgent {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "target.resolve" => crate::selector::testing::resolve(self, params),
                "surface.list" => Ok(json!({
                    "surfaces": [{ "surface_id": 1u64, "name": "agent", "cmd": "claude", "cwd": "/tmp" }]
                })),
                "surface.read" => {
                    Ok(json!({ "text": "running a silent tool\n", "output_generation": 7 }))
                }
                "surface.status" => {
                    self.status_calls.set(self.status_calls.get() + 1);
                    let mut statuses = self.statuses.borrow_mut();
                    Ok(if statuses.len() > 1 {
                        statuses.remove(0)
                    } else {
                        statuses[0].clone()
                    })
                }
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    fn hooked(state: &str, state_seq: u64) -> Value {
        json!({
            "state": state,
            "state_seq": state_seq,
            "activity_source": "declared",
            "agent_runtime": "com.anthropic.claude-code",
            "output_generation": 7,
        })
    }

    #[test]
    fn a_declaring_agent_in_a_silent_tool_is_not_idle_before_it_declares_the_turn_over() {
        let mut statuses = vec![hooked("thinking", 1); 5];
        statuses.push(hooked("finished", 2));
        let agent = HookedAgent {
            statuses: std::cell::RefCell::new(statuses),
            status_calls: std::cell::Cell::new(0),
        };
        let code = wait_idle(
            &agent,
            "1",
            millis(5),
            secs(30),
            None,
            &PollProfile::short(),
        )
        .expect("the turn end ends the wait");
        assert_eq!(code, EXIT_OK);
        assert_eq!(
            agent.status_calls.get(),
            6,
            "the wait outlived a 5 ms quiet window and returned on the declared state"
        );
    }

    #[test]
    fn an_agent_already_waiting_returns_at_once() {
        let agent = HookedAgent {
            statuses: std::cell::RefCell::new(vec![hooked("waiting_for_input", 4)]),
            status_calls: std::cell::Cell::new(0),
        };
        assert_eq!(
            wait_idle(&agent, "1", None, secs(5), None, &PollProfile::default()).expect("settled"),
            EXIT_OK
        );
        assert_eq!(agent.status_calls.get(), 1);
    }

    #[test]
    fn a_pane_without_turn_signals_keeps_the_quiescence_wait() {
        let shell = HookedAgent {
            statuses: std::cell::RefCell::new(vec![json!({"state": "idle", "state_seq": 0})]),
            status_calls: std::cell::Cell::new(0),
        };
        assert_eq!(
            wait_idle(&shell, "1", millis(5), secs(5), None, &PollProfile::short())
                .expect("a shell settles once its output stops moving"),
            EXIT_OK
        );
        let quiet_runtime = HookedAgent {
            statuses: std::cell::RefCell::new(vec![json!({
                "state": "thinking",
                "state_seq": 3,
                "agent_runtime": "com.sourcegraph.amp",
            })]),
            status_calls: std::cell::Cell::new(0),
        };
        assert_eq!(
            wait_idle(
                &quiet_runtime,
                "1",
                millis(5),
                secs(5),
                None,
                &PollProfile::short()
            )
            .expect("a runtime without turn signals settles on its output"),
            EXIT_OK
        );
    }

    #[test]
    fn invalid_regex_fails_before_any_ipc_call() {
        let err = wait(
            &NeverCalled,
            "x",
            "(unclosed",
            None,
            MatchMode::Single,
            &PollProfile::default(),
        )
        .unwrap_err();
        assert!(
            err.message.contains("invalid regex"),
            "got: {}",
            err.message
        );
    }

    struct FakeWait {
        reads: std::cell::RefCell<Vec<Option<&'static str>>>,
        read_calls: std::cell::Cell<u64>,
    }
    impl FakeWait {
        fn new(reads: Vec<Option<&'static str>>) -> Self {
            Self {
                reads: std::cell::RefCell::new(reads),
                read_calls: std::cell::Cell::new(0),
            }
        }
    }
    impl IpcTransport for FakeWait {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "target.resolve" => crate::selector::testing::resolve(self, params),
                "surface.list" => Ok(json!({
                    "surfaces": [{ "surface_id": 1u64, "name": "agent", "cmd": "claude", "cwd": "/tmp" }]
                })),
                "surface.read" => {
                    let call = self.read_calls.get() + 1;
                    self.read_calls.set(call);
                    let mut reads = self.reads.borrow_mut();
                    let next = if reads.len() > 1 {
                        reads.remove(0)
                    } else {
                        reads.first().copied().flatten()
                    };
                    match next {
                        Some(t) => Ok(json!({ "text": t, "output_generation": call })),
                        None => Err("paneflow error -32602: surface_id 1 not found".to_string()),
                    }
                }
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    #[test]
    fn wait_succeeds_and_surfaces_matched_line() {
        let fake = FakeWait::new(vec![
            Some("compiling...\n"),
            Some("compiling...\nBuild DONE in 3s\n"),
        ]);
        let code = wait(
            &fake,
            "1",
            "DONE",
            secs(5),
            MatchMode::Single,
            &PollProfile::default(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_OK);
    }

    #[test]
    fn wait_times_out_with_dedicated_code() {
        let fake = FakeWait::new(vec![Some("still working\n")]);
        let code = wait(
            &fake,
            "1",
            "DONE",
            secs(0),
            MatchMode::Single,
            &PollProfile::default(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_TIMEOUT);
    }

    #[test]
    fn wait_fails_fast_when_target_pane_gone() {
        let fake = FakeWait::new(vec![None]);
        let err = wait(
            &fake,
            "1",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::default(),
        )
        .unwrap_err();
        assert!(err.message.contains("closed"), "got: {}", err.message);
    }

    struct MultiWait {
        reads: std::cell::RefCell<HashMap<u64, Vec<&'static str>>>,
        generations: std::cell::RefCell<HashMap<u64, u64>>,
    }
    impl MultiWait {
        fn new() -> Self {
            Self {
                reads: std::cell::RefCell::new(HashMap::from([
                    (1, vec!["", "DONE one"]),
                    (2, vec!["", "", "DONE two"]),
                ])),
                generations: std::cell::RefCell::new(HashMap::new()),
            }
        }
    }
    impl IpcTransport for MultiWait {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "target.resolve" => crate::selector::testing::resolve(self, params),
                "surface.list" => Ok(json!({
                    "surfaces": [
                        { "surface_id": 1u64, "name": "agent-a", "cmd": "agent", "cwd": "/tmp/a" },
                        { "surface_id": 2u64, "name": "agent-b", "cmd": "agent", "cwd": "/tmp/b" }
                    ]
                })),
                "surface.read" => {
                    let sid = params["surface_id"].as_u64().unwrap_or(0);
                    let mut generations = self.generations.borrow_mut();
                    let generation = generations.entry(sid).or_insert(0);
                    *generation += 1;
                    let mut reads = self.reads.borrow_mut();
                    let script = reads.entry(sid).or_default();
                    let text = if script.len() > 1 {
                        script.remove(0)
                    } else {
                        script.first().copied().unwrap_or_default()
                    };
                    Ok(json!({ "text": text, "output_generation": *generation }))
                }
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    #[test]
    fn wait_all_persists_matches_across_polls() {
        let fake = MultiWait::new();
        let code = wait(
            &fake,
            "cmdline:agent",
            "DONE",
            secs(2),
            MatchMode::All,
            &PollProfile::short(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_OK);
    }

    struct ReadError(&'static str);
    impl IpcTransport for ReadError {
        fn call(&self, method: &str, _params: Value) -> Result<Value, String> {
            match method {
                "surface.read" => Err(self.0.to_string()),
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    #[test]
    fn read_snapshot_only_treats_not_found_as_gone() {
        assert!(matches!(
            read_snapshot(
                &ReadError("server error -32602: surface not found"),
                &Pane::of_layout(1),
                &PollProfile::default()
            )
            .expect("ok"),
            SurfaceRead::Gone
        ));
        let err = read_snapshot(
            &ReadError("server error -32003: runtime unavailable"),
            &Pane::of_layout(1),
            &PollProfile::default(),
        )
        .unwrap_err();
        assert!(
            err.message.contains("runtime unavailable"),
            "got: {}",
            err.message
        );
    }

    struct Scripted {
        replies: std::cell::RefCell<Vec<Result<&'static str, IpcCallError>>>,
        reads: std::cell::Cell<u32>,
    }
    impl Scripted {
        fn new(replies: Vec<Result<&'static str, IpcCallError>>) -> Self {
            Self {
                replies: std::cell::RefCell::new(replies),
                reads: std::cell::Cell::new(0),
            }
        }
    }
    impl IpcTransport for Scripted {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.try_call(method, params).map_err(|e| e.to_string())
        }
        fn try_call(&self, method: &str, params: Value) -> Result<Value, IpcCallError> {
            match method {
                "target.resolve" => {
                    crate::selector::testing::resolve(self, params).map_err(IpcCallError::Failed)
                }
                "surface.list" => Ok(json!({
                    "surfaces": [{ "surface_id": 1u64, "name": "agent", "cmd": "claude", "cwd": "/tmp" }]
                })),
                "surface.read" => {
                    let call = self.reads.get() + 1;
                    self.reads.set(call);
                    let mut replies = self.replies.borrow_mut();
                    let next = if replies.len() > 1 {
                        replies.remove(0)
                    } else {
                        replies[0].clone()
                    };
                    next.map(|text| json!({ "text": text, "output_generation": call }))
                }
                other => Err(IpcCallError::Failed(format!("unexpected method {other}"))),
            }
        }
    }

    fn busy() -> Result<&'static str, IpcCallError> {
        Err(IpcCallError::Busy(
            "paneflow error -32000: busy".to_string(),
        ))
    }

    #[test]
    fn busy_replies_are_retried_then_count_as_a_skipped_poll() {
        let fake = Scripted::new(vec![
            Ok("working\n"),
            busy(),
            busy(),
            busy(),
            busy(),
            Ok("working\nDONE\n"),
        ]);
        let code = wait(
            &fake,
            "1",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::short(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_OK, "a busy stretch does not end the wait");
        assert_eq!(
            fake.reads.get(),
            6,
            "four busy replies: one call and three retries"
        );
    }

    #[test]
    fn a_failing_baseline_is_retried_three_times_then_fails_the_command() {
        let fake = Scripted::new(vec![Err(IpcCallError::Failed(
            "paneflow error -32003: the terminal runtime is unavailable".to_string(),
        ))]);
        let err = wait(
            &fake,
            "1",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::short(),
        )
        .unwrap_err();
        assert!(err.message.contains("baseline"), "got: {}", err.message);
        assert_eq!(fake.reads.get(), 4);
    }

    #[test]
    fn an_unreachable_baseline_is_not_retried() {
        let fake = Scripted::new(vec![Err(IpcCallError::Unreachable(
            "paneflow IPC unreachable at x".to_string(),
        ))]);
        let err = wait(
            &fake,
            "1",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::default(),
        )
        .unwrap_err();
        assert!(
            err.message.contains("IPC unreachable"),
            "got: {}",
            err.message
        );
        assert_eq!(fake.reads.get(), 1);
    }

    #[test]
    fn wait_idle_polling_a_gone_pane_exits_nonzero() {
        let fake = FakeWait::new(vec![Some("prompt\n"), None]);
        let err = wait_idle_poll(
            &fake,
            &Pane::of_layout(1),
            Duration::from_secs(5),
            Duration::from_secs(5),
            None,
            None,
            &PollProfile::short(),
        )
        .unwrap_err();
        assert!(err.message.contains("closed"), "got: {}", err.message);
    }

    struct NotDrawnYet {
        layout: Value,
        surface_id: u64,
        undrawn_lists: std::cell::Cell<u32>,
        lists: std::cell::Cell<u32>,
        reads: std::cell::Cell<u64>,
        text: &'static str,
    }
    impl NotDrawnYet {
        fn new(undrawn_lists: u32, text: &'static str) -> Self {
            let mut model = paneflow_layout::Model::new();
            let pane = model.reserve_pane(
                vec![paneflow_config::schema::SurfaceDefinition {
                    custom_name: Some("reviewer".to_string()),
                    ..paneflow_config::schema::SurfaceDefinition::default()
                }],
                0,
            );
            let surface_id = pane.surfaces[0].id.get();
            let workspace = paneflow_layout::WorkspaceId(model.reserve());
            let tab = paneflow_layout::TabId(model.reserve());
            model
                .apply(
                    paneflow_layout::Op::CreateWorkspace {
                        workspace: paneflow_layout::NewWorkspace {
                            id: workspace,
                            title: "up".to_string(),
                            cwd: "/tmp".to_string(),
                            space: None,
                            durable_id: None,
                            custom_buttons: Vec::new(),
                            managed_worktrees: Vec::new(),
                            tabs: vec![paneflow_layout::NewTab {
                                id: tab,
                                name: None,
                                worktree: None,
                                root: Some(paneflow_layout::NewNode::Pane(pane)),
                            }],
                            active_tab: 0,
                        },
                        select: true,
                    },
                    0,
                )
                .expect("the workspace opens");
            Self {
                layout: json!({ "view": model.snapshot() }),
                surface_id,
                undrawn_lists: std::cell::Cell::new(undrawn_lists),
                lists: std::cell::Cell::new(0),
                reads: std::cell::Cell::new(0),
                text,
            }
        }
    }
    impl IpcTransport for NotDrawnYet {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "target.resolve" => crate::selector::testing::resolve_with_undrawn(self, params),
                "surface.list" => {
                    self.lists.set(self.lists.get() + 1);
                    let left = self.undrawn_lists.get();
                    if left > 0 {
                        self.undrawn_lists.set(left - 1);
                        return Ok(json!({ "surfaces": [] }));
                    }
                    Ok(json!({ "surfaces": [{
                        "surface_id": self.surface_id, "name": "reviewer", "cmd": "sh", "cwd": "/tmp"
                    }] }))
                }
                "layout.view" => Ok(self.layout.clone()),
                "surface.read" => {
                    let read = self.reads.get() + 1;
                    self.reads.set(read);
                    let text = if read == 1 { "" } else { self.text };
                    Ok(json!({ "text": text, "output_generation": read }))
                }
                "surface.status" => Ok(json!({
                    "state": "waiting_for_input",
                    "state_seq": 1,
                    "activity_source": "declared",
                    "agent_runtime": "com.anthropic.claude-code",
                })),
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    #[test]
    fn a_wait_on_a_pane_the_window_has_not_drawn_yet_waits_for_it() {
        let fake = NotDrawnYet::new(2, "");
        let target = fake.surface_id.to_string();
        let code = wait_idle(&fake, &target, None, secs(30), None, &PollProfile::short())
            .expect("a pane the layout holds is waited for");
        assert_eq!(code, EXIT_OK);
        assert_eq!(fake.lists.get(), 3, "the target resolved once it was drawn");

        let fake = NotDrawnYet::new(2, "DONE\n");
        let code = wait(
            &fake,
            "reviewer",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::short(),
        )
        .expect("a named pane the layout holds is waited for");
        assert_eq!(code, EXIT_OK);
    }

    #[test]
    fn a_pane_that_is_never_drawn_times_out_and_an_unknown_target_fails_at_once() {
        let fake = NotDrawnYet::new(u32::MAX, "");
        let target = fake.surface_id.to_string();
        let code = wait(
            &fake,
            &target,
            "DONE",
            millis(20),
            MatchMode::Single,
            &PollProfile::short(),
        )
        .expect("a timeout is an exit code");
        assert_eq!(code, EXIT_TIMEOUT);

        let fake = NotDrawnYet::new(u32::MAX, "");
        let err = wait(
            &fake,
            "nobody",
            "DONE",
            secs(30),
            MatchMode::Single,
            &PollProfile::short(),
        )
        .unwrap_err();
        assert!(err.message.contains("no pane matches"), "{}", err.message);
        assert_eq!(
            fake.lists.get(),
            1,
            "a target nothing holds is not waited for"
        );
    }
}
