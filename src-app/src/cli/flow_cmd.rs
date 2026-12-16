use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use paneflow_config::schema::PaneFlowConfig;
use paneflow_ipc_client::{IpcCallError, IpcTransport};
use regex::Regex;
use serde_json::{Value, json};

use super::flow_spec::{self, FlowPlan, OnFailure, Unit, UnitAction};
use super::poll_profile::PollProfile;
use super::surface_read::{
    READ_WINDOW_LINES, ReadSnapshot, SurfaceRead, read_baseline, read_surface, text_after_baseline,
};
use super::up_cmd::{self, WorktreePlan};
use super::{CliError, EXIT_OK, EXIT_RUNTIME, EXIT_TIMEOUT};

const SETTLE_WINDOW_LINES: u64 = 50;
const MAX_SEND_LEN: usize = 64 * 1024;

fn settle_fire(elapsed: Duration, stable: u8, floor: Duration, max: Duration) -> bool {
    elapsed >= max || (stable >= 2 && elapsed >= floor)
}

fn request_refusal(error: IpcCallError) -> Result<String, String> {
    match error {
        IpcCallError::Unreachable(lost) | IpcCallError::TimedOut(lost) => Err(lost),
        IpcCallError::Busy(refusal) | IpcCallError::Failed(refusal) => {
            Ok(without_error_code(&refusal).to_string())
        }
    }
}

fn without_error_code(error: &str) -> &str {
    error
        .strip_prefix("paneflow error ")
        .and_then(|rest| rest.split_once(": "))
        .filter(|(code, _)| code.parse::<i64>().is_ok())
        .map_or(error, |(_, message)| message)
}

fn send_refusal_reason(sid: u64, text: &str, refusal: &str) -> String {
    if !paneflow_ipc_client::send_text::text_contains_submit_byte(text)
        || !refusal.contains("bracketed paste")
    {
        return format!("pane {sid} refused the text: {refusal}");
    }
    let lines = text.lines().count();
    format!(
        "pane {sid} refused the text: it spans {lines} lines and the program in that pane has \
         not turned on bracketed paste, so the lines cannot arrive as one paste and each \
         newline would submit on its own; target an agent that turns on bracketed paste or \
         capture a single line ({refusal})"
    )
}

pub fn run(
    client: &impl IpcTransport,
    file: &str,
    dry_run: bool,
    json_out: bool,
    scope_all: bool,
    poll: PollProfile,
) -> Result<i32, CliError> {
    run_with_config(
        client,
        file,
        dry_run,
        json_out,
        scope_all,
        paneflow_config::loader::load_config(),
        poll,
    )
}

pub(crate) fn run_with_config(
    client: &impl IpcTransport,
    file: &str,
    dry_run: bool,
    json_out: bool,
    scope_all: bool,
    config: paneflow_config::schema::PaneFlowConfig,
    poll: PollProfile,
) -> Result<i32, CliError> {
    let src = std::fs::read_to_string(file)
        .map_err(|e| CliError::runtime(format!("cannot read '{file}': {e}")))?;
    let plan = flow_spec::load(&src).map_err(CliError::runtime)?;

    crate::workspace::worktree::set_worktrees_root(config.worktrees.dir_path());
    let runs = prepare_runs(&plan, &config, up_cmd::port_is_free)?;

    if !dry_run {
        check_orchestration_gate(client, dry_run)?;
    }

    if plan.requires_submit() {
        check_scripting_gate(client, dry_run)?;
    }

    if dry_run {
        super::print_json(&dry_run_plan(&plan, &runs))?;
        return Ok(EXIT_OK);
    }

    Engine {
        client,
        on_failure: plan.on_failure,
        name: plan.name.clone(),
        layout: plan.layout.as_ipc(),
        runs,
        vars: HashMap::new(),
        started: Instant::now(),
        json_out,
        split_count: 0,
        anchor: None,
        caller: super::send_cmd::caller_session(),
        scope_all,
        created: HashSet::new(),
        shown: HashSet::new(),
        poll,
    }
    .execute()
}

fn check_orchestration_gate(client: &impl IpcTransport, dry_run: bool) -> Result<(), CliError> {
    match client.call("system.capabilities", json!({})) {
        Ok(caps) => {
            let orchestration = caps.get("orchestration").and_then(Value::as_bool);
            let scripting = caps.get("scripting").and_then(Value::as_bool);
            match (orchestration, scripting) {
                (Some(true), _) | (_, Some(true)) | (None, _) => Ok(()),
                (Some(false), _) => Err(CliError::runtime(format!(
                    "this flow creates panes with commands/prompts: {}",
                    paneflow_api::policy::OPEN_ORCHESTRATION
                ))),
            }
        }
        Err(e) if dry_run => {
            eprintln!(
                "paneflow: instance unreachable ({e}); cannot verify the orchestration gate \
                 this flow requires"
            );
            Ok(())
        }
        Err(e) => Err(CliError::runtime(e)),
    }
}

fn check_scripting_gate(client: &impl IpcTransport, dry_run: bool) -> Result<(), CliError> {
    match client.call("system.capabilities", json!({})) {
        Ok(caps) => match caps.get("scripting").and_then(Value::as_bool) {
            Some(true) | None => Ok(()),
            Some(false) => Err(CliError::runtime(format!(
                "this flow submits prompts: {} (or drop the `submit = true` flags)",
                paneflow_api::policy::OPEN_SCRIPTING
            ))),
        },
        Err(e) if dry_run => {
            eprintln!(
                "paneflow: instance unreachable ({e}); cannot verify the scripting gate \
                 this flow requires"
            );
            Ok(())
        }
        Err(e) => Err(CliError::runtime(e)),
    }
}

fn dry_run_plan(plan: &FlowPlan, runs: &[UnitRun]) -> Value {
    let units: Vec<Value> = runs
        .iter()
        .map(|r| {
            let (kind, detail) = match &r.unit.action {
                UnitAction::Spawn(s) => (
                    "spawn",
                    json!({
                        "name": s.name,
                        "cwd": r.worktree.as_ref().map_or_else(
                            || s.pane.cwd.clone().unwrap_or_default(),
                            |w| w.path.to_string_lossy().into_owned(),
                        ),
                        "command": r.command,
                        "prompt": s.pane.prompt,
                        "env": s.pane.env,
                        "worktree": r.worktree.as_ref().map(up_cmd::managed_json),
                    }),
                ),
                UnitAction::Send { target, text } => {
                    ("send", json!({ "target": target, "text": text }))
                }
            };
            json!({
                "id": r.unit.id,
                "kind": kind,
                "needs": r.unit.needs,
                "ready": r.unit.ready.as_ref().map(|(p, t)| json!({
                    "pattern": p, "timeout_secs": t
                })),
                "capture": r.unit.capture.as_ref().map(|(v, l)| json!({
                    "var": v, "lines": l
                })),
                "submit": r.unit.submit,
                "detail": detail,
            })
        })
        .collect();
    json!({
        "flow": plan.name,
        "layout": plan.layout.as_ipc(),
        "on_failure": match plan.on_failure {
            OnFailure::FailFast => "fail_fast",
            OnFailure::Continue => "continue",
        },
        "units": units,
    })
}

fn prepare_runs(
    plan: &FlowPlan,
    config: &PaneFlowConfig,
    port_is_free: impl Fn(u16) -> bool,
) -> Result<Vec<UnitRun>, CliError> {
    let mut commands: Vec<Option<String>> = Vec::with_capacity(plan.units.len());
    let mut worktree_plans: Vec<Option<WorktreePlan>> = Vec::with_capacity(plan.units.len());
    let mut port_refs: Vec<bool> = Vec::with_capacity(plan.units.len());
    let mut units = plan.units.clone();
    for (i, unit) in units.iter_mut().enumerate() {
        if let UnitAction::Spawn(s) = &mut unit.action {
            s.pane.env = up_cmd::sandbox_env(i, &s.pane, config, s.pane.env.clone())?;
        }
    }
    for (i, unit) in units.iter().enumerate() {
        let (command, worktree, port_ref) = match &unit.action {
            UnitAction::Spawn(s) => (
                up_cmd::resolve_command(i, &s.pane, config)?,
                up_cmd::plan_worktree(i, &s.pane)?,
                up_cmd::validate_pane_env_tokens(i, &s.pane)?,
            ),
            UnitAction::Send { .. } => (None, None, false),
        };
        commands.push(command);
        worktree_plans.push(worktree);
        port_refs.push(port_ref);
    }
    up_cmd::check_worktree_conflicts(&mut worktree_plans)?;
    let port_offsets = up_cmd::allocate_port_offsets(&port_refs, plan.port_base, port_is_free)?;

    Ok(units
        .into_iter()
        .zip(commands.into_iter().zip(worktree_plans).zip(port_offsets))
        .map(|(unit, ((command, worktree), port_offset))| {
            UnitRun::new(substitute_unit_env(unit, port_offset), command, worktree)
        })
        .collect())
}

fn substitute_unit_env(mut unit: Unit, port_offset: Option<u16>) -> Unit {
    if let UnitAction::Spawn(s) = &mut unit.action {
        s.pane.env = up_cmd::substitute_env(s.pane.env.as_ref(), port_offset);
    }
    unit
}

enum State {
    Pending,
    Settling {
        last_generation: Option<u64>,
        stable: u8,
        since: Instant,
        appear_within: Duration,
    },
    Polling {
        deadline: Instant,
        re: Regex,
        baseline: Option<ReadSnapshot>,
    },
    Ready,
    Failed {
        timeout: bool,
    },
    Skipped,
}

impl State {
    fn label(&self) -> &'static str {
        match self {
            State::Pending => "PENDING",
            State::Settling { .. } | State::Polling { .. } => "RUNNING",
            State::Ready => "READY",
            State::Failed { .. } => "FAILED",
            State::Skipped => "SKIPPED",
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(self, State::Ready | State::Failed { .. } | State::Skipped)
    }
}

struct UnitRun {
    unit: Unit,
    command: Option<String>,
    worktree: Option<WorktreePlan>,
    state: State,
    surface_id: Option<u64>,
    started: Option<Instant>,
    finished: Option<Instant>,
    error: Option<String>,
    outside_flow: bool,
}

impl UnitRun {
    fn new(unit: Unit, command: Option<String>, worktree: Option<WorktreePlan>) -> Self {
        Self {
            unit,
            command,
            worktree,
            state: State::Pending,
            surface_id: None,
            started: None,
            finished: None,
            error: None,
            outside_flow: false,
        }
    }
}

struct Engine<'c, T: IpcTransport> {
    client: &'c T,
    on_failure: OnFailure,
    name: String,
    layout: &'static str,
    runs: Vec<UnitRun>,
    vars: HashMap<String, String>,
    started: Instant,
    json_out: bool,
    split_count: usize,
    anchor: Option<u64>,
    caller: Option<String>,
    scope_all: bool,
    created: HashSet<u64>,
    shown: HashSet<u64>,
    poll: PollProfile,
}

impl<T: IpcTransport> Engine<'_, T> {
    fn execute(mut self) -> Result<i32, CliError> {
        let interrupted = Arc::new(AtomicBool::new(false));
        {
            let flag = interrupted.clone();
            let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
        }

        self.bootstrap_wave0()?;

        let aborted: Option<String> = loop {
            if interrupted.load(Ordering::SeqCst) {
                break Some("interrupted (panes left running)".to_string());
            }
            if let Err(e) = self.progress() {
                break Some(e);
            }
            if self.on_failure == OnFailure::FailFast && self.any_failed() {
                self.skip_pending_after_fail_fast();
                break None;
            }
            self.propagate_and_schedule()?;
            if self.on_failure == OnFailure::FailFast && self.any_failed() {
                self.skip_pending_after_fail_fast();
                break None;
            }
            if self.runs.iter().all(|r| r.state.is_terminal()) {
                break None;
            }
            std::thread::sleep(self.poll.flow_tick);
        };

        self.report(aborted)
    }

    fn bootstrap_wave0(&mut self) -> Result<(), CliError> {
        let roots: Vec<usize> = (0..self.runs.len())
            .filter(|&i| self.runs[i].unit.needs.is_empty())
            .collect();
        let mut panes = Vec::with_capacity(roots.len());
        let mut created_worktrees: Vec<&WorktreePlan> = Vec::new();
        for &i in &roots {
            if let Some(plan) = &self.runs[i].worktree {
                if let Err(err) = up_cmd::execute_worktree_plan(plan) {
                    up_cmd::rollback_created_worktrees(&created_worktrees);
                    return Err(err);
                }
                if plan.creates_worktree() {
                    created_worktrees.push(plan);
                }
            }
            let r = &self.runs[i];
            let UnitAction::Spawn(s) = &r.unit.action else {
                unreachable!("validated: roots are spawn steps");
            };
            panes.push(json!({
                "cwd": r.worktree.as_ref().map_or_else(
                    || s.pane.cwd.clone(),
                    |w| Some(w.path.to_string_lossy().into_owned()),
                ),
                "command": r.command,
                "profile": if s.pane.agent.is_some() { "agent" } else { "normal" },
                "prompt": if r.unit.submit { None } else { s.pane.prompt.clone() },
                "focus": s.pane.focus,
                "env": s.pane.env,
                "name": s.name,
                "managed_worktree": r.worktree.as_ref().map(up_cmd::managed_json),
            }));
        }

        let result = match self.client.call(
            "workspace.up",
            json!({ "name": self.name, "layout": self.layout, "panes": panes }),
        ) {
            Ok(result) => result,
            Err(e) => {
                up_cmd::rollback_created_worktrees(&created_worktrees);
                return Err(CliError::runtime(e));
            }
        };
        let result = match super::reject_legacy_error(result) {
            Ok(result) => result,
            Err(err) => {
                up_cmd::rollback_created_worktrees(&created_worktrees);
                return Err(err);
            }
        };
        drop(created_worktrees);
        let ids: Vec<u64> = result
            .get("surface_ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        if ids.len() != roots.len() {
            return Err(CliError::runtime(format!(
                "workspace.up returned {} surface ids for {} panes; is the \
                 instance older than the flow engine?",
                ids.len(),
                roots.len()
            )));
        }
        self.anchor = ids.first().copied();
        let now = Instant::now();
        for (&i, sid) in roots.iter().zip(ids) {
            self.created.insert(sid);
            self.runs[i].surface_id = Some(sid);
            self.runs[i].started = Some(now);
            self.enter_post_action_state(i);
        }
        Ok(())
    }

    fn enter_post_action_state(&mut self, i: usize) {
        let r = &self.runs[i];
        let needs_settle = match &r.unit.action {
            UnitAction::Spawn(s) => r.unit.submit && s.pane.prompt.is_some(),
            UnitAction::Send { .. } => true,
        };
        let next = if needs_settle {
            State::Settling {
                last_generation: None,
                stable: 0,
                since: Instant::now(),
                appear_within: r
                    .unit
                    .ready
                    .as_ref()
                    .map_or(self.poll.flow_settle_max, |(_, timeout)| {
                        self.poll.flow_timeout(*timeout)
                    }),
            }
        } else {
            self.barrier_or_ready(i, None)
        };
        self.transition(i, next);
    }

    fn barrier_or_ready(&self, i: usize, baseline: Option<ReadSnapshot>) -> State {
        match &self.runs[i].unit.ready {
            Some((pattern, timeout)) => State::Polling {
                deadline: Instant::now() + self.poll.flow_timeout(*timeout),
                re: Regex::new(pattern).expect("ready.pattern validated at parse"),
                baseline,
            },
            None => State::Ready,
        }
    }

    fn progress(&mut self) -> Result<(), String> {
        for i in 0..self.runs.len() {
            if self.on_failure == OnFailure::FailFast && self.any_failed() {
                break;
            }
            match &self.runs[i].state {
                State::Polling {
                    deadline,
                    re,
                    baseline,
                } => {
                    let (deadline, re, baseline) = (*deadline, re.clone(), baseline.clone());
                    let sid = self.runs[i].surface_id.expect("polling has a surface");
                    match self.read_window(sid, READ_WINDOW_LINES)? {
                        SurfaceRead::Gone if self.not_shown_yet(sid) => {
                            if Instant::now() >= deadline {
                                let (_, timeout) =
                                    self.runs[i].unit.ready.clone().expect("polling has ready");
                                self.fail(
                                    i,
                                    &format!("pane {sid} never appeared within {timeout}s"),
                                    true,
                                );
                            }
                        }
                        SurfaceRead::Gone => {
                            self.fail(i, "pane closed before the pattern appeared", false);
                        }
                        SurfaceRead::Skipped => {
                            if Instant::now() >= deadline {
                                let (pattern, timeout) =
                                    self.runs[i].unit.ready.clone().expect("polling has ready");
                                self.fail(
                                    i,
                                    &format!("timed out after {timeout}s waiting for /{pattern}/"),
                                    true,
                                );
                            }
                        }
                        SurfaceRead::Snapshot(snapshot) => {
                            let text = match baseline.as_ref() {
                                Some(base) => {
                                    text_after_baseline(base, &snapshot).unwrap_or_default()
                                }
                                None => snapshot.text,
                            };
                            if re.is_match(&text) {
                                if let Some((var, lines)) = self.runs[i].unit.capture.clone() {
                                    let tail = last_lines(&text, lines as usize);
                                    self.vars.insert(var, tail);
                                }
                                self.transition(i, State::Ready);
                            } else if Instant::now() >= deadline {
                                let (pattern, timeout) =
                                    self.runs[i].unit.ready.clone().expect("polling has ready");
                                self.fail(
                                    i,
                                    &format!("timed out after {timeout}s waiting for /{pattern}/"),
                                    true,
                                );
                            }
                        }
                    }
                }
                State::Settling {
                    last_generation,
                    stable,
                    since,
                    appear_within,
                } => {
                    let (last_generation, mut stable, since, appear_within) =
                        (*last_generation, *stable, *since, *appear_within);
                    let sid = self.runs[i].surface_id.expect("settling has a surface");
                    if self.not_shown_yet(sid) {
                        match self.read_window(sid, SETTLE_WINDOW_LINES)? {
                            SurfaceRead::Snapshot(snapshot) => {
                                self.runs[i].state = State::Settling {
                                    last_generation: snapshot.output_generation,
                                    stable: 0,
                                    since: Instant::now(),
                                    appear_within,
                                };
                            }
                            SurfaceRead::Gone if since.elapsed() >= appear_within => {
                                self.fail(
                                    i,
                                    &format!(
                                        "pane {sid} never appeared within {}s",
                                        appear_within.as_secs()
                                    ),
                                    true,
                                );
                            }
                            SurfaceRead::Gone | SurfaceRead::Skipped => {}
                        }
                        continue;
                    }
                    let elapsed = since.elapsed();
                    let mut fire = elapsed >= self.poll.flow_settle_max;
                    if !fire {
                        match self.read_window(sid, SETTLE_WINDOW_LINES)? {
                            SurfaceRead::Gone => {
                                self.fail(i, "pane closed before the text could be fed", false);
                                continue;
                            }
                            SurfaceRead::Skipped => continue,
                            SurfaceRead::Snapshot(snapshot) => {
                                let output_generation = snapshot.output_generation;
                                if last_generation == output_generation {
                                    stable += 1;
                                } else {
                                    stable = 0;
                                }
                                fire = settle_fire(
                                    elapsed,
                                    stable,
                                    self.poll.flow_settle_floor,
                                    self.poll.flow_settle_max,
                                );
                                if !fire {
                                    self.runs[i].state = State::Settling {
                                        last_generation: output_generation,
                                        stable,
                                        since,
                                        appear_within,
                                    };
                                }
                            }
                        }
                    }
                    if fire {
                        self.fire_feed(i)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn fire_feed(&mut self, i: usize) -> Result<(), String> {
        let r = &self.runs[i];
        let raw = match &r.unit.action {
            UnitAction::Send { text, .. } => text.clone(),
            UnitAction::Spawn(s) => s.pane.prompt.clone().unwrap_or_default(),
        };
        let text = match substitute_vars(&raw, &self.vars) {
            Ok(t) => t,
            Err(var) => {
                self.fail(
                    i,
                    &format!("undefined variable ${{{var}}} (capturing step failed or skipped?)"),
                    false,
                );
                return Ok(());
            }
        };
        let sid = self.runs[i].surface_id.expect("feeding has a surface");
        let baseline = match read_baseline(self.client, sid, READ_WINDOW_LINES, &self.poll)? {
            Some(snapshot) => Some(snapshot),
            None => {
                self.fail(i, "pane closed before the text could be fed", false);
                return Ok(());
            }
        };
        let submit = self.runs[i].unit.submit;
        let before_submit = if submit {
            super::send_cmd::status_of(self.client, sid)
        } else {
            None
        };
        match self
            .client
            .try_call("surface.send_text", self.feed_params(i, sid, &text, submit))
        {
            Ok(result) => {
                if let Some(msg) = result.get("error").and_then(Value::as_str) {
                    let msg = msg.to_string();
                    self.fail(i, &msg, false);
                    return Ok(());
                }
                if super::send_cmd::should_wait_for_submit_start(&result) {
                    let start = super::send_cmd::confirm_turn_start(
                        self.client,
                        sid,
                        before_submit.as_ref(),
                        self.poll.submit_start_timeout,
                        self.poll.submit_start_poll,
                    );
                    if start.started == Some(false) {
                        self.fail(
                            i,
                            &format!(
                                "submit was written to agent pane {sid}, but no turn start was confirmed within {}ms ({})",
                                self.poll.submit_start_timeout.as_millis(),
                                start.reason
                            ),
                            false,
                        );
                        return Ok(());
                    }
                }
                let next = self.barrier_or_ready(i, baseline);
                self.transition(i, next);
                Ok(())
            }
            Err(e) if super::send_cmd::is_send_text_disabled_error(&e.to_string()) => Err(format!(
                "text injection is disabled on the instance: {}",
                paneflow_api::policy::OPEN_SCRIPTING
            )),
            Err(e) => match request_refusal(e) {
                Ok(refusal) => {
                    let reason = send_refusal_reason(sid, &text, &refusal);
                    self.fail(i, &reason, false);
                    Ok(())
                }
                Err(lost) => Err(format!("instance unreachable: {lost}")),
            },
        }
    }

    fn propagate_and_schedule(&mut self) -> Result<(), CliError> {
        let mut groups: HashMap<&str, (bool, bool)> = HashMap::new();
        for r in &self.runs {
            let e = groups.entry(r.unit.group.as_str()).or_insert((true, false));
            match r.state {
                State::Ready => {}
                State::Failed { .. } | State::Skipped => {
                    e.0 = false;
                    e.1 = true;
                }
                _ => e.0 = false,
            }
        }
        let snapshot: HashMap<String, (bool, bool)> = groups
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();

        for i in 0..self.runs.len() {
            if !matches!(self.runs[i].state, State::Pending) {
                continue;
            }
            let needs = self.runs[i].unit.needs.clone();
            let mut all_ready = true;
            let mut dead_dep: Option<String> = None;
            for need in &needs {
                let (ready, dead) = snapshot.get(need).copied().unwrap_or((false, false));
                if dead {
                    dead_dep = Some(need.clone());
                }
                if !ready {
                    all_ready = false;
                }
            }
            if let Some(dep) = dead_dep {
                self.runs[i].error = Some(format!("dependency '{dep}' failed or was skipped"));
                self.transition(i, State::Skipped);
                continue;
            }
            if all_ready {
                self.start_unit(i)?;
            }
        }
        Ok(())
    }

    fn start_unit(&mut self, i: usize) -> Result<(), CliError> {
        self.runs[i].started = Some(Instant::now());
        match &self.runs[i].unit.action {
            UnitAction::Spawn(_) => {
                let mut created_worktree = false;
                if let Some(plan) = &self.runs[i].worktree {
                    up_cmd::execute_worktree_plan(plan)?;
                    created_worktree = plan.creates_worktree();
                }
                let r = &self.runs[i];
                let UnitAction::Spawn(s) = &r.unit.action else {
                    unreachable!();
                };
                let direction = if self.split_count.is_multiple_of(2) {
                    "vertical"
                } else {
                    "horizontal"
                };
                self.split_count += 1;
                let params = json!({
                    "direction": direction,
                    "surface_id": self.anchor,
                    "cwd": r.worktree.as_ref().map_or_else(
                        || s.pane.cwd.clone(),
                        |w| Some(w.path.to_string_lossy().into_owned()),
                    ),
                    "command": r.command,
                    "profile": if s.pane.agent.is_some() { "agent" } else { "normal" },
                    "prompt": if r.unit.submit { None } else { s.pane.prompt.clone() },
                    "env": s.pane.env,
                    "name": s.name,
                    "managed_worktree": r.worktree.as_ref().map(up_cmd::managed_json),
                });
                match self.client.try_call("surface.split", params) {
                    Ok(result) => {
                        if let Some(msg) = result.get("error").and_then(Value::as_str) {
                            let msg = msg.to_string();
                            self.rollback_unit_worktree(i, created_worktree);
                            self.fail(i, &msg, false);
                            return Ok(());
                        }
                        self.runs[i].surface_id = result.get("surface_id").and_then(Value::as_u64);
                        let Some(sid) = self.runs[i].surface_id else {
                            self.rollback_unit_worktree(i, created_worktree);
                            self.fail(i, "surface.split returned no surface_id", false);
                            return Ok(());
                        };
                        self.created.insert(sid);
                        self.enter_post_action_state(i);
                    }
                    Err(e) => {
                        self.rollback_unit_worktree(i, created_worktree);
                        match request_refusal(e) {
                            Ok(refusal) => {
                                self.fail(i, &format!("surface.split refused: {refusal}"), false)
                            }
                            Err(lost) => {
                                return Err(CliError::runtime(format!(
                                    "instance unreachable: {lost}"
                                )));
                            }
                        }
                    }
                }
            }
            UnitAction::Send { target, .. } => {
                let target = target.clone();
                let sid = match self.resolve_flow_target(&target) {
                    Some(result) => result,
                    None => {
                        self.runs[i].outside_flow = true;
                        super::selector::resolve_target_in(
                            self.client,
                            &target,
                            super::selector::Reach::from_scope_all(self.scope_all),
                        )
                    }
                };
                match sid {
                    Ok(sid) => {
                        self.runs[i].surface_id = Some(sid);
                        self.enter_post_action_state(i);
                    }
                    Err(e) => {
                        let msg = e.message.clone();
                        self.fail(i, &format!("cannot resolve send target: {msg}"), false);
                    }
                }
            }
        }
        Ok(())
    }

    fn feed_params(&self, i: usize, sid: u64, text: &str, submit: bool) -> Value {
        let mut params = json!({ "surface_id": sid, "text": text, "submit": submit });
        if self.runs[i].outside_flow {
            super::send_cmd::add_write_scope(&mut params, self.caller.clone(), self.scope_all);
        }
        params
    }

    fn resolve_flow_target(&self, target: &str) -> Option<Result<u64, CliError>> {
        let matches: Vec<(&str, u64)> = self
            .runs
            .iter()
            .filter_map(|r| {
                let UnitAction::Spawn(s) = &r.unit.action else {
                    return None;
                };
                if s.name == target || r.unit.id == target || r.unit.group == target {
                    return r.surface_id.map(|sid| (r.unit.id.as_str(), sid));
                }
                None
            })
            .collect();
        match matches.as_slice() {
            [] => None,
            [(_, sid)] => Some(Ok(*sid)),
            many => {
                let listed = many
                    .iter()
                    .map(|(id, sid)| format!("{id}({sid})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(Err(CliError::target(format!(
                    "ambiguous flow target '{target}'; matches: {listed}"
                ))))
            }
        }
    }

    fn rollback_unit_worktree(&self, i: usize, created_worktree: bool) {
        if !created_worktree {
            return;
        }
        if let Some(plan) = self.runs[i].worktree.as_ref() {
            up_cmd::rollback_created_worktrees(&[plan]);
        }
    }

    fn read_window(&mut self, sid: u64, lines: u64) -> Result<SurfaceRead, String> {
        let read = read_surface(self.client, sid, lines, &self.poll)
            .map_err(|e| format!("instance unreachable: {e}"))?;
        if matches!(read, SurfaceRead::Snapshot(_)) {
            self.shown.insert(sid);
        }
        Ok(read)
    }

    fn not_shown_yet(&self, sid: u64) -> bool {
        self.created.contains(&sid) && !self.shown.contains(&sid)
    }

    fn fail(&mut self, i: usize, error: &str, timeout: bool) {
        self.runs[i].error = Some(error.to_string());
        self.transition(i, State::Failed { timeout });
    }

    fn any_failed(&self) -> bool {
        self.runs
            .iter()
            .any(|r| matches!(r.state, State::Failed { .. }))
    }

    fn skip_pending_after_fail_fast(&mut self) {
        for r in &mut self.runs {
            if matches!(r.state, State::Pending) {
                r.state = State::Skipped;
                r.error = Some("fail_fast: an earlier step failed".to_string());
            }
        }
    }

    fn transition(&mut self, i: usize, next: State) {
        if next.is_terminal() {
            self.runs[i].finished = Some(Instant::now());
        }
        let label = next.label();
        let changed = label != self.runs[i].state.label();
        self.runs[i].state = next;
        if changed {
            let line = format!(
                "[{:>7.1}s] {} → {}{}",
                self.started.elapsed().as_secs_f32(),
                self.runs[i].unit.id,
                label,
                self.runs[i]
                    .error
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default()
            );
            if self.json_out {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
        }
    }

    fn report_document(&self, aborted: Option<&str>) -> Value {
        let all_ready = self.runs.iter().all(|r| matches!(r.state, State::Ready));
        let status = if aborted.is_some() {
            "aborted"
        } else if all_ready {
            "ready"
        } else {
            "failed"
        };
        let steps: Vec<Value> = self
            .runs
            .iter()
            .map(|r| {
                json!({
                    "id": r.unit.id,
                    "status": r.state.label(),
                    "duration_ms": match (r.started, r.finished) {
                        (Some(s), Some(f)) => Some(f.duration_since(s).as_millis() as u64),
                        _ => None,
                    },
                    "surface_id": r.surface_id,
                    "error": r.error,
                })
            })
            .collect();
        json!({
            "flow": self.name,
            "status": status,
            "aborted": aborted,
            "steps": steps,
        })
    }

    fn report(self, aborted: Option<String>) -> Result<i32, CliError> {
        let any_timeout = self
            .runs
            .iter()
            .any(|r| matches!(r.state, State::Failed { timeout: true }));
        let all_ready = self.runs.iter().all(|r| matches!(r.state, State::Ready));
        let report = self.report_document(aborted.as_deref());
        if self.json_out {
            super::print_json(&report)?;
        } else {
            println!("---");
            for r in &self.runs {
                println!(
                    "{:<24} {:<8} {}",
                    r.unit.id,
                    r.state.label(),
                    r.error.as_deref().unwrap_or("")
                );
            }
        }
        if let Some(reason) = &aborted {
            eprintln!("paneflow: flow aborted: {reason} (partial report above)");
            return Ok(EXIT_RUNTIME);
        }
        Ok(if all_ready {
            EXIT_OK
        } else if any_timeout {
            EXIT_TIMEOUT
        } else {
            EXIT_RUNTIME
        })
    }
}

fn substitute_vars(text: &str, vars: &HashMap<String, String>) -> Result<String, String> {
    let tokens = up_cmd::extract_tokens(text)?;
    let mut out = text.to_string();
    for token in tokens {
        let Some(value) = vars.get(token) else {
            return Err(token.to_string());
        };
        out = out.replace(&format!("${{{token}}}"), value);
    }
    if out.len() > MAX_SEND_LEN {
        let mut truncated = out;
        let mut cut = MAX_SEND_LEN - "…[truncated]".len();
        while !truncated.is_char_boundary(cut) {
            cut -= 1;
        }
        truncated.truncate(cut);
        truncated.push_str("…[truncated]");
        return Ok(truncated);
    }
    Ok(out)
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    fn scoped_config() -> paneflow_config::schema::PaneFlowConfig {
        let mut config = paneflow_config::schema::PaneFlowConfig::default();
        config.worktrees.dir =
            crate::workspace::worktree::worktrees_root().map(|root| root.display().to_string());
        config
    }

    use super::*;
    use std::cell::RefCell;

    #[test]
    fn settle_fire_bails_at_max_and_fires_when_stable_past_floor() {
        let PollProfile {
            flow_settle_floor: settle_floor,
            flow_settle_max: settle_max,
            ..
        } = PollProfile::default();
        assert!(
            !settle_fire(Duration::from_millis(7999), 0, settle_floor, settle_max),
            "below max with no stability keeps waiting"
        );
        assert!(
            settle_fire(settle_max, 0, settle_floor, settle_max),
            "bailout fires at the max even if the output never settled"
        );
        assert!(
            !settle_fire(Duration::from_millis(1799), 9, settle_floor, settle_max),
            "stable but below the floor keeps waiting"
        );
        assert!(
            !settle_fire(Duration::from_millis(2000), 1, settle_floor, settle_max),
            "past the floor but only one stable read keeps waiting"
        );
        assert!(
            settle_fire(settle_floor, 2, settle_floor, settle_max),
            "two stable reads past the floor settles"
        );
    }

    #[test]
    fn substitute_vars_replaces_known_and_reports_unknown() {
        let mut vars = HashMap::new();
        vars.insert("summary".to_string(), "all green".to_string());
        vars.insert("out.api".to_string(), "api ok".to_string());
        assert_eq!(
            substitute_vars("r: ${summary} / ${out.api}", &vars).expect("ok"),
            "r: all green / api ok"
        );
        assert_eq!(
            substitute_vars("x ${missing}", &vars).unwrap_err(),
            "missing"
        );
    }

    #[test]
    fn substitute_vars_truncates_to_the_send_cap_with_marker() {
        let mut vars = HashMap::new();
        vars.insert("big".to_string(), "x".repeat(MAX_SEND_LEN));
        let out = substitute_vars("head ${big}", &vars).expect("ok");
        assert!(out.len() <= MAX_SEND_LEN);
        assert!(out.ends_with("…[truncated]"), "marker present");
        assert!(out.starts_with("head x"), "head preserved");
    }

    #[test]
    fn last_lines_takes_the_tail() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a\nb", 10), "a\nb");
        assert_eq!(last_lines("", 3), "");
    }

    #[test]
    fn ready_baseline_uses_only_new_output() {
        let baseline = ReadSnapshot {
            text: "old READY\n".to_string(),
            output_generation: Some(10),
        };
        let unchanged = ReadSnapshot {
            text: "old READY\nnew READY\n".to_string(),
            output_generation: Some(10),
        };
        assert!(text_after_baseline(&baseline, &unchanged).is_none());

        let advanced = ReadSnapshot {
            text: "old READY\nnew READY\n".to_string(),
            output_generation: Some(11),
        };
        assert_eq!(
            text_after_baseline(&baseline, &advanced).expect("delta"),
            "new READY\n"
        );
    }

    #[test]
    fn flow_target_aliases_include_unit_id_group_and_custom_name() {
        let spawn = Unit {
            id: "impl".to_string(),
            group: "feature".to_string(),
            needs: Vec::new(),
            action: UnitAction::Spawn(Box::new(flow_spec::SpawnUnit {
                pane: crate::cli::workspace_spec::PaneSpec {
                    cwd: None,
                    agent: None,
                    command: Some("true".to_string()),
                    prompt: None,
                    focus: None,
                    env: None,
                    name: Some("custom".to_string()),
                    worktree: None,
                    from: None,
                    copy_env: None,
                    setup: None,
                    setup_timeout_secs: None,
                    worktree_teardown: None,
                },
                name: "custom".to_string(),
            })),
            ready: None,
            capture: None,
            submit: false,
        };
        let mut run = UnitRun::new(spawn, Some("true".to_string()), None);
        run.surface_id = Some(42);
        let fake = FakeInstance::new(true);
        let mut engine = Engine {
            client: &fake,
            on_failure: OnFailure::FailFast,
            name: "flow".to_string(),
            layout: "even_h",
            runs: vec![run],
            vars: HashMap::new(),
            started: Instant::now(),
            json_out: true,
            split_count: 0,
            anchor: Some(42),
            caller: Some("0a9e5266".to_string()),
            scope_all: false,
            created: HashSet::new(),
            shown: HashSet::new(),
            poll: PollProfile::short(),
        };
        assert_eq!(
            engine
                .resolve_flow_target("impl")
                .expect("found")
                .expect("ok"),
            42
        );
        assert_eq!(
            engine
                .resolve_flow_target("custom")
                .expect("found")
                .expect("ok"),
            42
        );
        assert_eq!(
            engine
                .resolve_flow_target("feature")
                .expect("found")
                .expect("ok"),
            42
        );

        let own = engine.feed_params(0, 42, "go", true);
        assert!(
            own.get("scope_session").is_none(),
            "a pane the flow spawned is fed without the caller's workspace scope"
        );
        engine.runs[0].outside_flow = true;
        let outside = engine.feed_params(0, 7, "go", true);
        assert_eq!(outside["scope_session"], "0a9e5266");
        assert!(outside.get("scope").is_none());
        engine.scope_all = true;
        assert_eq!(engine.feed_params(0, 7, "go", true)["scope"], "all");
    }

    struct FakeInstance {
        calls: RefCell<Vec<(String, Value)>>,
        reads: RefCell<HashMap<u64, Vec<Option<String>>>>,
        refusals: RefCell<HashMap<&'static str, String>>,
        lost: RefCell<HashSet<&'static str>>,
        scripting: bool,
    }
    impl FakeInstance {
        fn new(scripting: bool) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                reads: RefCell::new(HashMap::new()),
                refusals: RefCell::new(HashMap::new()),
                lost: RefCell::new(HashSet::new()),
                scripting,
            }
        }
        fn refuse(&self, method: &'static str, error: &str) {
            self.refusals.borrow_mut().insert(method, error.to_string());
        }
        fn lose_connection_on(&self, method: &'static str) {
            self.lost.borrow_mut().insert(method);
        }
        fn push_reads(&self, sid: u64, texts: &[&str]) {
            self.reads
                .borrow_mut()
                .insert(sid, texts.iter().map(|s| Some(s.to_string())).collect());
        }
        fn push_script(&self, sid: u64, reads: &[Option<&str>]) {
            self.reads.borrow_mut().insert(
                sid,
                reads.iter().map(|read| read.map(str::to_string)).collect(),
            );
        }
    }
    impl IpcTransport for FakeInstance {
        fn try_call(&self, method: &str, params: Value) -> Result<Value, IpcCallError> {
            if self.lost.borrow().contains(method) {
                return Err(IpcCallError::Unreachable(
                    "the server connection was lost (disconnected)".to_string(),
                ));
            }
            self.call(method, params).map_err(IpcCallError::Failed)
        }

        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.calls
                .borrow_mut()
                .push((method.to_string(), params.clone()));
            if let Some(error) = self.refusals.borrow().get(method) {
                return Err(error.clone());
            }
            match method {
                "system.capabilities" => Ok(json!({
                    "scripting": self.scripting,
                    "orchestration": self.scripting,
                })),
                "workspace.up" => {
                    let n = params["panes"].as_array().map_or(0, Vec::len);
                    let ids: Vec<u64> = (1..=n as u64).collect();
                    Ok(json!({ "index": 1, "panes": n, "surface_ids": ids }))
                }
                "surface.split" => Ok(json!({ "split": true, "surface_id": 99 })),
                "surface.read" => {
                    let sid = params["surface_id"].as_u64().unwrap_or(0);
                    let mut reads = self.reads.borrow_mut();
                    let texts = reads.entry(sid).or_default();
                    let read = if texts.len() > 1 {
                        texts.remove(0)
                    } else {
                        texts.first().cloned().unwrap_or(Some(String::new()))
                    };
                    match read {
                        Some(text) => Ok(json!({ "text": text })),
                        None => Err(format!("paneflow error -32602: surface_id {sid} not found")),
                    }
                }
                "surface.send_text" => Ok(json!({ "sent": true })),
                other => Err(format!("unexpected method {other}")),
            }
        }
    }

    #[test]
    fn submitting_flow_refused_when_gate_off() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = dir.path().join("flow.toml");
        std::fs::write(
            &file,
            "[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\n\n[[step]]\nid = \"go\"\nneeds = [\"root\"]\nsend = { target = \"root\", text = \"x\", submit = true }\n",
        )
        .unwrap();
        let fake = FakeInstance::new(false);
        let err = run_with_config(
            &fake,
            file.to_str().unwrap(),
            true,
            false,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect_err("refused");
        assert!(
            err.message.contains("ipc.scripting") && !err.message.contains("PANEFLOW_IPC_"),
            "got: {}",
            err.message
        );
        let calls = fake.calls.borrow();
        assert!(calls.iter().all(|(m, _)| m == "system.capabilities"));
    }

    #[test]
    fn flow_run_refused_when_orchestration_gate_off() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = dir.path().join("flow.toml");
        std::fs::write(
            &file,
            "[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\n",
        )
        .unwrap();
        let fake = FakeInstance::new(false);
        let err = run_with_config(
            &fake,
            file.to_str().unwrap(),
            false,
            false,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect_err("refused");
        assert!(
            err.message.contains("ipc.orchestration") && !err.message.contains("PANEFLOW_IPC_"),
            "got: {}",
            err.message
        );
        let calls = fake.calls.borrow();
        assert!(calls.iter().all(|(m, _)| m == "system.capabilities"));
    }

    #[test]
    fn dry_run_makes_no_mutating_call() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = dir.path().join("flow.toml");
        std::fs::write(
            &file,
            "[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\nready = { pattern = \"ok\" }\n",
        )
        .unwrap();
        let fake = FakeInstance::new(true);
        let code = run_with_config(
            &fake,
            file.to_str().unwrap(),
            true,
            false,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_OK);
        assert!(fake.calls.borrow().is_empty(), "no IPC at all (no submit)");
    }

    #[test]
    fn prepare_runs_substitutes_port_offsets_before_ipc() {
        let plan = flow_spec::load(
            "port_base = 4100\n\n[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"api\"\npane = { command = \"true\", env = { PORT = \"${port_offset}\", PLAIN = \"x\" } }\n\n[[step]]\nid = \"ui\"\npane = { command = \"true\", env = { PORT = \"${port_offset}\" } }\n",
        )
        .expect("valid");
        let cfg = PaneFlowConfig::default();
        let runs = prepare_runs(&plan, &cfg, |port| port != 4100).expect("runs");

        let UnitAction::Spawn(api) = &runs[0].unit.action else {
            panic!("spawn");
        };
        let UnitAction::Spawn(ui) = &runs[1].unit.action else {
            panic!("spawn");
        };
        let api_env = api.pane.env.as_ref().expect("api env");
        let ui_env = ui.pane.env.as_ref().expect("ui env");
        assert_eq!(api_env["PORT"], "4110", "busy base stride is skipped");
        assert_eq!(api_env["PLAIN"], "x");
        assert_eq!(ui_env["PORT"], "4120");
    }

    #[test]
    fn two_step_flow_runs_to_ready() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = dir.path().join("flow.toml");
        std::fs::write(
            &file,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"tests passed\" }\ncapture = { var = \"sum\", lines = 1 }\n\n[[step]]\nid = \"review\"\nneeds = [\"impl\"]\nsend = { target = \"impl\", text = \"check: ${sum}\" }\n",
        )
        .unwrap();
        let fake = FakeInstance::new(true);
        fake.push_reads(1, &["building...", "tests passed", "tests passed"]);
        let code = run_with_config(
            &fake,
            file.to_str().unwrap(),
            false,
            true,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect("ok");
        assert_eq!(code, EXIT_OK);
        let calls = fake.calls.borrow();
        let sent: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "surface.send_text")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(sent.len(), 1, "one feed");
        assert_eq!(
            sent[0]["text"], "check: tests passed",
            "capture substituted"
        );
        assert_eq!(sent[0]["submit"], false, "default never submits");
        assert_eq!(sent[0]["surface_id"], 1, "fed into impl's pane");
    }

    #[test]
    fn timeout_fails_step_and_exits_4() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = dir.path().join("flow.toml");
        std::fs::write(
            &file,
            "[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"never-matches\" }\n\n[[step]]\nid = \"after\"\nneeds = [\"impl\"]\nsend = { target = \"impl\", text = \"x\" }\n",
        )
        .unwrap();
        let fake = FakeInstance::new(true);
        fake.push_reads(1, &["nope"]);
        let code = run_with_config(
            &fake,
            file.to_str().unwrap(),
            false,
            true,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect("report");
        assert_eq!(code, EXIT_TIMEOUT);
        assert!(
            fake.calls
                .borrow()
                .iter()
                .all(|(m, _)| m != "surface.send_text"),
            "skipped dependent must not send"
        );
    }

    fn flow_file(dir: &tempfile::TempDir, body: &str) -> std::path::PathBuf {
        let file = dir.path().join("flow.toml");
        std::fs::write(&file, body).unwrap();
        file
    }

    fn run_flow(fake: &FakeInstance, file: &std::path::Path) -> i32 {
        run_with_config(
            fake,
            file.to_str().unwrap(),
            false,
            true,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect("report")
    }

    #[test]
    fn a_refused_split_fails_its_step_with_the_reason_and_the_flow_still_reports() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\n\n[[step]]\nid = \"fan\"\nneeds = [\"root\"]\nforeach = [\"alpha\"]\npane = { name = \"fan-${item}\" }\n\n[[step]]\nid = \"after\"\nneeds = [\"fan\"]\nsend = { target = \"root\", text = \"x\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.refuse(
            "surface.split",
            "the layout op split was refused: pane_limit (refused)",
        );
        let plan = flow_spec::load(&std::fs::read_to_string(&file).unwrap()).expect("valid");
        let runs = prepare_runs(&plan, &PaneFlowConfig::default(), |_| true).expect("runs");
        let mut engine = Engine {
            client: &fake,
            on_failure: plan.on_failure,
            name: plan.name.clone(),
            layout: plan.layout.as_ipc(),
            runs,
            vars: HashMap::new(),
            started: Instant::now(),
            json_out: true,
            split_count: 0,
            anchor: None,
            caller: None,
            scope_all: false,
            created: HashSet::new(),
            shown: HashSet::new(),
            poll: PollProfile::short(),
        };
        engine.bootstrap_wave0().expect("the root spawns");
        engine.progress().expect("the root settles");
        engine
            .propagate_and_schedule()
            .expect("a refused split is a step failure, not an abort");

        let fan = &engine.runs[1];
        assert!(matches!(fan.state, State::Failed { timeout: false }));
        let report = engine.report_document(None);
        assert_eq!(report["status"], "failed");
        assert_eq!(report["aborted"], Value::Null);
        assert_eq!(report["steps"][1]["id"], fan.unit.id.as_str());
        assert_eq!(report["steps"][1]["status"], "FAILED");
        assert_eq!(
            report["steps"][1]["error"],
            "surface.split refused: the layout op split was refused: pane_limit (refused)"
        );
        let code = run_flow(&fake, &file);
        assert_eq!(
            code, EXIT_RUNTIME,
            "the report is printed and the run fails"
        );
    }

    #[test]
    fn a_refused_multiline_send_fails_its_step_with_the_reason_instead_of_aborting() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"tests passed\" }\ncapture = { var = \"sum\", lines = 3 }\n\n[[step]]\nid = \"review\"\nneeds = [\"impl\"]\nsend = { target = \"impl\", text = \"summary: ${sum}\", submit = true }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_reads(1, &["edited a\nedited b\ntests passed"]);
        fake.refuse(
            "surface.send_text",
            "text contains CR or LF; multiline surface.send_text requires active bracketed paste (bad_request)",
        );
        let plan = flow_spec::load(&std::fs::read_to_string(&file).unwrap()).expect("valid");
        let runs = prepare_runs(&plan, &PaneFlowConfig::default(), |_| true).expect("runs");
        let mut engine = Engine {
            client: &fake,
            on_failure: plan.on_failure,
            name: plan.name.clone(),
            layout: plan.layout.as_ipc(),
            runs,
            vars: HashMap::new(),
            started: Instant::now(),
            json_out: true,
            split_count: 0,
            anchor: None,
            caller: None,
            scope_all: false,
            created: HashSet::new(),
            shown: HashSet::new(),
            poll: PollProfile::short(),
        };
        engine.bootstrap_wave0().expect("impl spawns");
        engine.progress().expect("impl reaches its pattern");
        assert_eq!(engine.vars["sum"], "edited a\nedited b\ntests passed");
        engine.propagate_and_schedule().expect("review starts");

        engine
            .fire_feed(1)
            .expect("a refused write is a step failure, not an unreachable instance");

        let review = &engine.runs[1];
        assert!(matches!(review.state, State::Failed { timeout: false }));
        let report = engine.report_document(None);
        assert_eq!(report["status"], "failed");
        assert_eq!(report["steps"][1]["status"], "FAILED");
        let error = report["steps"][1]["error"].as_str().expect("a reason");
        assert!(
            error.contains("spans 3 lines") && error.contains("bracketed paste"),
            "{error}"
        );
        assert!(!error.contains("unreachable"), "{error}");
        assert_eq!(engine.runs[0].state.label(), "READY");
        let code = run_flow(&fake, &file);
        assert_eq!(
            code, EXIT_RUNTIME,
            "the report is printed and the run fails"
        );
    }

    #[test]
    fn a_lost_connection_on_a_split_or_a_send_still_aborts_the_run_as_unreachable() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let split_flow = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\n\n[[step]]\nid = \"fan\"\nneeds = [\"root\"]\npane = { name = \"fan\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.lose_connection_on("surface.split");
        let error = run_with_config(
            &fake,
            split_flow.to_str().unwrap(),
            false,
            true,
            false,
            scoped_config(),
            PollProfile::short(),
        )
        .expect_err("a lost connection aborts the run");
        assert!(
            error.message.starts_with("instance unreachable: "),
            "{}",
            error.message
        );

        let send_flow = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"done\" }\n\n[[step]]\nid = \"review\"\nneeds = [\"impl\"]\nsend = { target = \"impl\", text = \"next\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_reads(1, &["done"]);
        fake.lose_connection_on("surface.send_text");
        let plan = flow_spec::load(&std::fs::read_to_string(&send_flow).unwrap()).expect("valid");
        let runs = prepare_runs(&plan, &PaneFlowConfig::default(), |_| true).expect("runs");
        let mut engine = Engine {
            client: &fake,
            on_failure: plan.on_failure,
            name: plan.name.clone(),
            layout: plan.layout.as_ipc(),
            runs,
            vars: HashMap::new(),
            started: Instant::now(),
            json_out: true,
            split_count: 0,
            anchor: None,
            caller: None,
            scope_all: false,
            created: HashSet::new(),
            shown: HashSet::new(),
            poll: PollProfile::short(),
        };
        engine.bootstrap_wave0().expect("impl spawns");
        engine.progress().expect("impl reaches its pattern");
        engine.propagate_and_schedule().expect("review starts");
        let lost = engine
            .fire_feed(1)
            .expect_err("a lost connection is not a step failure");
        assert_eq!(
            lost,
            "instance unreachable: the server connection was lost (disconnected)"
        );
        let report = engine.report_document(Some(&lost));
        assert_eq!(report["status"], "aborted");
        assert_eq!(report["aborted"], lost.as_str());
    }

    #[test]
    fn a_ready_barrier_waits_for_a_pane_the_window_has_not_shown_yet() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"tests passed\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_script(1, &[None, None, Some("tests passed")]);
        let code = run_flow(&fake, &file);
        assert_eq!(code, EXIT_OK, "a pane not shown yet is not a closed pane");
    }

    #[test]
    fn a_send_waits_for_a_flow_pane_the_window_has_not_shown_yet() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"root\"\npane = { command = \"true\" }\n\n[[step]]\nid = \"go\"\nneeds = [\"root\"]\nsend = { target = \"root\", text = \"x\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_script(1, &[None, None, Some("$ ")]);
        let code = run_flow(&fake, &file);
        assert_eq!(code, EXIT_OK, "the text is fed once the pane shows");
        let sent = fake
            .calls
            .borrow()
            .iter()
            .filter(|(method, _)| method == "surface.send_text")
            .count();
        assert_eq!(sent, 1);
    }

    #[test]
    fn a_pane_seen_then_gone_is_closed_and_one_never_shown_times_out() {
        let dir = tempfile::tempdir().expect("tmp");
        let _root = crate::workspace::worktree::test_support::scoped_root(dir.path().join("wt"));
        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 30\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"never\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_script(1, &[Some("building"), None]);
        let code = run_flow(&fake, &file);
        assert_eq!(
            code, EXIT_RUNTIME,
            "a pane that vanished after showing is closed"
        );

        let file = flow_file(
            &dir,
            "[defaults]\ntimeout_secs = 1\n\n[[step]]\nid = \"impl\"\npane = { command = \"true\" }\nready = { pattern = \"never\" }\n",
        );
        let fake = FakeInstance::new(true);
        fake.push_script(1, &[None]);
        let code = run_flow(&fake, &file);
        assert_eq!(
            code, EXIT_TIMEOUT,
            "a pane that never shows fails on the step's own timeout"
        );
    }
}
