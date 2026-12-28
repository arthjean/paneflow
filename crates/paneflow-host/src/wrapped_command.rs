use std::time::{Duration, Instant};

use paneflow_program_resume::rules::{PathStyle, is_shell};

use crate::pane_facts::ProcessRef;

const WRAPPERS: [&str; 14] = [
    "sudo",
    "doas",
    "su",
    "time",
    "timeout",
    "caffeinate",
    "script",
    "git",
    "cargo",
    "go",
    "nix",
    "uv",
    "uvx",
    "poetry",
];
const NODE: [&str; 2] = ["node", "nodejs"];
const NODE_WRAPPERS: [&str; 8] = [
    "npm", "npx", "pnpm", "pnpx", "yarn", "npm-cli", "npx-cli", "yarnpkg",
];
const VERSIONED_YARN: &str = "yarn-";
const SCRIPT_EXTENSIONS: [&str; 10] = [
    "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "html", "wasm",
];
const MAX_DEPTH: usize = 64;

const MAX_COMMANDS_SHOWN: usize = 4;
const SETTLED_AFTER: Duration = Duration::from_millis(900);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreground {
    pub leader: ProcessRef,
    below: Vec<ProcessRef>,
    may_start_another: bool,
}

impl Foreground {
    pub fn of(leader: ProcessRef) -> Self {
        Self::found(
            leader,
            PathStyle::host(),
            executable_name,
            crate::process::process_argv,
            crate::pane_facts::children_of,
        )
    }

    fn found(
        leader: ProcessRef,
        style: PathStyle,
        executable_of: impl Fn(u32) -> Option<String>,
        argv_of: impl Fn(u32) -> Option<Vec<String>>,
        children_of: impl Fn(u32) -> Vec<ProcessRef>,
    ) -> Self {
        let is_wrapper =
            |process: &ProcessRef| is_wrapper(process, style, &executable_of, &argv_of);
        let mut job = Self {
            may_start_another: is_wrapper(&leader),
            leader,
            below: Vec::new(),
        };
        while job.may_start_another && job.below.len() < MAX_DEPTH {
            let mut children = children_of(job.command().pid).into_iter();
            let (only, another) = (children.next(), children.next());
            if another.is_some() {
                while job
                    .below
                    .pop_if(|process| is_shell(&process.name, style))
                    .is_some()
                {}
                break;
            }
            let Some(only) = only else {
                break;
            };
            job.may_start_another = is_shell(&only.name, style) || is_wrapper(&only);
            job.below.push(only);
        }
        job
    }

    pub fn command(&self) -> &ProcessRef {
        self.below.last().unwrap_or(&self.leader)
    }

    pub fn may_start_another(&self) -> bool {
        self.may_start_another
    }

    pub fn holds(&self, pid: u32) -> bool {
        self.processes().any(|process| process.pid == pid)
    }

    pub fn wrappers_of(&self, pid: u32) -> Vec<u32> {
        self.processes()
            .map(|process| process.pid)
            .take_while(|process| *process != pid)
            .collect()
    }

    pub(crate) fn processes(&self) -> impl Iterator<Item = &ProcessRef> {
        std::iter::once(&self.leader).chain(&self.below)
    }
}

#[derive(Debug, Default)]
pub struct ShownForeground {
    leader: Option<u32>,
    command: Option<(u32, Instant)>,
    first_of_each_name: Vec<ProcessRef>,
}

impl ShownForeground {
    pub fn of(
        &mut self,
        job: &Foreground,
        declares_itself: impl Fn(u32) -> bool,
        now: Instant,
    ) -> ProcessRef {
        if self.leader != Some(job.leader.pid) {
            *self = Self {
                leader: Some(job.leader.pid),
                ..Self::default()
            };
        }
        let command = job.command();
        let since = self
            .command
            .filter(|(pid, _)| *pid == command.pid)
            .map_or(now, |(_, since)| since);
        self.command = Some((command.pid, since));
        if command.pid == job.leader.pid {
            return command.clone();
        }
        let lasts = self.is_the_first_of_its_name(command)
            && now.saturating_duration_since(since) >= SETTLED_AFTER;
        if lasts || declares_itself(command.pid) {
            command.clone()
        } else {
            job.leader.clone()
        }
    }

    fn is_the_first_of_its_name(&mut self, command: &ProcessRef) -> bool {
        if let Some(first) = self
            .first_of_each_name
            .iter()
            .find(|first| first.name == command.name)
        {
            return first.pid == command.pid;
        }
        let known = self.first_of_each_name.len() < MAX_COMMANDS_SHOWN;
        if known {
            self.first_of_each_name.push(command.clone());
        }
        known
    }
}

fn executable_name(pid: u32) -> Option<String> {
    let path = crate::owner_facts::executable(pid)?;
    Some(PathStyle::host().file_name(&path).to_owned())
}

fn is_wrapper(
    process: &ProcessRef,
    style: PathStyle,
    executable_of: impl Fn(u32) -> Option<String>,
    argv_of: impl Fn(u32) -> Option<Vec<String>>,
) -> bool {
    let program = |name: &str| style.program_name(name, None).to_ascii_lowercase();
    if WRAPPERS.contains(&program(&process.name).as_str()) {
        return true;
    }
    let runtime = program(&executable_of(process.pid).unwrap_or_else(|| process.name.clone()));
    let argv = || argv_of(process.pid).unwrap_or_default();
    match runtime.as_str() {
        "bun" | "bunx" => bun_runs_a_command(&argv(), style),
        runtime if NODE.contains(&runtime) => node_runs_a_command(&argv(), style),
        _ => false,
    }
}

fn node_runs_a_command(argv: &[String], style: PathStyle) -> bool {
    let title = argv
        .first()
        .and_then(|title| title.split_whitespace().next());
    if title.is_some_and(|title| NODE_WRAPPERS.contains(&title)) {
        return true;
    }
    let script = argv
        .iter()
        .skip(1)
        .find(|argument| !argument.starts_with('-'))
        .map(|script| style.file_name(script));
    script.is_some_and(|script| {
        let stem = script.rsplit_once('.').map_or(script, |(stem, _)| stem);
        NODE_WRAPPERS.contains(&stem)
            || script
                .strip_prefix(VERSIONED_YARN)
                .is_some_and(|version| version.starts_with(|first: char| first.is_ascii_digit()))
    })
}

fn bun_runs_a_command(argv: &[String], style: PathStyle) -> bool {
    let Some((invoked, arguments)) = argv.split_first() else {
        return false;
    };
    if style
        .program_name(style.file_name(invoked), None)
        .eq_ignore_ascii_case("bunx")
    {
        return true;
    }
    let mut words = arguments
        .iter()
        .filter(|argument| !argument.starts_with('-'));
    match words.next().map(String::as_str) {
        Some("x") => true,
        Some("run") => words
            .next()
            .is_some_and(|script| !names_a_file(script, style)),
        Some(script) => !names_a_file(script, style),
        None => false,
    }
}

fn names_a_file(script: &str, style: PathStyle) -> bool {
    style.file_name(script) != script
        || script
            .rsplit_once('.')
            .is_some_and(|(_, extension)| SCRIPT_EXTENSIONS.contains(&extension))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(style: PathStyle, leader: u32, processes: &[(u32, u32, &str, &[&str])]) -> String {
        let named = |(pid, _, name, _): &(u32, u32, &str, &[&str])| ProcessRef {
            pid: *pid,
            name: (*name).to_owned(),
        };
        let leader = processes
            .iter()
            .find(|process| process.0 == leader)
            .map(named)
            .expect("the leader is listed");
        let argv_of = |pid: u32| {
            processes
                .iter()
                .find(|process| process.0 == pid)
                .map(|process| process.3.iter().map(|word| (*word).to_owned()).collect())
        };
        let children_of = |pid: u32| {
            processes
                .iter()
                .filter(|process| process.1 == pid)
                .map(named)
                .collect()
        };
        Foreground::found(leader, style, |_| None, argv_of, children_of)
            .command()
            .name
            .clone()
    }

    #[test]
    fn a_wrapper_gives_the_command_it_runs() {
        let unix = PathStyle::Unix;
        let sudo = [(2, 1, "sudo", &[][..]), (3, 2, "vim", &[])];
        assert_eq!(found(unix, 2, &sudo), "vim");
        let npm = [
            (2, 1, "node", &["node", "/usr/lib/npm-cli.js", "run"][..]),
            (3, 2, "sh", &["sh", "-c", "vite"]),
            (4, 3, "node", &["node", "/work/vite.js"]),
            (5, 4, "esbuild", &[]),
        ];
        assert_eq!(found(unix, 2, &npm), "node");
        assert_eq!(found(unix, 4, &npm), "node");
        let git = [
            (2, 1, "git.exe", &[][..]),
            (3, 2, "git.exe", &[]),
            (4, 3, "less.exe", &[]),
        ];
        assert_eq!(found(PathStyle::Windows, 2, &git), "less.exe");
    }

    #[test]
    fn a_program_that_wraps_nothing_or_runs_several_commands_is_kept() {
        let unix = PathStyle::Unix;
        let cargo = [
            (2, 1, "cargo", &[][..]),
            (3, 2, "rustc", &[]),
            (4, 2, "rustc", &[]),
        ];
        assert_eq!(found(unix, 2, &cargo), "cargo");
        assert_eq!(found(unix, 2, &cargo[..1]), "cargo");
        let editor = [(2, 1, "vim", &[][..]), (3, 2, "sh", &[])];
        assert_eq!(found(unix, 2, &editor), "vim");
        let shell = [(2, 1, "bash", &[][..]), (3, 2, "sleep", &[])];
        assert_eq!(found(unix, 2, &shell), "bash");
    }

    #[test]
    fn a_shell_that_runs_several_commands_leaves_the_front_to_its_wrapper() {
        let unix = PathStyle::Unix;
        let npm = [
            (2, 1, "node", &["node", "/usr/lib/npm-cli.js", "run"][..]),
            (3, 2, "sh", &[]),
            (4, 3, "node", &["node", "/work/vite.js"]),
            (5, 3, "tsc", &[]),
        ];
        assert_eq!(found(unix, 2, &npm), "node");
        let root = [(2, 1, "sudo", &[][..]), (3, 2, "bash", &[])];
        assert_eq!(found(unix, 2, &root), "bash");
    }

    #[test]
    fn a_script_runner_is_known_by_its_executable_whatever_it_calls_itself() {
        let runs = |executable: &str, name: &str, argv: &[&str]| {
            let process = ProcessRef {
                pid: 2,
                name: name.to_owned(),
            };
            let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
            is_wrapper(
                &process,
                PathStyle::Unix,
                |_| Some(executable.to_owned()),
                |_| Some(argv.clone()),
            )
        };
        assert!(runs("node", "npm run agent", &["npm run agent"]));
        assert!(runs("node", "npm exec fxagen", &["npm exec fxagent"]));
        assert!(runs(
            "node",
            "node-MainThread",
            &["node", "/opt/bin/pnpm", "agent"]
        ));
        assert!(runs(
            "node",
            "node",
            &["node", ".yarn/releases/yarn-4.10.3.cjs"]
        ));
        assert!(!runs("node", "node", &["node", "yarn-agent.js"]));
        assert!(!runs("node", "npm run agent", &["node", "server.js"]));
        assert!(!runs("vim", "npm run agent", &["npm run agent"]));
        assert!(runs("bun", "bun", &["bun", "run", "agent"]));
        assert!(runs("bun", "bun", &["bun", "--silent", "agent"]));
        assert!(runs("bun", "bunx", &["bunx", "fxagent"]));
        assert!(!runs("bun", "bun", &["bun", "run", "server.ts"]));
        assert!(!runs("bun", "bun", &["bun", "./server"]));
        assert!(!runs("bun", "bun", &["bun"]));
    }

    fn cargo_running(command: Option<(u32, &str)>) -> Foreground {
        let named = |(pid, name): (u32, &str)| ProcessRef {
            pid,
            name: name.to_owned(),
        };
        Foreground {
            leader: named((1, "cargo")),
            below: command.map(named).into_iter().collect(),
            may_start_another: command.is_none(),
        }
    }

    #[test]
    fn a_wrapper_that_starts_command_after_command_stays_the_one_shown() {
        let mut shown = ShownForeground::default();
        let mut now = Instant::now();
        let mut told = vec!["cargo".to_owned()];
        for started in 0..200 {
            let job = cargo_running((started % 4 != 0).then_some((100 + started, "rustc")));
            for _ in 0..12 {
                now += SETTLED_AFTER / 4;
                let name = shown.of(&job, |_| false, now).name;
                if told.last() != Some(&name) {
                    told.push(name);
                }
            }
        }
        assert_eq!(told, ["cargo", "rustc", "cargo"]);
        for started in 0..200 {
            let name = format!("test-{started}");
            let job = cargo_running(Some((400 + started, &name)));
            for at in [now, now + SETTLED_AFTER] {
                let name = shown.of(&job, |_| false, at).name;
                if told.last() != Some(&name) {
                    told.push(name);
                }
            }
            now += SETTLED_AFTER;
        }
        assert!(told.len() <= 2 * MAX_COMMANDS_SHOWN + 1, "{told:?}");
        assert_eq!(told.last().map(String::as_str), Some("cargo"));
    }

    #[test]
    fn a_command_is_shown_once_it_lasts_or_as_soon_as_it_declares_itself() {
        let mut shown = ShownForeground::default();
        let now = Instant::now();
        let app = cargo_running(Some((900, "app")));
        assert_eq!(shown.of(&app, |_| false, now).name, "cargo");
        assert_eq!(shown.of(&app, |pid| pid == 900, now).name, "app");
        let later = now + SETTLED_AFTER;
        assert_eq!(shown.of(&app, |_| false, later).name, "app");
        assert_eq!(
            shown.of(&cargo_running(None), |_| false, later).name,
            "cargo"
        );
        let again = cargo_running(Some((901, "app")));
        assert_eq!(shown.of(&again, |pid| pid == 901, later).name, "app");
    }
}
