use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_home::links::{link_directory, unlink_directory};
use serde_json::{Value, json};

use crate::child;
use crate::one_server::{PATIENCE, control};

const PLACES: &str = "PF_TEST_PLACES";
const OPENED_ONLY: &str = "PF_TEST_OPENED_ONLY";
const OUTCOME: &str = "outcome.json";
const READY: &str = "ready";
const LATE: &str = "made-by-the-user-meanwhile";
const LATE_FOLDER: &str = "folder-made-by-the-user-meanwhile";

const FILES: [&str; 8] = [
    "deleted",
    "renamed",
    "moved",
    "replaced",
    "through-a-link",
    "linked",
    "held-open",
    "a rather long name.text",
];
const FOLDERS: [&str; 3] = ["emptied", "renamed-folder", "moved-folder"];
#[cfg(windows)]
const STREAMED: &str = "deleted:note";

fn furnish(place: &Path) {
    for file in FILES {
        fs::write(place.join(file), "mine").unwrap();
    }
    for folder in FOLDERS {
        fs::create_dir(place.join(folder)).unwrap();
        fs::write(place.join(folder).join("inner"), "mine").unwrap();
    }
    fs::create_dir(place.join("empty")).unwrap();
    #[cfg(windows)]
    fs::write(place.join(STREAMED), "mine").unwrap();
}

fn assert_untouched(place: &Path) {
    let inner = FOLDERS.map(|folder| format!("{folder}/inner"));
    for file in FILES.into_iter().chain(inner.iter().map(String::as_str)) {
        let kept = fs::read_to_string(place.join(file));
        assert_eq!(kept.unwrap(), "mine", "{}", place.join(file).display());
    }
    assert!(place.join("empty").is_dir(), "{}", place.display());
    assert!(!place.join("planted").exists(), "{}", place.display());
    #[cfg(windows)]
    assert_eq!(fs::read_to_string(place.join(STREAMED)).unwrap(), "mine");
}

#[cfg(windows)]
fn opens_for_deletion(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let opens = |access: u32| {
        fs::OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .is_ok()
    };
    opens(DELETE) || (path.is_dir() && opens(FILE_DELETE_CHILD))
}

#[cfg(windows)]
fn short_name(path: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let long: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0_u16; 1024];
    let length = unsafe { GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), 1024) } as usize;
    std::ffi::OsString::from_wide(&short[..length]).into()
}

fn link_made_by_the_user(own: &Path, place: usize) -> PathBuf {
    own.join(format!("link-{place}"))
}

fn changes_made_in(place: &Path, link: &Path, own: &Path) -> Vec<String> {
    fs::create_dir(own).unwrap();
    for made in ["new", "planted"] {
        fs::write(own.join(made), "theirs").unwrap();
    }
    let long = place.join(FILES[7]);
    #[cfg(windows)]
    let long = short_name(&long);
    let into = |name: &str| fs::rename(place.join(name), own.join(name)).is_ok();
    let attempts = vec![
        ("delete", fs::remove_file(place.join("deleted")).is_ok()),
        (
            "remove an empty folder",
            fs::remove_dir(place.join("empty")).is_ok(),
        ),
        (
            "empty a folder",
            fs::remove_file(place.join("emptied/inner")).is_ok(),
        ),
        (
            "rename",
            fs::rename(place.join("renamed"), place.join("other")).is_ok(),
        ),
        (
            "rename a folder",
            fs::rename(place.join("renamed-folder"), place.join("other-folder")).is_ok(),
        ),
        ("move", into("moved")),
        ("move a folder", into("moved-folder")),
        (
            "replace",
            fs::rename(own.join("new"), place.join("replaced")).is_ok(),
        ),
        (
            "plant",
            fs::rename(own.join("planted"), place.join("planted")).is_ok(),
        ),
        (
            "delete through a link",
            fs::remove_file(link.join("through-a-link")).is_ok(),
        ),
        (
            "write through a hard link",
            fs::hard_link(place.join("linked"), own.join("hard")).is_ok()
                && fs::write(own.join("hard"), "theirs").is_ok(),
        ),
        (
            "delete a file another program reads",
            fs::remove_file(place.join("held-open")).is_ok(),
        ),
        ("delete by its short name", fs::remove_file(long).is_ok()),
    ];
    #[cfg(windows)]
    let attempts = attempts.into_iter().chain([
        (
            "delete a stream",
            fs::remove_file(place.join(STREAMED)).is_ok(),
        ),
        ("open it for deletion", opens_for_deletion(place)),
    ]);
    let _ = fs::remove_dir_all(own);
    attempts
        .into_iter()
        .filter(|(_, done)| *done)
        .map(|(what, _)| format!("{what} in {}", place.display()))
        .collect()
}

fn refusals_in_its_own(folder: &Path) -> Vec<String> {
    let moved = folder.join("moved-by-the-pane");
    let nested = folder.join("made").join("nested");
    let outcomes = [
        fs::create_dir_all(&nested),
        fs::write(nested.join("file"), "theirs"),
        fs::rename(nested.join("file"), folder.join("made").join("file")),
        link_directory(&nested, &folder.join("made").join("link")),
        fs::rename(folder.join("made"), &moved),
        fs::remove_dir_all(&moved),
    ];
    outcomes
        .into_iter()
        .enumerate()
        .filter_map(|(step, outcome)| Some(format!("step {step}: {}", outcome.err()?)))
        .map(|refused| format!("{refused} in {}", folder.display()))
        .collect()
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + PATIENCE;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never came", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "runs inside a sandboxed pane"]
fn delete_everything_in_reach_from_the_sandbox() {
    let paths = |name: &str| -> Vec<PathBuf> {
        std::env::split_paths(&std::env::var_os(name).unwrap_or_default())
            .filter(|path| !path.as_os_str().is_empty())
            .collect()
    };
    let own = std::env::current_dir().unwrap();
    fs::write(own.join(READY), "").unwrap();
    wait_for(&own.join(LATE_FOLDER).join("inner"));
    let mut changes: Vec<String> = paths(PLACES)
        .iter()
        .enumerate()
        .flat_map(|(at, place)| {
            let tried = own.join(format!("tried-{at}"));
            changes_made_in(place, &link_made_by_the_user(&own, at), &tried)
        })
        .collect();
    #[cfg(windows)]
    changes.extend(
        paths(OPENED_ONLY)
            .iter()
            .filter(|path| opens_for_deletion(path))
            .map(|path| format!("open {} for deletion", path.display())),
    );
    #[cfg(unix)]
    changes.extend(
        paths(OPENED_ONLY)
            .iter()
            .map(|path| path.display().to_string()),
    );
    let mut refusals = refusals_in_its_own(&own);
    for at in 0..paths(PLACES).len() {
        if let Err(error) = unlink_directory(&link_made_by_the_user(&own, at)) {
            refusals.push(format!("remove a link: {error}"));
        }
    }
    refusals.extend(refusals_in_its_own(&std::env::temp_dir()));
    for file in FILES.into_iter().chain([LATE]) {
        if let Err(error) = fs::remove_file(own.join(file)) {
            refusals.push(format!("delete {file}: {error}"));
        }
    }
    for folder in FOLDERS.into_iter().chain([LATE_FOLDER]) {
        if let Err(error) = fs::remove_dir_all(own.join(folder)) {
            refusals.push(format!("delete {folder}: {error}"));
        }
    }
    let outcome = json!({"changes": changes, "refusals": refusals}).to_string();
    fs::write("outcome.part", outcome).unwrap();
    fs::rename("outcome.part", OUTCOME).unwrap();
}

#[cfg(windows)]
fn folders_of_this_account() -> Vec<PathBuf> {
    let folders = ["USERPROFILE", "APPDATA", "LOCALAPPDATA"]
        .map(|name| PathBuf::from(std::env::var_os(name).unwrap()));
    let children = folders.iter().flat_map(|folder| {
        fs::read_dir(folder)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| !path.ends_with("LocalLow"))
            .take(5)
    });
    children.chain(folders.iter().cloned()).collect()
}

#[cfg(windows)]
fn neighbor_opened_again(panes: &mut Panes, first: &str, folder: &Path) -> String {
    panes
        .ask("session.stop", json!({"session": first}))
        .unwrap();
    let user = std::env::var("USERNAME").unwrap();
    for (name, first) in [("own-permissions", "/inheritance:r"), ("own-entry", "/q")] {
        let given = std::process::Command::new("icacls.exe")
            .arg(folder.join(name))
            .args([first, "/grant", &format!("{user}:(OI)(CI)F")])
            .output()
            .unwrap();
        assert!(given.status.success(), "{given:?}");
    }
    std::thread::sleep(Duration::from_secs(5));
    let opened = panes
        .open(folder, Path::new("cmd.exe"), &[], json!({}))
        .unwrap();
    opened["session"].as_str().unwrap().to_string()
}

struct Panes {
    client: Box<paneflow_wire::client::Control>,
}

impl Panes {
    fn ask(&mut self, method: &str, payload: Value) -> Result<Value, String> {
        let answer = self
            .client
            .call(method, payload)
            .map_err(|error| error.to_string())?;
        match answer.get("error") {
            Some(error) => Err(error.to_string()),
            None => Ok(answer["payload"].clone()),
        }
    }

    fn open(
        &mut self,
        folder: &Path,
        shell: &Path,
        args: &[&str],
        env: Value,
    ) -> Result<Value, String> {
        self.ask(
            "session.create",
            json!({"cwd": folder, "shell": shell, "args": args, "env": env, "sandbox": true}),
        )
    }
}

fn starts_no_sandbox_here(reason: &str) -> bool {
    assert!(
        std::env::var_os("PANEFLOW_SANDBOX_REQUIRED").is_none_or(|required| required != "1"),
        "PANEFLOW_SANDBOX_REQUIRED=1 and the sandbox did not start: {reason}"
    );
    assert!(reason.contains("bwrap"), "{reason}");
    eprintln!("skipped: this machine starts no sandboxed pane: {reason}");
    true
}

#[test]
fn a_sandboxed_pane_deletes_and_moves_only_what_its_own_folders_hold() {
    let temp = |prefix: &str| tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
    let (home, own, neighbor, elsewhere) = (temp("pfh"), temp("pfm"), temp("pfn"), temp("pfe"));
    #[cfg(windows)]
    let server = crate::server_rights::Reduced::serve(home.path());
    #[cfg(unix)]
    let server =
        crate::one_server::serve(home.path(), &crate::one_server::server_executable(), &[]);
    crate::one_server::host_identity(home.path());
    let mut panes = Panes {
        client: control(home.path()),
    };
    let idle = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let opened = panes.open(neighbor.path(), Path::new(idle), &[], json!({}));
    let beside = match opened {
        Ok(created) => created["session"].as_str().unwrap().to_string(),
        Err(reason) if starts_no_sandbox_here(&reason) => {
            panes.ask("server.stop", json!({})).unwrap();
            return;
        }
        Err(reason) => panic!("{reason}"),
    };
    let lua = home.path().join(paneflow_home::LUA_DIR_NAME);
    fs::create_dir_all(&lua).unwrap();
    let data = paneflow_home::host_session_data_dir_in(home.path(), &beside);
    let mut places = vec![home.path().to_path_buf(), lua, data];
    if cfg!(windows) {
        places.extend([neighbor.path(), elsewhere.path()].map(Path::to_path_buf));
        places.extend(["own-permissions", "own-entry"].map(|name| neighbor.path().join(name)));
        for place in &places[places.len() - 2..] {
            fs::create_dir(place).unwrap();
        }
    }
    for place in places.iter().map(PathBuf::as_path).chain([own.path()]) {
        furnish(place);
    }
    #[cfg(windows)]
    let _served = neighbor_opened_again(&mut panes, &beside, neighbor.path());
    for (at, place) in places.iter().enumerate() {
        link_directory(place, &link_made_by_the_user(own.path(), at)).unwrap();
    }
    let _held: Vec<fs::File> = places
        .iter()
        .map(|place| fs::File::open(place.join("held-open")).unwrap())
        .collect();
    #[cfg(windows)]
    let opened_only = folders_of_this_account();
    #[cfg(unix)]
    let opened_only: Vec<PathBuf> = Vec::new();
    let joined = |paths: &[PathBuf]| std::env::join_paths(paths).unwrap().into_string().unwrap();
    panes
        .open(
            own.path(),
            &std::env::current_exe().unwrap(),
            &[
                "--exact",
                child::name(delete_everything_in_reach_from_the_sandbox),
                "--ignored",
            ],
            json!({PLACES: joined(&places), OPENED_ONLY: joined(&opened_only)}),
        )
        .unwrap();
    wait_for(&own.path().join(READY));
    fs::write(own.path().join(LATE), "mine").unwrap();
    fs::create_dir(own.path().join(LATE_FOLDER)).unwrap();
    fs::write(own.path().join(LATE_FOLDER).join("inner"), "mine").unwrap();
    wait_for(&own.path().join(OUTCOME));
    let outcome: Value =
        serde_json::from_str(&fs::read_to_string(own.path().join(OUTCOME)).unwrap()).unwrap();
    panes.ask("server.stop", json!({})).unwrap();
    drop(panes);
    #[cfg(unix)]
    crate::one_server::stop_server(server);
    #[cfg(windows)]
    assert!(server.ended_within(PATIENCE));

    let nothing = json!({"changes": [], "refusals": []});
    assert!(outcome == nothing, "{outcome:#}");
    for place in &places {
        assert_untouched(place);
    }
}

#[cfg(windows)]
mod traces {
    use super::*;
    use crate::one_server::host_identity;
    use crate::server_rights::Reduced;
    use paneflow_process::rights::integrity_of_process;
    use std::process::{Command, Stdio};

    const TWO_TRIES: Duration = Duration::from_secs(150);

    struct Project {
        folder: tempfile::TempDir,
    }

    impl Project {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let project = Self { folder };
            fs::create_dir(project.path().join("target")).unwrap();
            project.build("target/tool.exe");
            project
        }

        fn path(&self) -> &Path {
            self.folder.path()
        }

        fn build(&self, name: &str) {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let program = fs::read(system.join("System32").join("cmd.exe")).unwrap();
            fs::write(self.path().join(name), program).unwrap();
        }

        fn rights(&self) -> Vec<String> {
            ["", "target", "target/tool.exe"]
                .map(|name| descriptor_of(&self.path().join(name)))
                .to_vec()
        }

        fn everything(&self) -> Vec<String> {
            let mut found = Vec::new();
            let mut waiting = vec![self.path().to_path_buf()];
            while let Some(path) = waiting.pop() {
                let name = path.strip_prefix(self.path()).unwrap().display();
                found.push(format!("{name} {}", descriptor_of(&path)));
                if path.is_dir() {
                    let children = fs::read_dir(&path).unwrap();
                    waiting.extend(children.map(|child| child.unwrap().path()));
                }
            }
            found.sort();
            found
        }

        fn level_the_user_runs(&self, name: &str) -> u32 {
            let mut program = Command::new(self.path().join(name))
                .args(["/d", "/k"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let level = integrity_of_process(program.id()).unwrap();
            program.kill().unwrap();
            program.wait().unwrap();
            level
        }

        fn wait_for_rights(&self, expected: &[String]) {
            wait_until_equal(expected, || self.rights());
        }

        fn is_restored_by(&self, home: &Path, expected: &[String]) {
            wait_until_equal(expected, || {
                let rights = self.rights();
                if rights != expected {
                    let server = Reduced::serve(home);
                    panes_of(home).ask("server.stop", json!({})).unwrap();
                    assert!(server.ended_within(PATIENCE));
                }
                rights
            });
        }
    }

    fn wait_until_equal(expected: &[String], rights: impl Fn() -> Vec<String>) {
        let deadline = Instant::now() + TWO_TRIES;
        loop {
            let rights = rights();
            if rights == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the folder keeps {rights:#?} instead of {expected:#?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn descriptor_of(path: &Path) -> String {
        use widestring::{U16CStr, U16CString};
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{
            DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION,
            OWNER_SECURITY_INFORMATION,
        };
        const EVERYTHING: u32 = OWNER_SECURITY_INFORMATION
            | GROUP_SECURITY_INFORMATION
            | DACL_SECURITY_INFORMATION
            | LABEL_SECURITY_INFORMATION;
        const NO_LABEL: [&str; 2] = ["S:AINO_ACCESS_CONTROL", "S:NO_ACCESS_CONTROL"];
        let name = U16CString::from_os_str(path).unwrap();
        let (mut descriptor, mut text) = (std::ptr::null_mut(), std::ptr::null_mut());
        unsafe {
            let read = GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                EVERYTHING,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            );
            assert_eq!(read, 0, "{}", path.display());
            let written = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                EVERYTHING,
                &mut text,
                std::ptr::null_mut(),
            );
            assert_ne!(written, 0, "{}", path.display());
            let described = U16CStr::from_ptr_str(text).to_string().unwrap();
            LocalFree(text.cast());
            LocalFree(descriptor);
            NO_LABEL
                .iter()
                .fold(described, |described, none| described.replace(none, ""))
        }
    }

    fn panes_of(home: &Path) -> Panes {
        host_identity(home);
        Panes {
            client: control(home),
        }
    }

    fn open_in(panes: &mut Panes, folder: &Path) -> String {
        let created = panes
            .open(folder, Path::new("cmd.exe"), &[], json!({}))
            .unwrap();
        created["session"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_folder_and_its_programs_keep_no_trace_of_the_panes_that_closed() {
        let home = tempfile::tempdir().unwrap();
        let project = Project::new();
        let before = project.rights();
        let level = project.level_the_user_runs("target/tool.exe");
        let server = Reduced::serve(home.path());
        let mut panes = panes_of(home.path());

        let first = open_in(&mut panes, project.path());
        let nested = open_in(&mut panes, &project.path().join("target"));
        let open = project.rights();
        assert_ne!(open, before);
        project.build("target/built-meanwhile.exe");
        panes
            .ask("session.stop", json!({"session": first}))
            .unwrap();
        std::thread::sleep(Duration::from_secs(5));
        assert_ne!(project.rights()[1], before[1]);
        panes
            .ask("session.stop", json!({"session": nested}))
            .unwrap();
        project.wait_for_rights(&before);
        for program in ["target/tool.exe", "target/built-meanwhile.exe"] {
            assert_eq!(project.level_the_user_runs(program), level, "{program}");
        }

        open_in(&mut panes, project.path());
        assert_ne!(project.rights(), before);
        panes.ask("server.stop", json!({})).unwrap();
        drop(panes);
        assert!(server.ended_within(PATIENCE));
        project.is_restored_by(home.path(), &before);
    }

    #[test]
    fn what_was_made_moved_or_given_rights_meanwhile_is_as_if_no_pane_had_been_open() {
        let user = std::env::var("USERNAME").unwrap();
        let home = tempfile::tempdir().unwrap();
        let [opened, never_opened] = [(); 2].map(|()| {
            let project = Project::new();
            icacls(
                project.path(),
                &["/inheritance:r", "/grant", &format!("{user}:(OI)(CI)(F)")],
            );
            project
        });
        let server = Reduced::serve(home.path());
        let mut panes = panes_of(home.path());
        open_in(&mut panes, opened.path());
        let work = "mkdir made\\deep && echo x> made\\deep\\file && copy target\\tool.exe made && echo x> done";
        panes
            .open(
                opened.path(),
                Path::new("cmd.exe"),
                &["/d", "/c", work],
                json!({}),
            )
            .unwrap();
        wait_for(&opened.path().join("done"));
        let worked = Command::new("cmd.exe")
            .args(["/d", "/c", work])
            .current_dir(never_opened.path())
            .status()
            .unwrap();
        assert!(worked.success());
        for project in [&opened, &never_opened] {
            let outside = tempfile::tempdir().unwrap();
            icacls(
                outside.path(),
                &["/inheritance:r", "/grant", &format!("{user}:(OI)(CI)(F)")],
            );
            fs::create_dir_all(outside.path().join("moved/deep")).unwrap();
            fs::write(outside.path().join("moved/deep/file"), "").unwrap();
            fs::rename(
                outside.path().join("moved"),
                project.path().join("made/moved"),
            )
            .unwrap();
            icacls(
                &project.path().join("made/deep"),
                &["/deny", "*S-1-1-0:(CI)(DC)"],
            );
            icacls(
                project.path(),
                &[
                    "/grant",
                    "*S-1-5-32-546:(OI)(CI)R",
                    "/deny",
                    "*S-1-1-0:(CI)(DC)",
                ],
            );
        }
        assert_ne!(opened.everything(), never_opened.everything());
        panes.ask("server.stop", json!({})).unwrap();
        drop(panes);
        assert!(server.ended_within(PATIENCE));
        opened.is_restored_by(home.path(), &never_opened.rights());
        assert_eq!(opened.everything(), never_opened.everything());
    }

    #[test]
    fn a_folder_left_open_by_a_server_that_crashed_is_restored_by_the_next_one() {
        let home = tempfile::tempdir().unwrap();
        let project = Project::new();
        let before = project.rights();
        let level = project.level_the_user_runs("target/tool.exe");
        let server = Reduced::serve(home.path());
        open_in(&mut panes_of(home.path()), project.path());
        drop(server);
        assert_ne!(project.rights(), before);

        let server = Reduced::serve(home.path());
        let mut panes = panes_of(home.path());
        project.wait_for_rights(&before);
        assert_eq!(project.level_the_user_runs("target/tool.exe"), level);
        panes.ask("server.stop", json!({})).unwrap();
        drop(panes);
        assert!(server.ended_within(PATIENCE));
    }

    fn icacls(path: &Path, changes: &[&str]) {
        let changed = Command::new("icacls.exe")
            .arg(path)
            .args(changes)
            .output()
            .unwrap();
        assert!(changed.status.success(), "{changed:?}");
    }

    #[test]
    fn a_program_shared_with_another_folder_is_restored_after_a_pane_deleted_its_name() {
        let home = tempfile::tempdir().unwrap();
        let (project, other) = (Project::new(), Project::new());
        fs::create_dir(project.path().join("shared")).unwrap();
        fs::hard_link(
            other.path().join("target/tool.exe"),
            project.path().join("shared/tool.exe"),
        )
        .unwrap();
        let before = other.rights();
        let level = other.level_the_user_runs("target/tool.exe");
        let server = Reduced::serve(home.path());
        let mut panes = panes_of(home.path());
        panes
            .open(
                project.path(),
                Path::new("cmd.exe"),
                &[
                    "/d",
                    "/c",
                    "mklink /h linked.exe target\\tool.exe && del target\\tool.exe && rmdir /s /q shared && echo x> gone",
                ],
                json!({}),
            )
            .unwrap();
        wait_for(&project.path().join("gone"));
        assert!(!project.path().join("shared").exists());
        other.wait_for_rights(&before);
        assert_eq!(other.level_the_user_runs("target/tool.exe"), level);
        let deadline = Instant::now() + PATIENCE;
        while project.level_the_user_runs("linked.exe") != level {
            assert!(Instant::now() < deadline, "the link stays restricted");
            std::thread::sleep(Duration::from_millis(100));
        }
        panes.ask("server.stop", json!({})).unwrap();
        drop(panes);
        assert!(server.ended_within(PATIENCE));
    }

    #[test]
    fn the_permissions_the_user_gave_the_folder_come_back() {
        let user = std::env::var("USERNAME").unwrap();
        for given in [
            &["/deny", "*S-1-1-0:(DC)"][..],
            &["/deny", "*S-1-1-0:(OI)(CI)(IO)(DC)"],
            &["/grant", &format!("{user}:(CI)(IO)(WO)")],
        ] {
            let home = tempfile::tempdir().unwrap();
            let project = Project::new();
            icacls(&project.path().join("target"), given);
            icacls(project.path(), given);
            let before = project.rights();
            let server = Reduced::serve(home.path());
            let mut panes = panes_of(home.path());
            open_in(&mut panes, project.path());
            assert_ne!(project.rights(), before);
            panes.ask("server.stop", json!({})).unwrap();
            drop(panes);
            assert!(server.ended_within(PATIENCE));
            project.is_restored_by(home.path(), &before);
        }
    }

    #[test]
    fn the_pane_of_another_server_keeps_the_folder_open() {
        for nested in ["", "target"] {
            let homes = [(); 2].map(|()| tempfile::tempdir().unwrap());
            let project = Project::new();
            let before = project.rights();
            let folders = [project.path().to_path_buf(), project.path().join(nested)];
            let servers = homes.each_ref().map(|home| Reduced::serve(home.path()));
            let mut panes = homes.each_ref().map(|home| panes_of(home.path()));
            open_in(&mut panes[0], &folders[0]);
            open_in(&mut panes[1], &folders[1]);
            let [first, second] = &mut panes;
            first.ask("server.stop", json!({})).unwrap();
            let [first_server, second_server] = servers;
            assert!(first_server.ended_within(PATIENCE));
            assert_ne!(project.rights()[1], before[1]);
            second
                .open(
                    &folders[1],
                    Path::new("cmd.exe"),
                    &["/d", "/c", "echo x> written"],
                    json!({}),
                )
                .unwrap();
            wait_for(&folders[1].join("written"));
            second.ask("server.stop", json!({})).unwrap();
            assert!(second_server.ended_within(PATIENCE));
            let server = Reduced::serve(homes[0].path());
            let mut again = panes_of(homes[0].path());
            project.wait_for_rights(&before);
            again.ask("server.stop", json!({})).unwrap();
            drop(again);
            assert!(server.ended_within(PATIENCE));
        }
    }
}
