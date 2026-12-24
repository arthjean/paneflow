#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use paneflow_program_resume::rules::{
    Fact, FileView, OwnerFacts, ParentKind, ParentProgram, PathStyle, ProgramCheck,
    UntrustedReason, check_program, is_interpreter, is_shell, resolve_program,
};

#[derive(Default)]
struct Files {
    files: BTreeSet<String>,
    shims: BTreeMap<String, String>,
    links: BTreeMap<String, String>,
    queries: RefCell<Vec<String>>,
}

impl Files {
    fn with(paths: &[&str]) -> Self {
        Self {
            files: paths.iter().map(|path| (*path).to_owned()).collect(),
            ..Self::default()
        }
    }
}

fn same(left: &str, right: &str) -> bool {
    if left.contains('\\') || right.contains('\\') {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

impl FileView for Files {
    fn is_file(&self, path: &str) -> bool {
        self.queries.borrow_mut().push(path.to_owned());
        self.files.iter().any(|file| same(file, path))
    }

    fn same_file(&self, left: &str, right: &str) -> bool {
        same(left, right)
    }

    fn shim_target(&self, path: &str) -> Option<String> {
        self.shims.get(path).cloned()
    }

    fn real_path(&self, path: &str) -> Option<String> {
        Some(
            self.links
                .get(path)
                .cloned()
                .unwrap_or_else(|| path.to_owned()),
        )
    }
}

fn facts(executable: &str, path: &str, cwd: &str) -> OwnerFacts {
    OwnerFacts {
        executable: Fact::Known(executable.to_owned()),
        argv: Fact::Known(vec![executable.to_owned()]),
        path: Fact::Known(Some(path.to_owned())),
        pathext: None,
        cwd: Fact::Known(cwd.to_owned()),
        parents: Fact::Known(vec![ParentKind::Shell]),
        parent_programs: Vec::new(),
        variables: Default::default(),
    }
}

fn check(
    program: &str,
    facts: &OwnerFacts,
    files: &Files,
) -> Result<ProgramCheck, UntrustedReason> {
    check_program(program, facts, PathStyle::Unix, files, &[])
}

fn passes(path: &str) -> Result<ProgramCheck, UntrustedReason> {
    Ok(ProgramCheck {
        program_path: path.to_owned(),
    })
}

#[test]
fn a_relative_path_entry_is_skipped() {
    let files = Files::with(&["bin/htop", "/usr/bin/htop"]);
    let owner = facts("/usr/bin/htop", "bin:/usr/bin", "/home/u");
    assert_eq!(check("htop", &owner, &files), passes("/usr/bin/htop"));
    assert!(
        !files
            .queries
            .borrow()
            .iter()
            .any(|query| query == "bin/htop")
    );
    let only_relative = Files::with(&["bin/htop"]);
    assert_eq!(
        check(
            "htop",
            &facts("/home/u/bin/htop", "bin", "/home/u"),
            &only_relative
        ),
        Err(UntrustedReason::ProgramNotFound)
    );
}

#[test]
fn no_absolute_entry_holding_the_name_is_program_not_found() {
    let files = Files::with(&["/opt/other"]);
    assert_eq!(
        check(
            "htop",
            &facts("/usr/bin/htop", "/usr/bin:/bin", "/"),
            &files
        ),
        Err(UntrustedReason::ProgramNotFound)
    );
    let mut no_path = facts("/usr/bin/htop", "", "/");
    no_path.path = Fact::Known(None);
    assert_eq!(
        check("htop", &no_path, &files),
        Err(UntrustedReason::ProgramNotFound)
    );
    assert_eq!(
        check("/usr/bin/htop", &facts("/usr/bin/htop", "", "/"), &files),
        Err(UntrustedReason::ProgramNotFound)
    );
}

#[test]
fn every_match_inside_the_working_directory_is_program_in_dir() {
    let files = Files::with(&["/repo/bin/claude", "/repo/tools/claude"]);
    assert_eq!(
        check(
            "claude",
            &facts("/usr/bin/claude", "/repo/bin:/repo/tools", "/repo"),
            &files
        ),
        Err(UntrustedReason::ProgramInDir)
    );
    assert_eq!(
        check(
            "claude",
            &facts("/repo/tools/claude", "/repo/bin:/repo/tools", "/repo"),
            &files
        ),
        passes("/repo/tools/claude")
    );
    let outside = Files::with(&["/repo/bin/claude", "/usr/bin/claude"]);
    assert_eq!(
        check(
            "claude",
            &facts("/usr/bin/claude", "/repo/bin:/usr/bin", "/repo"),
            &outside
        ),
        passes("/usr/bin/claude")
    );
}

#[test]
fn windows_resolution_uses_the_recorded_pathext() {
    let files = Files::with(&["C:\\npm\\claude.cmd", "C:\\npm\\claude"]);
    let mut owner = facts("C:\\npm\\claude.cmd", "C:\\npm", "C:\\Users\\u");
    owner.pathext = Some(".EXE;.CMD".to_owned());
    let resolved = resolve_program("claude", &owner, PathStyle::Windows, &files).unwrap();
    assert!(
        resolved.to_ascii_lowercase().ends_with("claude.cmd"),
        "{resolved}"
    );
    let checked = check_program("claude", &owner, PathStyle::Windows, &files, &[]).unwrap();
    assert_eq!(checked.program_path, resolved);
}

#[test]
fn windows_resolution_without_pathext_tries_com_exe_bat_cmd_in_order() {
    let files = Files::with(&[]);
    let owner = facts("C:\\bin\\tool.exe", "C:\\bin", "D:\\work");
    assert_eq!(
        resolve_program("tool", &owner, PathStyle::Windows, &files),
        Err(UntrustedReason::ProgramNotFound)
    );
    assert_eq!(
        *files.queries.borrow(),
        vec![
            "C:\\bin\\tool.COM",
            "C:\\bin\\tool.EXE",
            "C:\\bin\\tool.BAT",
            "C:\\bin\\tool.CMD"
        ]
    );
    let both = Files::with(&["C:\\bin\\tool.BAT", "C:\\bin\\tool.EXE"]);
    assert_eq!(
        resolve_program("tool", &owner, PathStyle::Windows, &both),
        Ok("C:\\bin\\tool.EXE".to_owned())
    );
    let typed = Files::with(&["C:\\bin\\tool.exe"]);
    assert_eq!(
        resolve_program("tool.exe", &owner, PathStyle::Windows, &typed),
        Ok("C:\\bin\\tool.exe".to_owned())
    );
}

#[test]
fn a_resolved_path_other_than_the_recorded_executable_is_program_differs() {
    let files = Files::with(&["/usr/bin/codex"]);
    assert_eq!(
        check(
            "codex",
            &facts("/tmp/x/codex", "/usr/bin", "/home/u"),
            &files
        ),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_node_executable_running_the_resolved_script_passes() {
    let files = Files::with(&["/opt/homebrew/bin/claude"]);
    let mut owner = facts("/usr/bin/node", "/opt/homebrew/bin", "/home/u");
    owner.argv = Fact::Known(vec![
        "node".to_owned(),
        "--no-warnings".to_owned(),
        "/opt/homebrew/bin/claude".to_owned(),
    ]);
    assert_eq!(
        check("claude", &owner, &files),
        passes("/opt/homebrew/bin/claude")
    );
    owner.argv = Fact::Known(vec!["node".to_owned(), "/tmp/other.js".to_owned()]);
    assert_eq!(
        check("claude", &owner, &files),
        Err(UntrustedReason::ProgramDiffers)
    );
    let mut not_interpreter = facts("/usr/bin/ruby", "/opt/homebrew/bin", "/home/u");
    not_interpreter.argv = Fact::Known(vec![
        "ruby".to_owned(),
        "/opt/homebrew/bin/claude".to_owned(),
    ]);
    assert_eq!(
        check("claude", &not_interpreter, &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_shim_whose_runtime_resolves_to_the_recorded_executable_passes_as_the_shim() {
    let mut files = Files::with(&["/home/u/.paneflow/bin/claude"]);
    files.shims.insert(
        "/home/u/.paneflow/bin/claude".to_owned(),
        "/usr/local/bin/claude".to_owned(),
    );
    let owner = facts(
        "/usr/local/bin/claude",
        "/home/u/.paneflow/bin:/usr/local/bin",
        "/home/u/code",
    );
    assert_eq!(
        check("claude", &owner, &files),
        passes("/home/u/.paneflow/bin/claude")
    );
    let elsewhere = facts("/opt/claude", "/home/u/.paneflow/bin", "/home/u/code");
    assert_eq!(
        check("claude", &elsewhere, &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_parent_of_kind_other_is_wrapped() {
    let files = Files::with(&["/usr/bin/htop"]);
    let mut owner = facts("/usr/bin/htop", "/usr/bin", "/");
    owner.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
    assert_eq!(check("htop", &owner, &files), Err(UntrustedReason::Wrapped));
}

#[test]
fn shell_and_paneflow_parents_are_not_wrapped() {
    let files = Files::with(&["/usr/bin/htop"]);
    let mut owner = facts("/usr/bin/htop", "/usr/bin", "/");
    owner.parents = Fact::Known(vec![
        ParentKind::Shell,
        ParentKind::Paneflow,
        ParentKind::Shell,
    ]);
    assert_eq!(check("htop", &owner, &files), passes("/usr/bin/htop"));
}

#[test]
fn an_unreadable_fact_is_launch_unreadable() {
    let files = Files::with(&["/usr/bin/htop"]);
    let base = facts("/usr/bin/htop", "/usr/bin", "/");
    let unreadable = [
        OwnerFacts {
            executable: Fact::Unreadable,
            ..base.clone()
        },
        OwnerFacts {
            argv: Fact::Unreadable,
            ..base.clone()
        },
        OwnerFacts {
            path: Fact::Unreadable,
            ..base.clone()
        },
        OwnerFacts {
            cwd: Fact::Unreadable,
            ..base.clone()
        },
        OwnerFacts {
            parents: Fact::Unreadable,
            ..base
        },
    ];
    for owner in unreadable {
        assert_eq!(
            check("htop", &owner, &files),
            Err(UntrustedReason::LaunchUnreadable),
            "{owner:?}"
        );
    }
}

#[test]
fn shells_and_interpreters_are_named_by_their_stem() {
    assert!(is_shell("/bin/bash", PathStyle::Unix));
    assert!(is_shell(
        "C:\\Program Files\\PowerShell\\7\\PWSH.EXE",
        PathStyle::Windows
    ));
    assert!(is_shell(
        "C:\\Windows\\System32\\cmd.exe",
        PathStyle::Windows
    ));
    assert!(!is_shell("/usr/bin/sudo", PathStyle::Unix));
    assert!(!is_shell("/usr/bin/BASH", PathStyle::Unix));
    assert!(is_interpreter("/usr/bin/python3.12", PathStyle::Unix));
    assert!(is_interpreter("C:\\node\\node.exe", PathStyle::Windows));
    assert!(is_interpreter("/usr/bin/bun", PathStyle::Unix));
    assert!(!is_interpreter("/usr/bin/pythonista", PathStyle::Unix));
    assert!(!is_shell("C:\\x\\\u{e9}a\u{e9}", PathStyle::Windows));
    assert!(!is_interpreter("C:\\x\\\u{e9}a\u{e9}", PathStyle::Windows));
}

fn parent(executable: &str, argv: &[&str]) -> Fact<ParentProgram> {
    let argv: Vec<String> = argv.iter().map(|argument| (*argument).to_owned()).collect();
    Fact::Known(ParentProgram::from_argv(executable.to_owned(), &argv))
}

const VIBE_LAUNCHER: &str = "C:\\Users\\Arthur\\.local\\bin\\vibe.exe";
const VIBE_VENV_PYTHON: &str =
    "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\tools\\mistral-vibe\\Scripts\\python.exe";
const BASE_PYTHON: &str =
    "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\python\\cpython-3.14-windows-x86_64-none\\python.exe";
const VIBE_RS: &str = "C:\\Users\\Arthur\\AppData\\Roaming\\uv\\tools\\mistral-vibe\\Lib\\site-packages\\vibe\\_bin\\vibe-rs.exe";
const VIBE_SHIM: &str = "C:\\Users\\Arthur\\.paneflow\\bin\\vibe.exe";
const PWSH: &str = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";

fn windows_vibe_chain() -> OwnerFacts {
    let mut owner = facts(
        VIBE_RS,
        "C:\\Users\\Arthur\\.paneflow\\bin;C:\\Users\\Arthur\\.local\\bin",
        "C:\\work",
    );
    owner.parents = Fact::Known(vec![
        ParentKind::Other,
        ParentKind::Other,
        ParentKind::Other,
        ParentKind::Paneflow,
        ParentKind::Shell,
    ]);
    owner.parent_programs = vec![
        parent(VIBE_VENV_PYTHON, &["python.exe", VIBE_LAUNCHER]),
        parent(BASE_PYTHON, &["python.exe", VIBE_LAUNCHER]),
        parent(VIBE_LAUNCHER, &[VIBE_LAUNCHER]),
        parent(VIBE_SHIM, &["vibe"]),
        parent(PWSH, &["pwsh.exe", "-NoLogo"]),
    ];
    owner
}

#[test]
fn the_windows_vibe_chain_passes_through_its_python_launchers() {
    let files = Files::with(&[VIBE_LAUNCHER]);
    let owner = windows_vibe_chain();
    assert_eq!(
        check_program(VIBE_LAUNCHER, &owner, PathStyle::Windows, &files, &[]),
        passes(VIBE_LAUNCHER)
    );
}

#[test]
fn the_windows_vibe_chain_without_parent_programs_keeps_its_old_verdict() {
    let files = Files::with(&[VIBE_LAUNCHER]);
    let mut owner = windows_vibe_chain();
    owner.parent_programs = Vec::new();
    assert_eq!(
        check_program(VIBE_LAUNCHER, &owner, PathStyle::Windows, &files, &[]),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_node_parent_running_the_same_script_is_not_a_wrapper() {
    let files = Files::with(&["/usr/local/bin/gemini"]);
    let mut owner = facts("/usr/bin/node", "/usr/local/bin", "/home/u");
    owner.argv = Fact::Known(vec![
        "node".to_owned(),
        "--no-warnings=DEP0040".to_owned(),
        "/usr/local/bin/gemini".to_owned(),
    ]);
    owner.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
    owner.parent_programs = vec![
        parent("/usr/bin/node", &["node", "/usr/local/bin/gemini"]),
        parent("/bin/bash", &["bash"]),
    ];
    assert_eq!(
        check("gemini", &owner, &files),
        passes("/usr/local/bin/gemini")
    );
}

#[test]
fn only_the_direct_parent_may_run_the_program_for_its_owner() {
    let files = Files::with(&["/opt/x/bin/x"]);
    let mut owner = facts("/opt/x/lib/helper", "/opt/x/bin", "/home/u");
    owner.parents = Fact::Known(vec![
        ParentKind::Other,
        ParentKind::Other,
        ParentKind::Shell,
    ]);
    owner.parent_programs = vec![
        parent("/usr/bin/env", &["env", "helper"]),
        parent("/usr/bin/python3", &["python3", "/opt/x/bin/x"]),
        parent("/bin/bash", &["bash"]),
    ];
    assert_eq!(
        check("x", &owner, &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_program_file_that_spawns_a_script_owner_does_not_vouch_for_it() {
    let files = Files::with(&["/opt/shims/agy", "/opt/real/agy"]);
    let mut owner = facts("/bin/sh", "/opt/shims:/opt/real", "/home/u");
    owner.argv = Fact::Known(vec!["/bin/sh".to_owned(), "/opt/real/agy".to_owned()]);
    owner.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
    owner.parent_programs = vec![
        parent("/opt/shims/agy", &["agy"]),
        parent("/bin/bash", &["bash"]),
    ];
    assert_eq!(
        check("agy", &owner, &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_parent_running_another_program_is_still_wrapped() {
    let files = Files::with(&["/usr/bin/htop"]);
    let mut owner = facts("/usr/bin/htop", "/usr/bin", "/");
    owner.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
    owner.parent_programs = vec![
        parent("/usr/bin/python3", &["python3", "-u", "/home/u/other.py"]),
        parent("/bin/bash", &["bash"]),
    ];
    assert_eq!(check("htop", &owner, &files), Err(UntrustedReason::Wrapped));
}

#[test]
fn an_unreadable_parent_program_is_judged_by_its_kind() {
    let files = Files::with(&["/usr/bin/htop"]);
    let mut owner = facts("/usr/bin/htop", "/usr/bin", "/");
    owner.parents = Fact::Known(vec![ParentKind::Other, ParentKind::Shell]);
    owner.parent_programs = vec![Fact::Unreadable, parent("/bin/bash", &["bash"])];
    assert_eq!(check("htop", &owner, &files), Err(UntrustedReason::Wrapped));
}

#[test]
fn a_parent_program_keeps_only_its_executable_and_first_plain_argument() {
    let argv: Vec<String> = ["python", "-u", "script.py", "--token", "secret", "rest"]
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect();
    let recorded = ParentProgram::from_argv("/usr/bin/python3".to_owned(), &argv);
    assert_eq!(recorded.script.as_deref(), Some("script.py"));
    let stored = serde_json::to_string(&recorded).unwrap();
    assert_eq!(
        stored,
        r#"{"executable":"/usr/bin/python3","script":"script.py"}"#
    );
    let flags_only: Vec<String> = vec!["bash".to_owned(), "-l".to_owned()];
    let bare = ParentProgram::from_argv("/bin/bash".to_owned(), &flags_only);
    assert_eq!(bare.script, None);
    assert_eq!(
        serde_json::to_string(&bare).unwrap(),
        r#"{"executable":"/bin/bash"}"#
    );
}

#[test]
fn owner_facts_written_before_parent_programs_load_with_them_unknown() {
    let older = r#"{"executable":{"known":"/usr/bin/htop"},"argv":{"known":["htop"]},"path":{"known":"/usr/bin"},"cwd":{"known":"/"},"parents":{"known":["other","shell"]}}"#;
    let owner: OwnerFacts = serde_json::from_str(older).unwrap();
    assert!(owner.parent_programs.is_empty());
    assert_eq!(owner.parent_program(0), None);
    assert_eq!(
        owner.parents,
        Fact::Known(vec![ParentKind::Other, ParentKind::Shell])
    );
    assert!(
        !serde_json::to_string(&owner)
            .unwrap()
            .contains("parent_programs")
    );
}

fn handoff(program: &str, owner: &str, files: &Files) -> Result<ProgramCheck, UntrustedReason> {
    handoff_declared(program, owner, files, &["x-rs"])
}

fn handoff_declared(
    program: &str,
    owner: &str,
    files: &Files,
    exec_into: &[&str],
) -> Result<ProgramCheck, UntrustedReason> {
    let owner = facts(
        owner,
        "/home/u/.paneflow/bin:/opt/root/bin:/usr",
        "/srv/work",
    );
    check_program(program, &owner, PathStyle::Unix, files, exec_into)
}

#[test]
fn a_declared_handoff_inside_the_install_folder_passes() {
    let files = Files::with(&["/opt/root/bin/x"]);
    assert_eq!(
        handoff("x", "/opt/root/lib/x-rs", &files),
        passes("/opt/root/bin/x")
    );
    assert_eq!(
        handoff(
            "/opt/root/bin/x",
            "/opt/root/lib/python3.14/site-packages/x/_bin/x-rs",
            &files
        ),
        passes("/opt/root/bin/x")
    );
}

#[test]
fn a_declared_handoff_outside_the_install_folder_is_program_differs() {
    let files = Files::with(&["/opt/root/bin/x"]);
    assert_eq!(
        handoff("x", "/opt/elsewhere/lib/x-rs", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
    assert_eq!(
        handoff("x", "/opt/rootless/x-rs", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn an_undeclared_name_inside_the_install_folder_is_program_differs() {
    let files = Files::with(&["/opt/root/bin/x"]);
    assert_eq!(
        handoff("x", "/opt/root/lib/other", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn without_a_declaration_a_handoff_is_program_differs() {
    let files = Files::with(&["/opt/root/bin/x"]);
    assert_eq!(
        handoff_declared("x", "/opt/root/lib/x-rs", &files, &[]),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_filesystem_root_is_never_an_install_folder() {
    let files = Files::with(&["/usr/x"]);
    assert_eq!(
        handoff("x", "/lib/x-rs", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn a_drive_root_is_never_an_install_folder() {
    let check_windows = |program: &str, owner: &str| {
        let files = Files::with(&[program]);
        let owner = facts(owner, "C:\\bin", "D:\\work");
        check_program(program, &owner, PathStyle::Windows, &files, &["x-rs"])
    };
    assert_eq!(
        check_windows("C:\\x.exe", "C:\\lib\\x-rs.exe"),
        Err(UntrustedReason::ProgramDiffers)
    );
    assert_eq!(
        check_windows("C:\\bin\\x.exe", "C:\\lib\\x-rs.exe"),
        Err(UntrustedReason::ProgramDiffers)
    );
    assert_eq!(
        check_windows("C:\\root\\bin\\x.exe", "C:\\root\\lib\\X-RS.EXE"),
        passes("C:\\root\\bin\\x.exe")
    );
}

#[test]
fn the_install_folder_of_a_shim_is_the_one_of_its_target() {
    let mut files = Files::with(&["/home/u/.paneflow/bin/x"]);
    files.shims.insert(
        "/home/u/.paneflow/bin/x".to_owned(),
        "/opt/root/bin/x".to_owned(),
    );
    assert_eq!(
        handoff("x", "/opt/root/lib/x-rs", &files),
        passes("/home/u/.paneflow/bin/x")
    );
    assert_eq!(
        handoff("x", "/home/u/.paneflow/lib/x-rs", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn the_install_folder_follows_the_real_file_of_a_linked_launcher() {
    let mut files = Files::with(&["/opt/root/bin/x"]);
    files.links.insert(
        "/opt/root/bin/x".to_owned(),
        "/home/u/.local/share/uv/tools/x/bin/x".to_owned(),
    );
    assert_eq!(
        handoff("x", "/home/u/.local/share/uv/tools/x/lib/x-rs", &files),
        passes("/opt/root/bin/x")
    );
    assert_eq!(
        handoff("x", "/opt/root/lib/x-rs", &files),
        Err(UntrustedReason::ProgramDiffers)
    );
}

#[test]
fn an_absolute_windows_path_without_an_extension_resolves_through_the_recorded_pathext() {
    let files = Files::with(&[VIBE_LAUNCHER]);
    let mut owner = windows_vibe_chain();
    owner.pathext = Some(".COM;.EXE;.BAT;.CMD".to_owned());
    let reported = VIBE_LAUNCHER.trim_end_matches(".exe");
    let resolved = resolve_program(reported, &owner, PathStyle::Windows, &files).unwrap();
    assert!(same(&resolved, VIBE_LAUNCHER), "{resolved}");
    let checked = check_program(reported, &owner, PathStyle::Windows, &files, &[]).unwrap();
    assert!(same(&checked.program_path, VIBE_LAUNCHER), "{checked:?}");
    assert_eq!(
        resolve_program(
            "C:\\Users\\Arthur\\.local\\bin\\missing",
            &owner,
            PathStyle::Windows,
            &files
        ),
        Err(UntrustedReason::ProgramNotFound)
    );
}

#[test]
fn an_absolute_unix_path_is_resolved_only_as_written() {
    let files = Files::with(&["/opt/x/bin/x.exe"]);
    let owner = facts("/opt/x/bin/x.exe", "/usr/bin", "/home/u");
    assert_eq!(
        resolve_program("/opt/x/bin/x", &owner, PathStyle::Unix, &files),
        Err(UntrustedReason::ProgramNotFound)
    );
}
