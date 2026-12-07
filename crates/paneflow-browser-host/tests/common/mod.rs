#![allow(dead_code)]

#[cfg(unix)]
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use paneflow_browser_client::{BrowserClient, ClientEvent, HostConfig};
use paneflow_browser_proto::{Event, ProfileName, Reply, TabId};

pub const DEADLINE: Duration = Duration::from_secs(60);

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

pub const FIXTURES: &[&str] = &["app.html", "form.html", "video.html", "injection.html"];

pub struct FixtureServer {
    pub port: u16,
}

impl FixtureServer {
    pub fn start() -> Self {
        Self::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
    }

    pub fn start_on_all_interfaces() -> Self {
        Self::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
    }

    fn bind(address: SocketAddr) -> Self {
        let listener = TcpListener::bind(address).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || serve_and_close(stream));
            }
        });
        Self { port }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn url_on(&self, host: IpAddr, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }
}

fn serve_and_close(stream: TcpStream) {
    let closing = stream.try_clone();
    serve(stream);
    let Ok(mut closing) = closing else {
        return;
    };
    let _ = closing.shutdown(std::net::Shutdown::Write);
    let _ = closing.set_read_timeout(Some(Duration::from_secs(5)));
    let mut sink = [0u8; 512];
    while matches!(closing.read(&mut sink), Ok(read) if read > 0) {}
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, extra: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

const PERMISSIONS_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Permissions</title></head><body>
<script>
window.results = {};
navigator.geolocation.getCurrentPosition(() => results.geolocation = 'granted', e => results.geolocation = 'denied:' + e.code);
Notification.requestPermission().then(p => results.notifications = p);
navigator.mediaDevices.getUserMedia({video: true, audio: true}).then(() => results.media = 'granted', e => results.media = 'denied:' + e.name);
</script></body></html>"#;

const DOWNLOAD_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Download</title></head><body>
<a id="get" href="/test/file.bin">Get the file</a></body></html>"#;

const HIDDEN_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Hidden</title></head><body>
<button id="shown" type="button" onclick="document.getElementById('later').hidden=false">Show the late button</button>
<button id="later" type="button" hidden>Late button</button>
<div style="visibility:hidden"><button type="button">Invisible button</button></div>
</body></html>"#;

const AUTH_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Auth</title></head><body>auth
<script>fetch('/api/cart', {headers: {'Authorization': 'Bearer secret-token-123', 'X-Trace': 'visible-trace'}});</script></body></html>"#;

const SLOW_HEAD: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Slow page</title></head><body><h1>Arrived first</h1>"#;

pub const SLOW_PAGE_DELAY: Duration = Duration::from_secs(4);

fn big_page() -> String {
    let mut page = String::from(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Big</title></head><body>"#,
    );
    for index in 0..3000 {
        page.push_str(&format!(
            "<button type=\"button\">Button number {index}</button>"
        ));
    }
    page.push_str("</body></html>");
    page
}

fn respond_slowly(stream: &mut TcpStream) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(SLOW_HEAD.as_bytes());
    let _ = stream.flush();
    std::thread::sleep(SLOW_PAGE_DELAY);
    let _ = stream.write_all(b"<p>Arrived last</p></body></html>");
}

pub const SURFACE_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Surface</title>
<style>body{margin:0;background:rgb(32,80,160);font:16px sans-serif}
#pointer{position:absolute;left:0;top:0;width:200px;height:100px;cursor:pointer;background:rgb(250,250,250)}
#field{position:absolute;left:10px;top:150px;width:200px;height:24px}
#pick{position:absolute;left:10px;top:200px;width:160px}
#confirm{position:absolute;left:10px;top:260px}
#prompt{position:absolute;left:110px;top:260px}
#popup{position:absolute;left:10px;top:310px}
#files{position:absolute;left:10px;top:360px}</style></head><body>
<div id="pointer">hover</div>
<input id="field" aria-label="Field">
<select id="pick" aria-label="Pick"><option value="fr">France</option><option value="us">United States</option><option value="jp">Japan</option></select>
<button id="confirm" type="button" onclick="window.answer = confirm('Proceed?')">Confirm</button>
<button id="prompt" type="button" onclick="window.answer = prompt('Name?', 'Ada')">Prompt</button>
<a id="popup" href="/test/popup-target" target="_blank">Open a window</a>
<input id="files" type="file" aria-label="Files">
</body></html>"#;

const POPUP_TARGET: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Popup target</title></head><body>opened</body></html>"#;

const COOKIE_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Cookies</title></head><body>cookies</body></html>"#;

fn serve(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
            break;
        }
    }
    let target = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    match path {
        "/" => respond_file(&mut stream, "app.html"),
        "/api/cart" => respond(
            &mut stream,
            "200 OK",
            "application/json",
            "",
            br#"{"items":[{"name":"Mug","qty":2},{"name":"Poster","qty":1}]}"#,
        ),
        "/api/prices" => respond(
            &mut stream,
            "500 Internal Server Error",
            "application/json",
            "",
            br#"{"error":"price service unavailable"}"#,
        ),
        "/test/permissions" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            PERMISSIONS_PAGE.as_bytes(),
        ),
        "/test/download" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            DOWNLOAD_PAGE.as_bytes(),
        ),
        "/test/file.bin" => respond(
            &mut stream,
            "200 OK",
            "application/octet-stream",
            "Content-Disposition: attachment; filename=\"file.bin\"\r\n",
            &[7u8; 4096],
        ),
        "/test/hidden" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            HIDDEN_PAGE.as_bytes(),
        ),
        "/test/auth" => respond(&mut stream, "200 OK", "text/html", "", AUTH_PAGE.as_bytes()),
        "/test/big" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            big_page().as_bytes(),
        ),
        "/test/slow" => respond_slowly(&mut stream),
        "/test/surface" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            SURFACE_PAGE.as_bytes(),
        ),
        "/test/popup-target" => respond(
            &mut stream,
            "200 OK",
            "text/html",
            "",
            POPUP_TARGET.as_bytes(),
        ),
        "/test/redirect" => {
            let location = format!("Location: {query}\r\n");
            respond(&mut stream, "302 Found", "text/plain", &location, b"moved")
        }
        "/test/cookie" => {
            let set = if query.is_empty() {
                String::new()
            } else {
                format!("Set-Cookie: {query}; Path=/; Max-Age=86400\r\n")
            };
            respond(
                &mut stream,
                "200 OK",
                "text/html",
                &set,
                COOKIE_PAGE.as_bytes(),
            )
        }
        other => respond_file(&mut stream, other.trim_start_matches('/')),
    }
}

fn respond_file(stream: &mut TcpStream, name: &str) {
    let safe = !name.is_empty() && !name.contains("..") && !name.contains('/');
    let path = fixtures_dir().join(name);
    match std::fs::read(&path) {
        Ok(body) if safe => {
            let content_type = match path.extension().and_then(|ext| ext.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("webm") => "video/webm",
                _ => "application/octet-stream",
            };
            respond(stream, "200 OK", content_type, "", &body);
        }
        _ => respond(stream, "404 Not Found", "text/plain", "", b"not found"),
    }
}

pub fn http_get(port: u16, path: &str) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8_lossy(&response[..split]).to_string();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, response[split + 4..].to_vec())
}

pub fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

#[cfg(target_os = "linux")]
pub fn host_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-browser-host"))
}

#[cfg(windows)]
pub fn windows_sdk() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = std::fs::read_to_string(root.join("native/cef/manifest.toml")).unwrap();
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("cef_version = \""))
        .and_then(|rest| rest.split('+').next())
        .unwrap();
    root.join("native/cef/sdk")
        .join(version)
        .join("cef_windows_x86_64")
}

#[cfg(windows)]
pub fn host_binary() -> PathBuf {
    let host = Path::new(env!("CARGO_BIN_EXE_paneflow-browser-host"));
    let engine = host.with_file_name("paneflow_browser_engine.dll");
    let out = host.parent().unwrap().join("browser-host-bundle");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::create_dir_all(&out).unwrap();
    let lock = std::fs::File::create(out.join(".lock")).unwrap();
    lock.lock().unwrap();
    let built = std::process::Command::new(env!("CARGO"))
        .args([
            "rustc",
            "--lib",
            "--crate-type",
            "cdylib",
            "--manifest-path",
        ])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(built.success(), "the browser engine DLL could not be built");
    let bundled = out.join("paneflow-browser-host.exe");
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    let stale = match modified(&out.join("paneflow-browser-host.dll")) {
        Some(bundle) => modified(&engine).is_none_or(|built| built > bundle),
        None => true,
    };
    if stale {
        let status = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-File"])
            .arg(root.join("scripts/bundle-browser-host-windows.ps1"))
            .arg("-Engine")
            .arg(&engine)
            .arg("-Sdk")
            .arg(windows_sdk())
            .arg("-Out")
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(
            status.success(),
            "the browser host directory could not be assembled"
        );
    }
    bundled
}

#[cfg(target_os = "macos")]
pub fn host_binary() -> PathBuf {
    let host = Path::new(env!("CARGO_BIN_EXE_paneflow-browser-host"));
    let helper = Path::new(env!("CARGO_BIN_EXE_paneflow-browser-helper"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = host.parent().unwrap().join("browser-host-bundle");
    let bundled = out.join("paneflow-browser-host.app/Contents/MacOS/paneflow-browser-host");
    std::fs::create_dir_all(&out).unwrap();
    let lock = std::fs::File::create(out.join(".lock")).unwrap();
    lock.lock().unwrap();
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    let stale = match modified(&bundled) {
        Some(bundle) => [host, helper]
            .iter()
            .any(|binary| modified(binary).is_none_or(|built| built > bundle)),
        None => true,
    };
    if stale {
        let manifest = std::fs::read_to_string(root.join("native/cef/manifest.toml")).unwrap();
        let version = manifest
            .lines()
            .find_map(|line| line.strip_prefix("cef_version = \""))
            .and_then(|rest| rest.split('+').next())
            .unwrap();
        let sdk = root
            .join("native/cef/sdk")
            .join(version)
            .join("cef_macos_aarch64");
        let status = std::process::Command::new(root.join("scripts/bundle-browser-host-macos.sh"))
            .arg("--host")
            .arg(host)
            .arg("--helper")
            .arg(helper)
            .arg("--sdk")
            .arg(&sdk)
            .arg("--out")
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(
            status.success(),
            "the browser host bundle could not be assembled"
        );
    }
    bundled
}

pub struct Harness {
    pub home: Option<tempfile::TempDir>,
    pub client: BrowserClient,
    pub events: Receiver<ClientEvent>,
    pub seen: Vec<ClientEvent>,
}

pub fn config(home: &Path) -> HostConfig {
    let mut config = HostConfig::for_home(home.to_path_buf());
    config.binary = host_binary();
    config.window_environment = std::env::vars_os()
        .filter(|(key, _)| key != "HOME")
        .chain([(OsString::from("HOME"), home.join("user").into_os_string())])
        .collect();
    std::fs::create_dir_all(home.join("user")).unwrap();
    config
}

impl Harness {
    pub fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = config(home.path());
        Self::with_config(home, config)
    }

    pub fn with_config(home: tempfile::TempDir, config: HostConfig) -> Self {
        let mut harness = Self::sharing(config);
        harness.home = Some(home);
        harness
    }

    pub fn sharing(config: HostConfig) -> Self {
        let (client, events) = BrowserClient::new(config);
        Self {
            home: None,
            client,
            events,
            seen: Vec::new(),
        }
    }

    pub fn profile(name: &str) -> ProfileName {
        ProfileName::new(name).unwrap()
    }

    pub fn open(&mut self, profile: &str, url: &str) -> TabId {
        let (tab, ticket) = self.client.open_tab(Self::profile(profile), url);
        assert_eq!(ticket.wait(DEADLINE), Ok(Reply::Done), "open {url}");
        tab
    }

    pub fn wait_for(
        &mut self,
        what: &str,
        mut matches: impl FnMut(&ClientEvent) -> bool,
    ) -> ClientEvent {
        if let Some(found) = self.seen.iter().position(&mut matches) {
            return self.seen.remove(found);
        }
        let deadline = Instant::now() + DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) if matches(&event) => return event,
                Ok(event) => self.seen.push(event),
                Err(_) => panic!("never saw {what}; saw {:#?}", self.seen),
            }
        }
    }

    pub fn wait_loaded(&mut self, tab: TabId, url_part: &str) -> i32 {
        let event = self.wait_for(&format!("tab {} loading {url_part}", tab.0), |event| {
            matches!(event, ClientEvent::Browser(Event::Loaded { tab: t, url, .. }) if *t == tab && url.contains(url_part))
        });
        match event {
            ClientEvent::Browser(Event::Loaded { http_status, .. }) => http_status,
            _ => unreachable!(),
        }
    }

    pub fn evaluate(&self, tab: TabId, expression: &str) -> serde_json::Value {
        let ticket = self.client.devtools(
            tab,
            "Runtime.evaluate",
            serde_json::json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
        );
        match ticket.wait(DEADLINE) {
            Ok(Reply::DevTools(result)) => result["result"]["value"].clone(),
            other => panic!("evaluate {expression}: {other:?}"),
        }
    }

    pub fn evaluate_until(
        &self,
        tab: TabId,
        expression: &str,
        done: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let value = self.evaluate(tab, expression);
            if done(&value) {
                return value;
            }
            assert!(Instant::now() < deadline, "{expression} stayed {value}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn host_pid(&self) -> u32 {
        self.client.host_pid().expect("a running host")
    }

    pub fn shutdown(&mut self) {
        if self.client.host_pid().is_some() {
            let _ = self.client.shutdown().wait(DEADLINE);
            self.wait_for("the host to exit", |event| {
                matches!(
                    event,
                    ClientEvent::HostExited { .. } | ClientEvent::HostCrashed { .. }
                )
            });
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(pid) = self.client.host_pid() {
            kill(pid);
        }
    }
}

#[cfg(unix)]
pub fn kill(pid: u32) {
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
}

#[cfg(windows)]
pub fn kill(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(target_os = "linux")]
pub fn process_tree(root: u32) -> BTreeSet<u32> {
    let mut tree = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if !tree.insert(pid) {
            continue;
        }
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            let children =
                std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
            stack.extend(
                children
                    .split_whitespace()
                    .filter_map(|child| child.parse::<u32>().ok()),
            );
        }
    }
    tree
}

#[cfg(target_os = "macos")]
pub fn process_tree(root: u32) -> BTreeSet<u32> {
    std::iter::once(root)
        .chain(paneflow_browser_client::descendants(root))
        .collect()
}

#[cfg(target_os = "linux")]
pub fn command_line(pid: u32) -> String {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
pub fn command_line(pid: u32) -> String {
    paneflow_browser_client::command_arguments(pid)
        .map(|arguments| arguments.join(" "))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn environment(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/environ"))
        .map(|bytes| {
            bytes
                .split(|byte| *byte == 0)
                .filter(|entry| !entry.is_empty())
                .map(|entry| String::from_utf8_lossy(entry).to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
pub fn environment(pid: u32) -> Vec<String> {
    paneflow_browser_client::command_environment(pid).unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn processes_of(binary: &Path) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|dir| dir.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == binary))
        .collect()
}

#[cfg(target_os = "macos")]
pub fn processes_of(binary: &Path) -> Vec<u32> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid="])
        .output()
        .unwrap();
    assert!(output.status.success(), "ps failed");
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|pid| pid.parse::<u32>().ok())
        .filter(|pid| executable(*pid).is_some_and(|exe| exe == binary))
        .collect()
}

#[cfg(target_os = "macos")]
fn executable(pid: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe {
        libc::proc_pidpath(
            i32::try_from(pid).ok()?,
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer.len()).ok()?,
        )
    };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    buffer.truncate(length);
    std::fs::canonicalize(String::from_utf8(buffer).ok()?).ok()
}

#[cfg(target_os = "linux")]
pub fn listens_on_tcp(pid: u32) -> bool {
    let mut listening = BTreeSet::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = std::fs::read_to_string(table).unwrap_or_default();
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) == Some(&"0A")
                && let Some(inode) = fields.get(9).and_then(|inode| inode.parse::<u64>().ok())
            {
                listening.insert(inode);
            }
        }
    }
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.flatten().any(|fd| {
        std::fs::read_link(fd.path()).is_ok_and(|target| {
            target
                .to_string_lossy()
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok())
                .is_some_and(|inode| listening.contains(&inode))
        })
    })
}

#[cfg(target_os = "macos")]
pub fn listens_on_tcp(pid: u32) -> bool {
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-Fp", "-p"])
        .arg(pid.to_string())
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() || output.stderr.is_empty(),
        "lsof failed for {pid}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    listed.lines().any(|line| line == format!("p{pid}"))
}

#[cfg(target_os = "linux")]
pub fn is_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|stat| {
            stat.rsplit(')')
                .next()
                .and_then(|rest| rest.split_whitespace().next())
                .is_some_and(|state| state != "Z" && state != "X")
        })
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn is_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    const SZOMB: u32 = 5;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let written =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    written == size && info.pbi_status != SZOMB
}
