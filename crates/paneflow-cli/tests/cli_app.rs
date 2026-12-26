use std::time::{Duration, Instant};

use crate::cli_headless::command;

#[test]
fn app_runs_the_explicit_desktop_program_in_the_requested_directory() {
    let home = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let witness = home.path().join("launched.txt");
    let output = command(home.path(), &["app"])
        .arg(directory.path())
        .env("PANEFLOW_APP", crate::ssh_fixture_executable())
        .env("PANEFLOW_TEST_APP_WITNESS", &witness)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    let observed = loop {
        if let Ok(path) = std::fs::read_to_string(&witness)
            && !path.is_empty()
        {
            break std::path::PathBuf::from(path);
        }
        assert!(
            Instant::now() < deadline,
            "the selected executable did not run"
        );
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(
        observed.canonicalize().unwrap(),
        directory.path().canonicalize().unwrap()
    );

    let refused = command(home.path(), &["app"])
        .env("PANEFLOW_APP", directory.path())
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("PANEFLOW_APP must name an executable file")
    );
}
