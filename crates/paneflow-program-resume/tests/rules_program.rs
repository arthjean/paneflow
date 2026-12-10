#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use paneflow_program_resume::rules::{
    Fact, FileView, OwnerFacts, ParentKind, PathStyle, ProgramCheck, UntrustedReason,
    check_program, is_interpreter, is_shell, resolve_program,
};

#[derive(Default)]
struct Files {
    files: BTreeSet<String>,
    shims: BTreeMap<String, String>,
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
}

fn facts(executable: &str, path: &str, cwd: &str) -> OwnerFacts {
    OwnerFacts {
        executable: Fact::Known(executable.to_owned()),
        argv: Fact::Known(vec![executable.to_owned()]),
        path: Fact::Known(Some(path.to_owned())),
        pathext: None,
        cwd: Fact::Known(cwd.to_owned()),
        parents: Fact::Known(vec![ParentKind::Shell]),
    }
}

fn check(
    program: &str,
    facts: &OwnerFacts,
    files: &Files,
) -> Result<ProgramCheck, UntrustedReason> {
    check_program(program, facts, PathStyle::Unix, files)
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
    let checked = check_program("claude", &owner, PathStyle::Windows, &files).unwrap();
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
