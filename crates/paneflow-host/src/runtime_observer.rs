use paneflow_agent_config::runtime_catalog::{self, Runtime};
use paneflow_peer::{Lifetime, ParentLink};
use serde::{Deserialize, Serialize};

use crate::process::ProcessIdentity;

const MAX_OBSERVED_ARGV_ITEMS: usize = 8;
const MAX_OBSERVED_ARGV_BYTES: usize = 1_024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeObservation {
    pub id: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_started_at: Option<u64>,
    #[serde(default)]
    pub process_group: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
}

impl RuntimeObservation {
    pub fn process(&self) -> ProcessIdentity {
        ProcessIdentity {
            pid: self.pid,
            started_at: self.pid_started_at,
        }
    }

    pub fn identity(&self) -> String {
        format!(
            "{}:{}:{}",
            self.id,
            self.pid,
            self.pid_started_at.unwrap_or_default()
        )
    }

    pub fn runtime(&self) -> Option<&'static Runtime> {
        runtime_catalog::runtime_by_id(&self.id)
    }

    pub fn confirmed_by(&self, status_app: Option<&str>) -> bool {
        self.runtime()
            .is_none_or(|runtime| runtime.confirms_identity(status_app))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundCommand {
    pub pid: u32,
    pub started_at: u64,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForegroundRuntime {
    Unobservable,
    Observed(Option<RuntimeObservation>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ForegroundProcess {
    pid: u32,
    parent_pid: u32,
    process_group: u32,
    started_at: Option<u64>,
    name: String,
    argv: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ForegroundJob {
    process_group: u32,
    processes: Vec<ForegroundProcess>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchStrength {
    Wrapper,
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuntimeMatch {
    runtime_id: &'static str,
    evidence_argv_len: usize,
    strength: MatchStrength,
}

pub fn observe_foreground_runtime(
    session_leader: ProcessIdentity,
    foreground_process_group: Option<i32>,
) -> ForegroundRuntime {
    runtime_of(walk_foreground_job(session_leader, foreground_process_group).as_ref())
}

fn walk_foreground_job(
    session_leader: ProcessIdentity,
    foreground_process_group: Option<i32>,
) -> Option<ForegroundJob> {
    if session_leader.pid <= 1 || !session_leader.is_provably_live() {
        return None;
    }
    crate::work_counters::FOREGROUND_OBSERVATIONS.increment();
    platform::foreground_job(session_leader, foreground_process_group)
        .filter(|_| session_leader.is_provably_live())
}

fn runtime_of(job: Option<&ForegroundJob>) -> ForegroundRuntime {
    job.map_or(ForegroundRuntime::Unobservable, |job| {
        ForegroundRuntime::Observed(identify_runtime_in_job(job))
    })
}

fn commands_of(job: &ForegroundJob) -> Vec<ForegroundCommand> {
    job.processes
        .iter()
        .filter_map(|process| {
            Some(ForegroundCommand {
                pid: process.pid,
                started_at: process.started_at?,
                argv: process.argv.clone().filter(|argv| !argv.is_empty())?,
            })
        })
        .collect()
}

#[cfg(unix)]
pub(crate) fn process_children(pid: u32) -> Vec<u32> {
    platform::process_children(pid)
}

#[cfg(unix)]
pub(crate) fn process_stamp(pid: u32) -> Option<(u64, String)> {
    platform::leader_stamp(pid)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessImage {
    started_at: u64,
    name: String,
    argv: Option<Vec<String>>,
}

impl ProcessImage {
    fn read(pid: u32) -> Option<Self> {
        let (started_at, name) = platform::leader_stamp(pid)?;
        Some(Self {
            started_at,
            name,
            argv: crate::process::process_argv(pid),
        })
    }

    fn walked(process: &ForegroundProcess) -> Option<Self> {
        Some(Self {
            started_at: process.started_at?,
            name: process.name.clone(),
            argv: process.argv.clone(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LaunchPath {
    below_the_leader: Vec<(u32, ProcessImage)>,
    children_of_launchers: Vec<(u32, Vec<u32>)>,
}

impl LaunchPath {
    fn of(
        job: &ForegroundJob,
        is_launcher: impl Fn(u32, &str) -> bool,
        children_of: impl Fn(u32) -> Vec<u32>,
        group_of: impl Fn(u32) -> Option<u32>,
    ) -> Option<Self> {
        let walked = |pid: u32| job.processes.iter().find(|process| process.pid == pid);
        let mut path = Self::default();
        let mut pending = vec![walked(job.process_group)?];
        while let Some(process) = pending.pop() {
            if process.pid != job.process_group {
                path.below_the_leader
                    .push((process.pid, ProcessImage::walked(process)?));
            }
            if !is_launcher(process.pid, &process.name) {
                continue;
            }
            let children = children_of(process.pid);
            for child in &children {
                match walked(*child) {
                    Some(child) => pending.push(child),
                    None if group_of(*child) == Some(job.process_group) => return None,
                    None => {}
                }
            }
            path.children_of_launchers.push((process.pid, children));
        }
        Some(path)
    }

    fn is_unchanged(&self) -> bool {
        self.children_of_launchers
            .iter()
            .all(|(launcher, children)| platform::process_children(*launcher) == *children)
            && self
                .below_the_leader
                .iter()
                .all(|(pid, image)| ProcessImage::read(*pid).as_ref() == Some(image))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundLeader {
    pub process_group: u32,
    pub started_at: u64,
    pub name: String,
    pub argv: Option<Vec<String>>,
}

impl ForegroundLeader {
    pub fn read(foreground_process_group: Option<i32>) -> Option<Self> {
        let process_group = u32::try_from(foreground_process_group?)
            .ok()
            .filter(|group| *group > 1)?;
        let ProcessImage {
            started_at,
            name,
            argv,
        } = ProcessImage::read(process_group)?;
        Some(Self {
            process_group,
            started_at,
            name,
            argv,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ForegroundCache {
    held: Option<HeldObservation>,
    commands: Vec<ForegroundCommand>,
}

#[derive(Debug, Clone)]
struct HeldObservation {
    leader: ForegroundLeader,
    runtime: ForegroundRuntime,
    launch_path: Option<LaunchPath>,
}

impl ForegroundCache {
    pub fn observe(
        &mut self,
        session_leader: ProcessIdentity,
        foreground_process_group: Option<i32>,
        is_launcher: impl Fn(u32, &str) -> bool,
    ) -> ForegroundRuntime {
        let leader = ForegroundLeader::read(foreground_process_group);
        let leader_pid = leader.as_ref().map(|leader| leader.process_group);
        let mut walked = None;
        let runtime = self.reuse_or_observe(
            leader,
            || {
                if session_leader.is_provably_live() {
                    None
                } else {
                    Some(ForegroundRuntime::Unobservable)
                }
            },
            platform::leader_runs_alone,
            || {
                let job = walk_foreground_job(session_leader, foreground_process_group);
                let runtime = runtime_of(job.as_ref());
                let launch_path = job
                    .as_ref()
                    .filter(|_| leader_pid.is_some_and(|pid| decided_by_leader(pid, &runtime)))
                    .and_then(|job| {
                        LaunchPath::of(
                            job,
                            is_launcher,
                            platform::process_children,
                            platform::process_group_of,
                        )
                    });
                walked = Some(job.as_ref().map(commands_of).unwrap_or_default());
                (runtime, launch_path)
            },
        );
        self.keep_commands(&runtime, walked);
        runtime
    }

    pub fn commands(&self) -> &[ForegroundCommand] {
        &self.commands
    }

    fn keep_commands(
        &mut self,
        runtime: &ForegroundRuntime,
        walked: Option<Vec<ForegroundCommand>>,
    ) {
        match (runtime, walked) {
            (ForegroundRuntime::Unobservable, _) => self.commands.clear(),
            (ForegroundRuntime::Observed(_), Some(commands)) => self.commands = commands,
            (ForegroundRuntime::Observed(_), None) => {}
        }
    }

    fn reuse_or_observe(
        &mut self,
        leader: Option<ForegroundLeader>,
        session_leader_gone: impl FnOnce() -> Option<ForegroundRuntime>,
        leader_runs_alone: impl Fn(u32) -> bool,
        observe: impl FnOnce() -> (ForegroundRuntime, Option<LaunchPath>),
    ) -> ForegroundRuntime {
        let reusable = |held: &HeldObservation| {
            if decided_by_leader(held.leader.process_group, &held.runtime) {
                held.launch_path
                    .as_ref()
                    .is_some_and(LaunchPath::is_unchanged)
            } else {
                leader_runs_alone(held.leader.process_group)
            }
        };
        if let Some(held) = self
            .held
            .as_ref()
            .filter(|held| leader.as_ref() == Some(&held.leader) && reusable(held))
        {
            match session_leader_gone() {
                None => return held.runtime.clone(),
                Some(unobservable) => {
                    self.held = None;
                    return unobservable;
                }
            }
        }
        let (observed, launch_path) = observe();
        self.held = leader
            .filter(|_| observed != ForegroundRuntime::Unobservable)
            .map(|leader| HeldObservation {
                leader,
                runtime: observed.clone(),
                launch_path,
            })
            .filter(reusable);
        observed
    }
}

fn decided_by_leader(leader_pid: u32, runtime: &ForegroundRuntime) -> bool {
    matches!(
        runtime,
        ForegroundRuntime::Observed(Some(observation)) if observation.pid == leader_pid
    )
}

fn identify_runtime_in_job(job: &ForegroundJob) -> Option<RuntimeObservation> {
    if let Some(leader) = job
        .processes
        .iter()
        .find(|process| process.pid == job.process_group)
        && let Some(runtime_match) = match_process(leader, &job.processes)
    {
        return Some(observation(leader, runtime_match));
    }

    let mut best: Option<(MatchStrength, usize, u32, &ForegroundProcess, RuntimeMatch)> = None;
    for process in &job.processes {
        let Some(runtime_match) = match_process(process, &job.processes) else {
            continue;
        };
        let depth =
            ancestry_depth(process.pid, job.process_group, &job.processes).unwrap_or(usize::MAX);
        let candidate = (
            runtime_match.strength,
            usize::MAX.saturating_sub(depth),
            u32::MAX.saturating_sub(process.pid),
            process,
            runtime_match,
        );
        if best.as_ref().is_none_or(|current| {
            (candidate.0, candidate.1, candidate.2) > (current.0, current.1, current.2)
        }) {
            best = Some(candidate);
        }
    }

    best.map(|(_, _, _, process, runtime_match)| observation(process, runtime_match))
}

fn observation(process: &ForegroundProcess, runtime_match: RuntimeMatch) -> RuntimeObservation {
    let argv = (runtime_match.strength == MatchStrength::Direct)
        .then(|| bounded_evidence_argv(process.argv.as_deref(), runtime_match.evidence_argv_len))
        .flatten();
    RuntimeObservation {
        id: runtime_match.runtime_id.to_string(),
        pid: process.pid,
        pid_started_at: process.started_at,
        process_group: process.process_group,
        process_name: normalized_executable_name(&process.name),
        argv,
    }
}

fn ancestry_depth(pid: u32, ancestor: u32, processes: &[ForegroundProcess]) -> Option<usize> {
    let mut current = pid;
    for depth in 0..=processes.len() {
        if current == ancestor {
            return Some(depth);
        }
        let process = processes
            .iter()
            .find(|candidate| candidate.pid == current)?;
        let link = ParentLink {
            pid: process.pid,
            parent_pid: process.parent_pid,
            started_at: process.started_at,
        };
        current = processes
            .iter()
            .find(|parent| link.is_child_of(Lifetime::running(parent.pid, parent.started_at)))?
            .pid;
    }
    None
}

fn match_process(
    process: &ForegroundProcess,
    _processes: &[ForegroundProcess],
) -> Option<RuntimeMatch> {
    if let Some(runtime_id) = runtime_id_for_executable(&process.name) {
        return Some(RuntimeMatch {
            runtime_id,
            evidence_argv_len: process.argv.as_ref().map_or(0, |_| 1),
            strength: MatchStrength::Direct,
        });
    }
    let argv = process.argv.as_deref()?;
    #[cfg(windows)]
    if managed_pi(process, _processes) {
        return Some(RuntimeMatch {
            runtime_id: crate::managed_pi::RUNTIME,
            evidence_argv_len: 2,
            strength: MatchStrength::Wrapper,
        });
    }
    if let Some(runtime_id) = argv.first().and_then(|arg| runtime_id_for_executable(arg)) {
        return Some(RuntimeMatch {
            runtime_id,
            evidence_argv_len: 1,
            strength: MatchStrength::Direct,
        });
    }
    let (runtime_id, evidence_argv_len) = runtime_from_wrapper_argv(argv)?;
    Some(RuntimeMatch {
        runtime_id,
        evidence_argv_len,
        strength: MatchStrength::Wrapper,
    })
}

#[cfg(windows)]
fn managed_pi(process: &ForegroundProcess, processes: &[ForegroundProcess]) -> bool {
    use std::path::Path;

    if normalized_executable_name(&process.name) != "node" {
        return false;
    }
    let Some(launcher) = process
        .argv
        .as_ref()
        .and_then(|argv| argv.get(1))
        .and_then(|entry| crate::managed_pi::launcher_for_entry(Path::new(entry)))
    else {
        return false;
    };
    let link = ParentLink {
        pid: process.pid,
        parent_pid: process.parent_pid,
        started_at: process.started_at,
    };
    processes.iter().any(|parent| {
        link.is_child_of(Lifetime::running(parent.pid, parent.started_at))
            && normalized_executable_name(&parent.name) == "node"
            && parent
                .argv
                .as_ref()
                .and_then(|argv| argv.get(1))
                .is_some_and(|script| {
                    paneflow_program_resume::rules::PathStyle::Windows
                        .same_path(&launcher.to_string_lossy(), script)
                })
    })
}

fn supported(runtime: &'static Runtime) -> Option<&'static str> {
    runtime.supports_current_platform().then_some(runtime.id)
}

fn runtime_id_for_executable(executable: &str) -> Option<&'static str> {
    let executable = normalized_executable_name(executable);
    runtime_catalog::runtime_by_process_alias(&executable).and_then(supported)
}

fn runtime_id_from_script_path(path: &str) -> Option<&'static str> {
    if let Some(runtime_id) = runtime_id_for_executable(path) {
        return Some(runtime_id);
    }
    runtime_catalog::runtime_by_script_path(path).and_then(supported)
}

fn runtime_from_wrapper_argv(argv: &[String]) -> Option<(&'static str, usize)> {
    let wrapper = normalized_executable_name(argv.first()?);
    match wrapper.as_str() {
        "node" | "bun" => runtime_from_script_argv(argv, &["-e", "--eval", "-p", "--print"]),
        name if is_python_runtime(name) => runtime_from_script_argv(argv, &["-c", "-m"]),
        "sh" | "bash" | "zsh" | "fish" => runtime_from_shell_argv(argv),
        "env" | "command" => runtime_from_prefix_argv(argv),
        "npx" | "bunx" => runtime_from_package_runner_argv(argv),
        _ => None,
    }
}

fn runtime_from_script_argv(
    argv: &[String],
    ambiguous_execution_flags: &[&str],
) -> Option<(&'static str, usize)> {
    let mut index = 1;
    while index < argv.len() {
        let arg = argv[index].as_str();
        if arg == "--" {
            index += 1;
            return argv
                .get(index)
                .and_then(|path| runtime_id_from_script_path(path))
                .map(|runtime_id| (runtime_id, index + 1));
        }
        if ambiguous_execution_flags.iter().any(|flag| {
            arg == *flag
                || (flag.starts_with("--") && arg.starts_with(&format!("{flag}=")))
                || (!flag.starts_with("--") && arg.starts_with(flag) && arg.len() > flag.len())
        }) {
            return None;
        }
        if arg.starts_with('-') {
            if runtime_option_takes_value(arg) {
                index += 1;
            }
            index += 1;
            continue;
        }
        return runtime_id_from_script_path(arg).map(|runtime_id| (runtime_id, index + 1));
    }
    None
}

fn runtime_from_shell_argv(argv: &[String]) -> Option<(&'static str, usize)> {
    let command_index =
        argv.iter().enumerate().skip(1).find_map(|(index, arg)| {
            matches!(arg.as_str(), "-c" | "--command").then_some(index + 1)
        })?;
    let command = argv.get(command_index)?;
    let token = first_shell_token(command)?;
    runtime_id_for_executable(token).map(|runtime_id| (runtime_id, command_index + 1))
}

fn runtime_from_prefix_argv(argv: &[String]) -> Option<(&'static str, usize)> {
    for (index, arg) in argv.iter().enumerate().skip(1) {
        if arg == "--" || arg.starts_with('-') || is_environment_assignment(arg) {
            continue;
        }
        return runtime_id_for_executable(arg).map(|runtime_id| (runtime_id, index + 1));
    }
    None
}

fn runtime_from_package_runner_argv(argv: &[String]) -> Option<(&'static str, usize)> {
    for (index, arg) in argv.iter().enumerate().skip(1) {
        if arg == "--" || arg.starts_with('-') {
            continue;
        }
        return runtime_id_from_script_path(arg).map(|runtime_id| (runtime_id, index + 1));
    }
    None
}

pub(crate) fn normalized_executable_name(executable: &str) -> String {
    let basename = executable
        .rsplit(['/', '\\'])
        .find(|component| !component.is_empty())
        .unwrap_or(executable)
        .trim_matches(|character| matches!(character, '\'' | '"'))
        .trim_start_matches('-')
        .to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1", ".js"] {
        if let Some(stripped) = basename.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    basename
}

fn is_python_runtime(name: &str) -> bool {
    name == "python"
        || name.strip_prefix("python").is_some_and(|version| {
            !version.is_empty()
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

fn runtime_option_takes_value(option: &str) -> bool {
    matches!(
        option,
        "-r" | "--require"
            | "--loader"
            | "--import"
            | "--experimental-loader"
            | "--inspect-port"
            | "-W"
            | "-X"
            | "-S"
            | "-L"
            | "-o"
    )
}

fn first_shell_token(command: &str) -> Option<&str> {
    let command = command.trim_start();
    let first = command.chars().next()?;
    if matches!(first, '\'' | '"') {
        let start = first.len_utf8();
        let end = command[start..]
            .find(first)
            .map(|offset| start + offset)
            .unwrap_or(command.len());
        return command.get(start..end).filter(|token| !token.is_empty());
    }
    let end = command.find(char::is_whitespace).unwrap_or(command.len());
    command.get(..end).filter(|token| !token.is_empty())
}

fn is_environment_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

fn bounded_evidence_argv(argv: Option<&[String]>, evidence_len: usize) -> Option<Vec<String>> {
    let argv = argv?;
    let mut remaining = MAX_OBSERVED_ARGV_BYTES;
    let mut bounded = Vec::new();
    for arg in argv.iter().take(evidence_len.min(MAX_OBSERVED_ARGV_ITEMS)) {
        if remaining == 0 {
            break;
        }
        let mut end = arg.len().min(remaining);
        while !arg.is_char_boundary(end) {
            end -= 1;
        }
        bounded.push(arg[..end].to_string());
        remaining = remaining.saturating_sub(end);
    }
    (!bounded.is_empty()).then_some(bounded)
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::{HashSet, VecDeque};

    use paneflow_peer::{Lifetime, ParentLink};

    use super::{ForegroundJob, ForegroundProcess};
    use crate::process::ProcessIdentity;

    struct ProcessStat {
        started_at: u64,
        parent_pid: u32,
        process_group: u32,
        session: u32,
        name: String,
    }

    pub(super) fn foreground_job(
        session_leader: ProcessIdentity,
        foreground_process_group: Option<i32>,
    ) -> Option<ForegroundJob> {
        let process_group = u32::try_from(foreground_process_group?)
            .ok()
            .filter(|group| *group > 1)?;
        let mut processes = Vec::new();
        for pid in process_tree_pids([session_leader.pid, process_group]) {
            let Some(stat) = process_stat(pid) else {
                continue;
            };
            if stat.process_group != process_group || stat.session != session_leader.pid {
                continue;
            }
            let started_at = crate::process::process_start_time(pid);
            if started_at.is_none() {
                continue;
            }
            let argv = crate::process::process_argv(pid);
            if crate::process::process_start_time(pid) != started_at {
                continue;
            }
            processes.push(ForegroundProcess {
                pid,
                parent_pid: stat.parent_pid,
                process_group: stat.process_group,
                started_at,
                name: stat.name,
                argv,
            });
        }
        (!processes.is_empty()).then_some(ForegroundJob {
            process_group,
            processes,
        })
    }

    pub(super) fn leader_stamp(pid: u32) -> Option<(u64, String)> {
        parse_leader_stamp(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    pub(super) fn leader_runs_alone(pid: u32) -> bool {
        let tasks = process_task_ids(pid);
        !tasks.is_empty()
            && tasks
                .into_iter()
                .all(|task_id| process_task_children(pid, task_id).is_empty())
    }

    pub(super) fn process_children(pid: u32) -> Vec<u32> {
        let Some(parent) = process_stat(pid) else {
            return Vec::new();
        };
        let parent = Lifetime::running(pid, Some(parent.started_at));
        let mut children: Vec<u32> = process_task_ids(pid)
            .into_iter()
            .flat_map(|task_id| process_task_children(pid, task_id))
            .filter(|child| {
                process_stat(*child).is_some_and(|stat| {
                    ParentLink {
                        pid: *child,
                        parent_pid: stat.parent_pid,
                        started_at: Some(stat.started_at),
                    }
                    .is_child_of(parent)
                })
            })
            .collect();
        children.sort_unstable();
        children
    }

    pub(super) fn process_group_of(pid: u32) -> Option<u32> {
        process_stat(pid).map(|stat| stat.process_group)
    }

    fn parse_leader_stamp(stat: &str) -> Option<(u64, String)> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat.get(open + 1..close)?.to_string();
        let fields = stat
            .get(close + 2..)?
            .split_whitespace()
            .collect::<Vec<_>>();
        if matches!(fields.first(), Some(&"Z" | &"X")) {
            return None;
        }
        Some((fields.get(19)?.parse().ok()?, name))
    }

    fn process_tree_pids(roots: impl IntoIterator<Item = u32>) -> Vec<u32> {
        let mut pending = VecDeque::new();
        let mut visited = HashSet::new();
        for pid in roots {
            if pid > 1 && visited.insert(pid) {
                pending.push_back(pid);
            }
        }
        let mut pids = Vec::new();
        while let Some(pid) = pending.pop_front() {
            pids.push(pid);
            for child_pid in process_children(pid) {
                if child_pid > 1 && visited.insert(child_pid) {
                    pending.push_back(child_pid);
                }
            }
        }
        pids
    }

    fn process_task_ids(pid: u32) -> Vec<u32> {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect()
    }

    fn process_task_children(pid: u32, task_id: u32) -> Vec<u32> {
        std::fs::read_to_string(format!("/proc/{pid}/task/{task_id}/children"))
            .ok()
            .into_iter()
            .flat_map(|children| {
                children
                    .split_whitespace()
                    .filter_map(|child| child.parse().ok())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn process_stat(pid: u32) -> Option<ProcessStat> {
        parse_process_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    fn parse_process_stat(stat: &str) -> Option<ProcessStat> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let name = stat.get(open + 1..close)?.to_string();
        let fields = stat
            .get(close + 2..)?
            .split_whitespace()
            .collect::<Vec<_>>();
        Some(ProcessStat {
            started_at: fields.get(19)?.parse().ok()?,
            parent_pid: fields.get(1)?.parse().ok()?,
            process_group: fields.get(2)?.parse().ok()?,
            session: fields.get(3)?.parse().ok()?,
            name,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_stat_parser_survives_a_name_with_spaces_and_parentheses() {
            let parsed = parse_process_stat(
                "123 (name with ) paren) S 7 456 789 0 456 0 0 0 0 0 0 0 0 0 0 0 1 0 5150",
            )
            .expect("stat");
            assert_eq!(parsed.started_at, 5_150);
            assert_eq!(parsed.name, "name with ) paren");
            assert_eq!(parsed.parent_pid, 7);
            assert_eq!(parsed.process_group, 456);
            assert_eq!(parsed.session, 789);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use paneflow_peer::{Lifetime, ParentLink, process_record};

    use super::{ForegroundJob, ForegroundProcess};
    use crate::process::ProcessIdentity;

    const PROC_PGRP_ONLY: u32 = 2;
    const PROC_PPID_ONLY: u32 = 6;

    pub(super) fn foreground_job(
        session_leader: ProcessIdentity,
        foreground_process_group: Option<i32>,
    ) -> Option<ForegroundJob> {
        let process_group = u32::try_from(foreground_process_group?)
            .ok()
            .filter(|group| *group > 1)?;
        let mut processes = Vec::new();
        for pid in process_group_pids(process_group) {
            let Some(info) = process_bsdinfo(pid) else {
                continue;
            };
            if info.pbi_pgid != process_group
                || unsafe { libc::getsid(pid as libc::pid_t) } != session_leader.pid as libc::pid_t
            {
                continue;
            }
            let started_at = crate::process::process_start_time(pid);
            if started_at.is_none() {
                continue;
            }
            let Some(name) = process_name(&info) else {
                continue;
            };
            let argv = crate::process::process_argv(pid);
            if crate::process::process_start_time(pid) != started_at {
                continue;
            }
            processes.push(ForegroundProcess {
                pid,
                parent_pid: info.pbi_ppid,
                process_group: info.pbi_pgid,
                started_at,
                name,
                argv,
            });
        }
        (!processes.is_empty()).then_some(ForegroundJob {
            process_group,
            processes,
        })
    }

    fn process_group_pids(process_group: u32) -> Vec<u32> {
        list_pids(PROC_PGRP_ONLY, process_group)
    }

    pub(super) fn process_children(pid: u32) -> Vec<u32> {
        let Ok(parent) = process_record(pid) else {
            return Vec::new();
        };
        let parent = Lifetime::running(pid, Some(parent.started_at));
        let mut children = list_pids(PROC_PPID_ONLY, pid);
        children.retain(|child| {
            process_record(*child).is_ok_and(|record| {
                !record.exited
                    && ParentLink {
                        pid: *child,
                        parent_pid: record.parent_pid,
                        started_at: Some(record.started_at),
                    }
                    .is_child_of(parent)
            })
        });
        children.sort_unstable();
        children
    }

    pub(super) fn process_group_of(pid: u32) -> Option<u32> {
        process_record(pid)
            .ok()
            .filter(|record| !record.exited)
            .map(|record| record.group)
    }

    fn list_pids(selector: u32, selected: u32) -> Vec<u32> {
        let mut capacity = 16usize;
        for _ in 0..8 {
            let mut pids = vec![0 as libc::pid_t; capacity];
            let buffer_bytes = pids.len() * std::mem::size_of::<libc::pid_t>();
            let returned_bytes = unsafe {
                libc::proc_listpids(
                    selector,
                    selected,
                    pids.as_mut_ptr().cast::<libc::c_void>(),
                    buffer_bytes as libc::c_int,
                )
            };
            if returned_bytes <= 0 {
                return Vec::new();
            }
            let returned_bytes = returned_bytes as usize;
            if returned_bytes < buffer_bytes {
                pids.truncate(returned_bytes / std::mem::size_of::<libc::pid_t>());
                return pids
                    .into_iter()
                    .filter_map(|pid| u32::try_from(pid).ok())
                    .filter(|pid| *pid > 1)
                    .collect();
            }
            capacity = capacity.saturating_mul(2);
        }
        Vec::new()
    }

    pub(super) fn leader_stamp(pid: u32) -> Option<(u64, String)> {
        let info = process_bsdinfo(pid)?;
        if info.pbi_status == libc::SZOMB {
            return None;
        }
        Some((
            info.pbi_start_tvsec.saturating_mul(1_000_000) + info.pbi_start_tvusec,
            process_name(&info)?,
        ))
    }

    pub(super) fn leader_runs_alone(process_group: u32) -> bool {
        process_group_pids(process_group) == [process_group]
    }

    fn process_bsdinfo(pid: u32) -> Option<libc::proc_bsdinfo> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let returned = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast::<libc::c_void>(),
                size,
            )
        };
        (returned == size).then(|| unsafe { info.assume_init() })
    }

    fn process_name(info: &libc::proc_bsdinfo) -> Option<String> {
        let end = info
            .pbi_comm
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(info.pbi_comm.len());
        (end > 0).then(|| {
            let bytes = info.pbi_comm[..end]
                .iter()
                .map(|byte| *byte as u8)
                .collect::<Vec<_>>();
            String::from_utf8_lossy(&bytes).into_owned()
        })
    }
}

#[cfg(windows)]
mod platform {
    use std::collections::{HashSet, VecDeque};

    use paneflow_peer::Lifetime;

    use super::{ForegroundJob, ForegroundProcess};
    use crate::process::{ProcessIdentity, WindowsProcessEntry};

    const MAX_OBSERVED_PROCESSES: usize = 64;

    pub(super) fn leader_stamp(_pid: u32) -> Option<(u64, String)> {
        None
    }

    pub(super) fn leader_runs_alone(_pid: u32) -> bool {
        false
    }

    pub(super) fn process_children(_pid: u32) -> Vec<u32> {
        Vec::new()
    }

    pub(super) fn process_group_of(_pid: u32) -> Option<u32> {
        None
    }

    pub(super) fn foreground_job(
        session_leader: ProcessIdentity,
        _foreground_process_group: Option<i32>,
    ) -> Option<ForegroundJob> {
        let listing =
            crate::process_listing::shared().recent(crate::process_listing::LISTING_INTERVAL * 2);
        let entries = listing.entries.as_ref().as_ref().ok()?;
        let mut processes = Vec::new();
        for entry in descendants(session_leader, entries) {
            let identity = ProcessIdentity {
                pid: entry.pid,
                started_at: entry.started_at,
            };
            if !identity.is_provably_live() {
                continue;
            }
            let started_at = identity.started_at;
            let argv = crate::process::process_argv(entry.pid);
            if crate::process::process_start_time(entry.pid) != started_at {
                continue;
            }
            processes.push(ForegroundProcess {
                pid: entry.pid,
                parent_pid: entry.parent_pid,
                process_group: session_leader.pid,
                started_at,
                name: entry.name,
                argv,
            });
        }
        (!processes.is_empty()).then_some(ForegroundJob {
            process_group: session_leader.pid,
            processes,
        })
    }

    fn descendants(
        root: ProcessIdentity,
        entries: &[WindowsProcessEntry],
    ) -> Vec<WindowsProcessEntry> {
        let mut collected: Vec<WindowsProcessEntry> = Vec::new();
        let mut visited = HashSet::from([root.pid]);
        let mut pending: VecDeque<&WindowsProcessEntry> = entries
            .iter()
            .filter(|entry| entry.pid == root.pid && entry.started_at == root.started_at)
            .collect();
        while let Some(process) = pending.pop_front() {
            if collected.len() >= MAX_OBSERVED_PROCESSES {
                break;
            }
            let parent = Lifetime::running(process.pid, process.started_at);
            for entry in entries.iter().filter(|entry| entry.is_child_of(parent)) {
                if visited.insert(entry.pid) {
                    pending.push_back(entry);
                }
            }
            collected.push(process.clone());
        }
        collected
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_process_older_than_the_shell_or_of_unknown_age_is_never_observed_in_its_pane() {
            let entry = |pid, parent_pid, started_at| WindowsProcessEntry {
                pid,
                parent_pid,
                started_at,
                session: 1,
                name: format!("{pid}.exe"),
            };
            let entries = [
                entry(10, 1, Some(100)),
                entry(20, 10, Some(100)),
                entry(30, 20, Some(150)),
                entry(40, 10, Some(99)),
                entry(41, 40, Some(200)),
                entry(50, 10, None),
                entry(51, 50, Some(200)),
            ];
            let observed = |started_at| {
                let root = ProcessIdentity {
                    pid: 10,
                    started_at,
                };
                descendants(root, &entries)
                    .iter()
                    .map(|entry| entry.pid)
                    .collect::<Vec<_>>()
            };
            assert_eq!(observed(Some(100)), [10, 20, 30]);
            assert!(
                observed(Some(300)).is_empty(),
                "the listing holds another shell"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent_pid: u32, name: &str, argv: &[&str]) -> ForegroundProcess {
        ForegroundProcess {
            pid,
            parent_pid,
            process_group: 100,
            started_at: Some(1_000 + u64::from(pid)),
            name: name.to_string(),
            argv: Some(argv.iter().map(|arg| (*arg).to_string()).collect()),
        }
    }

    fn job(processes: Vec<ForegroundProcess>) -> ForegroundJob {
        ForegroundJob {
            process_group: 100,
            processes,
        }
    }

    const CLAUDE: &str = "com.anthropic.claude-code";
    const CODEX: &str = "com.openai.codex";
    const FX: &str = "sh.fx.cli";

    #[cfg(windows)]
    #[test]
    fn t160_the_managed_pi_child_is_identified_under_each_windows_shell() {
        const LAUNCHER: &str = r"C:\Users\u\.pi\agent\bin\pi-launcher.js";
        const PI: &str = r"C:\Users\u\.pi\agent\install\releases\1.11.0\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js";
        const OTHER: &str =
            r"C:\Users\u\.pi\agent\install\releases\1.11.0\node_modules\other\dist\bundle\cli.js";
        for shell in ["pwsh", "cmd", "sh"] {
            let leader = process(100, 1, shell, &[shell]);
            let launcher = process(120, 100, "node.exe", &["node", LAUNCHER]);
            let child = process(140, 120, "node.exe", &["node", PI]);
            let neighbor = process(
                130,
                120,
                "node.exe",
                &["node", OTHER, "pi", "--session", "job"],
            );
            let positive = job(vec![
                leader.clone(),
                launcher.clone(),
                child,
                neighbor.clone(),
            ]);
            let detected = identify_runtime_in_job(&positive).expect("the managed Pi child");
            assert_eq!(detected.id, crate::managed_pi::RUNTIME);
            assert_eq!(detected.pid, 140);
            let ordinary = job(vec![leader, launcher, neighbor]);
            assert!(identify_runtime_in_job(&ordinary).is_none());
        }
    }

    #[test]
    fn the_group_leader_wins_over_a_deeper_direct_match() {
        let observed = identify_runtime_in_job(&job(vec![
            process(100, 1, "claude", &["claude"]),
            process(140, 100, "codex", &["codex"]),
        ]))
        .expect("the leader is a runtime");
        assert_eq!(observed.id, CLAUDE);
        assert_eq!(observed.pid, 100);
    }

    #[test]
    fn without_a_leader_match_strength_then_depth_then_pid_decide() {
        let observed = identify_runtime_in_job(&job(vec![
            process(100, 1, "bash", &["bash"]),
            process(
                120,
                100,
                "node",
                &["node", "/opt/node_modules/@openai/codex/bin/codex.js"],
            ),
            process(130, 100, "claude", &["claude", "--resume"]),
        ]))
        .expect("a direct match beats a wrapper match");
        assert_eq!(observed.id, CLAUDE);
        assert_eq!(observed.pid, 130);

        let shallow = identify_runtime_in_job(&job(vec![
            process(100, 1, "bash", &["bash"]),
            process(160, 100, "codex", &["codex"]),
            process(150, 160, "codex", &["codex"]),
        ]))
        .expect("the shallower match wins");
        assert_eq!(shallow.pid, 160);

        let lowest = identify_runtime_in_job(&job(vec![
            process(100, 1, "bash", &["bash"]),
            process(170, 100, "codex", &["codex"]),
            process(160, 100, "codex", &["codex"]),
        ]))
        .expect("the lowest pid breaks the tie");
        assert_eq!(lowest.pid, 160);
    }

    #[test]
    fn an_npm_install_under_node_is_a_wrapper_match_without_argv_evidence() {
        let observed = identify_runtime_in_job(&job(vec![
            process(100, 1, "cmd", &["cmd.exe", "/c", "claude.cmd"]),
            process(
                180,
                100,
                "node.exe",
                &[
                    r"C:\Program Files\nodejs\node.exe",
                    r"C:\Users\a\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js",
                    "--dangerously-skip-permissions",
                ],
            ),
        ]))
        .expect("the npm install is recognized through its script path");
        assert_eq!(observed.id, CLAUDE);
        assert_eq!(observed.pid, 180);
        assert_eq!(observed.process_name, "node");
        assert_eq!(observed.argv, None);
    }

    #[test]
    fn every_declared_wrapper_reaches_the_script_signature() {
        for argv in [
            vec!["node", "/usr/lib/node_modules/@openai/codex/bin/codex.js"],
            vec!["bun", "/usr/lib/node_modules/@openai/codex/bin/codex.js"],
            vec!["python3", "/opt/@openai/codex/main.py"],
            vec!["env", "CODEX_HOME=/tmp", "codex"],
            vec!["npx", "@openai/codex"],
            vec!["sh", "-c", "codex --search"],
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_string).collect();
            assert_eq!(
                runtime_from_wrapper_argv(&argv).map(|(id, _)| id),
                Some(CODEX),
                "{argv:?}"
            );
        }
    }

    #[test]
    fn an_ambiguous_interpreter_flag_never_names_a_runtime() {
        for argv in [
            vec!["node", "-e", "require('@openai/codex')"],
            vec!["node", "--eval=@openai/codex"],
            vec!["python3", "-c", "import codex"],
            vec!["python3", "-m", "codex"],
            vec!["node", "/opt/tools/unrelated.js"],
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_string).collect();
            assert_eq!(runtime_from_wrapper_argv(&argv), None, "{argv:?}");
        }
    }

    #[test]
    fn direct_argv_evidence_stops_at_the_matching_cell_and_stays_bounded() {
        let observed = identify_runtime_in_job(&job(vec![process(
            100,
            1,
            "claude",
            &["claude", "--print", "a very long user prompt"],
        )]))
        .expect("a direct match");
        assert_eq!(observed.argv, Some(vec!["claude".to_string()]));

        let long = vec!["x".repeat(4_000)];
        let bounded = bounded_evidence_argv(Some(&long), 4).expect("bounded evidence");
        assert_eq!(bounded.len(), 1);
        assert_eq!(bounded[0].len(), MAX_OBSERVED_ARGV_BYTES);

        let many: Vec<String> = (0..20).map(|index| format!("arg{index}")).collect();
        let capped = bounded_evidence_argv(Some(&many), 20).expect("bounded evidence");
        assert_eq!(capped.len(), MAX_OBSERVED_ARGV_ITEMS);
    }

    #[test]
    fn a_generic_interpreter_or_the_fx_json_viewer_never_becomes_the_observed_runtime() {
        assert_eq!(
            identify_runtime_in_job(&job(vec![
                process(100, 1, "bash", &["bash"]),
                process(110, 100, "node", &["node", "server.js"]),
            ])),
            None
        );
        let viewer = identify_runtime_in_job(&job(vec![
            process(100, 1, "bash", &["bash"]),
            process(120, 100, "fx", &["fx", "payload.json"]),
        ]));
        assert!(
            viewer.as_ref().is_none_or(|observed| {
                !observed.confirmed_by(None) && !observed.confirmed_by(Some("jq"))
            }),
            "an fx process is the fx agent only once its OSC 7501 app confirms it: {viewer:?}"
        );
    }

    #[test]
    fn a_recycled_session_leader_pid_yields_no_observation() {
        let leader = ProcessIdentity {
            pid: std::process::id(),
            started_at: Some(u64::MAX),
        };
        assert_eq!(
            observe_foreground_runtime(leader, Some(1_234)),
            ForegroundRuntime::Unobservable
        );
        let unverifiable = ProcessIdentity {
            pid: std::process::id(),
            started_at: None,
        };
        assert_eq!(
            observe_foreground_runtime(unverifiable, Some(1_234)),
            ForegroundRuntime::Unobservable
        );
    }

    #[test]
    fn the_identity_string_carries_the_runtime_and_its_process() {
        let observed = RuntimeObservation {
            id: CLAUDE.to_string(),
            pid: 10,
            pid_started_at: Some(5),
            process_group: 10,
            process_name: "claude".to_string(),
            argv: None,
        };
        assert_eq!(observed.identity(), "com.anthropic.claude-code:10:5");
        assert_eq!(
            observed.runtime().map(|runtime| runtime.slug),
            Some("claude-code")
        );
    }

    #[test]
    fn the_platform_layer_enumerates_the_live_foreground_job() {
        #[cfg(windows)]
        let job = platform::foreground_job(ProcessIdentity::capture(std::process::id()), None);
        #[cfg(unix)]
        let job = {
            let session = unsafe { libc::getsid(0) };
            let group = unsafe { libc::getpgrp() };
            platform::foreground_job(ProcessIdentity::capture(session as u32), Some(group))
        };

        #[cfg(any(windows, unix))]
        {
            let job = job.expect("the test process sits in an enumerable foreground job");
            assert!(
                job.processes
                    .iter()
                    .any(|process| process.pid == std::process::id()),
                "the scan sees the live process it was asked about"
            );
            assert!(
                job.processes
                    .iter()
                    .all(|process| process.started_at.is_some()),
                "every enumerated process carries a kernel start time"
            );
        }
    }

    #[test]
    fn an_opencode_executable_resolves_to_the_opencode_runtime_on_every_platform() {
        for executable in [
            "opencode",
            "opencode.exe",
            r"C:\Users\a\AppData\Roaming\npm\node_modules\@opencode\cli\bin\opencode.exe",
            "/home/a/.bun/bin/opencode",
        ] {
            assert_eq!(
                runtime_id_for_executable(executable),
                Some("ai.opencode.cli"),
                "{executable}"
            );
        }
        assert_eq!(runtime_id_for_executable("opencode-native.exe"), None);
    }

    #[test]
    fn grok_executables_resolve_to_the_grok_runtime_under_their_real_names() {
        for executable in [
            "GROK.EXE",
            "gork.exe",
            "xai-grok-pager.exe",
            r"C:\Users\a\.grok\bin\grok.exe",
            "/home/a/.grok/bin/grok",
            "/opt/grok/xai-grok-pager",
        ] {
            assert_eq!(
                runtime_id_for_executable(executable),
                Some("ai.x.grok-cli"),
                "{executable}"
            );
        }
        for executable in ["agent.exe", "agent", "grok-build", "grok-build.exe"] {
            assert_eq!(runtime_id_for_executable(executable), None, "{executable}");
        }
    }

    #[test]
    fn executable_names_normalize_across_platform_suffixes() {
        for raw in [
            r"C:\Program Files\claude\claude.exe",
            "/usr/local/bin/claude",
            "-claude",
            "\"claude.cmd\"",
        ] {
            assert_eq!(normalized_executable_name(raw), "claude", "{raw}");
        }
    }

    fn leader(process_group: u32, started_at: u64, name: &str) -> Option<ForegroundLeader> {
        leader_running(process_group, started_at, name, &[name])
    }

    fn leader_running(
        process_group: u32,
        started_at: u64,
        name: &str,
        argv: &[&str],
    ) -> Option<ForegroundLeader> {
        Some(ForegroundLeader {
            process_group,
            started_at,
            name: name.to_string(),
            argv: Some(argv.iter().map(|arg| arg.to_string()).collect()),
        })
    }

    fn observed(id: &str) -> ForegroundRuntime {
        ForegroundRuntime::Observed(Some(RuntimeObservation {
            id: id.to_string(),
            pid: 100,
            pid_started_at: Some(1_100),
            process_group: 100,
            process_name: "claude".to_string(),
            argv: None,
        }))
    }

    fn scan(
        cache: &mut ForegroundCache,
        current: Option<ForegroundLeader>,
        walks: &mut usize,
        result: ForegroundRuntime,
    ) -> ForegroundRuntime {
        cache.reuse_or_observe(
            current,
            || None,
            |_| true,
            || {
                *walks += 1;
                (result, Some(LaunchPath::default()))
            },
        )
    }

    #[test]
    fn the_launch_path_stops_at_the_first_program_that_is_not_a_launcher() {
        let shimmed = job(vec![
            process(100, 1, "grok", &["grok"]),
            process(110, 100, "grok", &["/bin/bash", "/tools/grok"]),
            process(120, 110, "node", &["node", "agent.js"]),
            process(130, 120, "server", &["server"]),
        ]);
        let children_of = |pid: u32| match pid {
            100 => vec![110],
            110 => vec![120, 999],
            120 => vec![130],
            _ => Vec::new(),
        };
        let path = LaunchPath::of(
            &shimmed,
            |pid, _| pid <= 110,
            children_of,
            |outside| (outside == 999).then_some(999),
        )
        .expect("every child in the group was walked");
        let watched: Vec<u32> = path.below_the_leader.iter().map(|(pid, _)| *pid).collect();
        assert_eq!(watched, [110, 120], "an agent's own tools are not watched");
        assert_eq!(
            path.children_of_launchers,
            [(100, vec![110]), (110, vec![120, 999])]
        );

        let missed = LaunchPath::of(&shimmed, |pid, _| pid <= 110, children_of, |_| Some(100));
        assert_eq!(
            missed, None,
            "a child forked into the group during the walk forbids holding that walk"
        );
    }

    #[test]
    fn sixty_scans_of_an_unchanged_foreground_leader_walk_the_job_once() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        for _ in 0..60 {
            let runtime = scan(
                &mut cache,
                leader(100, 7, "claude"),
                &mut walks,
                observed(CLAUDE),
            );
            assert_eq!(runtime, observed(CLAUDE));
        }
        assert_eq!(walks, 1);
    }

    #[test]
    fn a_change_below_a_leader_that_names_the_runtime_walks_the_job_again() {
        const ENDED: u32 = 0x7fff_fff0;
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        for _ in 0..2 {
            let runtime = cache.reuse_or_observe(
                leader(100, 7, "claude"),
                || None,
                |_| true,
                || {
                    walks += 1;
                    let script = ProcessImage {
                        started_at: 9,
                        name: "bash".to_string(),
                        argv: None,
                    };
                    let launch_path = LaunchPath {
                        below_the_leader: vec![(ENDED, script)],
                        children_of_launchers: Vec::new(),
                    };
                    (observed(CLAUDE), Some(launch_path))
                },
            );
            assert_eq!(runtime, observed(CLAUDE));
        }
        assert_eq!(walks, 2);
    }

    #[test]
    fn a_new_foreground_group_is_observed_again_and_published() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        let tool = scan(
            &mut cache,
            leader(200, 9, "cargo"),
            &mut walks,
            ForegroundRuntime::Observed(None),
        );
        assert_eq!(tool, ForegroundRuntime::Observed(None));
        let back = scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        assert_eq!(back, observed(CLAUDE));
        assert_eq!(walks, 3);
    }

    #[test]
    fn a_recycled_leader_pid_or_an_exec_invalidates_the_held_observation() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        let recycled = scan(
            &mut cache,
            leader(100, 8, "claude"),
            &mut walks,
            observed(CODEX),
        );
        assert_eq!(recycled, observed(CODEX));
        let execed = scan(
            &mut cache,
            leader(100, 8, "node"),
            &mut walks,
            ForegroundRuntime::Observed(None),
        );
        assert_eq!(execed, ForegroundRuntime::Observed(None));
        assert_eq!(walks, 3);
    }

    #[test]
    fn an_exec_that_keeps_the_leader_name_invalidates_the_held_observation() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        let launcher = scan(
            &mut cache,
            leader_running(100, 8, "bash", &["bash", "-c", "exec -a fx bash agent.sh"]),
            &mut walks,
            ForegroundRuntime::Observed(None),
        );
        assert_eq!(launcher, ForegroundRuntime::Observed(None));
        let execed = scan(
            &mut cache,
            leader_running(100, 8, "bash", &["fx", "agent.sh"]),
            &mut walks,
            observed(FX),
        );
        assert_eq!(execed, observed(FX));
        assert_eq!(walks, 2);
    }

    #[test]
    fn an_unobservable_leader_is_never_served_from_the_cache() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        let vanished = scan(
            &mut cache,
            None,
            &mut walks,
            ForegroundRuntime::Unobservable,
        );
        assert_eq!(vanished, ForegroundRuntime::Unobservable);
        let walked = walks;
        let again = scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        assert_eq!(again, observed(CLAUDE));
        assert_eq!(walks, walked + 1, "the cleared cache walks again");

        let mut walks_after_gone = 0;
        let gone = cache.reuse_or_observe(
            leader(100, 7, "claude"),
            || Some(ForegroundRuntime::Unobservable),
            |_| true,
            || {
                walks_after_gone += 1;
                (observed(CLAUDE), Some(LaunchPath::default()))
            },
        );
        assert_eq!(gone, ForegroundRuntime::Unobservable);
        assert_eq!(walks_after_gone, 0);
        let rewalked = scan(
            &mut cache,
            leader(100, 7, "claude"),
            &mut walks,
            observed(CLAUDE),
        );
        assert_eq!(rewalked, observed(CLAUDE));
        assert_eq!(walks, walked + 2);
    }

    #[test]
    fn a_job_whose_runtime_is_not_its_leader_is_walked_again_once_the_leader_has_children() {
        let mut cache = ForegroundCache::default();
        let mut walks = 0;
        let alone = std::cell::Cell::new(true);
        let mut scan_wrapper = |result: ForegroundRuntime, walks: &mut usize| {
            cache.reuse_or_observe(
                leader(300, 5, "bash"),
                || None,
                |_| alone.get(),
                || {
                    *walks += 1;
                    (result, None)
                },
            )
        };
        assert_eq!(
            scan_wrapper(ForegroundRuntime::Observed(None), &mut walks),
            ForegroundRuntime::Observed(None)
        );
        assert_eq!(
            scan_wrapper(observed(CLAUDE), &mut walks),
            ForegroundRuntime::Observed(None),
            "a childless leader keeps its observation"
        );
        assert_eq!(walks, 1);

        alone.set(false);
        assert_eq!(
            scan_wrapper(observed(CLAUDE), &mut walks),
            observed(CLAUDE),
            "an agent spawned under an unrecognized leader is found"
        );
        assert_eq!(
            scan_wrapper(ForegroundRuntime::Observed(None), &mut walks),
            ForegroundRuntime::Observed(None),
            "an observation that depends on the leader's children is never reused"
        );
        assert_eq!(walks, 3);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_leader_runs_alone_until_it_spawns_a_child() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read line; sleep 5; true"])
            .stdin(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        assert!(platform::leader_runs_alone(child.id()));
        {
            use std::io::Write;
            child.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
        }
        let started = std::time::Instant::now();
        while platform::leader_runs_alone(child.id())
            && started.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!platform::leader_runs_alone(child.id()));
        assert_eq!(
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) },
            0
        );
        child.wait().unwrap();
        assert!(!platform::leader_runs_alone(child.id()));
    }

    #[cfg(unix)]
    #[test]
    fn the_foreground_leader_stamp_follows_the_live_group_leader() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id() as i32;
        let exec_settled_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let stamp = loop {
            let stamp = ForegroundLeader::read(Some(group)).expect("a live group leader");
            let has_started = stamp.name == "sleep" && stamp.argv.is_some();
            if has_started || std::time::Instant::now() >= exec_settled_by {
                break stamp;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(stamp.process_group, child.id());
        assert_eq!(
            Some(stamp.started_at),
            crate::process::process_start_time(child.id())
        );
        assert_eq!(stamp.name, "sleep");
        assert_eq!(
            stamp.argv,
            Some(vec!["sleep".to_string(), "30".to_string()])
        );
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(ForegroundLeader::read(Some(group)), None);
        assert_eq!(ForegroundLeader::read(Some(1)), None);
        assert_eq!(ForegroundLeader::read(None), None);
    }
}
