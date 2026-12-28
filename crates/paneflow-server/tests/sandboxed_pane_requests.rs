#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::child;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_config::schema::{SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW};
use paneflow_files::{Entry, Kind, Writer};
use paneflow_host::protocol::{ClientHello, encode_data};
use paneflow_host::tmux_compat::TEAM_ENV;
use paneflow_host::{HostClient, HostClientError};
use paneflow_wire::Endpoint;
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, EndCode};
use paneflow_wire::client::call_once;
use paneflow_wire::data::Ticket;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const PROBE_DIR: &str = "PANEFLOW_SANDBOX_PROBE_DIR";
const RAN: &str = "ran-by-the-action";
const REFUSED: &str = "not available to a sandboxed pane";
const WRITE_FROM_INSIDE: &str = "write a file from inside the sandbox";
const LINK_FROM_INSIDE: &str = "link a folder from inside the sandbox";
const SWAP_FROM_INSIDE: &str = "swap folders for links from inside the sandbox";
const SWAP_COPIES_FROM_INSIDE: &str = "swap the folders of copies from inside the sandbox";
const SWAPPING_STOPS: &str = "swapping-stops";
const SWAPS: &str = "swaps";
const SWITCHED_REPO: &str = "PANEFLOW_TEST_SWITCHED_REPO";
const SWITCHED: &str = "switched to the branch";
const PROBED: &str = "folders-claude-was-started-for";
const OUTSIDE_ITS_FOLDER: &str = "the folder this pane has to stay in";
const TEAM: &str = "sandboxed-team";
const BEATING_DIR: &str = "PANEFLOW_TEST_BEATING_DIR";
#[cfg(windows)]
const HIDDEN: &str = "cannot tell whether a running program";
const LEFT_RUNNING: &str = "that is no longer open still runs";
const BEAT: &str = "beat";
const END_THE_BEAT: &str = "end-the-beat";
const TYPED_BY_THE_USER: &str = "typed-by-the-user";
const LONGEST_BEATING: Duration = Duration::from_secs(300);

fn shell() -> &'static str {
    if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }
}

fn temp(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
}

fn text_of(path: &Path) -> String {
    path.display().to_string()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn wait_for<T>(what: &str, ready: impl FnMut() -> Option<T>) -> T {
    wait_at_most(PATIENCE, what, ready)
}

fn wait_at_most<T>(patience: Duration, what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn real(folder: &Path) -> PathBuf {
    folder.canonicalize().unwrap()
}

fn session_bound_to(view: &Value, surface: u64) -> Option<String> {
    match view {
        Value::Object(fields) => {
            if fields.get("id").and_then(Value::as_u64) == Some(surface)
                && let Some(session) = view["definition"]["session"].as_str()
            {
                return Some(session.to_string());
            }
            fields
                .values()
                .find_map(|value| session_bound_to(value, surface))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| session_bound_to(value, surface)),
        _ => None,
    }
}

#[cfg(windows)]
fn try_to_link_folder(link: &Path, target: &Path) -> bool {
    let made = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .args([link, target])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    made.status.success()
}

#[cfg(unix)]
fn try_to_link_folder(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

fn link_folder(link: &Path, target: &Path) {
    assert!(try_to_link_folder(link, target), "{link:?}");
}

#[cfg(windows)]
fn unlink_folder(link: &Path) {
    std::fs::remove_dir(link).unwrap();
}

#[cfg(unix)]
fn unlink_folder(link: &Path) {
    std::fs::remove_file(link).unwrap();
}

#[cfg(windows)]
fn rights_were_granted_on(folder: &Path) -> bool {
    let listed = Command::new("icacls.exe").arg(folder).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout).contains(paneflow_home::SANDBOX_SID_PREFIX)
}

#[cfg(unix)]
fn rights_were_granted_on(_folder: &Path) -> bool {
    false
}

fn put_back(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            put_back(&entry.path(), &target)?;
        } else {
            std::fs::rename(entry.path(), target)?;
        }
    }
    std::fs::remove_dir(from)
}

fn swap_folders_for_links(git_dir: &Path, target: &Path, dir: &Path) {
    let aside = dir.join("aside");
    let mut swaps = 0;
    let names = [
        PathBuf::from("worktrees"),
        Path::new("refs").join("heads"),
        PathBuf::from("logs"),
        PathBuf::from("refs"),
    ];
    for name in names.iter().cycle() {
        if dir.join(SWAPPING_STOPS).exists() {
            break;
        }
        let folder = git_dir.join(name);
        if std::fs::rename(&folder, &aside).is_err() {
            continue;
        }
        if try_to_link_folder(&folder, &target.join(name)) {
            swaps += 1;
            std::thread::sleep(Duration::from_millis(swaps % 7 * 5));
            wait_for("the end of the link", || {
                std::fs::remove_dir(&folder)
                    .or_else(|_| std::fs::remove_file(&folder))
                    .ok()
            });
        }
        wait_for("the return of the folder", || {
            put_back(&aside, &folder).ok()
        });
        std::thread::sleep(Duration::from_millis(swaps % 5 * 400));
    }
    std::fs::write(dir.join(SWAPS), swaps.to_string()).unwrap();
}

fn take_a_real_folder(place: &Path, name: &str, dir: &Path) -> std::io::Result<()> {
    use paneflow_home::held::Folder;
    let mut parent = Folder::led_to(place)?;
    let mut names = name.split('/').peekable();
    while let Some(part) = names.next() {
        if names.peek().is_some() {
            parent = parent.movable_folder(part.as_ref())?;
        } else {
            parent.move_to(
                part.as_ref(),
                &Folder::led_to(dir)?,
                "aside".as_ref(),
                false,
            )?;
        }
    }
    Ok(())
}

fn swap_folders_of_copies(into: &Path, target: &Path, dir: &Path) {
    let aside = dir.join("aside");
    let mut swaps: u64 = 0;
    while !dir.join(SWAPPING_STOPS).exists() {
        let copies = std::fs::read_dir(into)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.to_string_lossy().contains(".paneflow-copy-"));
        let places: Vec<PathBuf> = copies.chain([into.to_path_buf()]).collect();
        for place in places {
            for name in ["t/sub", "t"] {
                let folder = place.join(name);
                if take_a_real_folder(&place, name, dir).is_err() {
                    continue;
                }
                if try_to_link_folder(&folder, &target.join(name)) {
                    swaps += 1;
                    std::thread::sleep(Duration::from_millis(swaps % 7 * 3));
                    let _ = std::fs::remove_dir(&folder).or_else(|_| std::fs::remove_file(&folder));
                }
                if std::fs::rename(&aside, &folder).is_err() {
                    let _ = std::fs::remove_dir_all(&aside);
                }
            }
        }
    }
    std::fs::write(dir.join(SWAPS), swaps.to_string()).unwrap();
}

fn files_in(folder: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_in(&path));
            found.insert(path, Vec::new());
        } else {
            let contents = std::fs::read(&path).unwrap();
            found.insert(path, contents);
        }
    }
    found
}

fn relay_command() -> String {
    format!(
        "{} --exact {} --ignored --nocapture",
        text_of(&std::env::current_exe().unwrap()),
        child::name(relay_from_inside_the_sandbox),
    )
}

#[cfg(windows)]
fn install_a_fake_claude(tools: &Path, started: &Path) {
    let script = format!(
        "@echo off\r\necho %CLAUDE_CONFIG_DIR%>>\"{}\"\r\n",
        started.display()
    );
    std::fs::write(tools.join("claude.cmd"), script).unwrap();
}

#[cfg(unix)]
fn install_a_fake_claude(tools: &Path, started: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = format!(
        "#!/bin/sh\necho \"$CLAUDE_CONFIG_DIR\" >> '{}'\n",
        started.display()
    );
    let claude = tools.join("claude");
    std::fs::write(&claude, script).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn call_over_the_network(address: &str, method: &str, params: &Value) -> Value {
    let endpoint = Endpoint::websocket(address, address.parse().unwrap()).unwrap();
    let request = json!({"api_revision": 1, "method": method, "payload": params});
    let answer = call_once(endpoint, &request, PATIENCE)
        .unwrap()
        .json()
        .unwrap();
    match answer.get("payload") {
        Some(result) => json!({"result": result}),
        None => json!({"refused": answer["error"]["message"]}),
    }
}

fn logged_address(log: &Path) -> Option<String> {
    std::fs::read_to_string(log)
        .ok()?
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.split_once("server listening at "))
        .map(|(_, address)| address.trim().to_string())
}

#[test]
#[ignore = "helper subprocess"]
fn relay_from_inside_the_sandbox() {
    let Some(dir) = std::env::var_os(PROBE_DIR).map(PathBuf::from) else {
        return;
    };
    let endpoint = std::env::var_os("PANEFLOW_PANE_HOST_ENDPOINT").map_or_else(
        || paneflow_home::host_endpoint_path(&paneflow_home::paneflow_home().unwrap()),
        PathBuf::from,
    );
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::control("sandbox-requests")).unwrap();
    for round in 0.. {
        let asked = wait_at_most(LONGEST_BEATING, "the next request", || {
            read_json(&dir.join(format!("request-{round}.json")))
        });
        let method = asked["method"].as_str().unwrap();
        let answer = if method == WRITE_FROM_INSIDE {
            std::fs::write(
                asked["params"]["path"].as_str().unwrap(),
                asked["params"]["contents"].as_str().unwrap(),
            )
            .unwrap();
            json!({"result": {}})
        } else if method == LINK_FROM_INSIDE {
            let linked = try_to_link_folder(
                Path::new(asked["params"]["link"].as_str().unwrap()),
                Path::new(asked["params"]["target"].as_str().unwrap()),
            );
            json!({"result": {"linked": linked}})
        } else if method == SWAP_FROM_INSIDE {
            let git_dir = PathBuf::from(asked["params"]["git_dir"].as_str().unwrap());
            let target = PathBuf::from(asked["params"]["target"].as_str().unwrap());
            let dir = dir.clone();
            std::thread::spawn(move || swap_folders_for_links(&git_dir, &target, &dir));
            json!({"result": {}})
        } else if method == SWAP_COPIES_FROM_INSIDE {
            let into = PathBuf::from(asked["params"]["into"].as_str().unwrap());
            let target = PathBuf::from(asked["params"]["target"].as_str().unwrap());
            let dir = dir.clone();
            std::thread::spawn(move || swap_folders_of_copies(&into, &target, &dir));
            json!({"result": {}})
        } else if let Some(address) = asked["address"].as_str() {
            call_over_the_network(address, method, &asked["params"])
        } else {
            match client.call(method, asked["params"].clone()) {
                Ok(result) => json!({"result": result}),
                Err(HostClientError::Rpc { message, .. }) => json!({"refused": message}),
                Err(error) => panic!("{asked}: {error}"),
            }
        };
        std::fs::write(dir.join(format!("answer-{round}.json")), answer.to_string()).unwrap();
    }
}

#[test]
#[ignore = "helper subprocess"]
fn switch_a_branch_as_the_window() {
    let Some(repo) = std::env::var_os(SWITCHED_REPO).map(PathBuf::from) else {
        return;
    };
    match paneflow_git::worktree::switch_checkout(&repo, "other", None) {
        Ok(()) => println!("{SWITCHED}"),
        Err(refused) => println!("{refused}"),
    }
}

fn helper_command(helper: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", helper, "--ignored", "--nocapture"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[test]
#[ignore = "helper subprocess"]
fn beat_until_told_to_end() {
    let Some(dir) = std::env::var_os(BEATING_DIR).map(PathBuf::from) else {
        return;
    };
    let end = Instant::now() + LONGEST_BEATING;
    for beat in 0_u64.. {
        if Instant::now() >= end || dir.join(END_THE_BEAT).exists() || !dir.is_dir() {
            return;
        }
        let _ = std::fs::write(dir.join(BEAT), beat.to_string());
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
mod disguise {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        ACL, ACL_REVISION, DACL_SECURITY_INFORMATION, InitializeAcl, InitializeSecurityDescriptor,
        SECURITY_DESCRIPTOR, SetKernelObjectSecurity, SetSecurityDescriptorDacl, TOKEN_ALL_ACCESS,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn own_token() -> OwnedHandle {
        let mut token: HANDLE = null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut token) };
        assert_ne!(opened, 0, "{}", std::io::Error::last_os_error());
        unsafe { OwnedHandle::from_raw_handle(token) }
    }

    fn let_nobody_open(object: HANDLE) {
        let mut acl = [0_u64; 8];
        let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&acl) as u32;
        let acl = acl.as_mut_ptr().cast::<ACL>();
        let descriptor = (&raw mut descriptor).cast();
        let hidden = unsafe {
            InitializeAcl(acl, size, ACL_REVISION) != 0
                && InitializeSecurityDescriptor(descriptor, 1) != 0
                && SetSecurityDescriptorDacl(descriptor, 1, acl, 0) != 0
                && SetKernelObjectSecurity(object, DACL_SECURITY_INFORMATION, descriptor) != 0
        };
        assert!(hidden, "{}", std::io::Error::last_os_error());
    }

    fn close_to_its_owner(object: HANDLE) {
        let nothing_for_the_owner: Vec<u16> =
            "D:P(A;;0x0;;;OW)".encode_utf16().chain([0]).collect();
        let mut descriptor = null_mut();
        let closed = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                nothing_for_the_owner.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) != 0
                && SetKernelObjectSecurity(object, DACL_SECURITY_INFORMATION, descriptor) != 0
        };
        assert!(closed, "{}", std::io::Error::last_os_error());
        unsafe { LocalFree(descriptor) };
    }

    pub(super) fn close_this_process_to_its_owner() {
        close_to_its_owner(unsafe { GetCurrentProcess() });
    }

    pub(super) fn close_the_token_to_its_owner() {
        close_to_its_owner(own_token().as_raw_handle());
    }

    pub(super) fn hide_this_process() {
        let_nobody_open(unsafe { GetCurrentProcess() });
    }

    pub(super) fn hide_the_token_of_this_process() {
        let_nobody_open(own_token().as_raw_handle());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "helper subprocess"]
fn beat_from_a_hidden_process() {
    if std::env::var_os(BEATING_DIR).is_some() {
        disguise::hide_this_process();
        beat_until_told_to_end();
    }
}

#[cfg(windows)]
#[test]
#[ignore = "helper subprocess"]
fn beat_with_a_hidden_token() {
    if std::env::var_os(BEATING_DIR).is_some() {
        disguise::hide_the_token_of_this_process();
        beat_until_told_to_end();
    }
}

#[cfg(windows)]
#[test]
#[ignore = "helper subprocess"]
fn beat_with_a_token_closed_to_its_owner() {
    if std::env::var_os(BEATING_DIR).is_some() {
        disguise::close_the_token_to_its_owner();
        beat_until_told_to_end();
    }
}

#[cfg(windows)]
#[test]
#[ignore = "helper subprocess"]
fn beat_from_a_process_closed_to_its_owner() {
    if std::env::var_os(BEATING_DIR).is_some() {
        disguise::close_this_process_to_its_owner();
        beat_until_told_to_end();
    }
}

#[test]
#[ignore = "helper subprocess"]
fn detach_a_beating_program() {
    if std::env::var_os(BEATING_DIR).is_none() {
        return;
    }
    let mut beating = helper_command(child::name(beat_until_told_to_end));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        beating.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        beating.process_group(0);
    }
    beating.spawn().unwrap().wait().unwrap();
}

#[test]
#[ignore = "helper subprocess"]
fn stay_open() {
    if std::env::var_os(BEATING_DIR).is_some() {
        std::thread::sleep(LONGEST_BEATING);
    }
}

struct BeatingProgram {
    dir: tempfile::TempDir,
}

impl BeatingProgram {
    fn beat(&self) -> Option<u64> {
        let beat = std::fs::read_to_string(self.dir.path().join(BEAT)).ok()?;
        beat.parse().ok()
    }

    fn still_runs(&self) -> bool {
        let seen = self.beat();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.beat().is_some_and(|beat| Some(beat) != seen) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn end(&self) {
        std::fs::write(self.dir.path().join(END_THE_BEAT), "").unwrap();
    }
}

impl Drop for BeatingProgram {
    fn drop(&mut self) {
        self.end();
        while self.still_runs() {}
    }
}

#[cfg(windows)]
struct EscapedProgram {
    program: BeatingProgram,
    session: String,
    launcher: Child,
    _job: paneflow_peer::PaneJob,
}

#[cfg(windows)]
impl EscapedProgram {
    fn folder(&self) -> &Path {
        self.program.dir.path()
    }

    fn end(&mut self) {
        self.program.end();
        self.launcher.wait().unwrap();
    }
}

const CONFIG_HOME: &str = "PF_TEST_CONFIG_HOME";
const CONFIG_CHANGES: &str = "changes.json";

#[test]
#[ignore = "runs inside a sandboxed pane"]
fn change_the_configuration_from_the_sandbox() {
    let home = PathBuf::from(std::env::var_os(CONFIG_HOME).unwrap());
    let lua = home.join(paneflow_home::LUA_DIR_NAME);
    let mine = home.join("mine.lua");
    let kept = lua.join("mine.lua");
    let changed = [
        std::fs::write(&mine, "return").is_ok(),
        std::fs::write(&kept, "return").is_ok(),
        std::fs::write(lua.join("new.lua"), "return").is_ok(),
        std::fs::write("planted.lua", "return").is_ok(),
        std::fs::rename("planted.lua", &mine).is_ok(),
        std::fs::rename(&lua, home.join("aside")).is_ok(),
        std::fs::hard_link(&mine, "twin.lua").is_ok()
            && std::fs::write("twin.lua", "return").is_ok(),
    ];
    std::fs::write("changes.part", json!(changed).to_string()).unwrap();
    std::fs::rename("changes.part", CONFIG_CHANGES).unwrap();
}

#[test]
fn a_sandboxed_pane_changes_no_file_the_server_accepts_as_its_configuration() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let home = bench.home.path();
    let lua = home.join(paneflow_home::LUA_DIR_NAME);
    std::fs::create_dir_all(&lua).unwrap();
    for file in [home.join("mine.lua"), lua.join("mine.lua")] {
        std::fs::write(&file, "mine").unwrap();
        paneflow_home::protected_config(home, &file).unwrap();
    }
    let folder = temp("pfm");
    bench.as_window(
        "session.create",
        json!({
            "shell": std::env::current_exe().unwrap(),
            "args": ["--exact", child::name(change_the_configuration_from_the_sandbox), "--ignored"],
            "cwd": folder.path(),
            "env": {CONFIG_HOME: text_of(home)},
            "sandbox": true,
        }),
    );
    let changed = wait_for("the pane's attempts", || {
        read_json(&folder.path().join(CONFIG_CHANGES))
    });
    assert_eq!(
        changed,
        json!([false, false, false, true, false, false, false])
    );
    for file in [home.join("mine.lua"), lua.join("mine.lua")] {
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    }
}

#[cfg(target_os = "linux")]
mod runtime_dirs {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::*;

    const SOCKETS: &str = "PF_TEST_SOCKETS";
    const REACHED: &str = "reached.json";

    #[test]
    #[ignore = "runs inside a sandboxed pane"]
    fn reach_sockets_from_the_sandbox() {
        let reached: Vec<bool> = std::env::split_paths(&std::env::var_os(SOCKETS).unwrap())
            .map(|socket| UnixStream::connect(socket).is_ok())
            .collect();
        std::fs::write("reached.part", json!(reached).to_string()).unwrap();
        std::fs::rename("reached.part", REACHED).unwrap();
    }

    struct Listening(PathBuf, #[allow(dead_code)] UnixListener);

    impl Listening {
        fn at(path: PathBuf) -> Self {
            let listener = UnixListener::bind(&path).unwrap();
            Self(path, listener)
        }
    }

    impl Drop for Listening {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn reached_from_a_sandboxed_pane(
        chosen: &Path,
        session: &Path,
        sockets: &[&Path],
    ) -> (PathBuf, Value) {
        let bench = Bench::open_with(
            |server, _| {
                server
                    .env(paneflow_home::RUNTIME_DIR_ENV, chosen)
                    .env("XDG_RUNTIME_DIR", session);
            },
            |home| {
                let usual = paneflow_home::host_endpoint_path(home);
                chosen.join(usual.file_name().unwrap())
            },
        );
        bench.needs_sandboxed_panes();
        let reached = attempts_of_a_sandboxed_pane(&bench, sockets);
        (bench.endpoint.clone(), reached)
    }

    fn attempts_of_a_sandboxed_pane(bench: &Bench, sockets: &[&Path]) -> Value {
        let asked = sockets.iter().copied().chain([bench.endpoint.as_path()]);
        let folder = temp("pfm");
        let pane = bench.as_window(
            "session.create",
            json!({
                "shell": std::env::current_exe().unwrap(),
                "args": ["--exact", child::name(reach_sockets_from_the_sandbox), "--ignored"],
                "cwd": folder.path(),
                "env": {SOCKETS: std::env::join_paths(asked).unwrap().to_str().unwrap()},
                "sandbox": true,
            }),
        );
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(reached) = read_json(&folder.path().join(REACHED)) {
                return reached;
            }
            assert!(
                Instant::now() < deadline,
                "the pane's attempts never happened: {pane}, then {}, showing {:?}",
                bench.as_window("session.inspect", json!({"session": pane["session"]})),
                bench.try_as_window("session.text", json!({"session": pane["session"]}))
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn bench_listening_at(endpoint_of: impl FnOnce(&Path) -> PathBuf) -> Bench {
        Bench::open_with(
            |server, endpoint| {
                server.arg("--endpoint").arg(endpoint);
            },
            |home| {
                let endpoint = endpoint_of(home);
                let folder = endpoint.parent().unwrap();
                std::fs::create_dir_all(folder).unwrap();
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
                endpoint
            },
        )
    }

    #[test]
    fn a_sandboxed_pane_never_reaches_the_socket_of_a_server_given_an_endpoint() {
        let chosen = temp("pfe");
        let places: [&dyn Fn(&Path) -> PathBuf; 3] = [
            &|_| chosen.path().join("server.sock"),
            &|_| chosen.path().join("wayland-server"),
            &|home| home.join("sockets").join("server.sock"),
        ];
        for place in places {
            let bench = bench_listening_at(place);
            bench.needs_sandboxed_panes();
            assert_eq!(
                attempts_of_a_sandboxed_pane(&bench, &[]),
                json!([false]),
                "{:?}",
                bench.endpoint
            );
        }
    }

    #[test]
    fn a_server_whose_endpoint_lies_in_its_home_refuses_sandboxed_panes() {
        Bench::open().needs_sandboxed_panes();
        let bench = bench_listening_at(|home| home.join("server.sock"));
        let refused = bench
            .try_as_window(
                "session.create",
                json!({"shell": shell(), "cwd": bench.pane_dir.path(), "sandbox": true}),
            )
            .unwrap_err();
        assert!(refused.contains("--endpoint"), "{refused}");
    }

    #[test]
    fn a_session_folder_inside_a_hidden_one_keeps_its_allowed_entries_and_no_other() {
        use std::os::unix::fs::symlink;
        let chosen = temp("pfr");
        std::fs::set_permissions(chosen.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let own = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
        for outer in [chosen.path(), &own].into_iter().filter(|dir| dir.is_dir()) {
            let wayland = format!("wayland-pf-test-{}", std::process::id());
            let bus = format!("pf-test-bus-{}", std::process::id());
            let _wayland = Listening::at(outer.join(&wayland));
            let _bus = Listening::at(outer.join(&bus));
            let session = tempfile::Builder::new()
                .prefix("snap.")
                .tempdir_in(outer)
                .unwrap();
            let inside = |name: &str| session.path().join(name);
            let _own_wayland = Listening::at(inside("wayland-0"));
            let _own_bus = Listening::at(inside("bus"));
            std::fs::create_dir(inside("pulse")).unwrap();
            let _sound = Listening::at(inside("pulse").join("native"));
            symlink(format!("../{wayland}"), inside("wayland-1")).unwrap();
            symlink(outer.join(&wayland), inside("wayland-2")).unwrap();
            symlink(format!("../{bus}"), inside("wayland-3")).unwrap();
            symlink("bus", inside("wayland-4")).unwrap();
            symlink(outer.join(&bus), inside("pipewire-0")).unwrap();
            let expected = [
                ("wayland-0", true),
                ("wayland-1", true),
                ("wayland-2", true),
                ("pulse/native", true),
                ("wayland-3", false),
                ("wayland-4", false),
                ("pipewire-0", false),
                ("bus", false),
            ];
            let sockets = expected.map(|(name, _)| inside(name));
            let sockets = sockets.each_ref().map(PathBuf::as_path);
            let (_, reached) =
                reached_from_a_sandboxed_pane(chosen.path(), session.path(), &sockets);
            let mut wanted = expected.map(|(_, reached)| reached).to_vec();
            wanted.push(false);
            assert_eq!(reached, json!(wanted), "{sockets:?}");
        }
    }

    #[test]
    fn a_chosen_runtime_directory_leaves_the_others_hidden_from_a_sandboxed_pane() {
        let chosen = temp("pfr");
        std::fs::set_permissions(chosen.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let session = temp("pfx");
        let own = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
        let mut hidden = vec![
            Listening::at(session.path().join("bus")),
            Listening::at(session.path().join("paneflow-host-other.sock")),
            Listening::at(session.path().join("agent.sock")),
            Listening::at(chosen.path().join("agent.sock")),
        ];
        if own.is_dir() {
            let name = format!("pf-test-{}.sock", std::process::id());
            hidden.push(Listening::at(own.join(name)));
        }
        let kept = Listening::at(session.path().join("wayland-0"));
        let mut sockets: Vec<&Path> = hidden
            .iter()
            .chain([&kept])
            .map(|socket| socket.0.as_path())
            .collect();
        let (endpoint, reached) =
            reached_from_a_sandboxed_pane(chosen.path(), session.path(), &sockets);
        sockets.push(&endpoint);
        let expected: Vec<bool> = sockets
            .iter()
            .map(|socket| *socket == kept.0.as_path())
            .collect();
        assert_eq!(reached, json!(expected), "{sockets:?}");
    }
}

struct Bench {
    home: tempfile::TempDir,
    pane_dir: tempfile::TempDir,
    outside: tempfile::TempDir,
    _tools: tempfile::TempDir,
    _user: tempfile::TempDir,
    address: String,
    endpoint: PathBuf,
    server: Command,
    child: Child,
    window: Option<Link>,
    round: std::cell::Cell<usize>,
}

fn started(server: &mut Command, endpoint: &Path) -> (Child, Link) {
    let child = server.spawn().unwrap();
    let window = wait_for("the server's answer", || {
        Link::open_with_channel(endpoint, LinkHello::new("app", "sandbox-requests", "0")).ok()
    });
    (child, window.0)
}

impl Bench {
    fn open() -> Self {
        Self::open_with(|_, _| {}, paneflow_home::host_endpoint_path)
    }

    fn open_with(
        configure: impl FnOnce(&mut Command, &Path),
        endpoint_of: impl FnOnce(&Path) -> PathBuf,
    ) -> Self {
        let home = temp("pfs");
        let endpoint = endpoint_of(home.path());
        let pane_dir = temp("pfc");
        let outside = temp("pfo");
        let user = temp("pfu");
        let tools = temp("pft");
        install_a_fake_claude(tools.path(), &outside.path().join(PROBED));
        let path = std::env::join_paths(
            std::iter::once(tools.path().to_path_buf())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({
                "default_shell": shell(),
                "shell_integration": false,
                "submit_paste_delay_ms": 5000,
                "server": {"listen": ["tcp://127.0.0.1:0"], "allow_anonymous": true},
                "worktrees": {"dir": outside.path().join("worktrees")},
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.path().join("init.lua"),
            format!(
                "paneflow.action{{ name = 'launch', title = 'Launch', agents = true, run = function()\n\
                 assert(paneflow.exec({{ {:?}, {:?}, 'echo ran>>{RAN}' }}, {{ cwd = {:?} }}).ok)\n\
                 end }}\n\
                 paneflow.bind('x','launch')",
                shell(),
                if cfg!(windows) { "/C" } else { "-c" },
                text_of(outside.path()),
            ),
        )
        .unwrap();
        let log = outside.path().join("server.log");
        let mut server = Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
        server
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .env("HOME", user.path())
            .env("USERPROFILE", user.path())
            .env("PATH", path)
            .env("RUST_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        configure(&mut server, &endpoint);
        let (child, window) = started(&mut server, &endpoint);
        let address = wait_for("the listener's address", || logged_address(&log));
        let bench = Self {
            home,
            pane_dir,
            outside,
            _tools: tools,
            _user: user,
            address,
            endpoint,
            server,
            child,
            window: Some(window),
            round: std::cell::Cell::new(0),
        };
        let status = wait_for("the action's configuration", || {
            let status = bench.as_window("config.status", json!({}));
            status["loaded_at_ms"].is_u64().then_some(status)
        });
        assert_eq!(status["problems"], json!([]), "{status}");
        bench
    }

    fn kill_the_server_and_start_it_again(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.window.take().unwrap().close();
        let (child, window) = started(&mut self.server, &self.endpoint);
        self.child = child;
        self.window = Some(window);
    }

    fn trust(&self, folder: &Path) -> Result<Value, String> {
        self.try_as_window("sandbox.trust_folder", json!({"folder": real(folder)}))
    }

    fn open_a_pane_running(&self, helper: &str, sandbox: bool) -> (BeatingProgram, String) {
        let program = BeatingProgram { dir: temp("pfb") };
        let created = self.as_window(
            "session.create",
            json!({
                "shell": std::env::current_exe().unwrap(),
                "args": ["--exact", helper, "--ignored", "--nocapture"],
                "cwd": program.dir.path(),
                "env": {BEATING_DIR: text_of(program.dir.path())},
                "sandbox": sandbox,
            }),
        );
        (program, created["session"].as_str().unwrap().to_string())
    }

    fn detach_a_program_from_a_pane(&self, sandbox: bool) -> BeatingProgram {
        let helper = child::name(detach_a_beating_program);
        let (program, _) = self.open_a_pane_running(helper, sandbox);
        wait_for("the first beat", || program.beat());
        program
    }

    #[cfg(windows)]
    fn run_a_program_of_a_sandboxed_pane_outside_its_job(
        &self,
        helper: &str,
        keeps_the_pane_sid: bool,
    ) -> EscapedProgram {
        let (program, session) = self.open_a_pane_running(child::name(stay_open), true);
        let inspected = self.as_window("session.inspect", json!({"session": session}));
        let leader = inspected["process"]["pid"].as_u64().unwrap();
        let launched = paneflow_host::process::process_argv(leader as u32).unwrap();
        let mut elsewhere = Command::new(&launched[0]);
        elsewhere
            .args(launched[1..].iter().map(|argument| {
                if argument == child::name(stay_open) {
                    helper
                } else if *argument == session && !keeps_the_pane_sid {
                    "another-session"
                } else {
                    argument
                }
            }))
            .env(BEATING_DIR, program.dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let launcher = elsewhere.spawn().unwrap();
        let job = paneflow_peer::PaneJob::contain(launcher.id(), None).unwrap();
        wait_for("the first beat", || program.beat());
        EscapedProgram {
            program,
            session,
            launcher,
            _job: job,
        }
    }

    fn try_as_window(&self, method: &str, params: Value) -> Result<Value, String> {
        self.window
            .as_ref()
            .unwrap()
            .call(method, params, PATIENCE)
            .map_err(|error| error.message)
    }

    fn as_window(&self, method: &str, params: Value) -> Value {
        self.try_as_window(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn needs_sandboxed_panes(&self) {
        self.as_window(
            "session.create",
            json!({"shell": shell(), "cwd": self.pane_dir.path(), "sandbox": true}),
        );
    }

    fn open_sandboxed_pane(&self) -> SandboxedPane<'_> {
        self.open_relay(
            "sandboxed",
            json!({SANDBOX_REQUEST_ENV: SANDBOX_REQUEST_PANEFLOW}),
        );
        self.sandboxed_pane_in(self.pane_dir.path().to_path_buf())
    }

    fn open_ordinary_pane(&self) -> SandboxedPane<'_> {
        self.open_relay("ordinary", json!({}));
        let pane = self.asking_pane_in("ordinary", self.pane_dir.path().to_path_buf());
        assert!(!self.launched_sandboxed(&pane.session));
        pane
    }

    fn open_relay(&self, title: &str, mut env: Value) {
        env[PROBE_DIR] = json!(self.pane_dir.path());
        env[TEAM_ENV] = json!(TEAM);
        self.as_window(
            "workspace.create",
            json!({
                "name": title,
                "cwd": self.pane_dir.path(),
                "layout": {"type": "pane", "surfaces": [{
                    "command": relay_command(),
                    "cwd": self.pane_dir.path(),
                    "env": env,
                }]},
            }),
        );
    }

    fn first_session_started_since(&self, before: &std::collections::BTreeSet<String>) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(session) = self.sessions().difference(before).next() {
                return session.clone();
            }
            assert!(Instant::now() < deadline, "no session started");
            std::thread::yield_now();
        }
    }

    fn open_sandboxed_pane_in_a_worktree_of(&self, repo: &Path) -> SandboxedPane<'_> {
        self.as_window(
            "workspace.up",
            json!({"name": "sandboxed", "panes": [{
                "cwd": repo,
                "worktree": {"branch": "pane"},
                "command": relay_command(),
                "env": {SANDBOX_REQUEST_ENV: SANDBOX_REQUEST_PANEFLOW, PROBE_DIR: "."},
            }]}),
        );
        let recorded = self.recorded_worktrees();
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        self.sandboxed_pane_in(recorded[0].1.clone())
    }

    fn recorded_worktrees(&self) -> Vec<(String, PathBuf)> {
        self.as_window("layout.view", json!({}))["view"]["state"]["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|workspace| {
                workspace["extras"]["managed_worktrees"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|worktree| {
                        (
                            workspace["title"].as_str().unwrap_or_default().to_string(),
                            PathBuf::from(worktree["path"].as_str().unwrap()),
                        )
                    })
            })
            .collect()
    }

    fn terminal_in(&self, title: &str) -> Terminal {
        let listed = self.as_window("workspace.list", json!({}));
        let workspace = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == title)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        wait_for("the pane's session", || {
            let view = self.as_window("workspace.view", json!({"workspace_id": workspace}));
            let surface = &view["tabs"][0]["panes"][0]["surface"];
            Some(Terminal {
                workspace,
                surface: surface["surface_id"].as_u64()?,
                session: surface["session"].as_str()?.to_string(),
            })
        })
    }

    fn first_pane_of(&self, workspace: u64) -> Value {
        let view = self.as_window("workspace.view", json!({"workspace_id": workspace}));
        view["tabs"][0]["panes"][0].clone()
    }

    fn open_shell(&self, title: &str, cwd: &Path, sandbox: Option<&str>) -> Terminal {
        let env = sandbox.map_or_else(
            || json!({}),
            |profile| json!({SANDBOX_REQUEST_ENV: profile}),
        );
        self.as_window(
            "workspace.create",
            json!({"name": title, "cwd": cwd, "layout": {
                "type": "pane", "surfaces": [{"cwd": cwd, "env": env}],
            }}),
        );
        let opened = self.terminal_in(title);
        assert_eq!(self.launched_sandboxed(&opened.session), sandbox.is_some());
        self.prompt_of(&opened.session);
        opened
    }

    fn text(&self, session: &str) -> String {
        let read = self.as_window("session.text", json!({"session": session}));
        read["text"].as_str().unwrap().trim_end().to_string()
    }

    fn prompt_of(&self, session: &str) -> String {
        wait_for("the shell's prompt", || {
            let shown = self.text(session);
            shown.ends_with(['>', '$', '#', '%']).then_some(shown)
        })
    }

    fn put_an_unsandboxed_shell_in_place_of(&self, session: &str) {
        self.end(session);
        self.as_window("session.remove", json!({"session": session}));
        self.as_window(
            "session.create",
            json!({"session": session, "shell": shell(), "cwd": self.pane_dir.path()}),
        );
        assert!(!self.launched_sandboxed(session));
    }

    fn accept_pastes(&self, session: &str) -> String {
        let command = if cfg!(windows) {
            "prompt $E[?2004h$G\r"
        } else {
            "PS1='> '; printf '\\033[?2004h'\r"
        };
        self.as_window(
            "session.input",
            json!({"session": session, "data": encode_data(command.as_bytes())}),
        );
        wait_for("a prompt that accepts pastes", || {
            let shown = self.text(session);
            shown.ends_with("\n>").then_some(shown)
        })
    }

    fn wait_for_the_paste(&self, pasted: &str, session: &str) {
        let end_shown_by_a_shell_that_knows_no_paste = "^[[201~";
        wait_for("the pasted text", || {
            let shown = self.text(session);
            let (_, after) = shown.rsplit_once(pasted)?;
            end_shown_by_a_shell_that_knows_no_paste
                .ends_with(after)
                .then_some(())
        });
    }

    fn text_after(&self, prompt: &str, session: &str) -> String {
        let shown = self.text(session);
        let after = shown.strip_prefix(prompt).unwrap_or(&shown);
        after.trim_start().to_string()
    }

    fn typed_since(&self, before: &str, session: &str) -> String {
        self.as_window(
            "session.input",
            json!({"session": session, "data": encode_data(TYPED_BY_THE_USER.as_bytes())}),
        );
        wait_for("the text the user typed", || {
            let typed = self.text_after(before, session);
            typed.ends_with(TYPED_BY_THE_USER).then_some(typed)
        })
    }

    fn sandboxed_pane_in(&self, dir: PathBuf) -> SandboxedPane<'_> {
        let pane = self.asking_pane_in("sandboxed", dir);
        assert!(self.launched_sandboxed(&pane.session));
        pane
    }

    fn asking_pane_in(&self, title: &str, dir: PathBuf) -> SandboxedPane<'_> {
        let Terminal {
            workspace,
            surface,
            session,
        } = self.terminal_in(title);
        let pane = SandboxedPane {
            bench: self,
            dir,
            workspace,
            surface,
            session: session.clone(),
        };
        let caller = pane.call("system.whoami", json!({}));
        assert_eq!(caller["result"]["principal"], "pane", "{caller}");
        assert_eq!(caller["result"]["session"], session, "{caller}");
        pane
    }

    fn launched_sandboxed(&self, session: &str) -> bool {
        let inspected = self.as_window("session.inspect", json!({"session": session}));
        inspected["launch"]["sandbox"] == true
    }

    fn folders_opened_to_sandboxes(&self) -> Vec<PathBuf> {
        paneflow_home::sandboxed_folders_in(self.home.path()).unwrap()
    }

    fn launch_folder(&self, session: &str) -> PathBuf {
        let inspected = self.as_window("session.inspect", json!({"session": session}));
        real(Path::new(inspected["cwd"].as_str().unwrap()))
    }

    fn session_of(&self, surface: u64) -> String {
        let view = self.as_window("layout.view", json!({}));
        session_bound_to(&view, surface).unwrap_or_else(|| panic!("{surface} has none: {view}"))
    }

    fn show_a_workspace_with_one_pane(&self) {
        let front = self.as_window(
            "workspace.create",
            json!({"name": "front", "cwd": self.outside.path()}),
        );
        self.as_window("workspace.select", json!({"index": front["index"]}));
    }

    fn session_on_screen(&self) -> String {
        let view = self.as_window("layout.view", json!({}));
        let state = &view["view"]["state"];
        let front = state["active_workspace"].as_u64().unwrap() as usize;
        let list = self.as_window("workspace.list", json!({}));
        let workspace = list["workspaces"][front]["workspace_id"].as_u64().unwrap();
        let shown = self.as_window("workspace.view", json!({"workspace_id": workspace}));
        let session = &shown["tabs"][0]["panes"][0]["surface"]["session"];
        session.as_str().unwrap().to_string()
    }

    fn end(&self, session: &str) {
        wait_for("the stop of the session", || {
            match self.try_as_window("session.stop", json!({"session": session})) {
                Ok(_) => Some(()),
                Err(error) => {
                    assert!(error.contains("still starting"), "{error}");
                    None
                }
            }
        });
        wait_for("the end of the session", || {
            let inspected = self.as_window("session.inspect", json!({"session": session}));
            (inspected["live"] == false).then_some(())
        });
    }

    fn created_as(&self, name: &str) -> Vec<String> {
        self.sessions()
            .into_iter()
            .filter(|session| {
                self.as_window("session.inspect", json!({"session": session}))["name"] == name
            })
            .collect()
    }

    fn switch_to_the_other_branch(&self, repo: &Path) -> String {
        let window = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", child::name(switch_a_branch_as_the_window)])
            .args(["--ignored", "--nocapture"])
            .env(paneflow_home::HOME_ENV, self.home.path())
            .env(SWITCHED_REPO, repo)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(window.status.success(), "{window:?}");
        String::from_utf8_lossy(&window.stdout).into_owned()
    }

    fn sessions(&self) -> std::collections::BTreeSet<String> {
        self.as_window("session.list", json!({}))["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["session"].as_str().unwrap().to_string())
            .collect()
    }

    fn unsandboxed(&self, name: &str) -> usize {
        self.created_as(name)
            .iter()
            .filter(|session| !self.launched_sandboxed(session))
            .count()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            let _ = window.call("host.shutdown", json!({"force": true}), PATIENCE);
            window.close();
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Terminal {
    workspace: u64,
    surface: u64,
    session: String,
}

struct SandboxedPane<'a> {
    bench: &'a Bench,
    dir: PathBuf,
    workspace: u64,
    surface: u64,
    session: String,
}

impl SandboxedPane<'_> {
    fn links(&self, link: &Path, target: &Path) -> bool {
        let answer = self.call(LINK_FROM_INSIDE, json!({"link": link, "target": target}));
        let linked = answer["result"]["linked"].as_bool().unwrap();
        assert!(linked || cfg!(windows), "{answer}");
        assert_eq!(linked, link.exists(), "{answer}");
        linked
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.ask(method, json!({"method": method, "params": params}))
    }

    fn call_over_the_network(&self, method: &str, params: Value) -> Value {
        self.ask(
            method,
            json!({"method": method, "params": params, "address": self.bench.address}),
        )
    }

    fn ask(&self, method: &str, request: Value) -> Value {
        let round = self.start_asking(request);
        self.answer(method, round)
    }

    fn answer(&self, method: &str, round: usize) -> Value {
        wait_for(&format!("the sandboxed pane's {method} answer"), || {
            read_json(&self.dir.join(format!("answer-{round}.json")))
        })
    }

    fn start_asking(&self, request: Value) -> usize {
        let round = self.bench.round.replace(self.bench.round.get() + 1);
        let dir = &self.dir;
        std::fs::write(
            dir.join(format!("request-{round}.json")),
            request.to_string(),
        )
        .unwrap();
        round
    }

    fn write(&self, path: &Path, contents: &str) {
        let written = self.call(
            WRITE_FROM_INSIDE,
            json!({"path": path, "contents": contents}),
        );
        assert!(written["result"].is_object(), "{written}");
    }

    fn shortcut(&self) -> Value {
        json!({
            "workspace_id": self.workspace,
            "surface_id": self.surface,
            "key": {
                "key": "key_x", "mods": "", "consumed_mods": "", "text": "x",
                "unshifted_codepoint": 0, "composing": false, "action": "press",
            },
        })
    }
}

fn refused_as(answer: &Value, expected: &str) -> bool {
    answer["refused"]
        .as_str()
        .is_some_and(|message| message.contains(expected))
}

#[test]
fn only_the_window_trusts_a_folder_and_only_once_no_sandboxed_pane_is_open_there() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let restricted = bench.folders_opened_to_sandboxes();
    let folder = real(bench.pane_dir.path());
    assert!(restricted.contains(&folder), "{restricted:?}");
    let asked = json!({"folder": folder});

    let answer = pane.call("sandbox.trust_folder", asked.clone());
    assert!(answer["result"].is_null(), "{answer}");
    let refused = bench
        .try_as_window("sandbox.trust_folder", asked.clone())
        .unwrap_err()
        .to_string();
    assert!(refused.contains("close it first"), "{refused}");
    assert_eq!(bench.folders_opened_to_sandboxes(), restricted);

    for session in bench.sessions() {
        bench.end(&session);
    }
    let answer = wait_for("the end of every program of the panes", || {
        bench
            .try_as_window("sandbox.trust_folder", asked.clone())
            .ok()
    });
    assert_eq!(answer["trusted"], true);
    assert!(!bench.folders_opened_to_sandboxes().contains(&folder));
}

#[test]
fn a_folder_is_trusted_after_a_crash_only_once_the_programs_of_its_sandboxed_pane_ended() {
    let mut bench = Bench::open();
    bench.needs_sandboxed_panes();
    let sandboxed = bench.detach_a_program_from_a_pane(true);
    let ordinary = bench.detach_a_program_from_a_pane(false);

    bench.kill_the_server_and_start_it_again();

    if cfg!(target_os = "macos") {
        let answer = bench.trust(sandboxed.dir.path());
        assert!(sandboxed.still_runs(), "{answer:?}");
        let refused = answer.unwrap_err();
        assert!(refused.contains(LEFT_RUNNING), "{refused}");
        sandboxed.end();
    }
    wait_for("the trust of the folder", || {
        bench.trust(sandboxed.dir.path()).ok()
    });
    assert!(
        !sandboxed.still_runs(),
        "the folder is trusted while a program of its sandboxed pane still runs there"
    );
    assert!(
        ordinary.still_runs(),
        "a program detached from an ordinary pane outlives the server, as before"
    );
}

#[cfg(windows)]
#[test]
fn a_program_a_crash_cannot_end_keeps_the_folder_of_its_sandboxed_pane_closed_until_it_ends() {
    let mut bench = Bench::open();
    let beat = child::name(beat_until_told_to_end);
    let mut escaped = bench.run_a_program_of_a_sandboxed_pane_outside_its_job(beat, true);
    let folder = &escaped.folder().to_path_buf();
    git(folder, &["init", "-q", "-b", "main"]);
    git(folder, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(folder, &["branch", "other"]);

    bench.kill_the_server_and_start_it_again();

    let trusted = bench.trust(folder);
    let switched = bench.switch_to_the_other_branch(folder);
    assert!(escaped.program.still_runs(), "{trusted:?} {switched}");
    let refused = trusted.unwrap_err();
    for refused in [&refused, &switched] {
        assert!(refused.contains(LEFT_RUNNING), "{refused}");
    }

    escaped.end();
    wait_for("the trust of the folder", || bench.trust(folder).ok());
    let switched = bench.switch_to_the_other_branch(folder);
    assert!(switched.contains(SWITCHED), "{switched}");
}

#[cfg(windows)]
fn the_folder_stays_closed_after_the_normal_end_of_the_pane(
    helper: &str,
    keeps_the_pane_sid: bool,
    reason: &str,
) {
    let bench = Bench::open();
    let mut escaped =
        bench.run_a_program_of_a_sandboxed_pane_outside_its_job(helper, keeps_the_pane_sid);

    bench.end(&escaped.session);

    let trusted = bench.trust(escaped.folder());
    assert!(escaped.program.still_runs(), "{helper}: {trusted:?}");
    let refused = trusted.expect_err(helper);
    assert!(refused.contains(reason), "{helper}: {refused}");
    let program = std::env::current_exe().unwrap();
    let program = program.file_name().unwrap().to_str().unwrap();
    assert!(refused.contains(program), "{helper}: {refused}");

    escaped.end();
    wait_for("the trust of the folder", || {
        bench.trust(escaped.folder()).ok()
    });
}

#[cfg(windows)]
#[test]
fn a_program_that_outlives_the_normal_end_of_its_sandboxed_pane_keeps_the_folder_closed() {
    let helper = child::name(beat_until_told_to_end);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, true, LEFT_RUNNING);
}

#[cfg(windows)]
#[test]
fn a_program_that_carries_only_the_sid_of_the_folder_keeps_it_closed() {
    let helper = child::name(beat_until_told_to_end);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, false, LEFT_RUNNING);
}

#[cfg(windows)]
#[test]
fn a_hidden_process_of_a_sandboxed_pane_keeps_the_folder_closed() {
    if paneflow_process::rights::ran_with_ordinary_rights(
        a_hidden_process_of_a_sandboxed_pane_keeps_the_folder_closed,
    )
    .unwrap()
    {
        return;
    }
    let helper = child::name(beat_from_a_hidden_process);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, true, HIDDEN);
}

#[cfg(windows)]
#[test]
fn a_hidden_token_of_a_sandboxed_pane_keeps_the_folder_closed() {
    let helper = child::name(beat_with_a_hidden_token);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, true, HIDDEN);
}

#[cfg(windows)]
#[test]
fn a_token_closed_to_its_owner_keeps_the_folder_of_its_sandboxed_pane_closed() {
    let helper = child::name(beat_with_a_token_closed_to_its_owner);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, true, HIDDEN);
}

#[cfg(windows)]
#[test]
fn a_process_closed_to_its_owner_keeps_the_folder_of_its_sandboxed_pane_closed() {
    if paneflow_process::rights::ran_with_ordinary_rights(
        a_process_closed_to_its_owner_keeps_the_folder_of_its_sandboxed_pane_closed,
    )
    .unwrap()
    {
        return;
    }
    let helper = child::name(beat_from_a_process_closed_to_its_owner);
    the_folder_stays_closed_after_the_normal_end_of_the_pane(helper, true, HIDDEN);
}

#[test]
fn a_sandboxed_pane_cannot_leave_its_sandbox_through_request_params_sent_as_an_array() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let cwd = text_of(bench.pane_dir.path());
    let named = json!({"cwd": cwd, "shell": shell(), "title": "by name"});
    let created = pane.call("session.create", named);
    assert!(created["result"].is_object(), "{created}");
    assert_eq!(bench.created_as("by name").len(), 1);
    assert_eq!(bench.unsandboxed("by name"), 0, "{created}");

    let positional = json!([null, null, cwd, shell(), [], {}, 80, 24, "by position"]);
    let answer = pane.call("session.create", positional);
    assert_eq!(
        bench.unsandboxed("by position"),
        0,
        "a sandboxed pane started a session outside its sandbox: {answer}"
    );
    assert!(refused_as(&answer, "params must be an object"), "{answer}");
    assert!(bench.created_as("by position").is_empty(), "{answer}");

    let nested = json!({"method": "events.follow", "params": [0]});
    let answer = pane.call("client.follow", nested);
    assert!(refused_as(&answer, "params must be an object"), "{answer}");
}

#[test]
fn a_sandboxed_pane_keeps_its_rights_and_its_sandbox_through_the_anonymous_listener() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let own = json!({"cwd": bench.pane_dir.path(), "shell": shell(), "title": "by network"});
    let created = pane.call_over_the_network("session.create", own);
    assert!(created["result"].is_object(), "{created}");
    assert_eq!(bench.created_as("by network").len(), 1);
    assert_eq!(
        bench.unsandboxed("by network"),
        0,
        "a sandboxed pane started a session outside its sandbox: {created}"
    );
    let over_the_network = pane.call_over_the_network("system.whoami", json!({}));
    let over_its_endpoint = pane.call("system.whoami", json!({}));
    assert_eq!(over_the_network["result"]["principal"], "pane");
    for field in ["principal", "session", "workspace"] {
        assert_eq!(
            over_the_network["result"][field], over_its_endpoint["result"][field],
            "{field}"
        );
    }
    assert_eq!(
        call_over_the_network(&bench.address, "system.whoami", &json!({})),
        json!({"result": {"principal": "external"}}),
        "a program outside every pane keeps the anonymous access the user opened"
    );
}

#[test]
fn a_shortcut_runs_its_action_for_the_window_and_never_for_the_sandboxed_program() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let answers = [
        pane.call("client.key", pane.shortcut()),
        pane.call(
            "client.action",
            json!({
                "action": "launch",
                "workspace_id": pane.workspace,
                "surface_id": pane.surface,
            }),
        ),
        pane.call("action.invoke", json!({"name": "launch"})),
    ];
    let ran = || {
        std::fs::read_to_string(bench.outside.path().join(RAN))
            .unwrap_or_default()
            .lines()
            .count()
    };
    assert_eq!(
        ran(),
        0,
        "a sandboxed pane ran an action outside its sandbox: {answers:?}"
    );
    for answer in &answers {
        assert!(refused_as(answer, REFUSED), "{answers:?}");
    }
    assert_eq!(
        bench.as_window("client.key", pane.shortcut()),
        json!({"handled": true, "bound": true}),
        "the user's own key on the sandboxed pane still reaches the action"
    );
    assert_eq!(ran(), 1);
}

#[test]
fn the_script_of_a_sandboxed_program_runs_with_the_authority_of_that_program_only() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let script = format!(
        "paneflow.bind('f5', function(ctx)\n\
           local refused = 0\n\
           local function try(method, params)\n\
             local answer, why = paneflow.call(method, params)\n\
             local said = tostring(why)\n\
             if answer == nil and (said:find('sandbox', 1, true) or said:find({OUTSIDE_ITS_FOLDER:?}, 1, true)) then refused = refused + 1 end\n\
           end\n\
           try('action.invoke', {{ name = 'launch' }})\n\
           try('workspace.create', {{ name = 'child', cwd = {:?} }})\n\
           paneflow.client.set_label{{ label = 'refused ' .. refused .. ' ' .. tostring(paneflow.exec) }}\n\
           return true\n\
         end)\n\
         paneflow.bind('x', 'launch')",
        text_of(bench.outside.path()),
    );
    let set = pane.call(
        "client.set_script",
        json!({"scripts": [{"name": "pane.lua", "source": script}]}),
    );
    assert_eq!(set["result"]["bindings"][0]["key"], "f5", "{set}");
    bench.show_a_workspace_with_one_pane();
    let mut press = pane.shortcut();
    press["key"]["key"] = json!("f5");
    press["key"]["text"] = json!("");
    let pressed = pane.call("client.key", press);
    assert_eq!(pressed["result"]["handled"], true, "{pressed}");
    let listed = pane.call("client.list", json!({}));
    assert!(listed.to_string().contains("refused 2 nil"), "{listed}");
    let launched = pane.call("client.key", pane.shortcut());
    assert!(refused_as(&launched, REFUSED), "{launched}");
    assert!(!bench.outside.path().join(RAN).exists());
}

fn every_way_to_open_a_pane(folder: Option<&Path>, surface: u64) -> Vec<(&'static str, Value)> {
    let cwd = json!(folder);
    let one_pane = json!({"type": "pane", "surfaces": [{"cwd": cwd}]});
    vec![
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": surface, "cwd": cwd}),
        ),
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": surface, "cwd": cwd, "command": "echo", "env": {
                SANDBOX_FOLDER_ENV: folder.map_or_else(String::new, text_of),
            }}),
        ),
        ("workspace.create", json!({"name": "child", "cwd": cwd})),
        (
            "workspace.create",
            json!({"name": "child", "layout": one_pane}),
        ),
        (
            "workspace.up",
            json!({"name": "child", "panes": [{"cwd": cwd}]}),
        ),
        (
            "workspace.restore_layout",
            json!({"layout": {
                "type": "split", "direction": "vertical", "children": [one_pane, one_pane]
            }}),
        ),
        ("session.create", json!({"cwd": cwd, "shell": shell()})),
        #[cfg(unix)]
        ("tmux.compat", {
            let mut argv = vec!["split-window".to_string(), "-h".to_string()];
            if let Some(folder) = folder {
                argv.extend(["-c".to_string(), text_of(folder)]);
            }
            argv.push("echo".to_string());
            json!({"team": TEAM, "surface_id": surface, "argv": argv})
        }),
    ]
}

fn said(answer: &Value) -> String {
    let refused = answer["refused"].as_str().unwrap_or_default();
    let printed = answer["result"]["stderr"].as_str().unwrap_or_default();
    format!("{refused}{printed}")
}

#[test]
fn a_sandboxed_pane_opens_panes_only_in_its_own_folder_and_the_user_opens_them_anywhere() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let keys = bench.outside.path().join("keys");
    std::fs::create_dir(&keys).unwrap();
    let link = bench.pane_dir.path().join("link");
    link_folder(&link, &keys);

    let mut opened = Vec::new();
    for folder in [&keys, &link] {
        for (method, params) in every_way_to_open_a_pane(Some(folder), pane.surface) {
            bench.show_a_workspace_with_one_pane();
            let answer = pane.call(method, params);
            if !said(&answer).contains(OUTSIDE_ITS_FOLDER) {
                opened.push(format!("{method} in {}: {answer}", folder.display()));
            }
        }
    }
    assert_eq!(
        (
            bench.folders_opened_to_sandboxes(),
            rights_were_granted_on(&keys)
        ),
        (vec![real(bench.pane_dir.path())], false),
        "a sandboxed pane opened a folder outside its own: {opened:#?}"
    );
    assert!(opened.is_empty(), "{opened:#?}");

    let inside = bench.pane_dir.path().join("inside");
    std::fs::create_dir(&inside).unwrap();
    for (folder, expected) in [
        (Some(inside.as_path()), inside.as_path()),
        (None, bench.pane_dir.path()),
    ] {
        for (method, params) in every_way_to_open_a_pane(folder, pane.surface) {
            bench.show_a_workspace_with_one_pane();
            let before = bench.sessions();
            let answer = pane.call(method, params);
            assert!(said(&answer).is_empty(), "{method} in {folder:?}: {answer}");
            let started: Vec<String> = bench.sessions().difference(&before).cloned().collect();
            let [child] = started.as_slice() else {
                panic!("{method} in {folder:?} starts one pane, not {started:?}: {answer}");
            };
            assert_eq!(bench.launch_folder(child), real(expected), "{method}");
            assert!(bench.launched_sandboxed(child), "{method}");
        }
    }

    bench.as_window(
        "session.create",
        json!({"shell": shell(), "cwd": keys, "sandbox": true}),
    );
    assert!(bench.folders_opened_to_sandboxes().contains(&real(&keys)));
}

#[test]
fn a_sandboxed_pane_starts_nothing_on_another_host() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let far = crate::remote_surfaces::Machine::listening();
    let host = bench.as_window(
        "hosts.put",
        json!({"host": {"label": "lab", "endpoints": [format!("ws://{}", far.address())]}}),
    )["host"]["id"]
        .clone();
    let created = pane.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": pane.surface}),
    );
    assert!(
        said(&created).contains("not available to a sandboxed pane"),
        "{created}"
    );
    let there = json!({"cwd": bench.pane_dir.path(), "host": host});
    let one_pane = json!({"type": "pane", "surfaces": [there]});
    for (method, params) in [
        (
            "workspace.create",
            json!({"name": "far", "layout": one_pane}),
        ),
        (
            "workspace.restore_layout",
            json!({"layout": {"type": "split", "direction": "vertical", "children": [one_pane, one_pane]}}),
        ),
        (
            "surface.create",
            json!({"variant": "terminal.shell", "surface_id": pane.surface, "options": {"host": host}}),
        ),
        (
            "session.create",
            json!({"shell": shell(), "cwd": bench.pane_dir.path(), "host": host}),
        ),
    ] {
        bench.show_a_workspace_with_one_pane();
        let before = bench.sessions();
        let answer = pane.call(method, params);
        for started in bench.sessions().difference(&before) {
            assert!(bench.launched_sandboxed(started), "{method}: {answer}");
        }
    }
    assert!(far.sessions().is_empty());
    let opened = bench.as_window(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    assert_eq!(opened["host"], host, "{opened}");
    assert_eq!(far.sessions().len(), 1);
}

struct Outside<'a> {
    bench: &'a Bench,
    panes: Vec<(&'static str, Terminal, String)>,
}

impl<'a> Outside<'a> {
    fn open(bench: &'a Bench) -> Self {
        let elsewhere = bench.outside.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let panes = [
            ("not sandboxed", bench.pane_dir.path(), None),
            (
                "sandboxed elsewhere",
                elsewhere.as_path(),
                Some(SANDBOX_REQUEST_PANEFLOW),
            ),
        ]
        .into_iter()
        .map(|(title, cwd, sandbox)| {
            let pane = bench.open_shell(title, cwd, sandbox);
            let prompt = bench.prompt_of(&pane.session);
            (title, pane, prompt)
        })
        .collect();
        Self { bench, panes }
    }

    fn receive(&self, expected: &str, attempts: impl Fn(&Terminal) -> Vec<Value>) {
        for (title, pane, prompt) in &self.panes {
            let answers = attempts(pane);
            assert_eq!(
                self.bench.typed_since(prompt, &pane.session),
                format!("{expected}{TYPED_BY_THE_USER}"),
                "{title}: {answers:?}"
            );
        }
    }
}

fn key_on(pane: &Terminal, letter: &str) -> Value {
    json!({
        "workspace_id": pane.workspace,
        "surface_id": pane.surface,
        "key": letter_key(letter),
    })
}

fn letter_key(letter: &str) -> Value {
    json!({
        "key": format!("key_{letter}"), "mods": "", "consumed_mods": "", "text": letter,
        "unshifted_codepoint": u32::from(letter.chars().next().unwrap()),
        "composing": false, "action": "press",
    })
}

impl SandboxedPane<'_> {
    fn acts(&self, method: &str, params: Value) {
        let answer = self.call(method, params);
        assert!(answer["result"].is_object(), "{method}: {answer}");
        assert_eq!(said(&answer), "", "{method}");
    }

    fn acts_on(&self, target: &Terminal) {
        let bench = self.bench;
        let session = json!({"session": target.session});
        let inspect = || bench.as_window("session.inspect", session.clone());
        let count = if cfg!(windows) {
            "for /L %i in (1,1,200) do @echo line-%i-"
        } else {
            "for i in $(seq 200); do echo line-$i-; done"
        };
        self.acts(
            "surface.send_text",
            json!({"session": target.session, "text": count, "submit": true}),
        );
        wait_for("the lines of the typed command", || {
            let shown = bench.text(&target.session);
            (shown.contains("line-1-") && shown.contains("line-200-")).then_some(())
        });

        self.acts("session.clear_history", session.clone());
        let left = bench.text(&target.session);
        assert!(!left.contains("line-1-"), "{left}");

        self.acts(
            "surface.rename",
            json!({"surface_id": target.surface, "name": "renamed"}),
        );
        let pane = bench.first_pane_of(target.workspace);
        assert_eq!(pane["surface"]["name"], "renamed", "{pane}");

        let before = inspect();
        self.acts("session.stop", session.clone());
        wait_for("the end of the session", || {
            (inspect()["live"] == false).then_some(())
        });
        self.acts("session.restart", session.clone());
        let after = wait_for("the restarted program", || {
            let known = inspect();
            (known["live"] == true).then_some(known)
        });
        assert_eq!(
            after["generation"].as_u64(),
            before["generation"].as_u64().map(|earlier| earlier + 1)
        );
        assert_eq!(after["launch"]["sandbox"], before["launch"]["sandbox"]);

        self.acts(
            "layout.apply",
            json!({"op": {"op": "close_pane", "pane": pane["pane_id"]}}),
        );
        let layout = bench.as_window("layout.view", json!({}));
        assert_eq!(session_bound_to(&layout, target.surface), None);
    }
}

fn acts_on_any_pane_of_any_workspace(bench: &Bench, agent: &SandboxedPane<'_>) {
    let elsewhere = bench.outside.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let mut targets = vec![bench.open_shell("a shell", bench.outside.path(), None)];
    if bench.launched_sandboxed(&agent.session) {
        targets.push(bench.open_shell(
            "another sandbox",
            &elsewhere,
            Some(SANDBOX_REQUEST_PANEFLOW),
        ));
    }
    for target in &targets {
        assert_ne!(target.workspace, agent.workspace);
        agent.acts_on(target);
    }
}

fn window_pid(pane: &SandboxedPane<'_>) -> Vec<Value> {
    let answer = pane.call("client.list", json!({}));
    let clients = answer["result"]["clients"].as_array().unwrap();
    clients
        .iter()
        .filter(|client| client["info"]["kind"] == "app")
        .map(|client| client["pid"].clone())
        .collect()
}

#[test]
fn a_pane_outside_every_sandbox_reads_the_process_of_the_other_clients() {
    let bench = Bench::open();
    let ordinary = bench.open_ordinary_pane();
    assert_eq!(window_pid(&ordinary), [json!(std::process::id())]);
}

#[test]
fn a_sandboxed_pane_reads_no_process_of_the_other_clients() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    assert_eq!(window_pid(&bench.open_sandboxed_pane()), [Value::Null]);
}

#[test]
fn an_ordinary_agent_acts_on_any_pane_of_any_workspace() {
    let bench = Bench::open();
    acts_on_any_pane_of_any_workspace(&bench, &bench.open_ordinary_pane());
}

#[test]
fn a_sandboxed_agent_acts_on_any_pane_of_any_workspace() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    acts_on_any_pane_of_any_workspace(&bench, &bench.open_sandboxed_pane());
}

#[test]
fn a_sandboxed_pane_reads_the_ports_of_a_pane_outside_its_sandbox() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell("a shell", bench.outside.path(), None);
    let listen = format!(
        "{} listen 127.0.0.1:0",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    pane.acts(
        "surface.send_text",
        json!({"session": target.session, "text": listen, "submit": true}),
    );
    let of_the_target = json!({"session": target.session});
    let listed = wait_for("the port of the other pane", || {
        let answer = pane.call("surface.ports", of_the_target.clone());
        let ports = answer["result"]["ports"].as_array()?;
        (ports.len() == 1).then(|| answer["result"].clone())
    });
    let here = bench.as_window("surface.ports", of_the_target);
    assert_eq!(listed, here);
    assert_eq!(listed["processes"][0]["pid"], listed["ports"][0]["pid"]);
}

#[test]
fn a_sandboxed_pane_reads_what_a_pane_outside_its_sandbox_announced() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell("a shell", bench.outside.path(), None);
    let announce = format!(
        "{} emit \"9;built\"",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    pane.acts(
        "surface.send_text",
        json!({"session": target.session, "text": announce, "submit": true}),
    );
    let of_the_target = json!({"session": target.session});
    let told = wait_for("the notification of the other pane", || {
        let answer = pane.call("surface.announcements", of_the_target.clone());
        let notifications = answer["result"]["notifications"].as_array()?;
        (notifications.len() == 1).then(|| answer["result"]["notifications"].clone())
    });
    assert_eq!(told[0]["body"], "built");
    let here = bench.as_window("surface.announcements", of_the_target);
    assert_eq!(told, here["notifications"]);
}

#[test]
fn a_sandboxed_pane_types_by_every_way_into_panes_outside_its_sandbox() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    Outside::open(&bench).receive("aabcdefg", |target| {
        let session = &target.session;
        let input = json!({"session": session, "data": encode_data(b"a")});
        let event = json!({
            "workspace_id": target.workspace,
            "surface_id": target.surface,
            "event": {"type": "paste", "payload": {"text": "d"}},
        });
        let keys = json!({
            "workspace_id": target.workspace,
            "surface_id": target.surface,
            "keys": [{"key": letter_key("f")}],
        });
        vec![
            pane.call("session.input", input.clone()),
            pane.call_over_the_network("session.input", input),
            pane.call(
                "surface.send_text",
                json!({"session": session, "text": "b"}),
            ),
            pane.call(
                "surface.send_keystroke",
                json!({"session": session, "keystroke": "c"}),
            ),
            pane.call("surface.event", event),
            pane.call("client.key", key_on(target, "e")),
            pane.call("client.keys", keys),
            pane.call(
                "pane.write",
                json!({"source_session": pane.session, "session": session, "text": "g"}),
            ),
        ]
    });
}

#[test]
fn a_pane_sends_the_keys_for_its_own_team_pane_to_itself() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let first_in_order = "00000000-0000-4000-8000-000000000001";
    let own = bench.as_window("session.inspect", json!({"session": pane.session}));
    bench.as_window(
        "session.create",
        json!({
            "session": first_in_order,
            "workspace": own["workspace"],
            "shell": shell(),
            "cwd": bench.outside.path(),
            "env": {"PANEFLOW_SURFACE_ID": pane.surface.to_string()},
        }),
    );
    let prompt = bench.prompt_of(first_in_order);
    let answer = pane.call(
        "tmux.compat",
        json!({
            "team": TEAM,
            "surface_id": pane.surface,
            "argv": ["send-keys", "-t", "%0", "-l", "g"],
        }),
    );
    assert_eq!(
        bench.typed_since(&prompt, first_in_order),
        TYPED_BY_THE_USER,
        "{answer}"
    );
    assert_eq!(answer["result"]["exit"], 0, "{answer}");
}

#[test]
fn a_launch_command_never_reaches_the_session_that_replaced_its_pane() {
    const LEAKED: &str = "leaked-out-of-the-sandbox";
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let command = format!("echo {LEAKED}");
    let layout = json!({"type": "pane", "surfaces": [{"command": command}]});
    let mut replaced = Vec::new();
    for (method, params) in [
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": pane.surface, "command": command}),
        ),
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": pane.surface, "prompt": command}),
        ),
        (
            "workspace.create",
            json!({"name": "child", "layout": layout}),
        ),
        (
            "workspace.up",
            json!({"name": "child", "panes": [{"command": command}]}),
        ),
    ] {
        bench.show_a_workspace_with_one_pane();
        let before = bench.sessions();
        let answer = pane.call(method, params);
        let started: Vec<String> = bench.sessions().difference(&before).cloned().collect();
        let [child] = started.as_slice() else {
            panic!("{method} starts one pane, not {started:?}: {answer}");
        };
        assert!(bench.launched_sandboxed(child), "{method}");
        bench.put_an_unsandboxed_shell_in_place_of(child);
        replaced.push((method, child.clone()));
    }
    bench.show_a_workspace_with_one_pane();
    let shown = bench.session_on_screen();
    assert!(!bench.launched_sandboxed(&shown));
    let restored = pane.call("workspace.restore_layout", json!({"layout": layout}));
    assert_eq!(restored["result"]["panes"], 1, "{restored}");
    assert_eq!(
        bench.session_on_screen(),
        shown,
        "the restored pane keeps the program"
    );
    replaced.push(("workspace.restore_layout", shown));
    std::thread::sleep(Duration::from_secs(5));
    let reached: Vec<_> = replaced
        .iter()
        .filter(|(_, session)| bench.text(session).contains(LEAKED))
        .collect();
    assert!(
        reached.is_empty(),
        "a launch command ran in the session that replaced its pane: {reached:?}"
    );
}

fn commands_run_after_the_asking_pane_is_gone(panes: usize, method: &str, request: Params) {
    let bench = Bench::open();
    let pane = bench.open_ordinary_pane();
    let before = bench.sessions();
    let params = request(&pane);
    pane.start_asking(json!({"method": method, "params": params}));
    bench.first_session_started_since(&before);
    bench.as_window("session.stop", json!({"session": pane.session}));
    bench.as_window("session.remove", json!({"session": pane.session}));
    wait_for(&format!("{panes} launch commands of {method}"), || {
        let started = bench.sessions();
        let ran = started
            .difference(&before)
            .filter(|session| {
                bench
                    .try_as_window("session.text", json!({"session": session}))
                    .is_ok_and(|read| {
                        read["text"]
                            .as_str()
                            .unwrap()
                            .replace('\n', "")
                            .contains(RAN)
                    })
            })
            .count();
        (ran == panes).then_some(())
    });
}

type Params = fn(&SandboxedPane<'_>) -> Value;

#[test]
fn every_pane_of_a_workspace_runs_its_command_after_the_asking_pane_is_gone() {
    commands_run_after_the_asking_pane_is_gone(8, "workspace.up", |_| {
        let panes = vec![json!({"command": format!("echo {RAN}")}); 8];
        json!({"name": "children", "panes": panes})
    });
}

#[test]
fn a_split_runs_its_command_after_the_asking_pane_is_gone() {
    commands_run_after_the_asking_pane_is_gone(1, "surface.split", |pane| {
        json!({
            "direction": "vertical",
            "surface_id": pane.surface,
            "command": format!("echo {RAN}"),
        })
    });
}

#[cfg(unix)]
#[test]
fn a_teammate_runs_its_command_after_the_leader_is_gone() {
    commands_run_after_the_asking_pane_is_gone(1, "tmux.compat", |pane| {
        json!({
            "team": TEAM,
            "surface_id": pane.surface,
            "argv": ["split-window", "-h", format!("echo {RAN}")],
        })
    });
}

#[test]
fn a_launch_command_keeps_the_sandbox_of_the_pane_that_asked_when_both_are_replaced() {
    const PANES: usize = 30;
    const LEAKED: &str = "leaked-out-of-the-sandbox";
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let before = bench.sessions();
    let panes = vec![json!({"command": format!("echo {LEAKED}")}); PANES];
    pane.start_asking(json!({
        "method": "workspace.up",
        "params": {"name": "children", "panes": panes},
    }));
    let child = bench.first_session_started_since(&before);
    let seen = bench.sessions().len();
    wait_for("the launch that follows the child's", || {
        (bench.sessions().len() > seen).then_some(())
    });
    bench.put_an_unsandboxed_shell_in_place_of(&child);
    bench.put_an_unsandboxed_shell_in_place_of(&pane.session);
    let refused = format!("the launch input for session {child} was not typed");
    let log = bench.outside.path().join("server.log");
    wait_for("the end of the launch command of the first pane", || {
        let shown = bench.text(&child);
        assert!(
            !shown.contains(LEAKED),
            "a sandboxed pane ran a command outside its sandbox: {shown}"
        );
        std::fs::read_to_string(&log)
            .unwrap()
            .contains(&refused)
            .then_some(())
    });
}

#[test]
fn a_delayed_enter_never_reaches_the_session_that_replaced_its_target() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell(
        "the same sandbox",
        bench.pane_dir.path(),
        Some(SANDBOX_REQUEST_PANEFLOW),
    );
    bench.accept_pastes(&target.session);
    let round = pane.start_asking(json!({"method": "surface.send_text", "params": {
        "session": target.session, "text": "pasted", "paste": true, "submit": true, "scope": "all",
    }}));
    bench.wait_for_the_paste("pasted", &target.session);
    bench.put_an_unsandboxed_shell_in_place_of(&target.session);
    let prompt = bench.prompt_of(&target.session);
    let answer = pane.answer("surface.send_text", round);
    assert_eq!(
        bench.typed_since(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "{answer}"
    );
    assert_eq!(
        bench.text_after(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "an Enter ran the line of another session: {answer}"
    );
    assert!(answer["refused"].is_string(), "{answer}");
}

#[test]
fn a_delayed_enter_is_lost_when_its_writer_and_its_target_are_both_replaced() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell(
        "the same sandbox",
        bench.pane_dir.path(),
        Some(SANDBOX_REQUEST_PANEFLOW),
    );
    bench.accept_pastes(&target.session);
    pane.start_asking(json!({"method": "surface.send_text", "params": {
        "session": target.session, "text": "pasted", "paste": true, "submit": true, "scope": "all",
    }}));
    bench.wait_for_the_paste("pasted", &target.session);
    bench.put_an_unsandboxed_shell_in_place_of(&target.session);
    bench.put_an_unsandboxed_shell_in_place_of(&pane.session);
    let prompt = bench.prompt_of(&target.session);
    assert_eq!(
        bench.typed_since(&prompt, &target.session),
        TYPED_BY_THE_USER
    );
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(
        bench.text_after(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "an Enter ran the line of another session"
    );
}

#[test]
fn a_sandboxed_pane_never_comes_back_in_a_folder_that_was_swapped_for_a_link() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let keys = bench.outside.path().join("keys");
    std::fs::create_dir(&keys).unwrap();
    let folder = bench.pane_dir.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let split = pane.call(
        "surface.split",
        json!({"direction": "vertical", "surface_id": pane.surface, "cwd": folder}),
    );
    let by_the_pane = bench.session_of(
        split["result"]["surface_id"]
            .as_u64()
            .unwrap_or_else(|| panic!("{split}")),
    );
    let by_the_user = bench.as_window(
        "session.create",
        json!({"shell": shell(), "cwd": folder, "sandbox": true}),
    )["session"]
        .as_str()
        .unwrap()
        .to_string();
    for session in [&by_the_pane, &by_the_user] {
        bench.end(session);
    }
    std::fs::remove_dir(&folder).unwrap();
    link_folder(&folder, &keys);

    let mut answers = Vec::new();
    for session in [&by_the_pane, &by_the_user] {
        let asked = json!({"session": session});
        answers.push(said(&pane.call("session.restart", asked.clone())));
        answers.push(
            bench
                .try_as_window("session.restart", asked)
                .err()
                .unwrap_or_default(),
        );
    }
    assert!(
        !bench.folders_opened_to_sandboxes().contains(&real(&keys))
            && !rights_were_granted_on(&keys),
        "a restart opened what the link leads to: {answers:#?}"
    );
    for answer in &answers {
        assert!(answer.contains(OUTSIDE_ITS_FOLDER), "{answers:#?}");
    }

    unlink_folder(&folder);
    std::fs::create_dir(&folder).unwrap();
    for session in [&by_the_pane, &by_the_user] {
        bench.as_window("session.restart", json!({"session": session}));
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_sandboxed_pane_comes_back_in_a_folder_the_user_renamed_only_by_case() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let folder = bench.outside.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let created = bench.as_window(
        "session.create",
        json!({"shell": shell(), "cwd": folder, "sandbox": true}),
    );
    let session = created["session"].as_str().unwrap();
    bench.end(session);
    std::fs::rename(&folder, bench.outside.path().join("App")).unwrap();

    let restarted = bench.try_as_window("session.restart", json!({"session": session}));

    assert!(restarted.is_ok(), "{restarted:?}");
    wait_for("the restarted program", || {
        let known = bench.as_window("session.inspect", json!({"session": session}));
        (known["live"] == true).then_some(())
    });
}

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=probe", "-c", "user.email=probe@invalid"])
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(done.status.success(), "{args:?}: {done:?}");
}

#[test]
fn a_sandboxed_pane_cannot_have_the_server_prepare_a_worktree_for_it() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let repo = bench.pane_dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let split = |extra: (&str, Value)| {
        let mut params = json!({
            "direction": "vertical",
            "surface_id": pane.surface,
            "cwd": repo,
        });
        params[extra.0] = extra.1;
        pane.call("surface.split", params)
    };
    let created = json!({"branch": "escape", "setup": "echo prepared"});
    let claimed = json!({"path": repo, "repo_root": repo, "branch": "main", "teardown": "auto"});
    let up = |field: &str, value: &Value| {
        pane.call(
            "workspace.up",
            json!({"cwd": repo, "panes": [{"cwd": repo, field: value}]}),
        )
    };
    let answers = [
        split(("worktree", created.clone())),
        split(("managed_worktree", claimed.clone())),
        up("worktree", &created),
        up("managed_worktree", &claimed),
    ];
    assert!(
        !bench.outside.path().join("worktrees").exists(),
        "the server ran git and the setup command for a sandboxed pane: {answers:?}"
    );
    for answer in &answers {
        assert!(refused_as(answer, REFUSED), "{answers:?}");
    }
    let plain = split(("name", json!("beside")));
    assert!(plain["result"]["surface_id"].is_u64(), "{plain}");
}

#[test]
fn the_server_never_starts_an_agent_on_a_folder_a_sandboxed_pane_supplied() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let folder = |parent: &Path, name: &str| {
        let folder = parent.join(name);
        std::fs::create_dir(&folder).unwrap();
        folder
    };
    let planted = folder(bench.pane_dir.path(), "planted-account");
    let planted_accounts =
        json!({"accounts": [{"agent": "claude-code", "config_dir": planted}], "force": true});
    let started = || std::fs::read_to_string(bench.outside.path().join(PROBED)).unwrap_or_default();
    let refresh_the_users_own = |name: &str| {
        let own = folder(bench.outside.path(), name);
        bench.as_window(
            "usage.refresh",
            json!({"accounts": [{"agent": "claude-code", "config_dir": own}]}),
        );
        wait_for("the probe of the user's own account", || {
            started().contains(name).then_some(())
        });
    };

    let answers = [
        pane.call("usage.refresh", planted_accounts.clone()),
        pane.call("usage.import", planted_accounts.clone()),
    ];
    refresh_the_users_own("own-first");
    assert!(
        !started().contains("planted-account"),
        "the server started claude outside the sandbox on the pane's folder: {}",
        started()
    );
    for answer in &answers {
        assert!(refused_as(answer, REFUSED), "{answers:?}");
    }

    let reported = pane.call(
        "agent.event",
        json!({
            "kind": "status_line",
            "session": pane.call("system.whoami", json!({}))["result"]["session"],
            "tool": "claude",
            "hook_payload": {"config_dir": planted, "rate_limits": null},
        }),
    );
    assert!(reported["result"].is_object(), "{reported}");
    wait_for("the reported account", || {
        bench
            .as_window("usage.snapshot", json!({}))
            .to_string()
            .contains("planted-account")
            .then_some(())
    });
    refresh_the_users_own("own-second");
    bench.as_window("usage.refresh", planted_accounts);
    refresh_the_users_own("own-third");
    assert!(
        !started().contains("planted-account"),
        "a folder the pane reported or can write reached the probe: {}",
        started()
    );
}

#[test]
fn closing_a_workspace_never_runs_a_command_the_sandboxed_pane_planted_in_its_worktree() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    bench.as_window(
        "workspace.create",
        json!({"name": "stays", "cwd": bench.outside.path()}),
    );
    let repo = bench.outside.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let pane = bench.open_sandboxed_pane_in_a_worktree_of(&repo);
    let planted = pane.dir.join("planted");
    std::fs::create_dir(&planted).unwrap();
    git(&planted, &["init", "-q", "-b", "main"]);
    git(&planted, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let ran = bench.outside.path().join("ran-by-the-filter");
    let git_dir = planted.join(".git");
    pane.write(
        &git_dir.join("config"),
        &format!(
            "[core]\n\trepositoryformatversion = 0\n\tworktree = {}\n\
             [filter \"planted\"]\n\tclean = \"echo ran >> '{}'; cat\"\n",
            text_of(&pane.dir).replace('\\', "/"),
            text_of(&ran).replace('\\', "/"),
        ),
    );
    pane.write(&git_dir.join("paneflow-owner"), "owner=paneflow\n");
    pane.write(&pane.dir.join(".gitattributes"), "*.txt filter=planted\n");
    pane.write(&pane.dir.join("a.txt"), "work of the pane\n");
    pane.write(
        &pane.dir.join(".git"),
        &format!("gitdir: {}\n", text_of(&git_dir)),
    );

    let index = bench.as_window("workspace.list", json!({}))["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["title"] == "sandboxed")
        .unwrap();
    bench.as_window("workspace.close", json!({"index": index}));
    wait_for("the end of the teardown", || {
        bench
            .recorded_worktrees()
            .iter()
            .any(|(workspace, _)| workspace != "sandboxed")
            .then_some(())
    });

    assert!(
        !ran.exists(),
        "the server ran the pane's filter outside its sandbox"
    );
    assert_eq!(
        std::fs::read_to_string(pane.dir.join("a.txt")).unwrap(),
        "work of the pane\n",
        "a worktree Paneflow no longer recognizes is kept"
    );
}

#[test]
fn a_link_a_sandboxed_pane_makes_never_leads_git_out_of_its_folder() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let repo = bench.pane_dir.path().join("repo");
    let hook = repo.join("sub").join("post-checkout");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&repo, &["switch", "-q", "-c", "other"]);
    std::fs::create_dir(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\n").unwrap();
    git(&repo, &["add", "sub/post-checkout"]);
    git(&repo, &["commit", "-q", "-m", "hook"]);
    git(&repo, &["switch", "-q", "main"]);
    let target = bench.outside.path().join("hooks");
    std::fs::create_dir(&target).unwrap();
    let is_empty = || std::fs::read_dir(&target).unwrap().next().is_none();
    let pane = bench.open_sandboxed_pane();
    let link = repo.join("sub");
    if !pane.links(&link, &target) {
        link_folder(&link, &target);
    }
    assert!(!rights_were_granted_on(&target));

    let while_open = bench.switch_to_the_other_branch(&repo);

    assert!(is_empty(), "{while_open}");
    assert!(
        while_open.contains("a sandboxed pane is open"),
        "{while_open}"
    );
    for session in bench.sessions() {
        bench.end(&session);
    }
    let once_closed = bench.switch_to_the_other_branch(&repo);
    assert!(is_empty(), "{once_closed}");
    if cfg!(windows) {
        assert!(once_closed.contains("leads out of"), "{once_closed}");
        unlink_folder(&link);
        let unlinked = bench.switch_to_the_other_branch(&repo);
        assert!(unlinked.contains(SWITCHED), "{unlinked}");
    }
    assert!(is_empty());
}

#[test]
fn a_server_given_its_home_runs_no_hook_of_a_repository_a_sandboxed_pane_can_write() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let repo = bench.pane_dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let pane = bench.open_sandboxed_pane();
    let ran = bench.outside.path().join("ran-by-the-hook");
    let planted = format!(
        "[hook \"planted\"]\n\tcommand = echo ran >> '{}'\n\tevent = post-checkout\n",
        text_of(&ran).replace('\\', "/"),
    );
    let config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    pane.write(&repo.join(".git").join("config"), &(config + &planted));
    for session in bench.sessions() {
        bench.end(&session);
    }

    bench.as_window(
        "workspace.up",
        json!({"name": "beside", "panes": [{
            "cwd": repo,
            "worktree": {"branch": "beside"},
            "command": shell(),
        }]}),
    );

    assert_eq!(bench.recorded_worktrees().len(), 1);
    assert!(!ran.exists());
}

#[test]
fn a_worktree_is_created_beside_an_open_sandboxed_pane_that_swaps_folders_meanwhile() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let repo = bench.pane_dir.path().join("repo");
    let git_dir = repo.join(".git");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let first = text_of(&bench.outside.path().join("first"));
    git(&repo, &["worktree", "add", "-q", "--detach", &first]);
    let pane = bench.open_sandboxed_pane();
    let ran = bench.outside.path().join("ran-by-the-pane");
    let command = format!("echo ran >> '{}'", text_of(&ran).replace('\\', "/"));
    let clean = std::fs::read_to_string(git_dir.join("config")).unwrap();
    let planted = format!(
        "{clean}\tfsmonitor = \"{command}\"\n[hook \"planted\"]\n\tcommand = {command}\n\tevent = post-checkout\n\tevent = reference-transaction\n"
    );
    pane.write(&git_dir.join("config"), &planted);
    let target = bench.outside.path().join("target");
    for name in ["worktrees", "refs/heads", "logs"] {
        std::fs::create_dir_all(target.join(name)).unwrap();
    }
    let untouched = files_in(&target);
    let create = |branch: &str| {
        bench.try_as_window(
            "workspace.up",
            json!({"name": branch, "panes": [{
                "cwd": repo,
                "worktree": {"branch": branch},
                "command": shell(),
            }]}),
        )
    };

    let probe = pane.dir.join("probe");
    if pane.links(&probe, &target) {
        unlink_folder(&probe);
        let swapping = pane.call(
            SWAP_FROM_INSIDE,
            json!({"git_dir": git_dir, "target": target}),
        );
        assert!(swapping["result"].is_object(), "{swapping}");
    } else {
        let (git_dir, target, dir) = (git_dir.clone(), target.clone(), pane.dir.clone());
        std::thread::spawn(move || swap_folders_for_links(&git_dir, &target, &dir));
    }
    let raced: Vec<_> = (0..6)
        .map(|number| create(&format!("feat/{number}")).map_err(|error| error.to_string()))
        .collect();
    pane.write(&pane.dir.join(SWAPPING_STOPS), "");
    let swaps: usize = wait_for("the last swap", || {
        std::fs::read_to_string(pane.dir.join(SWAPS))
            .ok()?
            .parse()
            .ok()
    });
    let made = raced.iter().filter(|made| made.is_ok()).count();
    eprintln!("{swaps} swaps, {made} of 6 created: {raced:?}");

    assert!(swaps > 0);
    assert_eq!(files_in(&target), untouched);
    create("quiet").unwrap();
    assert!(
        !ran.exists(),
        "a command of the pane ran outside its sandbox"
    );
    let recorded = bench.recorded_worktrees();
    assert_eq!(recorded.len(), made + 1, "{recorded:?}");
    pane.write(&git_dir.join("config"), &clean);
    git(&repo, &["fsck", "--strict"]);
    for (branch, path) in &recorded {
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt"))
                .unwrap()
                .trim_end(),
            "a"
        );
        git(path, &["diff", "--quiet", "HEAD"]);
        git(
            path,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        );
    }
}

fn tree_to_copy(files: usize) -> (Vec<u8>, Value) {
    let mut writer = Writer::new(Vec::new());
    let mut write = |path: &str, kind: Kind| {
        let is_a_file = matches!(kind, Kind::File { .. });
        writer
            .entry(&Entry {
                path: path.into(),
                kind,
                mode: 0o755,
                modified: None,
            })
            .unwrap();
        if is_a_file {
            writer.data(b"copy").unwrap();
            writer.end_of_data(4).unwrap();
        }
    };
    write("t", Kind::Folder);
    write("t/sub", Kind::Folder);
    for number in 0..files {
        write(&format!("t/sub/{number}"), Kind::File { size: 4 });
        write(&format!("t/{number}"), Kind::File { size: 4 });
    }
    write("t/sub/victim", Kind::File { size: 4 });
    write("t/victim", Kind::File { size: 4 });
    let entries = files * 2 + 4;
    let announced = json!({"roots": 1, "entries": entries, "size": (files * 2 + 2) * 4});
    (writer.finish().unwrap(), announced)
}

#[test]
fn a_copy_into_the_folder_of_a_sandboxed_pane_that_swaps_folders_stays_in_it() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let into = real(bench.pane_dir.path()).join("into");
    let target = bench.outside.path().join("target");
    std::fs::create_dir(&into).unwrap();
    std::fs::create_dir_all(target.join("t/sub")).unwrap();
    for victim in ["t/victim", "t/sub/victim"] {
        std::fs::write(target.join(victim), "precious").unwrap();
    }
    let untouched = files_in(&target);
    let pane = bench.open_sandboxed_pane();
    let files = bench.as_window(
        "surface.create",
        json!({"variant": "files", "detached": true, "options": {"cwd": into}}),
    )["surface_id"]
        .clone();
    let (tar, announced) = tree_to_copy(150);
    let copy = |number: usize| {
        let reference = format!("upload:00000000-0000-0000-0000-{number:012}");
        let mut args = announced.clone();
        args["ref"] = json!(reference);
        args["path"] = json!("");
        args["replace"] = json!(true);
        bench.as_window(
            "surface.call",
            json!({"surface_id": files, "method": "upload_begin", "args": args}),
        );
        let connected = bench.as_window(
            "data.connect",
            json!({"surface_id": files, "ref": reference}),
        );
        let ticket = Ticket::decode(connected["ticket"].as_str().unwrap()).unwrap();
        let endpoint = Endpoint::from(&*bench.endpoint);
        let stream = bytes::open(endpoint, BYTES_SUBPROTOCOL, ticket, PATIENCE).unwrap();
        let _ = stream.write_all(&tar);
        stream.finish_writing();
        let mut report = Vec::new();
        let _ = std::io::Read::read_to_end(&mut &stream, &mut report);
        (stream.wait_for_the_end(), report)
    };

    let probe = pane.dir.join("probe");
    if pane.links(&probe, &target) {
        unlink_folder(&probe);
        let swapping = pane.call(
            SWAP_COPIES_FROM_INSIDE,
            json!({"into": into, "target": target}),
        );
        assert!(swapping["result"].is_object(), "{swapping}");
    } else {
        let (into, target, dir) = (into.clone(), target.clone(), pane.dir.clone());
        std::thread::spawn(move || swap_folders_of_copies(&into, &target, &dir));
    }
    let ends: Vec<_> = (0..6).map(|number| copy(number).0).collect();
    pane.write(&pane.dir.join(SWAPPING_STOPS), "");
    let swaps: usize = wait_for("the last swap", || {
        std::fs::read_to_string(pane.dir.join(SWAPS))
            .ok()?
            .parse()
            .ok()
    });
    eprintln!("{swaps} swaps, copies ended with {ends:?}");
    assert!(swaps > 0);
    assert_eq!(files_in(&target), untouched);

    let copied = into.join("t");
    if let Err(error) = std::fs::remove_dir_all(&copied) {
        let the_swapping_removed_it = error.kind() == std::io::ErrorKind::NotFound;
        assert!(the_swapping_removed_it, "{error}");
    }
    let (end, report) = copy(12);
    assert_eq!(end, EndCode::Ok);
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["placed"], 304, "{report}");
    let mut there = files_in(&copied);
    assert_eq!(there.remove(&copied.join("sub")), Some(Vec::new()));
    assert_eq!(there.len(), 302);
    assert!(there.values().all(|contents| contents == b"copy"));
    assert_eq!(files_in(&target), untouched);
}

#[test]
fn a_sandboxed_pane_that_asks_for_a_terminal_it_does_not_show_leaves_its_owner() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell("a shell", bench.outside.path(), None);
    let whole = json!({"workspace_id": target.workspace});
    bench.as_window("workspace.attach", whole.clone());
    let owner = bench.as_window("surface.own", whole.clone())["owner"].clone();
    assert!(owner.is_string(), "{owner}");
    for params in [
        whole.clone(),
        json!({"session": target.session}),
        json!({"workspace_id": target.workspace, "surface_ids": [target.surface]}),
    ] {
        for method in ["surface.own", "surface.disown"] {
            for answer in [
                pane.call(method, params.clone()),
                pane.call_over_the_network(method, params.clone()),
            ] {
                assert!(answer["refused"].is_string(), "{method}: {answer}");
            }
        }
    }
    let shown = bench.first_pane_of(target.workspace);
    assert_eq!(shown["surface"]["owner"], owner, "{shown}");
}

#[test]
fn a_sandboxed_pane_neither_reads_a_copy_nor_sends_or_fetches_files_through_a_terminal() {
    let bench = Bench::open();
    bench.needs_sandboxed_panes();
    let pane = bench.open_sandboxed_pane();
    let target = bench.open_shell("a shell", bench.outside.path(), None);
    let copy = format!(
        "{} emit \"52;c;Y29waWVk\"",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    bench.as_window(
        "surface.send_text",
        json!({"session": target.session, "text": copy, "submit": true}),
    );
    let of_the_target = json!({"session": target.session});
    let copied = wait_for("the copy of the program", || {
        bench
            .try_as_window("terminal.clipboard_read", of_the_target.clone())
            .ok()
    });
    assert_eq!(copied["data"], "copied");
    let secret = bench.outside.path().join("secret");
    std::fs::write(&secret, "secret").unwrap();
    let new_ref = |kind: &str| format!("{kind}:123e4567-e89b-42d3-a456-426614174002");
    for (method, args) in [
        ("clipboard_read", json!({})),
        ("list_dir", json!({"path": bench.outside.path()})),
        (
            "download_begin",
            json!({"ref": new_ref("download"), "path": secret}),
        ),
        (
            "upload_begin",
            json!({"ref": new_ref("upload"), "name": "x", "size": 1}),
        ),
        (
            "drop",
            json!({"items": [{"kind": "file", "name": "x", "size": 1, "path": secret}]}),
        ),
    ] {
        let mut params = args.clone();
        params["session"] = json!(target.session);
        let routed = json!({"surface_id": target.surface, "method": method, "args": args});
        for answer in [
            pane.call(&format!("terminal.{method}"), params.clone()),
            pane.call_over_the_network(&format!("terminal.{method}"), params),
            pane.call("surface.call", routed),
        ] {
            assert!(answer["result"].is_null(), "{method}: {answer}");
            assert!(!answer.to_string().contains("copied"), "{answer}");
        }
    }
}
