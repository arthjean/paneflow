use std::ffi::OsStr;
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_agent_config::{
    runtime_by_slug, runtime_resume, RuntimeProgramResume, SESSION_ID_PLACEHOLDER,
};
use paneflow_peer::{Ancestor, LeaderStamp, Lineage, LineageReader};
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
        }
    }
}

struct Inputs<'a> {
    pub slug: Option<&'a OsStr>,
    pub token: Option<&'a str>,
    pub shim_pid: Option<&'a str>,
    pub payload: Option<&'a [u8]>,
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
    let resume = runtime_resume(runtime.id).ok_or_else(|| Skip::UnknownRuntime(slug.to_owned()))?;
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
    let argv = resume
        .session_argv
        .iter()
        .map(|element| {
            if *element == SESSION_ID_PLACEHOLDER {
                session_id.to_owned()
            } else {
                (*element).to_owned()
            }
        })
        .collect();
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| Path::new(cwd).is_absolute() && !cwd.chars().any(char::is_control))
        .map(str::to_owned);
    let report = Report {
        pid: owner.pid,
        time: inputs.now_secs,
        action: Action::Argv(argv),
        cwd,
    };
    Ok(osc_sequence(&signed_body(&report, &token)))
}

pub(crate) fn run(slug: Option<&OsStr>) {
    let token = std::env::var(TOKEN_ENV).ok();
    let shim_pid = std::env::var(SHIM_PID_ENV).ok();
    let payload = token.as_ref().and_then(|_| read_payload());
    let inputs = Inputs {
        slug,
        token: token.as_deref(),
        shim_pid: shim_pid.as_deref(),
        payload: payload.as_deref(),
        now_secs: now_secs(),
    };
    match sequence(&inputs, &LiveProcesses) {
        Ok(report) => {
            if let Err(error) = write_to_terminal(&report) {
                diagnose(format_args!(
                    "program-resume: terminal write failed: {error}"
                ));
            }
        }
        Err(skip) => diagnose(format_args!("program-resume: no report: {skip}")),
    }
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

fn write_to_terminal(sequence: &str) -> std::io::Result<()> {
    let mut terminal = open_terminal()?;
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
fn open_terminal() -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC)
        .open("/dev/tty")
}

#[cfg(windows)]
fn open_terminal() -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).open("CONOUT$")
}

#[cfg(not(any(unix, windows)))]
fn open_terminal() -> std::io::Result<std::fs::File> {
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
}
