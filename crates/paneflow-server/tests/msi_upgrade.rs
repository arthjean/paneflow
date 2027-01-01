#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
use paneflow_host::protocol::ClientHello;

const PATIENCE: Duration = Duration::from_secs(60);
const IN_USE_FILES_SCRIPT: &str = "InUseFilesScript";
const PACKAGE_IMAGES: &str = "PackageImages";
const RETIRE_ACTION: &str = "RetireInUseFiles";
const RESTORE_ACTION: &str = "RestoreRetiredFiles";
const FINISH_ACTION: &str = "FinishRetiredFiles";
const REMOVE_ACTION: &str = "RemoveRetiredFiles";
const FIRST_SLOT: &str = "{6A1B2C3D-0000-4000-8000-000000000001}";
const SECOND_SLOT: &str = "{6A1B2C3D-0000-4000-8000-000000000002}";
const THIRD_SLOT: &str = "{6A1B2C3D-0000-4000-8000-000000000003}";
const AUTHENTICATED_USERS: &str = "*S-1-5-11";
const TARGET_COLUMN_WIDTH: usize = 255;
const SHARE_NOTHING: u32 = 0;
const SHARE_READ: u32 = 1;
const SHARE_READ_AND_WRITE: u32 = 3;
const SHARE_EVERYTHING: u32 = 7;
const FOLDER_ACCESS: u32 = 0x0200_0000;
const RELEASED_IMAGES: &[&str] = &[
    "paneflow.exe",
    "paneflow-host.exe",
    "bin\\amp.exe",
    "bin\\claude.exe",
    "bin\\codex.exe",
    "bin\\copilot.exe",
    "bin\\droid.exe",
    "bin\\gemini.exe",
    "bin\\grok.exe",
    "bin\\hermes.exe",
    "bin\\muse.exe",
    "bin\\openclaw.exe",
    "bin\\opencode.exe",
    "bin\\paneflow-ai-hook.exe",
    "bin\\pi.exe",
];

fn wix() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/wix/main.wxs"),
    )
    .expect("the WiX source")
}

fn attribute(element: &str, name: &str) -> String {
    for quote in ['\'', '"'] {
        let opening = format!("{name}={quote}");
        if let Some(start) = element.find(&opening) {
            let rest = &element[start + opening.len()..];
            let end = rest.find(quote).expect("a closed attribute");
            return rest[..end]
                .replace("\r\n", "\n")
                .replace(['\n', '\r', '\t'], " ")
                .replace("&apos;", "'")
                .replace("&quot;", "\"")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&");
        }
    }
    panic!("{name} missing in {element}")
}

fn element<'a>(wix: &'a str, tag: &str, id: &str) -> &'a str {
    let marker = format!("Id='{id}'");
    let mut search = 0;
    while let Some(offset) = wix[search..].find(&format!("<{tag}")) {
        let start = search + offset;
        let end = start + wix[start..].find("/>").expect("a closed element");
        if wix[start..end].contains(&marker) {
            return &wix[start..end];
        }
        search = end;
    }
    panic!("no {tag} {id} in main.wxs")
}

fn property(name: &str) -> String {
    attribute(element(&wix(), "Property", name), "Value")
}

fn system_folder() -> String {
    let root = std::env::var("SystemRoot").expect("SystemRoot");
    format!("{root}\\System32\\")
}

fn format_like_windows_installer(template: &str, install: &Path, slot: &str) -> String {
    let mut formatted = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('[') {
        formatted.push_str(&rest[..open]);
        let close = open + rest[open..].find(']').expect("a closed property");
        let value = match &rest[open + 1..close] {
            "System64Folder" => system_folder(),
            "APPLICATIONFOLDER" => format!("{}\\", install.display()),
            "ProductCode" => slot.to_string(),
            name @ (IN_USE_FILES_SCRIPT | PACKAGE_IMAGES) => property(name),
            other => panic!("the command uses an unexpected property {other}"),
        };
        formatted.push_str(&value);
        rest = &rest[close + 1..];
    }
    formatted.push_str(rest);
    formatted
}

fn run_action(action: &str, install: &Path, slot: &str) {
    let wix = wix();
    let custom = element(&wix, "CustomAction", action);
    assert_eq!(attribute(custom, "Directory"), "System64Folder");
    assert_eq!(attribute(custom, "Impersonate"), "no");
    let command = format_like_windows_installer(&attribute(custom, "ExeCommand"), install, slot);
    let program_end = 1 + command[1..].find('"').expect("a quoted program");
    let mut child = Command::new(&command[1..program_end])
        .raw_arg(command[program_end + 1..].trim_start())
        .current_dir(system_folder())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("PowerShell starts");
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{action} exited with {status}");
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("{action} did not finish");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn succeed(program: &str, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("the tool starts");
    assert!(
        output.status.success(),
        "{program} {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn junction(link: &Path, target: &Path) {
    std::fs::create_dir_all(target).unwrap();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    succeed(
        "cmd",
        &[
            "/c",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ],
    );
}

fn grant(path: &Path, sid: &str, rights: &str) {
    succeed(
        "icacls",
        &[
            &path.to_string_lossy(),
            "/grant",
            &format!("{sid}:{rights}"),
        ],
    );
}

fn sddl(path: &Path) -> String {
    succeed(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "(Get-Item -LiteralPath '{}' -Force).GetAccessControl().Sddl",
                path.display().to_string().replace('\'', "''")
            ),
        ],
    )
    .trim()
    .to_string()
}

fn hold(path: &Path, share: u32) -> File {
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(FOLDER_ACCESS)
        .open(path)
        .expect("the file opens")
}

struct Running {
    children: Vec<Child>,
}

impl Running {
    fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }

    fn start(&mut self, image: &Path, args: &[&str]) -> u32 {
        let child = Command::new(image)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the image starts");
        let pid = child.id();
        self.children.push(child);
        pid
    }

    fn all_alive(&mut self) -> bool {
        self.children
            .iter_mut()
            .all(|child| child.try_wait().unwrap().is_none())
    }

    fn stop(&mut self) {
        for mut child in self.children.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

fn place(source: &Path, destination: &Path) {
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::copy(source, destination).unwrap();
}

fn served_pid(home: &Path) -> u32 {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let deadline = Instant::now() + PATIENCE;
    loop {
        match HostClient::connect(&endpoint, &ClientHello::local("msi-upgrade-test")) {
            Ok(client) => return client.identity().pid,
            Err(error) => assert!(
                Instant::now() < deadline,
                "the server never answered: {error}"
            ),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Install {
    _scratch: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
    host: PathBuf,
    agent: PathBuf,
    hook: PathBuf,
    license: PathBuf,
    versioned: PathBuf,
}

impl Install {
    fn new() -> Self {
        let profile = std::env::var_os("USERPROFILE").expect("USERPROFILE");
        let scratch = tempfile::Builder::new()
            .prefix(".paneflow-msi-upgrade-")
            .tempdir_in(profile)
            .unwrap();
        let base = long_path(scratch.path());
        let root = base.join("Program Files").join("Pane'Flow");
        let home = base.join("home");
        let fixture = Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture"));
        let install = Self {
            host: root.join("paneflow-host.exe"),
            agent: root.join("bin").join("codex.exe"),
            hook: root.join("bin").join("paneflow-ai-hook.exe"),
            license: root.join("LICENSE.txt"),
            versioned: home
                .join("server")
                .join("0.21.0-test")
                .join("paneflow-server.exe"),
            base,
            root,
            home,
            _scratch: scratch,
        };
        place(
            Path::new(env!("CARGO_BIN_EXE_paneflow-server")),
            &install.host,
        );
        place(fixture, &install.agent);
        place(fixture, &install.hook);
        place(fixture, &install.versioned);
        std::fs::write(&install.license, b"license").unwrap();
        install
    }

    fn retired(&self) -> PathBuf {
        self.root.join("retired")
    }

    fn slot(&self, slot: &str) -> PathBuf {
        self.retired().join(slot)
    }

    fn outside(&self) -> PathBuf {
        self.base.join("outside")
    }

    fn start(&self, running: &mut Running) -> u32 {
        running.start(&self.agent, &["idle"]);
        running.start(&self.versioned, &["idle"]);
        self.start_server(running)
    }

    fn start_server(&self, running: &mut Running) -> u32 {
        let server = running.start(
            &self.host,
            &["--home", &self.home.to_string_lossy(), "serve"],
        );
        assert_eq!(served_pid(&self.home), server);
        server
    }

    fn assert_untouched(&self) {
        assert!(self.host.is_file() && self.agent.is_file());
        assert!(self.hook.is_file() && self.license.is_file());
    }
}

fn long_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap();
    let text = resolved.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

fn tree(dir: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
        }
        found.insert(path);
    }
    found
}

fn packaged_images(wix: &str) -> BTreeSet<String> {
    let mut images = BTreeSet::new();
    for component in ["binary0", "binary1", "HelperBinaries"] {
        let start = wix
            .find(&format!("<Component Id='{component}'"))
            .expect("the component");
        let end = start
            + wix[start..]
                .find("</Component>")
                .expect("a closed component");
        let prefix = if component == "HelperBinaries" {
            "bin\\"
        } else {
            ""
        };
        let mut search = start;
        while let Some(offset) = wix[search..end].find("<File") {
            let file = search + offset;
            let close = file + wix[file..].find("/>").expect("a closed file");
            images.insert(format!("{prefix}{}", attribute(&wix[file..close], "Name")));
            search = close;
        }
    }
    images
}

#[test]
fn the_upgrade_moves_files_in_use_instead_of_stopping_the_old_host() {
    let script = property(IN_USE_FILES_SCRIPT);
    for forbidden in ['[', ']', '"'] {
        assert!(
            !script.contains(forbidden),
            "{forbidden} would be reformatted or end the -Command argument"
        );
    }
    let wix = wix();
    assert!(!wix.contains("StopInstalledHost"));
    assert!(!wix.contains("host stop") && !wix.contains("Stop-Process"));
    assert_eq!(property("MSIRESTARTMANAGERCONTROL"), "Disable");
    for (action, execute) in [
        (RESTORE_ACTION, "rollback"),
        (RETIRE_ACTION, "deferred"),
        (FINISH_ACTION, "commit"),
        (REMOVE_ACTION, "commit"),
    ] {
        let custom = element(&wix, "CustomAction", action);
        assert_eq!(attribute(custom, "Execute"), execute);
        let command = attribute(custom, "ExeCommand");
        assert!(
            command.contains(" -Command \"<#[APPLICATIONFOLDER]#> $mode="),
            "{action} must pass the install folder inside a comment that a path cannot close"
        );
        assert!(
            command.len() <= TARGET_COLUMN_WIDTH,
            "{action} overflows the CustomAction Target column (ICE03): {} characters",
            command.len()
        );
    }
    const UPGRADE: &str = "WIX_UPGRADE_DETECTED";
    const REMOVAL: &str = "REMOVE~=\"ALL\" AND NOT UPGRADINGPRODUCTCODE";
    let upgrade_or_removal = format!("{UPGRADE} OR ({REMOVAL})");
    let mut previous = "InstallInitialize";
    for (action, condition) in [
        ("RollbackServers", upgrade_or_removal.as_str()),
        ("StopServers", &upgrade_or_removal),
        ("ResumeServers", UPGRADE),
        ("RemoveServers", REMOVAL),
        (RESTORE_ACTION, &upgrade_or_removal),
        (RETIRE_ACTION, &upgrade_or_removal),
        (FINISH_ACTION, "NOT Installed"),
        (REMOVE_ACTION, REMOVAL),
    ] {
        let scheduled =
            format!("<Custom Action='{action}' After='{previous}'>{condition}</Custom>");
        assert!(wix.contains(&scheduled), "{scheduled} is not scheduled");
        previous = action;
    }
    assert!(
        wix.contains("Schedule='afterInstallExecute'"),
        "the previous product is removed only after the files in use were moved"
    );
}

#[test]
fn every_packaged_and_released_image_can_be_moved_aside() {
    let listed: BTreeSet<String> = property(PACKAGE_IMAGES)
        .split(';')
        .map(str::to_string)
        .collect();
    let packaged = packaged_images(&wix());
    assert!(packaged.len() > 10, "{packaged:?}");
    assert!(
        packaged.is_subset(&listed),
        "{:?}",
        packaged.difference(&listed).collect::<Vec<_>>()
    );
    let former: Vec<_> = listed
        .difference(&packaged)
        .filter(|image| *image != "paneflow-net-tailscale.exe")
        .collect();
    assert_eq!(former, ["paneflow-host.exe"]);
    assert!(
        property(IN_USE_FILES_SCRIPT).contains("$former=@('paneflow-host.exe');"),
        "the script must know every image the package no longer installs"
    );
    for released in RELEASED_IMAGES {
        assert!(listed.contains(*released), "{released}");
    }
}

#[test]
fn an_upgrade_moves_running_images_aside_without_stopping_them() {
    let install = Install::new();
    let mut running = Running::new();
    let server = install.start(&mut running);
    let foreign = install.root.join("bin").join("foreign.dll");
    std::fs::write(&foreign, b"foreign").unwrap();
    let _held = hold(&foreign, SHARE_READ);

    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);

    assert!(running.all_alive(), "the installer stopped a process");
    assert_eq!(served_pid(&install.home), server);
    let slot = install.slot(FIRST_SLOT);
    assert!(slot.join("paneflow-host.exe").is_file());
    assert!(slot.join("bin").join("codex.exe").is_file());
    assert!(!install.host.exists() && !install.agent.exists());
    assert!(install.hook.is_file() && install.license.is_file());
    assert!(install.versioned.is_file());
    assert!(foreign.is_file(), "a file the package does not own moved");
    let retired = sddl(&install.retired());
    assert!(retired.contains("D:PAI"), "{retired}");
    for open in ["WD", "AU", "BU"] {
        assert!(!retired.contains(&format!(";;;{open})")), "{retired}");
    }
    std::fs::write(install.root.join("paneflow-server.exe"), b"new server").unwrap();
    std::fs::write(&install.agent, b"new agent shim").unwrap();
    std::fs::remove_file(&install.hook).unwrap();
    std::fs::remove_file(&install.license).unwrap();
    run_action(FINISH_ACTION, &install.root, FIRST_SLOT);

    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);

    assert!(running.all_alive(), "a later upgrade stopped a process");
    assert!(slot.join("paneflow-host.exe").is_file());
    assert!(!install.slot(SECOND_SLOT).exists());

    running.stop();
    run_action(RETIRE_ACTION, &install.root, THIRD_SLOT);

    assert!(!install.retired().exists());
    assert_eq!(
        std::fs::read(&install.agent).unwrap(),
        b"new agent shim".to_vec()
    );
}

#[test]
fn old_files_that_a_scanner_reads_are_removed_all_the_same() {
    let install = Install::new();
    let mut running = Running::new();
    running.start(&install.agent, &["idle"]);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    std::fs::write(&install.agent, b"new agent shim").unwrap();
    run_action(FINISH_ACTION, &install.root, FIRST_SLOT);
    let old = install.slot(FIRST_SLOT).join("bin").join("codex.exe");
    running.stop();
    let _scanner = hold(&old, SHARE_EVERYTHING);

    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);

    assert!(!install.retired().exists());
}

#[test]
fn old_files_that_cannot_be_removed_never_keep_an_upgrade_from_moving_the_running_ones() {
    let install = Install::new();
    let mut running = Running::new();
    running.start(&install.agent, &["idle"]);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    std::fs::write(&install.agent, b"new agent shim").unwrap();
    run_action(FINISH_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    let _opened = hold(&install.slot(FIRST_SLOT).join("bin"), SHARE_READ_AND_WRITE);
    let server = install.start_server(&mut running);

    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);

    assert!(running.all_alive());
    assert_eq!(served_pid(&install.home), server);
    assert!(!install.host.exists(), "the running server was not moved");
    assert!(
        install
            .slot(SECOND_SLOT)
            .join("paneflow-host.exe")
            .is_file()
    );
}

#[test]
fn a_rolled_back_upgrade_puts_the_running_images_back() {
    let install = Install::new();
    let mut running = Running::new();
    let server = install.start(&mut running);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    assert!(!install.host.exists() && !install.agent.exists());

    run_action(RESTORE_ACTION, &install.root, FIRST_SLOT);

    assert!(running.all_alive(), "the rollback stopped a process");
    assert_eq!(served_pid(&install.home), server);
    install.assert_untouched();
    assert!(!install.retired().exists());
}

fn old_launcher(install: &Install, running: &mut Running) -> (PathBuf, Vec<u8>) {
    let launcher = install.root.join("paneflow.exe");
    place(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &launcher,
    );
    let program = std::fs::read(&launcher).unwrap();
    running.start(&launcher, &["idle"]);
    (launcher, program)
}

#[test]
fn a_cancelled_upgrade_never_loses_a_program_that_could_not_be_put_back() {
    let install = Install::new();
    let mut running = Running::new();
    let (launcher, program) = old_launcher(&install, &mut running);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    let kept = install.slot(FIRST_SLOT).join("paneflow.exe");
    let reader = hold(&kept, SHARE_NOTHING);

    run_action(RESTORE_ACTION, &install.root, FIRST_SLOT);

    assert!(!launcher.exists(), "the reader did not block the rollback");
    drop(reader);
    assert_eq!(std::fs::read(&kept).unwrap(), program);

    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);

    assert!(kept.is_file(), "the only copy of the launcher was deleted");

    run_action(RESTORE_ACTION, &install.root, SECOND_SLOT);

    assert_eq!(std::fs::read(&launcher).unwrap(), program);
    assert!(!install.retired().exists());
}

#[test]
fn a_cancelled_upgrade_puts_back_a_program_that_a_reader_keeps_from_moving() {
    let install = Install::new();
    let mut running = Running::new();
    let (launcher, program) = old_launcher(&install, &mut running);
    let rights = sddl(&launcher);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    let kept = install.slot(FIRST_SLOT).join("paneflow.exe");
    let reader = hold(&kept, SHARE_READ);

    run_action(RESTORE_ACTION, &install.root, FIRST_SLOT);

    assert!(running.all_alive());
    assert_eq!(std::fs::read(&launcher).unwrap(), program);
    assert_eq!(sddl(&launcher), rights);
    drop(reader);
    running.start(&launcher, &["idle"]);

    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);

    assert!(running.all_alive());
    assert!(!launcher.exists(), "a retry left the running launcher");
    std::fs::write(&launcher, b"new launcher").unwrap();
    run_action(FINISH_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    run_action(FINISH_ACTION, &install.root, SECOND_SLOT);

    assert_eq!(std::fs::read(&launcher).unwrap(), b"new launcher");
    assert!(!install.retired().exists());
}

#[test]
fn a_cancelled_upgrade_keeps_the_old_program_beside_a_new_one_left_in_its_place() {
    let install = Install::new();
    let mut running = Running::new();
    let (launcher, program) = old_launcher(&install, &mut running);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    std::fs::write(&launcher, b"new launcher removed at the next restart").unwrap();

    run_action(RESTORE_ACTION, &install.root, FIRST_SLOT);

    let kept = install.slot(FIRST_SLOT).join("paneflow.exe");
    assert_eq!(std::fs::read(&kept).unwrap(), program);
    std::fs::remove_file(&launcher).unwrap();
    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);
    run_action(RESTORE_ACTION, &install.root, SECOND_SLOT);

    assert_eq!(std::fs::read(&launcher).unwrap(), program);
}

#[test]
fn an_update_that_left_no_new_program_never_deletes_the_old_one() {
    let install = Install::new();
    let mut running = Running::new();
    let (launcher, program) = old_launcher(&install, &mut running);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    assert!(!launcher.exists());

    run_action(FINISH_ACTION, &install.root, FIRST_SLOT);

    let kept = install.slot(FIRST_SLOT).join("paneflow.exe");
    assert!(kept.is_file(), "the only copy of the launcher was deleted");

    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);
    run_action(RESTORE_ACTION, &install.root, SECOND_SLOT);

    assert_eq!(std::fs::read(&launcher).unwrap(), program);
}

#[test]
fn a_cancelled_upgrade_never_puts_back_an_older_program_than_the_last_one() {
    let install = Install::new();
    let mut running = Running::new();
    let (launcher, _) = old_launcher(&install, &mut running);
    run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
    running.stop();
    std::fs::write(&launcher, b"second launcher").unwrap();
    let used = hold(&launcher, SHARE_EVERYTHING);
    run_action(RETIRE_ACTION, &install.root, SECOND_SLOT);
    drop(used);
    let kept = install.slot(SECOND_SLOT).join("paneflow.exe");
    let reader = hold(&kept, SHARE_NOTHING);

    run_action(RESTORE_ACTION, &install.root, SECOND_SLOT);

    assert!(!launcher.exists(), "an older launcher took the place");
    drop(reader);

    run_action(RESTORE_ACTION, &install.root, SECOND_SLOT);

    assert_eq!(std::fs::read(&launcher).unwrap(), b"second launcher");
}

#[test]
fn a_junction_in_the_retired_folder_is_never_followed() {
    let install = Install::new();
    let mut running = Running::new();
    install.start(&mut running);
    let outside = install.outside();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("paneflow.exe"), b"outside").unwrap();
    junction(&install.slot(FIRST_SLOT), &outside);
    let before = tree(&outside);

    for (action, slot) in [
        (RETIRE_ACTION, FIRST_SLOT),
        (RESTORE_ACTION, FIRST_SLOT),
        (FINISH_ACTION, SECOND_SLOT),
        (REMOVE_ACTION, SECOND_SLOT),
    ] {
        run_action(action, &install.root, slot);

        assert!(running.all_alive(), "{action}");
        install.assert_untouched();
        assert!(!install.root.join("paneflow.exe").exists(), "{action}");
        assert_eq!(tree(&outside), before, "{action}");
        assert_eq!(
            std::fs::read(outside.join("paneflow.exe")).unwrap(),
            b"outside".to_vec()
        );
    }
}

#[test]
fn a_junction_for_the_retired_or_helper_folder_is_never_followed() {
    for linked in ["retired", "bin"] {
        let install = Install::new();
        let outside = install.outside();
        if linked == "bin" {
            std::fs::create_dir_all(&outside).unwrap();
            for file in ["codex.exe", "paneflow-ai-hook.exe"] {
                std::fs::rename(install.root.join("bin").join(file), outside.join(file)).unwrap();
            }
            std::fs::remove_dir(install.root.join("bin")).unwrap();
        }
        junction(&install.root.join(linked), &outside);
        let mut running = Running::new();
        install.start(&mut running);
        let before = tree(&outside);

        for action in [RETIRE_ACTION, RESTORE_ACTION] {
            run_action(action, &install.root, FIRST_SLOT);

            assert!(running.all_alive(), "{linked} {action}");
            assert!(install.host.is_file(), "{linked} {action}");
            assert!(install.agent.is_file(), "{linked} {action}");
            assert_eq!(tree(&outside), before, "{linked} {action}");
        }
    }
}

#[test]
fn a_folder_writable_by_other_users_is_left_alone() {
    for writable in ["root", "parent"] {
        let install = Install::new();
        if writable == "root" {
            grant(&install.root, AUTHENTICATED_USERS, "(OI)(CI)M");
        } else {
            grant(install.root.parent().unwrap(), AUTHENTICATED_USERS, "(D)");
        }
        let mut running = Running::new();
        install.start(&mut running);

        run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);

        assert!(running.all_alive(), "{writable}");
        install.assert_untouched();
        assert!(!install.retired().exists(), "{writable}");
    }
}

#[test]
fn a_fresh_install_or_an_uninstall_removes_free_retired_files() {
    for action in [FINISH_ACTION, REMOVE_ACTION] {
        let install = Install::new();
        let mut running = Running::new();
        install.start(&mut running);
        run_action(RETIRE_ACTION, &install.root, FIRST_SLOT);
        assert!(install.slot(FIRST_SLOT).join("paneflow-host.exe").is_file());
        if action == FINISH_ACTION {
            std::fs::write(&install.agent, b"new agent shim").unwrap();
        }

        run_action(action, &install.root, SECOND_SLOT);

        assert!(running.all_alive(), "{action}");
        assert!(install.slot(FIRST_SLOT).join("paneflow-host.exe").is_file());

        running.stop();
        std::fs::remove_file(&install.hook).unwrap();
        std::fs::remove_file(&install.license).unwrap();
        run_action(action, &install.root, SECOND_SLOT);

        assert!(!install.retired().exists(), "{action}");
        assert_eq!(install.root.exists(), action == FINISH_ACTION, "{action}");
        assert!(install.versioned.is_file(), "{action}");
    }
}

#[test]
fn an_install_folder_reached_through_a_junction_is_left_alone() {
    let install = Install::new();
    let mut running = Running::new();
    install.start(&mut running);
    let linked = install.base.join("linked");
    junction(&linked, install.root.parent().unwrap());
    let through = linked.join(install.root.file_name().unwrap());

    for (action, slot) in [(RETIRE_ACTION, FIRST_SLOT), (REMOVE_ACTION, SECOND_SLOT)] {
        run_action(action, &through, slot);

        assert!(running.all_alive(), "{action}");
        install.assert_untouched();
        assert!(!install.retired().exists(), "{action}");
    }
}
