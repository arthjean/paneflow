use std::ffi::OsStr;
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_agent_config::agent_argv::{decode_agent_argv, AGENT_ARGV_ENV};
use paneflow_agent_config::{runtime_by_slug, RuntimeProgramResume, RUNTIME_TRUST_RULES};
use paneflow_peer::{Ancestor, LeaderStamp, Lineage, LineageReader};
use paneflow_program_resume::rules::{FlagValues, PathStyle, Rule, Word};
use paneflow_program_resume::{osc_sequence, signed_body, Action, Report, Token};
use serde_json::Value;

use crate::diagnose::diagnose;

pub(crate) const PROGRAM_RESUME_ARG: &str = "program-resume";
const TOKEN_ENV: &str = "OSC7577_TOKEN";
const SHIM_PID_ENV: &str = "PANEFLOW_AI_PID";
const MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum Skip {
    MissingSlug,
    UnknownRuntime(String),
    NoToken,
    InvalidToken,
    NoShim,
    ShimEnded,
    BrokenLineage(String),
    NoOwner,
    OwnerNotTheRuntime,
    UnreadablePayload,
    NoSessionId,
    InvalidSessionId,
    NoTrustRule,
    SessionIdRefused,
    IgnoredCwd(String),
}

impl fmt::Display for Skip {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSlug => formatter.write_str("missing runtime slug"),
            Self::UnknownRuntime(slug) => {
                write!(
                    formatter,
                    "unknown runtime '{slug}' with no program resume hook"
                )
            }
            Self::NoToken => formatter.write_str("no pane token"),
            Self::InvalidToken => formatter.write_str("the pane token is malformed"),
            Self::NoShim => formatter.write_str("no PANEFLOW_AI_PID"),
            Self::ShimEnded => formatter.write_str("the PANEFLOW_AI_PID process is gone"),
            Self::BrokenLineage(reason) => write!(formatter, "lineage: {reason}"),
            Self::NoOwner => formatter.write_str("the reporter is not below a child of the shim"),
            Self::OwnerNotTheRuntime => {
                formatter.write_str("the shim's child is not one of the runtime's processes")
            }
            Self::UnreadablePayload => formatter.write_str("unreadable hook payload"),
            Self::NoSessionId => formatter.write_str("the payload names no session id"),
            Self::InvalidSessionId => {
                formatter.write_str("the payload session id is empty or has a control character")
            }
            Self::NoTrustRule => formatter.write_str("the runtime declares no trust rule here"),
            Self::SessionIdRefused => {
                formatter.write_str("the payload session id does not fit the trust rule")
            }
            Self::IgnoredCwd(cwd) => write!(
                formatter,
                "the session runs in {cwd}, a directory the runtime keeps for its own sessions"
            ),
        }
    }
}

struct Inputs<'a> {
    pub slug: Option<&'a OsStr>,
    pub token: Option<&'a str>,
    pub shim_pid: Option<&'a str>,
    pub payload: Option<&'a [u8]>,
    pub agent_argv: Option<&'a str>,
    pub home: Option<&'a str>,
    pub variable: fn(&str) -> Option<String>,
    pub now_secs: u64,
}

trait Processes {
    fn start_time(&self, pid: u32) -> Option<u64>;
    fn lineage(&self, leader: LeaderStamp) -> Lineage;
}

struct LiveProcesses;

impl Processes for LiveProcesses {
    fn start_time(&self, pid: u32) -> Option<u64> {
        paneflow_peer::process_start_time(pid)
    }

    fn lineage(&self, leader: LeaderStamp) -> Lineage {
        let pid = std::process::id();
        let Some(started_at) = paneflow_peer::process_start_time(pid) else {
            return Lineage::Broken {
                reason: "the reporter's own start time is unreadable".to_owned(),
            };
        };
        paneflow_peer::LiveLineage.lineage(pid, started_at, leader)
    }
}

fn sequence(inputs: &Inputs<'_>, processes: &impl Processes) -> Result<String, Skip> {
    let slug = inputs
        .slug
        .and_then(OsStr::to_str)
        .ok_or(Skip::MissingSlug)?;
    let runtime = runtime_by_slug(slug)
        .filter(|runtime| runtime.integration.program_resume == Some(RuntimeProgramResume::Hook))
        .ok_or_else(|| Skip::UnknownRuntime(slug.to_owned()))?;
    let hook = runtime
        .program_resume_hook
        .ok_or_else(|| Skip::UnknownRuntime(slug.to_owned()))?;
    let rule = first_trust_rule(runtime.id).ok_or(Skip::NoTrustRule)?;
    let token = Token::new(inputs.token.ok_or(Skip::NoToken)?).map_err(|_| Skip::InvalidToken)?;
    let shim = inputs
        .shim_pid
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or(Skip::NoShim)?;
    let leader = LeaderStamp {
        pid: shim,
        started_at: processes.start_time(shim).ok_or(Skip::ShimEnded)?,
    };
    let chain = match processes.lineage(leader) {
        Lineage::ToLeader(chain) => chain,
        Lineage::Broken { reason } => return Err(Skip::BrokenLineage(reason)),
    };
    let owner = owner_below_shim(&chain).ok_or(Skip::NoOwner)?;
    if !runtime
        .detection
        .process_aliases
        .iter()
        .any(|alias| names_process(owner, alias))
    {
        return Err(Skip::OwnerNotTheRuntime);
    }
    let payload: Value = inputs
        .payload
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .ok_or(Skip::UnreadablePayload)?;
    let session_id = payload
        .get(hook.session_id_field)
        .and_then(Value::as_str)
        .ok_or(Skip::NoSessionId)?;
    if session_id.is_empty() || session_id.chars().any(char::is_control) {
        return Err(Skip::InvalidSessionId);
    }
    let mut argv = rule_command(&rule, session_id, inputs.home).ok_or(Skip::SessionIdRefused)?;
    if let Some(typed) = inputs.agent_argv.and_then(decode_agent_argv) {
        argv.extend(typed_flags(&rule, &typed));
    }
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| Path::new(cwd).is_absolute() && !cwd.chars().any(char::is_control))
        .map(str::to_owned);
    if let Some(cwd) = cwd.as_deref().filter(|cwd| {
        hook.ignored_cwds
            .iter()
            .filter_map(|entry| anchored_directory(entry, inputs))
            .any(|dir| PathStyle::host().is_at_or_inside(&dir, cwd))
    }) {
        return Err(Skip::IgnoredCwd(cwd.to_owned()));
    }
    let report = Report {
        pid: owner.pid,
        time: inputs.now_secs,
        action: Action::Argv(argv),
        cwd,
    };
    Ok(osc_sequence(&signed_body(&report, &token)))
}

fn anchored_directory(entry: &str, inputs: &Inputs<'_>) -> Option<String> {
    let style = PathStyle::host();
    if entry.starts_with("~/") {
        return style.expand_home(entry, inputs.home);
    }
    let (name, rest) = entry.strip_prefix('$')?.split_once('/')?;
    let base = (inputs.variable)(name)?;
    Some(style.join(&base, rest))
}

fn first_trust_rule(runtime_id: &str) -> Option<Rule> {
    let builtin = RUNTIME_TRUST_RULES.iter().find(|rule| {
        rule.runtime_id == runtime_id && !rule.detect && rule.supports_current_platform()
    })?;
    let spec = serde_json::from_str(builtin.spec).ok()?;
    Rule::from_json(builtin.name, &spec, builtin.name, PathStyle::host()).ok()
}

fn rule_command(rule: &Rule, session_id: &str, home: Option<&str>) -> Option<Vec<String>> {
    rule.command
        .iter()
        .map(|word| match word {
            Word::Literal(words) => words.first().cloned(),
            Word::Match(matcher) => matcher
                .matches(session_id, PathStyle::host(), home)
                .then(|| session_id.to_owned()),
        })
        .collect()
}

fn command_flags(rule: &Rule) -> Vec<(&str, usize)> {
    let words = rule.command.get(1..).unwrap_or_default();
    let mut owned = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let Word::Literal(spellings) = word else {
            continue;
        };
        let values = words[index + 1..]
            .iter()
            .take_while(|next| matches!(next, Word::Match(_)))
            .count();
        if values == 0 {
            continue;
        }
        owned.extend(
            spellings
                .iter()
                .filter(|spelling| spelling.starts_with('-') && spelling.as_str() != "-")
                .map(|spelling| (spelling.as_str(), values)),
        );
    }
    owned
}

fn typed_flags(rule: &Rule, typed: &[String]) -> Vec<String> {
    let owned = command_flags(rule);
    let mut flags = Vec::new();
    let mut arguments = typed.iter().skip(1).peekable();
    while let Some(argument) = arguments.next() {
        if argument == "--" {
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            continue;
        }
        let spelled = argument
            .split_once('=')
            .filter(|_| argument.starts_with("--"))
            .map_or(argument.as_str(), |(name, _)| name);
        if let Some((_, values)) = owned.iter().find(|(flag, _)| *flag == spelled) {
            if spelled.len() == argument.len() {
                for _ in 0..*values {
                    arguments.next_if(|value| !value.starts_with('-'));
                }
            }
            continue;
        }
        flags.push(argument.clone());
        if argument.starts_with("--") && argument.contains('=') {
            continue;
        }
        let values = rule
            .flag(argument)
            .map_or(FlagValues::None, |flag| flag.values);
        match values {
            FlagValues::None => {}
            FlagValues::One => flags.extend(arguments.next().cloned()),
            FlagValues::Optional => {
                if let Some(value) = arguments.next_if(|value| !value.starts_with('-')) {
                    flags.push(value.clone());
                }
            }
            FlagValues::Many => {
                while let Some(value) = arguments.next_if(|value| !value.starts_with('-')) {
                    flags.push(value.clone());
                }
            }
        }
    }
    flags
}

pub(crate) fn run(slug: Option<&OsStr>) {
    let token = std::env::var(TOKEN_ENV).ok();
    let shim_pid = std::env::var(SHIM_PID_ENV).ok();
    let agent_argv = std::env::var(AGENT_ARGV_ENV).ok();
    let home = home_dir();
    let payload = token.as_ref().and_then(|_| read_payload());
    let inputs = Inputs {
        slug,
        token: token.as_deref(),
        shim_pid: shim_pid.as_deref(),
        payload: payload.as_deref(),
        agent_argv: agent_argv.as_deref(),
        home: home.as_deref(),
        variable: |name| std::env::var(name).ok().filter(|value| !value.is_empty()),
        now_secs: now_secs(),
    };
    match sequence(&inputs, &LiveProcesses) {
        Ok(report) => {
            let shim = shim_pid.as_deref().and_then(|pid| pid.parse().ok());
            if let Err(error) = write_to_terminal(&report, shim) {
                diagnose(format_args!(
                    "program-resume: terminal write failed: {error}"
                ));
            }
        }
        Err(skip) => diagnose(format_args!("program-resume: no report: {skip}")),
    }
}

fn home_dir() -> Option<String> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(variable).ok().filter(|home| !home.is_empty())
}

fn read_payload() -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_PAYLOAD_BYTES).unwrap_or(u64::MAX) + 1;
    Stdin.take(limit).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_PAYLOAD_BYTES).then_some(bytes)
}

struct Stdin;

#[cfg(unix)]
impl Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::fd::FromRawFd;
        let stdin = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
        match (&*stdin).read(buf) {
            Err(error) if error.raw_os_error() == Some(libc::EBADF) => Ok(0),
            other => other,
        }
    }
}

#[cfg(not(unix))]
impl Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        std::io::stdin().lock().read(buf)
    }
}

fn owner_below_shim(chain: &[Ancestor]) -> Option<&Ancestor> {
    match chain {
        [_reporter, .., owner, _shim] => Some(owner),
        _ => None,
    }
}

fn names_process(process: &Ancestor, alias: &str) -> bool {
    let stem = |name: &OsStr| {
        Path::new(name)
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case(alias))
    };
    process
        .executable
        .as_deref()
        .and_then(Path::file_name)
        .is_some_and(stem)
        || process
            .name
            .as_deref()
            .is_some_and(|name| stem(OsStr::new(name)))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn write_to_terminal(sequence: &str, shim: Option<u32>) -> std::io::Result<()> {
    let mut terminal = open_terminal(shim)?;
    let written = terminal.write(sequence.as_bytes())?;
    if written == sequence.len() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::WriteZero,
            format!("short write of {written} bytes"),
        ))
    }
}

#[cfg(unix)]
fn open_terminal(_shim: Option<u32>) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC)
        .open("/dev/tty")
}

#[cfg(windows)]
fn open_terminal(shim: Option<u32>) -> std::io::Result<std::fs::File> {
    if let Some(shim) = shim {
        attach_console_of(shim)?;
    }
    std::fs::OpenOptions::new().write(true).open("CONOUT$")
}

#[cfg(windows)]
fn attach_console_of(pid: u32) -> std::io::Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn FreeConsole() -> i32;
        fn AttachConsole(process_id: u32) -> i32;
    }
    unsafe {
        FreeConsole();
    }
    if unsafe { AttachConsole(pid) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn open_terminal(_shim: Option<u32>) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no terminal device on this operating system",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_program_resume::{classify, parse, sequence_body, Outcome, ReplayGuard};
    use std::path::PathBuf;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
    const UUID: &str = "89169f59-ed6b-4397-b314-c3cea259fb35";
    const NOW: u64 = 1_800_000_000;
    const SHIM: u32 = 40;
    const AGY: u32 = 41;

    struct Fake {
        shim_started: Option<u64>,
        chain: Lineage,
    }

    impl Processes for Fake {
        fn start_time(&self, pid: u32) -> Option<u64> {
            (pid == SHIM).then_some(self.shim_started).flatten()
        }

        fn lineage(&self, leader: LeaderStamp) -> Lineage {
            assert_eq!(
                leader,
                LeaderStamp {
                    pid: SHIM,
                    started_at: 7
                }
            );
            self.chain.clone()
        }
    }

    fn process(pid: u32, name: &str, executable: &str) -> Ancestor {
        Ancestor {
            pid,
            started_at: 1,
            name: Some(name.to_owned()),
            executable: Some(PathBuf::from(executable)),
        }
    }

    fn chain_with_owner(owner: Ancestor) -> Fake {
        Fake {
            shim_started: Some(7),
            chain: Lineage::ToLeader(vec![
                process(43, "paneflow-resume", "/opt/paneflow-resume"),
                process(42, "sh", "/bin/sh"),
                owner,
                process(SHIM, "agy", "/home/u/.paneflow/bin/agy"),
            ]),
        }
    }

    fn agy() -> Fake {
        chain_with_owner(process(AGY, "agy", "/opt/agy/bin/agy"))
    }

    fn payload(value: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    fn run(payload: &[u8], processes: &impl Processes) -> Result<String, Skip> {
        sequence(
            &Inputs {
                slug: Some(OsStr::new("antigravity")),
                token: Some(TOKEN),
                shim_pid: Some("40"),
                payload: Some(payload),
                agent_argv: None,
                home: None,
                variable: |_| None,
                now_secs: NOW,
            },
            processes,
        )
    }

    fn report_of(sequence: &str) -> Report {
        let content = &sequence.as_bytes()[2..sequence.len() - 2];
        let body = sequence_body(content).unwrap();
        let token = Token::new(TOKEN).unwrap();
        assert!(
            matches!(
                classify(body, &token, NOW, &ReplayGuard::default()),
                Outcome::Accepted(_)
            ),
            "{sequence:?}"
        );
        parse(body).unwrap()
    }

    #[test]
    fn a_report_names_the_shims_child_and_the_exact_conversation_argv() {
        let project = std::env::temp_dir().display().to_string();
        let sequence = run(
            &payload(serde_json::json!({"conversationId": UUID, "cwd": project})),
            &agy(),
        )
        .unwrap();
        assert!(sequence.starts_with("\x1b]7577;") && sequence.ends_with("\x1b\\"));
        let report = report_of(&sequence);
        assert_eq!(report.pid, AGY);
        assert_eq!(
            report.action,
            Action::Argv(vec!["agy".into(), "--conversation".into(), UUID.into()])
        );
        assert_eq!(report.cwd, Some(project));
        assert!(!sequence.contains(TOKEN));
    }

    #[test]
    fn a_windows_owner_is_named_by_its_executable_stem() {
        let processes = chain_with_owner(process(
            AGY,
            "agy.exe",
            r"C:\Users\u\AppData\Local\agy\bin\agy.exe",
        ));
        let report = report_of(
            &run(
                &payload(serde_json::json!({"conversationId": UUID})),
                &processes,
            )
            .unwrap(),
        );
        assert_eq!(report.pid, AGY);
    }

    #[test]
    fn a_relative_cwd_is_left_out_of_the_report() {
        let report = report_of(
            &run(
                &payload(serde_json::json!({"conversationId": UUID, "cwd": "project"})),
                &agy(),
            )
            .unwrap(),
        );
        assert_eq!(report.cwd, None);
    }

    #[test]
    fn missing_empty_or_control_character_ids_are_never_reported() {
        for value in [
            serde_json::json!({"cwd": "/tmp"}),
            serde_json::json!({"conversationId": ""}),
            serde_json::json!({"conversationId": "abc\u{7}def"}),
            serde_json::json!({"conversationId": "abc\ndef"}),
            serde_json::json!({"conversationId": 12}),
        ] {
            let outcome = run(&payload(value.clone()), &agy());
            assert!(
                matches!(outcome, Err(Skip::NoSessionId | Skip::InvalidSessionId)),
                "{value}: {outcome:?}"
            );
        }
        assert_eq!(run(b"not json", &agy()), Err(Skip::UnreadablePayload));
    }

    #[test]
    fn a_shim_child_that_is_not_the_runtime_is_never_reported_for() {
        let processes = chain_with_owner(process(AGY, "node", "/usr/bin/node"));
        assert_eq!(
            run(
                &payload(serde_json::json!({"conversationId": UUID})),
                &processes
            ),
            Err(Skip::OwnerNotTheRuntime)
        );
    }

    #[test]
    fn a_reporter_directly_below_the_shim_has_no_owner() {
        let processes = Fake {
            shim_started: Some(7),
            chain: Lineage::ToLeader(vec![
                process(43, "paneflow-resume", "/opt/paneflow-resume"),
                process(SHIM, "agy", "/home/u/.paneflow/bin/agy"),
            ]),
        };
        assert_eq!(
            run(
                &payload(serde_json::json!({"conversationId": UUID})),
                &processes
            ),
            Err(Skip::NoOwner)
        );
    }

    #[test]
    fn no_shim_pid_a_gone_shim_or_a_shim_off_the_ancestry_writes_nothing() {
        let body = payload(serde_json::json!({"conversationId": UUID}));
        let base = |shim_pid: Option<&'static str>| Inputs {
            slug: Some(OsStr::new("antigravity")),
            token: Some(TOKEN),
            shim_pid,
            payload: Some(&body),
            agent_argv: None,
            home: None,
            variable: |_| None,
            now_secs: NOW,
        };
        assert_eq!(sequence(&base(None), &agy()), Err(Skip::NoShim));
        assert_eq!(sequence(&base(Some("zero")), &agy()), Err(Skip::NoShim));
        let gone = Fake {
            shim_started: None,
            chain: Lineage::ToLeader(Vec::new()),
        };
        assert_eq!(sequence(&base(Some("40")), &gone), Err(Skip::ShimEnded));
        let unrelated = Fake {
            shim_started: Some(7),
            chain: Lineage::Broken {
                reason: "the parents of process 43 end at 1 without the pane's shell 40".into(),
            },
        };
        assert!(matches!(
            sequence(&base(Some("40")), &unrelated),
            Err(Skip::BrokenLineage(_))
        ));
    }

    #[test]
    fn no_token_an_unknown_slug_or_a_runtime_without_a_hook_writes_nothing() {
        let body = payload(serde_json::json!({"conversationId": UUID}));
        let with = |slug: &'static str, token: Option<&'static str>| Inputs {
            slug: Some(OsStr::new(slug)),
            token,
            shim_pid: Some("40"),
            payload: Some(&body),
            agent_argv: None,
            home: None,
            variable: |_| None,
            now_secs: NOW,
        };
        assert_eq!(
            sequence(&with("antigravity", None), &agy()),
            Err(Skip::NoToken)
        );
        assert_eq!(
            sequence(&with("antigravity", Some("short")), &agy()),
            Err(Skip::InvalidToken)
        );
        assert_eq!(
            sequence(&with("nope", Some(TOKEN)), &agy()),
            Err(Skip::UnknownRuntime("nope".into()))
        );
        assert_eq!(
            sequence(&with("pi", Some(TOKEN)), &agy()),
            Err(Skip::UnknownRuntime("pi".into()))
        );
    }

    const CLAUDE: u32 = 51;

    fn claude() -> Fake {
        chain_with_owner(process(CLAUDE, "claude", "/opt/claude/bin/claude"))
    }

    fn claude_report(agent_argv: Option<&str>, session_id: &str) -> Result<String, Skip> {
        let body = payload(serde_json::json!({"session_id": session_id}));
        sequence(
            &Inputs {
                slug: Some(OsStr::new("claude-code")),
                token: Some(TOKEN),
                shim_pid: Some("40"),
                payload: Some(&body),
                agent_argv,
                home: None,
                variable: |_| None,
                now_secs: NOW,
            },
            &claude(),
        )
    }

    fn typed(argv: &[&str]) -> String {
        paneflow_agent_config::agent_argv::encode_agent_argv(argv).unwrap()
    }

    fn reported_argv(sequence: &str) -> Vec<String> {
        match report_of(sequence).action {
            Action::Argv(argv) => argv,
            Action::Clear => panic!("a clear report"),
        }
    }

    fn verdict(argv: &[String]) -> paneflow_program_resume::rules::Verdict {
        let rule = first_trust_rule("com.anthropic.claude-code").unwrap();
        paneflow_program_resume::rules::evaluate_reported(
            &[rule],
            argv,
            &paneflow_program_resume::rules::EvaluationContext::new(PathStyle::host()),
        )
    }

    #[test]
    fn a_claude_report_is_the_rule_command_and_the_flags_the_user_typed() {
        let sequence =
            claude_report(Some(&typed(&["claude", "--model", "opus", "fix it"])), UUID).unwrap();
        assert_eq!(report_of(&sequence).pid, CLAUDE);
        let argv = reported_argv(&sequence);
        assert_eq!(argv, ["claude", "--resume", UUID, "--model", "opus"]);
        assert_eq!(verdict(&argv).command(), Some(&argv[..]));
    }

    #[test]
    fn an_unlisted_flag_is_reported_alone_and_leaves_the_record_untrusted() {
        let argv = reported_argv(
            &claude_report(Some(&typed(&["claude", "--foo", "bar", "--verbose"])), UUID).unwrap(),
        );
        assert_eq!(argv, ["claude", "--resume", UUID, "--foo", "--verbose"]);
        assert_eq!(
            verdict(&argv).reason(),
            Some(paneflow_program_resume::rules::UntrustedReason::FlagNotListed)
        );
    }

    #[test]
    fn a_dropped_flag_is_reported_with_its_values_and_left_out_of_the_rebuilt_command() {
        let argv = reported_argv(
            &claude_report(
                Some(&typed(&[
                    "claude",
                    "--add-dir",
                    "x",
                    "y",
                    "--model=opus",
                    "-p",
                    "--",
                    "--version",
                ])),
                UUID,
            )
            .unwrap(),
        );
        assert_eq!(
            argv,
            [
                "claude",
                "--resume",
                UUID,
                "--add-dir",
                "x",
                "y",
                "--model=opus",
                "-p"
            ]
        );
        let without_print = &argv[..argv.len() - 1];
        assert_eq!(
            verdict(without_print).command(),
            Some(&["claude", "--resume", UUID, "--model=opus"].map(String::from)[..])
        );
        assert_eq!(
            verdict(&argv).reason(),
            Some(paneflow_program_resume::rules::UntrustedReason::FlagRefused)
        );
    }

    #[test]
    fn a_missing_or_malformed_agent_argv_reports_the_rule_command_alone() {
        for agent_argv in [None, Some(""), Some("not base64!"), Some("AA")] {
            let argv = reported_argv(&claude_report(agent_argv, UUID).unwrap());
            assert_eq!(argv, ["claude", "--resume", UUID], "{agent_argv:?}");
        }
    }

    #[test]
    fn a_session_id_the_rule_matcher_refuses_writes_nothing() {
        for id in [
            "not-a-uuid",
            "-89169f59-ed6b-4397-b314-c3cea259fb35",
            "89169f59",
        ] {
            assert_eq!(
                claude_report(Some(&typed(&["claude"])), id),
                Err(Skip::SessionIdRefused),
                "{id}"
            );
        }
    }

    fn codex_sequence(
        agent_argv: &str,
        cwd: &str,
        variable: fn(&str) -> Option<String>,
    ) -> Result<String, Skip> {
        let body = payload(serde_json::json!({"session_id": UUID, "cwd": cwd}));
        let processes = chain_with_owner(process(CLAUDE, "codex", "/opt/codex/bin/codex"));
        sequence(
            &Inputs {
                slug: Some(OsStr::new("codex")),
                token: Some(TOKEN),
                shim_pid: Some("40"),
                payload: Some(&body),
                agent_argv: Some(agent_argv),
                home: Some(USER_HOME),
                variable,
                now_secs: NOW,
            },
            &processes,
        )
    }

    fn codex_report(agent_argv: &str) -> Vec<String> {
        reported_argv(&codex_sequence(agent_argv, PROJECT, |_| None).unwrap())
    }

    const USER_HOME: &str = if cfg!(windows) {
        r"C:\Users\u"
    } else {
        "/home/u"
    };

    const PROJECT: &str = if cfg!(windows) {
        r"C:\Users\u\src\app"
    } else {
        "/home/u/src/app"
    };

    #[test]
    fn a_session_codex_starts_in_its_memories_directory_writes_no_report() {
        let memories = if cfg!(windows) {
            r"C:\Users\U\.codex\Memories"
        } else {
            "/home/u/.codex/memories"
        };
        assert_eq!(
            codex_sequence(&typed(&["codex"]), memories, |_| None),
            Err(Skip::IgnoredCwd(memories.to_owned()))
        );
        let relocated = if cfg!(windows) {
            r"D:\codex-home\memories\rollouts"
        } else {
            "/srv/codex-home/memories/rollouts"
        };
        let codex_home = |name: &str| {
            (name == "CODEX_HOME").then(|| {
                if cfg!(windows) {
                    r"D:\codex-home".to_owned()
                } else {
                    "/srv/codex-home".to_owned()
                }
            })
        };
        assert_eq!(
            codex_sequence(&typed(&["codex"]), relocated, codex_home),
            Err(Skip::IgnoredCwd(relocated.to_owned()))
        );
        assert!(codex_sequence(&typed(&["codex"]), relocated, |_| None).is_ok());
        let sibling = if cfg!(windows) {
            r"C:\Users\u\.codex\memories-archive"
        } else {
            "/home/u/.codex/memories-archive"
        };
        assert!(codex_sequence(&typed(&["codex"]), sibling, |_| None).is_ok());
    }

    #[test]
    fn a_codex_report_is_its_rule_command_with_the_session() {
        assert_eq!(
            codex_report(&typed(&["codex", "fix it"])),
            [
                "codex",
                "-c",
                "check_for_update_on_startup=false",
                "resume",
                UUID
            ]
        );
    }

    #[test]
    fn a_codex_typed_with_a_model_and_a_sandbox_resumes_with_its_model_only() {
        let argv = codex_report(&typed(&[
            "codex",
            "-m",
            "gpt-5.5",
            "-s",
            "read-only",
            "-c",
            "model_reasoning_effort=high",
            "fix it",
        ]));
        assert_eq!(
            argv,
            [
                "codex",
                "-c",
                "check_for_update_on_startup=false",
                "resume",
                UUID,
                "-m",
                "gpt-5.5",
                "-s",
                "read-only",
                "-c",
                "model_reasoning_effort=high",
            ]
        );
        let rule = first_trust_rule("com.openai.codex").unwrap();
        let verdict = paneflow_program_resume::rules::evaluate_reported(
            &[rule],
            &argv,
            &paneflow_program_resume::rules::EvaluationContext::new(PathStyle::host()),
        );
        assert_eq!(
            verdict.command(),
            Some(
                &[
                    "codex",
                    "-c",
                    "check_for_update_on_startup=false",
                    "resume",
                    UUID,
                    "-m",
                    "gpt-5.5",
                ]
                .map(str::to_owned)[..]
            ),
            "{verdict:?}"
        );
    }

    fn agy_report(agent_argv: &str) -> Vec<String> {
        let body = payload(serde_json::json!({"conversationId": UUID}));
        reported_argv(
            &sequence(
                &Inputs {
                    slug: Some(OsStr::new("antigravity")),
                    token: Some(TOKEN),
                    shim_pid: Some("40"),
                    payload: Some(&body),
                    agent_argv: Some(agent_argv),
                    home: None,
                    variable: |_| None,
                    now_secs: NOW,
                },
                &agy(),
            )
            .unwrap(),
        )
    }

    #[test]
    fn an_agy_resumed_with_its_conversation_reports_the_new_conversation_alone_and_stays_trusted() {
        let earlier = "11081c11-816d-44fa-ae61-7c26d257c14e";
        for launched in [
            typed(&["agy", "--conversation", earlier]),
            typed(&["agy", &format!("--conversation={earlier}")]),
        ] {
            let argv = agy_report(&launched);
            assert_eq!(argv, ["agy", "--conversation", UUID]);
            let rule = first_trust_rule("com.google.antigravity").unwrap();
            let verdict = paneflow_program_resume::rules::evaluate_reported(
                &[rule],
                &argv,
                &paneflow_program_resume::rules::EvaluationContext::new(PathStyle::host()),
            );
            assert_eq!(verdict.command(), Some(&argv[..]), "{verdict:?}");
        }
    }

    #[test]
    fn an_agy_resumed_with_another_typed_flag_still_reports_that_flag() {
        let argv = agy_report(&typed(&[
            "agy",
            "--conversation",
            "11081c11-816d-44fa-ae61-7c26d257c14e",
            "--sandbox",
        ]));
        assert_eq!(argv, ["agy", "--conversation", UUID, "--sandbox"]);
    }

    #[test]
    fn a_claude_resumed_with_its_session_reports_the_new_session_alone() {
        let argv = reported_argv(
            &claude_report(
                Some(&typed(&[
                    "claude",
                    "--resume",
                    "11081c11-816d-44fa-ae61-7c26d257c14e",
                    "--model",
                    "opus",
                ])),
                UUID,
            )
            .unwrap(),
        );
        assert_eq!(argv, ["claude", "--resume", UUID, "--model", "opus"]);
        assert_eq!(verdict(&argv).command(), Some(&argv[..]));
    }
}
