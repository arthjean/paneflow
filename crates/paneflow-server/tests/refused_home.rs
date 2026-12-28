#![cfg(debug_assertions)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::one_server::server_executable;

fn run(root: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(server_executable())
        .args(args)
        .current_dir(root.join("folder"))
        .env(paneflow_home::TEST_USER_HOME_ENV, root.join("user"))
        .env(paneflow_home::HOME_ENV, home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_server_refuses_an_unusable_home_and_leaves_the_default_one_alone() {
    let root = tempfile::tempdir().unwrap();
    let folders = ["user", "folder"].map(|name| root.path().join(name));
    for folder in &folders {
        std::fs::create_dir(folder).unwrap();
    }
    let file = root.path().join("notes.txt");
    std::fs::write(&file, "mine").unwrap();
    let chosen = root.path().join("chosen");
    let chosen = chosen.to_str().unwrap();
    let mut homes = vec![
        (
            Path::new("state/home").to_path_buf(),
            "which is not a full path",
        ),
        (file, "which is a file"),
    ];
    if cfg!(windows) {
        homes.push((root.path().join("a<b"), "but no folder can be made there"));
    }
    for (home, reason) in homes {
        let expected = format!(
            "paneflow-server: PANEFLOW_HOME is \"{}\", {reason}",
            home.display()
        );
        let mut commands = vec![vec!["serve", "--exit-empty"]];
        if !reason.contains("made") {
            commands.push(vec!["identity"]);
            commands.push(vec!["session", "list"]);
            commands.push(vec!["--home", chosen, "serve", "--exit-empty"]);
        }
        for args in commands {
            let refused = run(root.path(), &home, &args);
            let said = String::from_utf8_lossy(&refused.stderr);
            assert_eq!(refused.status.code(), Some(2), "{args:?}: {said}");
            assert!(said.contains(&expected), "{args:?}: {said}");
            assert!(refused.stdout.is_empty(), "{args:?}");
            for folder in &folders {
                assert_eq!(
                    std::fs::read_dir(folder).unwrap().count(),
                    0,
                    "{args:?} wrote in {}",
                    folder.display()
                );
            }
            assert!(!Path::new(chosen).exists(), "{args:?}");
        }
    }
}
