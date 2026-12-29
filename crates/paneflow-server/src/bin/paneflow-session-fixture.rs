use std::io::{Read, Write};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

#[path = "session-fixture/network_plugin.rs"]
mod network_plugin;
#[path = "session-fixture/surface_plugin.rs"]
mod surface_plugin;

const USAGE: &str = "paneflow-session-fixture <idle|show <file>|count|ask-password|declare|emit [--after=<ms>] <osc>...|echo|echo-enter|pointer-reports|record-input <file> [<shown>]|input-reports|flood <bytes> [--wait] [--batched] [--bursts=<count>]|replay <file>|query|stream <bytes-per-second> <seconds>|history <lines>|delayed-exit <ms> <code>|blocked-stdin|listen [address]|await-file [--announce] <path>|answer-file <request> <answer>|save-on-close <ready> <saved>|leave-job <answer>|start-child <suspended|detached> <pid-file>|descendants <count> <parent-ms>|descendants-orphan <count> <parent-ms>|split-sequences|whoami host <endpoint> [engine|desktop|control|worker]|call host <endpoint> <engine|desktop|control|worker> <method> <params>|call window <endpoint> <engine|desktop|control|worker> <counters|scroll_replay|list_actions|surface_read> <args>|setsid-whoami <args>|orphan-whoami <args>|escape-whoami <args>|outlive-host <socket>|resume-report <step>...|argv-dump <arg>...|--resume <arg>...|--session <arg>...|session <arg>...>";

const HOOK_REPORTER_ENV: &str = "PANEFLOW_FIXTURE_HOOK_REPORTER";
const HOOK_SESSION_ENV: &str = "PANEFLOW_FIXTURE_HOOK_SESSION";

const FLOOD_CHUNK: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n";

#[cfg(windows)]
#[used]
#[unsafe(link_section = ".CRT$XLB")]
static HOLD_THE_START: unsafe extern "system" fn(
    *mut std::ffi::c_void,
    u32,
    *mut std::ffi::c_void,
) = hold_the_start;

#[cfg(windows)]
unsafe extern "system" fn hold_the_start(
    _: *mut std::ffi::c_void,
    reason: u32,
    _: *mut std::ffi::c_void,
) {
    const PROCESS_ATTACH: u32 = 1;
    if reason != PROCESS_ATTACH {
        return;
    }
    let Some(gate) = std::env::var_os("PANEFLOW_FIXTURE_START_GATE") else {
        return;
    };
    let gate = std::path::PathBuf::from(gate);
    if std::fs::write(&gate, "held").is_err() {
        return;
    }
    while gate.exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() -> ExitCode {
    if std::env::current_exe().ok().is_some_and(|path| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| {
                matches!(
                    stem,
                    "paneflow-net-fixture"
                        | "paneflow-net-fixture-login"
                        | "paneflow-net-tailscale"
                )
            })
    }) {
        return match network_plugin::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(reporter) = std::env::var(HOOK_REPORTER_ENV) {
        return match hook_session_start(&reporter) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        };
    }
    if let Some(stem) = impersonated_stem() {
        let outcome = if IMPERSONATED_WRAPPERS.contains(&stem.as_str()) {
            wrap(&args)
        } else {
            argv_dump()
        };
        return match outcome {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        };
    }
    let mode = args.first().map(String::as_str).unwrap_or("");
    let outcome = match mode {
        "idle" => idle(),
        "declare" => declare(),
        "emit" => emit_sequences(&args[1..]),
        "echo" => echo(),
        "show" => show(args.get(1).map(String::as_str).unwrap_or("")),
        "count" => count(),
        "ask-password" => ask_password(),
        "echo-enter" => echo_enter(),
        "pointer-reports" => pointer_reports(),
        "surface-plugin" => surface_plugin::run(false),
        "surface-plugin-drag" => surface_plugin::run(true),
        "record-input" => record_input(&args[1..]),
        #[cfg(unix)]
        "input-reports" => input_reports(),
        "replay" => replay(args.get(1).map(String::as_str).unwrap_or("")),
        "query" => query(),
        "flood" => flood(
            arg_u64(&args, 1).unwrap_or(1 << 20),
            args.iter().skip(2).any(|arg| arg == "--wait"),
            args.iter().skip(2).any(|arg| arg == "--batched"),
            args.iter()
                .skip(2)
                .find_map(|arg| arg.strip_prefix("--bursts=")?.parse().ok())
                .unwrap_or(1),
        ),
        "stream" => stream(
            arg_u64(&args, 1).unwrap_or(1 << 20),
            arg_u64(&args, 2).unwrap_or(60),
        ),
        "history" => history(arg_u64(&args, 1).unwrap_or(10_000)),
        "delayed-exit" => delayed_exit(
            arg_u64(&args, 1).unwrap_or(500),
            arg_u64(&args, 2).unwrap_or(0),
        ),
        "blocked-stdin" => blocked_stdin(),
        "listen" => listen(args.get(1)),
        "await-file" => await_file(&args[1..]),
        "answer-file" => answer_file(&args[1..]),
        "save-on-close" => save_on_close(&args[1..]),
        "leave-job" => leave_job(&args[1..]),
        #[cfg(windows)]
        "start-child" => start_child(&args[1..]),
        "descendants" => descendants(
            arg_u64(&args, 1).unwrap_or(1),
            arg_u64(&args, 2).unwrap_or(30_000),
            false,
        ),
        "descendants-orphan" => descendants(
            arg_u64(&args, 1).unwrap_or(1),
            arg_u64(&args, 2).unwrap_or(500),
            true,
        ),
        "descendant-sleep" => descendant_sleep(),
        "split-sequences" => split_sequences(),
        "whoami" => whoami(&args[1..]),
        "call" => call(&args[1..]),
        "setsid-whoami" => spawn_whoami(&args[1..], Detach::Session),
        "orphan-whoami" => spawn_whoami(&args[1..], Detach::Orphan),
        "escape-whoami" => spawn_whoami(&args[1..], Detach::SessionAndOrphan),
        "orphan-relay" => orphan_relay(&args[1..]),
        "outlive-host" => outlive_host(&args[1..]),
        "resume-report" => resume_report(&args[1..]),
        "launch-options" => launch_options(&args[1..]),
        "argv-dump" | "--resume" | "--session" | "session" => argv_dump(),
        _ => {
            eprintln!("{USAGE}");
            Err(2)
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

fn launch_options(args: &[String]) -> Result<(), u8> {
    for (index, arg) in args.iter().enumerate() {
        announce(&format!("argument {index}: {arg:?}"))?;
    }
    for key in [
        "PF_LAUNCH_NUMBER",
        "PF_LAUNCH_NULL",
        "PF_LAUNCH_FALSE",
        "TERM",
    ] {
        announce(&format!("{key}: {:?}", std::env::var(key).ok()))?;
    }
    if let Some(expected) = std::env::var_os("PF_LAUNCH_EXPECTED_CWD") {
        let current = std::env::current_dir().and_then(std::fs::canonicalize);
        let matched = std::fs::canonicalize(expected)
            .is_ok_and(|expected| current.is_ok_and(|current| current == expected));
        announce(&format!("expected cwd matches: {matched}"))?;
    }
    idle()
}

const IMPERSONATE_ENV: &str = "PANEFLOW_FIXTURE_IMPERSONATE";

const IMPERSONATED_WRAPPERS: [&str; 2] = ["npx", "sudo"];

fn impersonated_stem() -> Option<String> {
    std::env::var_os(IMPERSONATE_ENV)?;
    let executable = std::env::current_exe().ok()?;
    let stem = executable.file_stem()?.to_str()?.to_ascii_lowercase();
    (!stem.starts_with("paneflow-session-fixture")).then_some(stem)
}

fn wrap(args: &[String]) -> Result<(), u8> {
    let (program, rest) = args.split_first().ok_or(2_u8)?;
    let status = Command::new(program)
        .args(rest)
        .status()
        .map_err(|_| 4_u8)?;
    if status.success() { Ok(()) } else { Err(5) }
}

fn hook_session_start(reporter: &str) -> Result<(), u8> {
    let session = std::env::var(HOOK_SESSION_ENV).map_err(|_| 2_u8)?;
    let cwd = std::env::current_dir().map_err(|_| 3_u8)?;
    let payload = serde_json::json!({
        "session_id": session,
        "cwd": cwd.display().to_string(),
        "hook_event_name": "SessionStart",
    });
    let mut command = Command::new(reporter);
    command
        .args(["program-resume", "claude-code"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|_| 4_u8)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(payload.to_string().as_bytes())
            .map_err(|_| 5_u8)?;
    }
    child.wait().map_err(|_| 6_u8)?;
    println!("hook ran");
    std::thread::sleep(Duration::from_secs(600));
    Ok(())
}

fn argv_dump() -> Result<(), u8> {
    let mut dump = Vec::new();
    for argument in std::env::args_os() {
        dump.extend_from_slice(argument.as_encoded_bytes());
        dump.push(0);
    }
    let write = |name: &str, bytes: &[u8]| {
        let staging = format!(".{name}.tmp");
        std::fs::write(&staging, bytes).and_then(|()| std::fs::rename(&staging, name))
    };
    if let Ok(kept) = std::env::var("FIXTURE_CONFIG_DIR") {
        write("kept.txt", kept.as_bytes()).map_err(|_| 3)?;
    }
    write("argv.dump", &dump)
        .and_then(|()| write("argv.pid", std::process::id().to_string().as_bytes()))
        .map_err(|_| 3)?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn arg_u64(args: &[String], index: usize) -> Option<u64> {
    args.get(index).and_then(|raw| raw.parse().ok())
}

fn announce(line: &str) -> Result<(), u8> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.write_all(b"\r\n"))
        .and_then(|()| stdout.flush())
        .map_err(|_| 3)
}

fn idle() -> Result<(), u8> {
    announce("fixture idle")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn silence_terminal_echo() {
    #[cfg(unix)]
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut termios) == 0 {
            termios.c_lflag &= !libc::ECHO;
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios);
        }
    }
}

fn declare() -> Result<(), u8> {
    silence_terminal_echo();
    announce("fixture idle, declaring each stdin line as an OSC 7501 state")?;
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        let line = line.map_err(|_| 3)?;
        let state = line.trim();
        if state.is_empty() {
            continue;
        }
        write!(stdout, "\x1b]7501;state={state}\x1b\\").map_err(|_| 3)?;
        stdout.flush().map_err(|_| 3)?;
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn write_osc(stdout: &mut impl Write, payload: &str) -> Result<(), u8> {
    write!(stdout, "\x1b]{payload}\x1b\\").map_err(|_| 3)
}

fn emit_sequences(args: &[String]) -> Result<(), u8> {
    silence_terminal_echo();
    let (delay, payloads) = match args.split_first() {
        Some((first, rest)) if first.starts_with("--after=") => (
            first["--after=".len()..].parse::<u64>().map_err(|_| 2_u8)?,
            rest,
        ),
        _ => (0, args),
    };
    announce(&format!("fixture emit pid {}", std::process::id()))?;
    std::thread::sleep(Duration::from_millis(delay));
    let mut stdout = std::io::stdout().lock();
    for payload in payloads {
        write_osc(&mut stdout, payload)?;
    }
    stdout.flush().map_err(|_| 3)?;
    drop(stdout);
    let mut children = Vec::new();
    for line in std::io::stdin().lines() {
        let line = line.map_err(|_| 3)?;
        let line = line.trim();
        let mut stdout = std::io::stdout().lock();
        match line.split_once(' ') {
            _ if line.is_empty() || line.contains(char::is_control) => continue,
            _ if line == "exit" => return Ok(()),
            _ if line == "bell" => stdout.write_all(b"\x07").map_err(|_| 3)?,
            _ if line == "ris" => stdout.write_all(b"\x1bc").map_err(|_| 3)?,
            Some(("cd", directory)) => {
                std::env::set_current_dir(directory).map_err(|_| 3)?;
            }
            Some(("ids", count)) => {
                for index in 0..count.parse::<u32>().map_err(|_| 2_u8)? {
                    write_osc(&mut stdout, &format!("7501;state=working:id=job{index}"))?;
                }
            }
            Some(("announce", count)) => {
                for turn in 0..count.parse::<u32>().map_err(|_| 2_u8)? {
                    write_osc(&mut stdout, "52;c;Zmlyc3Q=")?;
                    write_osc(&mut stdout, &format!("9;note {turn}"))?;
                    write_osc(&mut stdout, &format!("9;4;1;{}", turn % 100))?;
                }
                write_osc(&mut stdout, "52;c;bGFzdA==")?;
                write_osc(&mut stdout, "9;4;2;100")?;
            }
            Some(("storm", count)) => {
                for turn in 0..count.parse::<u32>().map_err(|_| 2_u8)? {
                    let progress = turn % 100;
                    write_osc(
                        &mut stdout,
                        &format!("7501;state=working:id=spin:progress={progress}"),
                    )?;
                }
                write_osc(&mut stdout, "7501;state=done:id=spin:title=bGFzdA==")?;
            }
            Some(("spawn", rest)) => {
                let (program, child_args) = rest.split_once(' ').unwrap_or((rest, ""));
                let child = Command::new(program)
                    .args(child_args.split_whitespace())
                    .stdin(Stdio::null())
                    .spawn()
                    .map_err(|_| 4_u8)?;
                children.push(child);
            }
            _ => write_osc(&mut stdout, line)?,
        }
        write!(stdout, "fixture emit did {line}\r\n").map_err(|_| 3)?;
        stdout.flush().map_err(|_| 3)?;
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn raw_input() -> Result<(), u8> {
    #[cfg(unix)]
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut termios) != 0 {
            return Err(3);
        }
        libc::cfmakeraw(&mut termios);
        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) != 0 {
            return Err(3);
        }
    }
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleMode(handle: isize, mode: u32) -> i32;
            fn GetStdHandle(id: i32) -> isize;
        }
        if SetConsoleMode(GetStdHandle(-10), 0x200) == 0
            || SetConsoleMode(GetStdHandle(-11), 7) == 0
        {
            return Err(3);
        }
    }
    Ok(())
}

fn record_input(args: &[String]) -> Result<(), u8> {
    let path = args.first().ok_or(2_u8)?;
    let shown = args.get(1).map_or("recording", String::as_str);
    raw_input()?;
    let mut log = std::fs::File::create(path).map_err(|_| 2_u8)?;
    print!("\x1b[?2004h{shown}");
    std::io::stdout().flush().map_err(|_| 2_u8)?;
    let mut input = std::io::stdin().lock();
    let mut chunk = [0; 4096];
    loop {
        let count = input.read(&mut chunk).map_err(|_| 3_u8)?;
        if count == 0 {
            return Ok(());
        }
        log.write_all(&chunk[..count]).map_err(|_| 4_u8)?;
    }
}

fn pointer_reports() -> Result<(), u8> {
    raw_input()?;
    announce("\x1b[?1000h\x1b[?1006hpointer ready")?;
    expect_reports([
        (
            "\x1b[?1016hpixel ready",
            b"\x1b[<0;52;17M\x1b[<0;52;17m\x1b[<64;52;17M".as_slice(),
        ),
        (
            "pointer received",
            b"\x1b[<0;518;382M\x1b[<0;518;382m\x1b[<64;518;382M".as_slice(),
        ),
    ])
}

#[cfg(unix)]
fn input_reports() -> Result<(), u8> {
    raw_input()?;
    announce("\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004hreports ready")?;
    expect_reports([
        (
            "\x1b[?1016h\x1b[?2004lpixel mode",
            b"\x1b[<0;1;1M\x1b[<64;1;1M\x1b[I\x1b[200~a\nb\x1b[201~".as_slice(),
        ),
        ("reports received", b"\x1b[<0;22;35Mone\rtwo\r".as_slice()),
    ])
}

fn expect_reports(reports: [(&str, &[u8]); 2]) -> Result<(), u8> {
    let mut input = std::io::stdin().lock();
    for (mode, expected) in reports {
        let mut received = vec![0; expected.len()];
        input.read_exact(&mut received).map_err(|_| 3_u8)?;
        if received != expected {
            announce(&format!("unexpected report {received:?}"))?;
            return Err(4);
        }
        announce(mode)?;
    }
    idle()
}

fn echo_enter() -> Result<(), u8> {
    silence_terminal_echo();
    announce("READY-ENTER!")?;
    for (index, line) in std::io::stdin().lines().enumerate() {
        if line.map_err(|_| 3)?.is_empty() {
            announce(&format!("ENTER-{index}!"))?;
        }
    }
    Ok(())
}

fn show(path: &str) -> Result<(), u8> {
    let bytes = std::fs::read(path).map_err(|_| 2_u8)?;
    raw_input()?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&bytes)
        .and_then(|()| stdout.flush())
        .map_err(|_| 3_u8)?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn count() -> Result<(), u8> {
    let mut stdout = std::io::stdout().lock();
    for number in 0_u64.. {
        write!(stdout, "{number:08}\r\n").map_err(|_| 3_u8)?;
    }
    Ok(())
}

#[cfg(unix)]
fn show_typing(shown: bool) -> Result<(), u8> {
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut termios) != 0 {
            return Err(3);
        }
        if shown {
            termios.c_lflag |= libc::ECHO;
        } else {
            termios.c_lflag &= !libc::ECHO;
        }
        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) != 0 {
            return Err(3);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn show_typing(shown: bool) -> Result<(), u8> {
    const LINE_AND_SIGNALS: u32 = 0x3;
    const ECHO: u32 = 0x4;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleMode(handle: isize, mode: u32) -> i32;
        fn GetStdHandle(id: i32) -> isize;
    }
    let mode = LINE_AND_SIGNALS | if shown { ECHO } else { 0 };
    if unsafe { SetConsoleMode(GetStdHandle(-10), mode) } == 0 {
        return Err(3);
    }
    Ok(())
}

fn ask_password() -> Result<(), u8> {
    show_typing(false)?;
    announce("Password:")?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|_| 3_u8)?;
    show_typing(true)?;
    announce("unlocked")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn echo() -> Result<(), u8> {
    silence_terminal_echo();
    announce("fixture echo")?;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut buffer = [0u8; 4096];
    loop {
        let read = stdin.read(&mut buffer).map_err(|_| 3)?;
        if read == 0 {
            return Ok(());
        }
        if buffer[..read].contains(&0x04) {
            return Ok(());
        }
        stdout.write_all(&buffer[..read]).map_err(|_| 3)?;
        stdout.flush().map_err(|_| 3)?;
    }
}

fn replay(path: &str) -> Result<(), u8> {
    silence_terminal_echo();
    announce("fixture replay")?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|_| 3)?;
    let bytes = std::fs::read(path).map_err(|_| 2_u8)?;
    #[cfg(windows)]
    let bytes = String::from_utf8_lossy(&bytes).into_owned().into_bytes();
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&bytes).map_err(|_| 3)?;
    stdout.flush().map_err(|_| 3)?;
    drop(stdout);
    announce("\x1b[0mfixture replay done")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn query() -> Result<(), u8> {
    silence_terminal_echo();
    announce("fixture query")?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|_| 3)?;
    let mut stdout = std::io::stdout().lock();
    write_osc(&mut stdout, "10;?")?;
    stdout.flush().map_err(|_| 3)?;
    drop(stdout);
    let mut received = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut stdin = std::io::stdin().lock();
    loop {
        let read = stdin.read(&mut buffer).map_err(|_| 3)?;
        if read == 0 {
            break;
        }
        received.extend_from_slice(&buffer[..read]);
        if received.windows(5).any(|window| window == b"count") {
            break;
        }
    }
    let answers = received
        .windows(5)
        .filter(|window| *window == b"]10;r")
        .count();
    announce(&format!("fixture answers={answers}"))?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn await_go() -> Result<(), u8> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|_| 3)?;
    if line.trim() == "go" { Ok(()) } else { Err(3) }
}

fn flood(bytes: u64, wait: bool, batched: bool, bursts: u64) -> Result<(), u8> {
    if wait {
        silence_terminal_echo();
        announce("fixture flood ready")?;
        await_go()?;
    }
    let batch;
    let chunk = if batched {
        batch = FLOOD_CHUNK.repeat(128);
        &batch[..]
    } else {
        FLOOD_CHUNK
    };
    let mut stdout = std::io::stdout().lock();
    let burst_bytes = bytes.div_ceil(bursts.max(1)).max(1);
    let mut written = 0u64;
    while written < bytes {
        let left_in_burst = burst_bytes - written % burst_bytes;
        let take = usize::try_from(left_in_burst.min(bytes - written))
            .unwrap_or(chunk.len())
            .min(chunk.len());
        stdout.write_all(&chunk[..take]).map_err(|_| 3)?;
        written += take as u64;
        if written.is_multiple_of(burst_bytes) && written < bytes {
            announce(&format!("fixture flood paused {}", written / burst_bytes))?;
            await_go()?;
        }
    }
    stdout.flush().map_err(|_| 3)?;
    announce("fixture flood done")
}

fn stream(bytes_per_second: u64, seconds: u64) -> Result<(), u8> {
    announce("fixture stream")?;
    let mut stdout = std::io::stdout().lock();
    let started = std::time::Instant::now();
    let total = Duration::from_secs(seconds);
    let mut written = 0u64;
    while started.elapsed() < total {
        let due = (started.elapsed().as_secs_f64() * bytes_per_second as f64) as u64;
        if written >= due {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let take = usize::try_from(due - written)
            .unwrap_or(FLOOD_CHUNK.len())
            .min(FLOOD_CHUNK.len());
        stdout.write_all(&FLOOD_CHUNK[..take]).map_err(|_| 3)?;
        written += take as u64;
        if written % (64 * 1024) < FLOOD_CHUNK.len() as u64 {
            stdout.flush().map_err(|_| 3)?;
        }
    }
    stdout.flush().map_err(|_| 3)?;
    announce(&format!("fixture stream done {written}"))
}

fn history(lines: u64) -> Result<(), u8> {
    let palette = ["31", "32", "33", "34", "35", "36"];
    let words = [
        "alpha", "beta", "gamma", "délta", "epsilon", "ζeta", "eta", "theta",
    ];
    {
        let mut stdout = std::io::BufWriter::with_capacity(64 * 1024, std::io::stdout().lock());
        for index in 0..lines {
            let color = palette[(index % palette.len() as u64) as usize];
            let word = words[(index % words.len() as u64) as usize];
            let line = format!(
                "\x1b[{color}m{index:06}\x1b[0m {word} \x1b[1m{:08x}\x1b[22m ok\r\n",
                index.wrapping_mul(0x9e37_79b9)
            );
            stdout.write_all(line.as_bytes()).map_err(|_| 3)?;
        }
        stdout.flush().map_err(|_| 3)?;
    }
    announce("fixture history done")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn delayed_exit(milliseconds: u64, code: u64) -> Result<(), u8> {
    announce("fixture delayed exit")?;
    std::thread::sleep(Duration::from_millis(milliseconds));
    let code = u8::try_from(code).unwrap_or(1);
    if code == 0 { Ok(()) } else { Err(code) }
}

fn blocked_stdin() -> Result<(), u8> {
    announce("fixture blocked stdin")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn listen(first: Option<&String>) -> Result<(), u8> {
    announce("fixture listen")?;
    let mut listeners = Vec::new();
    let first = first.cloned().map(Ok);
    for order in first.into_iter().chain(std::io::stdin().lines()) {
        let order = order.map_err(|_| 3_u8)?;
        match order.trim() {
            "" => {}
            "close" => {
                listeners.clear();
                println!("closed");
            }
            address => {
                let listener = std::net::TcpListener::bind(address).map_err(|_| 4_u8)?;
                let port = listener.local_addr().map_err(|_| 5_u8)?.port();
                println!("pid {} listens on {port}.", std::process::id());
                listeners.push(listener);
            }
        }
    }
    Ok(())
}

fn await_file(args: &[String]) -> Result<(), u8> {
    let path = match args {
        [flag, path] if flag == "--announce" => {
            announce("fixture await-file")?;
            path
        }
        [path] => path,
        _ => return Err(2),
    };
    while !std::path::Path::new(path).exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn answer_file(args: &[String]) -> Result<(), u8> {
    let [request, answer] = args else {
        return Err(2);
    };
    await_file(std::slice::from_ref(request))?;
    std::fs::write(answer, "answered").map_err(|_| 3)
}

#[cfg(windows)]
fn save_on_close(args: &[String]) -> Result<(), u8> {
    use std::sync::OnceLock;
    const CTRL_CLOSE_EVENT: u32 = 2;
    type Handler = unsafe extern "system" fn(u32) -> i32;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }
    static SAVED: OnceLock<std::path::PathBuf> = OnceLock::new();
    unsafe extern "system" fn save(event: u32) -> i32 {
        if event != CTRL_CLOSE_EVENT {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(500));
        i32::from(
            SAVED
                .get()
                .is_some_and(|saved| std::fs::write(saved, "saved").is_ok()),
        )
    }
    let [ready, saved] = args else {
        return Err(2);
    };
    SAVED.set(saved.into()).map_err(|_| 3)?;
    if unsafe { SetConsoleCtrlHandler(Some(save), 1) } == 0 {
        return Err(4);
    }
    std::fs::write(ready, "ready").map_err(|_| 5)?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(windows)]
fn leave_job(args: &[String]) -> Result<(), u8> {
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let answer = args.first().ok_or(2_u8)?;
    let said = match Command::new("cmd.exe")
        .args(["/D", "/C", "exit"])
        .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
        .status()
    {
        Ok(_) => "left".to_owned(),
        Err(error) => format!("refused {:?}", error.raw_os_error()),
    };
    std::fs::write(answer, said).map_err(|_| 3)
}

#[cfg(windows)]
fn wait_until_the_server_lets_go() -> Result<(), u8> {
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    loop {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let is_read = unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                std::mem::size_of_val(&limits) as u32,
                std::ptr::null_mut(),
            )
        };
        if is_read == 0 {
            return Err(3);
        }
        if limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(windows)]
fn start_child(args: &[String]) -> Result<(), u8> {
    use std::os::windows::process::CommandExt;
    const CREATE_SUSPENDED: u32 = 0x4;
    const DETACHED_PROCESS: u32 = 0x8;
    let [how, pid_file] = args else {
        return Err(2);
    };
    let how = match how.as_str() {
        "suspended" => CREATE_SUSPENDED,
        "detached" => DETACHED_PROCESS,
        _ => return Err(2),
    };
    wait_until_the_server_lets_go()?;
    let child = Command::new(std::env::current_exe().map_err(|_| 3)?)
        .arg("idle")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(how)
        .spawn()
        .map_err(|_| 3)?;
    let written = format!("{pid_file}.part");
    std::fs::write(&written, child.id().to_string()).map_err(|_| 4)?;
    std::fs::rename(&written, pid_file).map_err(|_| 4)?;
    idle()
}

#[cfg(not(windows))]
fn leave_job(_: &[String]) -> Result<(), u8> {
    Err(2)
}

#[cfg(not(windows))]
fn save_on_close(_: &[String]) -> Result<(), u8> {
    Err(2)
}

fn descendant_sleep() -> Result<(), u8> {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    idle()
}

fn descendants(count: u64, parent_milliseconds: u64, leave_alive: bool) -> Result<(), u8> {
    let executable = std::env::current_exe().map_err(|_| 3)?;
    let mut children = Vec::new();
    for _ in 0..count {
        let child = Command::new(&executable)
            .arg("descendant-sleep")
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|_| 3)?;
        children.push(child);
    }
    let pids: Vec<String> = children
        .iter()
        .map(|child| child.id().to_string())
        .collect();
    announce(&format!("fixture descendants {}", pids.join(",")))?;
    std::thread::sleep(Duration::from_millis(parent_milliseconds));
    if !leave_alive {
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    Ok(())
}

fn split_sequences() -> Result<(), u8> {
    let mut stdout = std::io::stdout().lock();
    let pieces: [&[u8]; 6] = [
        b"\x1b[31mred",
        b"\x1b",
        b"[0m plain ",
        "é".as_bytes().get(..1).unwrap_or(b""),
        "é".as_bytes().get(1..).unwrap_or(b""),
        b" done\r\n",
    ];
    for piece in pieces {
        stdout.write_all(piece).map_err(|_| 3)?;
        stdout.flush().map_err(|_| 3)?;
        std::thread::sleep(Duration::from_millis(40));
    }
    announce("fixture split sequences done")
}

fn host_hello(kind: Option<&str>) -> paneflow_host::protocol::ClientHello {
    use paneflow_host::protocol::ClientHello;
    match kind {
        Some("engine") => ClientHello::local("fixture-whoami"),
        Some("desktop") => ClientHello::control("paneflow-desktop"),
        Some("worker") => ClientHello::control("paneflow-serve-fixture"),
        _ => ClientHello::control("fixture-whoami"),
    }
}

#[cfg(unix)]
const ORPHAN_OF_ENV: &str = "PANEFLOW_FIXTURE_ORPHAN_OF";

const SPAWNED_WHOAMI_ENV: &str = "PANEFLOW_FIXTURE_SPAWNED_WHOAMI";

#[cfg(unix)]
fn await_orphaning() {
    let Some(relay) = std::env::var(ORPHAN_OF_ENV)
        .ok()
        .and_then(|raw| raw.parse::<i32>().ok())
    else {
        return;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while unsafe { libc::getppid() } == relay && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(not(unix))]
fn await_orphaning() {}

#[cfg(unix)]
fn outlive_host(args: &[String]) -> Result<(), u8> {
    let socket = std::path::PathBuf::from(args.first().ok_or(2_u8)?);
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    let parent = unsafe { libc::getppid() };
    announce(&format!("outlive ready parent={parent}"))?;
    while unsafe { libc::getppid() } == parent {
        std::thread::sleep(Duration::from_millis(20));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut stream = loop {
        match std::os::unix::net::UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Err(3),
        }
    };
    let mut closed = [0_u8; 1];
    let _ = stream.read(&mut closed);
    Ok(())
}

#[cfg(not(unix))]
fn outlive_host(_: &[String]) -> Result<(), u8> {
    Err(2)
}

fn whoami(args: &[String]) -> Result<(), u8> {
    use serde_json::json;
    await_orphaning();
    let server = args.first().map(String::as_str).unwrap_or_default();
    let endpoint = std::path::PathBuf::from(args.get(1).ok_or(2_u8)?);
    let mut classified = None;
    let answer: Result<serde_json::Value, String> = match server {
        "host" => {
            let hello = host_hello(args.get(2).map(String::as_str));
            match paneflow_host::HostClient::connect(&endpoint, &hello) {
                Ok(mut client) => {
                    let answer = client
                        .call("system.whoami", json!({}))
                        .map_err(|error| error.to_string());
                    let pid = std::process::id();
                    let started_at = paneflow_host::process::process_start_time(pid);
                    classified = Some(client.call(
                        "peer.classify",
                        json!({"pid": pid, "started_at": started_at.unwrap_or_default()}),
                    ));
                    answer
                }
                Err(error) => Err(error.to_string()),
            }
        }
        _ => return Err(2),
    };
    match answer {
        Ok(reply) => {
            for key in ["principal", "session", "workspace"] {
                if let Some(value) = reply[key].as_str() {
                    announce(&format!("whoami {key}={value}"))?;
                }
            }
        }
        Err(error) => announce(&format!("whoami error={error}"))?,
    }
    match classified {
        Some(Ok(reply)) => announce(&format!("classify in_pane={}", reply["in_pane"]))?,
        Some(Err(error)) => announce(&format!(
            "classify refused code={}",
            error.code().unwrap_or_default()
        ))?,
        None => {}
    }
    announce("whoami done")?;
    if std::env::var_os(SPAWNED_WHOAMI_ENV).is_some() {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn connected_window(
    client: &mut paneflow_host::HostClient,
    action: &str,
) -> Result<String, String> {
    let listed = client
        .call("client.list", serde_json::json!({"performs": action}))
        .map_err(|error| format!("client.list failed: {error}"))?;
    let windows: Vec<&str> = listed["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|window| window["client_id"].as_str())
        .collect();
    match windows.as_slice() {
        [window] => Ok((*window).to_string()),
        [] => Err(format!("no connected client performs {action}")),
        several => Err(format!(
            "{} connected clients perform {action}: {}",
            several.len(),
            several.join(", ")
        )),
    }
}

fn call(args: &[String]) -> Result<(), u8> {
    let server = args.first().map(String::as_str).unwrap_or_default();
    let endpoint = std::path::PathBuf::from(args.get(1).ok_or(2_u8)?);
    let named = args.get(3).ok_or(2_u8)?;
    let params: serde_json::Value = args
        .get(4)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !matches!(server, "host" | "window") {
        return Err(2);
    }
    let hello = host_hello(args.get(2).map(String::as_str));
    let answer: Result<serde_json::Value, String> =
        match paneflow_host::HostClient::connect(&endpoint, &hello) {
            Ok(mut client) => {
                let request = if server == "window" {
                    connected_window(&mut client, named).map(|window| {
                        let perform = serde_json::json!({
                            "client_id": window,
                            "action": named,
                            "args": params,
                        });
                        ("client.perform", perform)
                    })
                } else {
                    Ok((named.as_str(), params))
                };
                match request {
                    Err(message) => Err(message),
                    Ok((method, params)) => match client.call(method, params) {
                        Ok(reply) => Ok(reply),
                        Err(paneflow_host::HostClientError::Rpc {
                            code,
                            message,
                            data,
                        }) => {
                            let reason = data
                                .as_ref()
                                .and_then(|data| data["reason"].as_str())
                                .unwrap_or("none")
                                .to_string();
                            announce(&format!("call code={code}"))?;
                            announce(&format!("call reason={reason}"))?;
                            Err(message)
                        }
                        Err(error) => Err(error.to_string()),
                    },
                }
            }
            Err(error) => Err(error.to_string()),
        };
    match answer {
        Ok(reply) => announce(&format!("call ok={reply}"))?,
        Err(message) => announce(&format!("call error={message}"))?,
    }
    announce("call done")?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Detach {
    Session,
    Orphan,
    SessionAndOrphan,
}

#[cfg(unix)]
fn whoami_command(args: &[String], new_session: bool) -> Result<Command, u8> {
    use std::os::unix::process::CommandExt;
    let executable = std::env::current_exe().map_err(|_| 3)?;
    let mut command = Command::new(executable);
    command
        .arg("whoami")
        .args(args)
        .env(SPAWNED_WHOAMI_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if new_session {
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    Ok(command)
}

#[cfg(unix)]
fn spawn_whoami(args: &[String], detach: Detach) -> Result<(), u8> {
    let child = match detach {
        Detach::Session => whoami_command(args, true)?.spawn(),
        Detach::Orphan | Detach::SessionAndOrphan => {
            let executable = std::env::current_exe().map_err(|_| 3)?;
            let mode = if detach == Detach::Orphan {
                "keep-session"
            } else {
                "new-session"
            };
            Command::new(executable)
                .arg("orphan-relay")
                .arg(mode)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
        }
    };
    let mut child = child.map_err(|_| 3)?;
    if detach != Detach::Session {
        let _ = child.wait();
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(unix)]
fn orphan_relay(args: &[String]) -> Result<(), u8> {
    let new_session = args.first().map(String::as_str) == Some("new-session");
    whoami_command(&args[1..], new_session)?
        .env(ORPHAN_OF_ENV, std::process::id().to_string())
        .spawn()
        .map(drop)
        .map_err(|_| 3)
}

#[cfg(not(unix))]
fn spawn_whoami(_args: &[String], _detach: Detach) -> Result<(), u8> {
    Err(2)
}

#[cfg(not(unix))]
fn orphan_relay(_args: &[String]) -> Result<(), u8> {
    Err(2)
}

const RESUME_OVERSIZE_PAD: usize = 4200;
const FORGED_RESUME_TOKEN: &str = "forged-token-forged-token-forged";

#[derive(Default)]
struct ResumeReporter {
    cwd: Option<String>,
    bel: bool,
    pid: Option<u32>,
}

impl ResumeReporter {
    fn report(&self, action: paneflow_program_resume::Action) -> paneflow_program_resume::Report {
        paneflow_program_resume::Report {
            pid: self.pid.unwrap_or_else(std::process::id),
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
            action,
            cwd: self.cwd.clone(),
        }
    }

    fn terminator(&self) -> &'static str {
        if self.bel { "\x07" } else { "\x1b\\" }
    }
}

fn resume_argv(list: &str) -> paneflow_program_resume::Action {
    paneflow_program_resume::Action::Argv(list.split(',').map(str::to_owned).collect())
}

fn resume_token() -> Result<paneflow_program_resume::Token, u8> {
    let raw = std::env::var(paneflow_host::program_resume::TOKEN_ENV).map_err(|_| {
        let _ = announce("fixture has no OSC7577_TOKEN");
        4_u8
    })?;
    paneflow_program_resume::Token::new(raw).map_err(|_| 4)
}

fn sized_report_body(
    reporter: &ResumeReporter,
    token: &paneflow_program_resume::Token,
    content_bytes: usize,
) -> Result<String, u8> {
    let body_bytes = content_bytes
        .checked_sub(paneflow_program_resume::OSC_NUMBER.len() + 1)
        .ok_or(2_u8)?;
    let signed = |argv: &[String]| {
        paneflow_program_resume::signed_body(
            &reporter.report(paneflow_program_resume::Action::Argv(argv.to_vec())),
            token,
        )
    };
    let mut argv = vec!["nvim".to_owned(), String::new()];
    let room = body_bytes.checked_sub(signed(&argv).len()).ok_or(2_u8)?;
    argv[1] = "a".repeat(room / 4 * 3);
    let mut body = signed(&argv);
    while body.len() < body_bytes {
        argv.push(String::new());
        body = signed(&argv);
    }
    if body.len() == body_bytes {
        Ok(body)
    } else {
        Err(2)
    }
}

fn emit(bytes: &str) -> Result<(), u8> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(bytes.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|_| 3)
}

fn resume_report(steps: &[String]) -> Result<(), u8> {
    silence_terminal_echo();
    let token = resume_token()?;
    let mut reporter = ResumeReporter::default();
    for (index, step) in steps.iter().enumerate() {
        let (name, value) = step.split_once(':').unwrap_or((step.as_str(), ""));
        match name {
            "cwd" => reporter.cwd = Some(value.to_owned()),
            "bel" => reporter.bel = true,
            "pid" => reporter.pid = value.parse().ok(),
            "report" => {
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(resume_argv(value)),
                    &token,
                );
                emit(&format!("\x1b]7577;{body}{}", reporter.terminator()))?;
            }
            "report-itself" => {
                let own_argv = std::iter::once("paneflow-session-fixture".to_owned())
                    .chain(std::env::args().skip(1))
                    .collect();
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(paneflow_program_resume::Action::Argv(own_argv)),
                    &token,
                );
                emit(&format!("\x1b]7577;{body}{}", reporter.terminator()))?;
            }
            "sized" => {
                let content_bytes: usize = value.parse().map_err(|_| 2_u8)?;
                let body = sized_report_body(&reporter, &token, content_bytes)?;
                emit(&format!("\x1b]7577;{body}{}", reporter.terminator()))?;
            }
            "clear" => {
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(paneflow_program_resume::Action::Clear),
                    &token,
                );
                emit(&format!("\x1b]7577;{body}{}", reporter.terminator()))?;
            }
            "forged" => {
                let forged =
                    paneflow_program_resume::Token::new(FORGED_RESUME_TOKEN).map_err(|_| 4_u8)?;
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(resume_argv(value)),
                    &forged,
                );
                emit(&format!("\x1b]7577;{body}{}", reporter.terminator()))?;
            }
            "oversize" => {
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(resume_argv(value)),
                    &token,
                );
                let keys = body
                    .rsplit_once(":mac=")
                    .map_or(body.as_str(), |(keys, _)| keys);
                let padded = format!("{keys}:pad={}", "a".repeat(RESUME_OVERSIZE_PAD));
                let mac = paneflow_program_resume::sign(padded.as_bytes(), &token);
                emit(&format!(
                    "\x1b]7577;{padded}:mac={mac}{}",
                    reporter.terminator()
                ))?;
            }
            "can" => {
                let body = paneflow_program_resume::signed_body(
                    &reporter.report(resume_argv(value)),
                    &token,
                );
                emit(&format!("\x1b]7577;{body}\x18"))?;
            }
            "osc7400" => emit("\x1b]7400;status=busy\x07")?,
            "noise" => emit(
                "\x1bc\x1b[!p\x1b[?1049h\x1b[2J\x1b[?1049l\x1b[2J\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07\x1b]133;D;0\x07",
            )?,
            "setsid" => spawn_setsid_reporter(value)?,
            "wait" => std::thread::sleep(Duration::from_millis(value.parse().unwrap_or(0))),
            "await" => {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map_err(|_| 3)?;
            }
            "exit" => {
                announce(&format!("fixture step {index} exit"))?;
                return Ok(());
            }
            _ => {
                eprintln!("{USAGE}");
                return Err(2);
            }
        }
        announce(&format!(
            "fixture step {index} {name} pid={}",
            std::process::id()
        ))?;
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(unix)]
fn spawn_setsid_reporter(argv: &str) -> Result<(), u8> {
    use std::os::unix::process::CommandExt;
    let executable = std::env::current_exe().map_err(|_| 3)?;
    let mut command = Command::new(executable);
    command
        .args([
            "resume-report",
            &format!("report:{argv}"),
            "wait:2000",
            "exit",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let status = command.status().map_err(|_| 3)?;
    if status.success() { Ok(()) } else { Err(3) }
}

#[cfg(not(unix))]
fn spawn_setsid_reporter(_argv: &str) -> Result<(), u8> {
    Err(2)
}
