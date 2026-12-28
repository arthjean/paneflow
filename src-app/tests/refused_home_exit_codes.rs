#![cfg(debug_assertions)]

use std::process::{Command, Stdio};

const REFUSED_LAUNCH: i32 = 78;
const USAGE: i32 = 2;

#[test]
fn a_refused_home_never_exits_like_an_answer_of_the_option_that_was_asked() {
    let user = tempfile::tempdir().unwrap();
    let mut launches = vec![
        (vec!["--update-and-exit"], REFUSED_LAUNCH),
        (vec!["unknown", "--update-and-exit"], REFUSED_LAUNCH),
        (vec!["ls"], USAGE),
    ];
    if cfg!(windows) {
        launches.push((vec!["--msi-relay"], REFUSED_LAUNCH));
        launches.push((vec!["__paneflow-open-url"], REFUSED_LAUNCH));
    }
    for (args, expected) in launches {
        let refused = Command::new(crate::paneflow_executable())
            .args(&args)
            .current_dir(user.path())
            .env(paneflow_home::TEST_USER_HOME_ENV, user.path())
            .env(paneflow_home::HOME_ENV, "state")
            .env("PANEFLOW_UPDATE_FEED_URL", "http://127.0.0.1:9/latest")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(
            said.contains("PANEFLOW_HOME is \"state\", which is not a full path"),
            "{args:?}: {said}"
        );
        assert_eq!(refused.status.code(), Some(expected), "{args:?}: {said}");
        assert_eq!(
            std::fs::read_dir(user.path()).unwrap().count(),
            0,
            "{args:?}"
        );
    }
}
