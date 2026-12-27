#![allow(clippy::unwrap_used, clippy::panic)]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{MissingRights, Remedy, missing_rights_in, same_in_every_shell};
use crate::administrator_files::{
    changed_only_by_the_system, folder_on_a_server_drive, open_only_to_the_system,
};
use paneflow_process::rights::{kept_by_this_process, only_as_an_ordinary_program};

const SHELLS: [&str; 3] = ["cmd.exe", "powershell.exe", "pwsh.exe"];

fn run_in(shell: &str, line: &str, from: &Path) {
    let mut started = Command::new(shell);
    started.current_dir(from);
    if shell == "cmd.exe" {
        started.raw_arg(format!("/d /c {line}"));
    } else {
        started.args(["-NoProfile", "-NonInteractive", "-Command", line]);
    }
    started.output().unwrap();
}

fn rights_of(path: &Path) -> String {
    let listed = Command::new("icacls.exe").arg(path).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout).into_owned()
}

fn missing_for_the_user(home: &Path, file: &Path) -> MissingRights {
    only_as_an_ordinary_program(|| missing_rights_in(home, file))
        .unwrap()
        .unwrap_or_else(|| panic!("this account may use a file with {}", rights_of(file)))
}

fn refused_in(home: &Path) -> Remedy {
    let file = home.join("state.db");
    std::fs::write(&file, b"kept").unwrap();
    changed_only_by_the_system(&file).kept();
    missing_for_the_user(home, &file).remedy
}

fn names_beside(parent: &Path) -> Vec<PathBuf> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(parent)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    names
}

fn join(link: &Path, target: &Path) {
    let made = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

fn runs_the_same_in_every_shell(name: &str) -> bool {
    let mut offered = false;
    for shell in SHELLS {
        let folder = tempfile::tempdir().unwrap();
        let parent = folder.path().join("parent");
        let home = parent.join(name);
        std::fs::create_dir(&parent).unwrap();
        let _restored = folder_on_a_server_drive(&home);
        let parent_before = rights_of(&parent);
        let home_before = rights_of(&home);
        let beside = names_beside(&parent);
        match refused_in(&home) {
            Remedy::Command(line) => {
                offered = true;
                run_in(shell, &line, &parent);
                assert_ne!(rights_of(&home), home_before, "{shell} missed {line}");
            }
            Remedy::Words(words) => {
                assert!(words.contains(&home.display().to_string()), "{words}");
                assert!(words.contains("Security tab"), "{words}");
            }
        }
        assert_eq!(rights_of(&parent), parent_before, "{shell} changed {name}");
        assert_eq!(names_beside(&parent), beside, "{shell} ran {name}");
    }
    offered
}

#[test]
fn the_command_changes_only_the_home_in_every_shell_for_ordinary_names() {
    for name in ["home", ".paneflow", "with a space", "O'Brien (x86)-1_2~3"] {
        assert!(runs_the_same_in_every_shell(name), "{name}");
    }
    let accented: Vec<char> = ('\u{c0}'..='\u{17f}')
        .filter(|letter| letter.is_alphabetic())
        .collect();
    for letters in accented.chunks(64) {
        let name: String = letters.iter().collect();
        assert!(runs_the_same_in_every_shell(&name), "{name}");
    }
}

#[test]
fn a_home_name_never_decides_what_an_administrator_runs() {
    for name in [
        "$pf",
        "a$(1+1)b",
        "a$(New-Item ran)b",
        "back`tick",
        "%TEMP%",
        "100%",
        "a^b",
        "a&b",
        "a;b",
        "bang!x!",
        "\u{201d} & mkdir ran & \u{201d}",
        "\u{201d}; mkdir ran; \u{201c}",
        "\u{ff04}pf",
    ] {
        assert!(!runs_the_same_in_every_shell(name), "{name}");
    }
}

#[test]
fn only_a_named_folder_of_a_local_drive_gets_a_command() {
    for refused in [
        r"D:\",
        r"\\?\D:\",
        r"D:",
        r"D:pf",
        r"pf",
        r"\\server\share\pf",
        r"\\?\UNC\server\share\pf",
        r"\\?\D:\pf.",
        r"\\?\D:\pf \x",
        r"D:\a\..\b",
    ] {
        assert_eq!(same_in_every_shell(Path::new(refused)), None, "{refused}");
    }
    for home in [r"D:\pf", r"D:\pf\", r"D:/pf/", r"\\?\D:\pf"] {
        assert_eq!(
            same_in_every_shell(Path::new(home)).as_deref(),
            Some(r"D:\pf"),
            "{home}"
        );
    }
}

#[test]
fn a_home_written_with_a_trailing_separator_gets_a_command_that_works() {
    for shell in SHELLS {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("home");
        let _restored = folder_on_a_server_drive(&home);
        let before = rights_of(&home);
        let Remedy::Command(line) = refused_in(&PathBuf::from(format!("{}\\", home.display())))
        else {
            panic!("no command")
        };
        run_in(shell, &line, folder.path());
        assert_ne!(rights_of(&home), before, "{shell}: {line}");
    }
}

#[test]
fn a_home_behind_a_junction_is_named_by_the_folder_that_changes() {
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let home = folder.path().join("home");
    join(&home, &real);
    let Remedy::Command(line) = refused_in(&home) else {
        panic!("no command")
    };
    assert!(line.contains(r"\real"), "{line}");
}

fn linked(made: std::io::Result<()>) -> bool {
    match made {
        Ok(()) => true,
        Err(error)
            if error.raw_os_error() == Some(1314) && kept_by_this_process().unwrap().is_none() =>
        {
            eprintln!("skipped: this account cannot make a symbolic link: {error}");
            false
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_file_exchanged_for_a_link_leaves_the_other_file_alone() {
    for shell in SHELLS {
        let folder = tempfile::tempdir().unwrap();
        let other = folder.path().join("other");
        std::fs::write(&other, b"").unwrap();
        let before = rights_of(&other);
        let home = folder.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let file = home.join("window.lock");
        std::fs::write(&file, b"").unwrap();
        open_only_to_the_system(&file).kept();
        let Remedy::Command(line) = missing_for_the_user(&home, &file).remedy else {
            panic!("no command")
        };
        std::fs::remove_file(&file).unwrap();
        if !linked(std::os::windows::fs::symlink_file(&other, &file)) {
            return;
        }
        run_in(shell, &line, folder.path());
        assert_eq!(rights_of(&other), before, "{shell}: {line}");
    }
}

#[test]
fn a_home_exchanged_for_a_link_leaves_the_other_folder_alone() {
    for junction in [true, false] {
        for shell in SHELLS {
            let folder = tempfile::tempdir().unwrap();
            let other = folder.path().join("other");
            std::fs::create_dir(&other).unwrap();
            let before = rights_of(&other);
            let home = folder.path().join("home");
            std::fs::create_dir(&home).unwrap();
            let Remedy::Command(line) = refused_in(&home) else {
                panic!("no command")
            };
            std::fs::remove_dir_all(&home).unwrap();
            if junction {
                join(&home, &other);
            } else if !linked(std::os::windows::fs::symlink_dir(&other, &home)) {
                return;
            }
            run_in(shell, &line, folder.path());
            assert_eq!(rights_of(&other), before, "{shell}: {line}");
        }
    }
}

#[test]
fn a_file_that_cannot_be_read_opens_after_its_command() {
    for shell in SHELLS {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("window.lock");
        std::fs::write(&file, b"").unwrap();
        open_only_to_the_system(&file).kept();
        let missing = missing_for_the_user(home.path(), &file);
        assert!(missing.reason.contains("open"), "{}", missing.reason);
        let Remedy::Command(line) = missing.remedy else {
            panic!("no command")
        };
        run_in(shell, &line, home.path());
        only_as_an_ordinary_program(|| {
            crate::open_lock_file(&file)?;
            crate::make_writable(&file)
        })
        .unwrap()
        .unwrap();
    }
}

#[test]
fn a_file_held_by_a_program_is_not_blamed_on_rights() {
    use std::os::windows::fs::OpenOptionsExt;
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("paneflow.json");
    std::fs::write(&file, b"before").unwrap();
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&file)
        .unwrap();
    let refusal = crate::write_atomically(&file, b"after")
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("Close that program"), "{refusal}");
    assert!(refusal.contains(&file.display().to_string()), "{refusal}");
}
