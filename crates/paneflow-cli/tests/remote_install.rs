use std::process::Stdio;

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home, ssh_fixture};
use crate::ssh_questions::Terminal;
use crate::support::ServerProcess;

struct Lab {
    home: tempfile::TempDir,
    bin: tempfile::TempDir,
    path: std::ffi::OsString,
    _server: ServerProcess,
}

struct Ran {
    succeeded: bool,
    out: String,
    err: String,
}

const HELP_OF_0_20_0: &str = "Paneflow 0.20.0 - native terminal workspace for coding agents

Usage: paneflow [OPTIONS]
       paneflow <VERB> [ARGS]
       paneflow help

Run `paneflow <VERB> --help` for a verb's options.

Options:
  -h, --help         Print this help message
  -v, --version      Print version
  --update-and-exit  Check for an update and exit (CI harness)
";

impl Lab {
    fn new(machine: Value) -> Self {
        let home = configured_home(json!({}));
        let bin = tempfile::tempdir().unwrap();
        let lab = Self {
            path: ssh_fixture(bin.path()),
            _server: ServerProcess::start(home.path()),
            home,
            bin,
        };
        let mut state = json!({
            "system": "Linux",
            "account": "dev",
            "systemd": "ready",
            "sudo": "free",
            "latest": "1.2.3",
            "lingers": true,
        });
        state
            .as_object_mut()
            .unwrap()
            .extend(machine.as_object().unwrap().clone());
        lab.write(&state);
        lab
    }

    fn write(&self, state: &Value) {
        std::fs::write(self.bin.path().join("machine"), state.to_string()).unwrap();
    }

    fn machine(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.bin.path().join("machine")).unwrap()).unwrap()
    }

    fn change(&self, key: &str, value: Value) {
        let mut state = self.machine();
        state[key] = value;
        self.write(&state);
    }

    fn steps(&self) -> Vec<String> {
        let steps = self.machine()["steps"].take();
        self.change("steps", Value::Null);
        serde_json::from_value(steps).unwrap_or_default()
    }

    fn logins(&self) -> usize {
        std::fs::read(self.bin.path().join("logins")).map_or(0, |marks| marks.len())
    }

    fn install(&self, more: &[&str]) -> Ran {
        let mut args = vec!["server", "install", "ssh://dev@box"];
        args.extend(more);
        let output = command(self.home.path(), &args)
            .env("PATH", &self.path)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        Ran {
            succeeded: output.status.success(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn installs(&self, more: &[&str]) -> Ran {
        self.install(&[&["--yes", "--public-key", "RWQ="], more].concat())
    }

    fn saved(&self) -> Vec<(String, String)> {
        let output = command(self.home.path(), &["hosts", "ls"])
            .output()
            .unwrap();
        let list: Value = serde_json::from_slice(&output.stdout).unwrap();
        list["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|host| {
                let text = |value: &Value| value.as_str().unwrap().to_owned();
                (text(&host["label"]), text(&host["endpoints"][0]))
            })
            .collect()
    }

    fn at_a_terminal(&self) -> Terminal {
        let args = ["server", "install", "ssh://dev@box", "--public-key", "RWQ="];
        Terminal::with_path(self.home.path(), &args, &self.path)
    }
}

fn box_saved() -> Vec<(String, String)> {
    vec![("box".into(), "ssh://dev@box".into())]
}

#[test]
fn one_command_installs_starts_and_saves_a_machine_and_running_it_again_changes_nothing() {
    let lab = Lab::new(json!({}));
    let first = lab.installs(&["--json"]);
    assert!(first.succeeded, "{}", first.err);
    let report: Value = serde_json::from_str(&first.out).unwrap();
    assert_eq!(
        report,
        json!({
            "address": "ssh://dev@box",
            "label": "box",
            "saved": true,
            "account": "dev",
            "installed": "1.2.3",
            "changed": true,
            "running": "1.2.3",
            "starts_with_the_machine": true,
        })
    );
    assert_eq!(
        lab.steps(),
        ["probe", "check", "install account", "service", "reach"]
    );
    assert_eq!((lab.saved(), lab.logins()), (box_saved(), 1));
    assert!(
        first
            .err
            .contains("dev@box: Paneflow server 1.2.3 is installed."),
        "{}",
        first.err
    );
    assert!(!first.err.contains(['\u{1b}', '\u{7}']), "{:?}", first.err);

    let again = lab.installs(&["--json"]);
    assert!(again.succeeded, "{}", again.err);
    let report: Value = serde_json::from_str(&again.out).unwrap();
    assert_eq!(report["changed"], json!(false));
    assert_eq!(lab.steps(), ["probe", "check", "reach"]);
    assert_eq!(lab.saved(), box_saved());
}

#[test]
fn a_cut_at_any_step_is_finished_by_the_same_command() {
    for cut in [
        "before probe",
        "before check",
        "before install account",
        "after install",
        "before service",
        "after service",
        "before reach",
    ] {
        let lab = Lab::new(json!({"cut": cut}));
        let first = lab.installs(&[]);
        assert!(
            !first.succeeded && first.err.contains("Run the same command again to carry on"),
            "{cut}: {}",
            first.err
        );
        assert_eq!(lab.saved(), [], "{cut}");
        let again = lab.installs(&[]);
        assert!(again.succeeded, "{cut}: {}", again.err);
        assert_eq!(lab.saved(), box_saved(), "{cut}");
        let machine = lab.machine();
        assert_eq!(
            (&machine["running"], &machine["service"]),
            (&json!("1.2.3"), &json!(true)),
            "{cut}"
        );
    }
}

#[test]
fn a_machine_that_cannot_work_is_refused_before_any_change() {
    for (machine, more, reason) in [
        (json!({"system": "Darwin"}), &[][..], "runs macOS"),
        (json!({"system": "MINGW64_NT-10.0"}), &[], "runs Windows"),
        (json!({"system": "Windows"}), &[], "only on Linux"),
        (json!({"systemd": "none"}), &[], "does not run systemd"),
        (
            json!({"systemd": "refused"}),
            &[],
            "does not answer for this account",
        ),
        (
            json!({"refusal": "cannot download it. Nothing was changed."}),
            &[],
            "cannot download it",
        ),
        (
            json!({"owner": "application", "installed": "0.20.0", "help": HELP_OF_0_20_0}),
            &[],
            "too old to run as a service",
        ),
        (
            json!({"owner": "application", "installed": ""}),
            &[],
            "does not run there",
        ),
        (json!({"sudo": "none"}), &["--package"], "cannot use sudo"),
        (
            json!({"sudo": "asks"}),
            &["--package"],
            "nobody is at a terminal",
        ),
    ] {
        let lab = Lab::new(machine);
        let ran = lab.installs(more);
        assert!(
            !ran.succeeded && ran.err.contains(reason) && ran.err.contains("Nothing was changed"),
            "{reason}: {}",
            ran.err
        );
        let steps = lab.steps();
        assert!(
            steps.iter().all(|step| step == "probe" || step == "check"),
            "{reason}: {steps:?}"
        );
        assert_eq!(lab.saved(), [], "{reason}");
    }
}

#[test]
fn what_cannot_be_asked_or_saved_is_refused_before_the_machine_is_reached() {
    let lab = Lab::new(json!({}));
    let saved = command(lab.home.path(), &["hosts", "add", "box", "ssh://dev@other"])
        .output()
        .unwrap();
    assert!(saved.status.success());
    for (more, reason) in [
        (&["--public-key", "RWQ="][..], "pass --yes"),
        (
            &["--public-key", "RWQ=", "--yes"],
            "already saved as \"box\"",
        ),
        (
            &["--public-key", "a b", "--yes"],
            "not a minisign public key",
        ),
        (&["--user"], "server of this machine"),
        (&["--", "--exit-empty"], "server of this machine"),
    ] {
        let ran = lab.install(more);
        assert!(
            !ran.succeeded && ran.err.contains(reason) && ran.err.contains("Nothing was changed"),
            "{more:?}: {}",
            ran.err
        );
    }
    let local = command(lab.home.path(), &["server", "install", "--package"])
        .output()
        .unwrap();
    assert_eq!(local.status.code(), Some(2));
    assert_eq!(lab.logins(), 0);
    let named = lab.installs(&[
        "--label",
        "Studio",
        "--version",
        "1.2.3",
        "--base-url",
        "https://mirror.example/pf",
    ]);
    assert!(named.succeeded, "{}", named.err);
    assert_eq!(lab.machine()["mirrored_release"], true);
    assert!(
        lab.saved()
            .contains(&("Studio".into(), "ssh://dev@box".into()))
    );
}

#[test]
fn an_update_restarts_an_idle_server_and_leaves_running_programs_alone() {
    let old = json!({
        "owner": "account",
        "installed": "1.1.0",
        "running": "1.1.0",
        "service": true,
    });
    let lab = Lab::new(old.clone());
    let ran = lab.installs(&[]);
    assert!(ran.succeeded, "{}", ran.err);
    assert_eq!(
        lab.steps(),
        ["probe", "check", "install account", "restart", "reach"]
    );
    assert_eq!(lab.machine()["running"], "1.2.3");

    let busy = Lab::new(old);
    busy.change("programs", json!(2));
    let ran = busy.installs(&[]);
    assert!(
        ran.succeeded && ran.err.contains("Programs running in it: 2"),
        "{}",
        ran.err
    );
    assert_eq!(busy.steps(), ["probe", "check", "install account", "reach"]);
    assert_eq!(busy.machine()["running"], "1.1.0");
}

#[test]
fn an_installed_application_with_the_help_of_this_very_paneflow_is_started_as_it_is() {
    let home = configured_home(json!({}));
    let help = command(home.path(), &["server", "install", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    let lab = Lab::new(json!({"owner": "application", "installed": "1.1.0", "help": help}));
    let ran = lab.installs(&[]);
    assert!(ran.succeeded, "{}", ran.err);
    assert_eq!(lab.steps(), ["probe", "check", "service", "reach"]);
    assert_eq!(lab.machine()["running"], "1.1.0");
}

#[test]
fn a_package_and_the_start_with_the_machine_use_sudo() {
    let lab = Lab::new(json!({"lingers": false}));
    let ran = lab.installs(&["--package"]);
    assert!(ran.succeeded, "{}", ran.err);
    assert_eq!(
        lab.steps(),
        [
            "probe",
            "check",
            "install package",
            "service",
            "linger",
            "reach"
        ]
    );
    assert!(ran.out.contains("starts with the machine"), "{}", ran.out);

    let without = Lab::new(json!({"lingers": false, "sudo": "none"}));
    let ran = without.installs(&[]);
    assert!(
        ran.succeeded && ran.out.contains("an administrator runs there"),
        "{}",
        ran.out
    );
}

#[test]
fn each_step_waits_for_a_yes_at_the_terminal() {
    let lab = Lab::new(json!({}));
    let refusing = lab.at_a_terminal();
    refusing.wait_for("Install Paneflow server 1.2.3 on dev@box, for dev alone? [y/N]");
    refusing.press("\r");
    let (succeeded, shown) = refusing.finish();
    assert!(
        !succeeded && shown.contains("Nothing was changed"),
        "{shown}"
    );
    assert_eq!(lab.steps(), ["probe", "check"]);

    let half = lab.at_a_terminal();
    half.wait_for("for dev alone? [y/N]");
    half.press("y\r");
    half.wait_for("as a service of dev on dev@box, and start it? [y/N]");
    assert_eq!(lab.steps(), ["probe", "check", "install account"]);
    half.press("n\r");
    assert!(!half.finish().0);
    assert_eq!((lab.steps(), lab.saved()), (vec![], vec![]));

    let whole = lab.at_a_terminal();
    whole.wait_for("and start it? [y/N]");
    whole.press("y\r");
    whole.wait_for("in your servers as \"box\"? [y/N]");
    assert_eq!(lab.saved(), []);
    whole.press("yes\r");
    let (succeeded, shown) = whole.finish();
    assert!(succeeded, "{shown}");
    assert_eq!(lab.saved(), box_saved());
}
