use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

fn run(fixture: &Path, args: &[&str]) -> Output {
    let remote = TcpListener::bind("127.0.0.1:0").unwrap();
    remote.set_nonblocking(true).unwrap();
    let address = format!("ws://{}", remote.local_addr().unwrap());
    let output = Command::new(crate::paneflow_executable())
        .args(args)
        .env("HOME", fixture)
        .env("USERPROFILE", fixture)
        .env(paneflow_home::HOME_ENV, fixture.join("paneflow"))
        .env(paneflow_home::SERVER_ENV, address)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .output()
        .expect("the CLI starts");
    assert!(
        remote
            .accept()
            .is_err_and(|error| error.kind() == ErrorKind::WouldBlock),
        "{args:?} contacted the configured server"
    );
    output
}

#[test]
fn terminfo_and_version_answer_without_initializing_the_paneflow_profile() {
    let fixture = tempfile::tempdir().unwrap();
    let profile = fixture.path().join("paneflow");
    for args in [
        &["terminfo", "show"][..],
        &["--no-prompt", "terminfo", "show"][..],
    ] {
        let output = run(fixture.path(), args);
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("xterm-paneflow|"));
        assert!(!profile.exists());
    }

    for args in [
        &["-S", "ws://127.0.0.1:0", "terminfo", "show"][..],
        &["-Sws://127.0.0.1:0", "terminfo", "show"][..],
        &["-S=ws://127.0.0.1:0", "terminfo", "show"][..],
        &["-S", "ws://127.0.0.1:0", "--no-prompt", "terminfo", "show"][..],
    ] {
        let output = run(fixture.path(), args);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("-S cannot target a local-only command")
        );
        assert!(!profile.exists());
    }

    let version = run(fixture.path(), &["--version"]);
    assert!(version.status.success(), "{version:?}");
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("paneflow "));
    assert!(!profile.exists());

    let ordinary = run(fixture.path(), &["--help"]);
    assert!(ordinary.status.success(), "{ordinary:?}");
    assert!(profile.is_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn terminfo_system_dry_runs_do_not_initialize_the_paneflow_profile() {
    let fixture = tempfile::tempdir().unwrap();
    for (command, planned) in [("install", "would_install"), ("remove", "would_remove")] {
        let output = run(
            fixture.path(),
            &["terminfo", command, "--system", "--dry-run", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["scope"], "system");
        assert_eq!(report["entry"]["status"], planned);
        assert!(!fixture.path().join("paneflow").exists());
        assert!(!fixture.path().join(".terminfo").exists());
        assert!(!fixture.path().join(".ssh").exists());
    }
}
