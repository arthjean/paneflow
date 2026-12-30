use std::cell::{Cell, RefCell};

use super::*;

#[derive(Default)]
struct Machine {
    asked: RefCell<Vec<String>>,
    unit_path: String,
    refused_connection: Option<&'static str>,
    without_systemctl: bool,
    lingers: Cell<bool>,
    lingering_needs_an_administrator: bool,
    enabled: Cell<bool>,
    activity: Cell<&'static str>,
    load_state: Cell<&'static str>,
    stop_fails: bool,
}

fn said(output: &str) -> io::Result<Answer> {
    Ok(Answer {
        succeeded: true,
        output: output.into(),
        error: String::new(),
    })
}

fn refused(error: &str) -> io::Result<Answer> {
    Ok(Answer {
        succeeded: false,
        output: String::new(),
        error: error.into(),
    })
}

impl Programs for &Machine {
    fn run(&self, program: &str, arguments: &[&str]) -> io::Result<Answer> {
        if program == "systemctl" && self.without_systemctl {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.asked
            .borrow_mut()
            .push(format!("{program} {}", arguments.join(" ")));
        match (program, arguments) {
            ("id", _) => said("ada"),
            ("loginctl", ["show-user", "ada", ..]) => {
                said(if self.lingers.get() { "yes" } else { "no" })
            }
            ("loginctl", ["--no-ask-password", "enable-linger"]) => {
                if self.lingering_needs_an_administrator {
                    return refused("Could not enable linger: Access denied");
                }
                self.lingers.set(true);
                said("")
            }
            ("systemctl", ["--user", ..]) if self.refused_connection.is_some() => {
                refused(self.refused_connection.unwrap_or_default())
            }
            ("systemctl", ["--user", "show", "--property=UnitPath", "--value"]) => {
                said(&self.unit_path)
            }
            ("systemctl", ["--user", "show", _, "--property=LoadState", "--value"]) => {
                said(self.load_state.get())
            }
            ("systemctl", ["--user", "disable", "--now", _] | ["--user", "stop", _])
                if self.stop_fails =>
            {
                refused("Unit not loaded.")
            }
            ("systemctl", ["--user", "disable", _]) => {
                self.enabled.set(false);
                said("")
            }
            ("systemctl", ["--user", "show", ..]) => said(&format!(
                "ActiveState={}\nNRestarts=4\nMainPID=0\nUnitFileState={}",
                self.activity.get(),
                if self.enabled.get() {
                    "enabled"
                } else {
                    "disabled"
                }
            )),
            ("systemctl", ["--user", "enable", _]) => {
                self.enabled.set(true);
                said("")
            }
            ("systemctl", ["--user", "disable", "--now", _]) => {
                self.enabled.set(false);
                self.activity.set("inactive\nSubState=dead");
                said("")
            }
            (
                "systemctl",
                [
                    "--user",
                    "daemon-reload" | "reset-failed" | "start" | "stop",
                    ..,
                ],
            ) => said(""),
            _ => refused("unexpected"),
        }
    }
}

impl Machine {
    fn new() -> Self {
        Self {
            activity: Cell::new("inactive\nSubState=dead"),
            load_state: Cell::new("loaded"),
            ..Self::default()
        }
    }

    fn changes(&self) -> Vec<String> {
        self.asked
            .borrow_mut()
            .drain(..)
            .filter(|asked| !asked.contains(" show") && !asked.starts_with("id "))
            .collect()
    }

    fn systemd<'a>(&'a self, user_home: &Path) -> Systemd<&'a Self> {
        Systemd {
            programs: self,
            user_home: user_home.to_path_buf(),
            config_home: None,
            runs_as_the_service: false,
        }
    }
}

fn definition(user_home: &Path, starts_at: StartsAt) -> Definition {
    Definition {
        executable: "/usr/bin/paneflow".into(),
        home: user_home.join(".paneflow"),
        options: Vec::new(),
        starts_at,
    }
}

fn unit_in(user_home: &Path) -> PathBuf {
    user_home.join(".config/systemd/user/paneflow-server.service")
}

#[test]
fn the_unit_starts_again_after_a_failure_and_gives_up_after_repeated_ones() {
    let text = unit_text(&Definition {
        executable: "/opt/pane flow/50%/paneflow".into(),
        home: "/home/ada/state $HOME \"x\"".into(),
        options: vec!["--log-level".into(), "a\\b".into()],
        starts_at: StartsAt::Boot,
    })
    .unwrap();
    assert_eq!(
        text,
        r#"[Unit]
Description=Paneflow server
Documentation=https://paneflow.dev/docs
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
Type=notify
Environment="PANEFLOW_HOME=/home/ada/state $HOME \"x\""
ExecStart=:"/opt/pane flow/50%%/paneflow" server run -- "--log-level" "a\\b"
Restart=on-failure
RestartSec=2
RestartForceExitStatus=143 SIGTERM
RestartPreventExitStatus=2 3
SuccessExitStatus=143
KillMode=mixed
OOMPolicy=continue
TimeoutStartSec=240
TimeoutStopSec=150

[Install]
WantedBy=default.target

[X-Paneflow]
Home=/home/ada/state $HOME "x"
StartsAt=boot
Program=/opt/pane flow/50%/paneflow
Options=["--log-level","a\\b"]
"#
    );
}

#[test]
fn a_path_that_would_add_lines_to_the_unit_is_refused() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let mut hostile = definition(user_home.path(), StartsAt::Boot);
    hostile.options = vec!["x\nExecStartPre=/bin/evil".into()];
    let error = machine
        .systemd(user_home.path())
        .install(&hostile)
        .unwrap_err();
    assert!(error.to_string().contains("Nothing was changed"), "{error}");
    assert!(!unit_in(user_home.path()).exists());
    assert_eq!(machine.changes(), Vec::<String>::new());
}

#[test]
fn a_second_install_changes_nothing() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let definition = definition(user_home.path(), StartsAt::Boot);

    let first = systemd.install(&definition).unwrap();
    assert!(first.changed);
    assert_eq!(first.state.starts_at, Some(StartsAt::Boot));
    assert_eq!(first.state.boot_refused, None);
    assert_eq!(
        machine.changes(),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable paneflow-server.service",
            "loginctl --no-ask-password enable-linger",
        ]
    );
    let written = std::fs::metadata(unit_in(user_home.path())).unwrap();

    let second = systemd.install(&definition).unwrap();
    assert!(!second.changed);
    assert_eq!(machine.changes(), Vec::<String>::new());
    assert_eq!(
        std::fs::metadata(unit_in(user_home.path()))
            .unwrap()
            .modified()
            .unwrap(),
        written.modified().unwrap()
    );
}

#[test]
fn a_boot_start_that_needs_an_administrator_names_the_command_and_is_not_claimed() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine {
        lingering_needs_an_administrator: true,
        ..Machine::new()
    };
    let systemd = machine.systemd(user_home.path());
    let definition = definition(user_home.path(), StartsAt::Boot);

    let state = systemd.install(&definition).unwrap().state;

    assert_eq!(state.starts_at, Some(StartsAt::Login));
    let refusal = state.boot_refused.unwrap();
    assert_eq!(refusal.command, "sudo loginctl enable-linger ada");
    assert!(refusal.reason.contains("Access denied"), "{refusal:?}");
    let later = systemd.state(&definition.home).unwrap().unwrap();
    assert!(
        later
            .describe()
            .ends_with("run: sudo loginctl enable-linger ada"),
        "{}",
        later.describe()
    );
}

#[test]
fn a_start_at_login_leaves_lingering_alone() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let state = systemd
        .install(&definition(user_home.path(), StartsAt::Login))
        .unwrap()
        .state;
    assert_eq!(state.starts_at, Some(StartsAt::Login));
    assert_eq!(state.boot_refused, None);
    assert!(!machine.lingers.get());
}

#[test]
fn without_systemd_the_refusal_is_clear_and_nothing_is_written() {
    let user_home = tempfile::tempdir().unwrap();
    for (machine, expected) in [
        (
            Machine {
                without_systemctl: true,
                ..Machine::new()
            },
            "This system has no systemd",
        ),
        (
            Machine {
                refused_connection: Some(
                    "System has not been booted with systemd as init system (PID 1). Can't operate.",
                ),
                ..Machine::new()
            },
            "This system does not run systemd",
        ),
        (
            Machine {
                refused_connection: Some("Failed to connect to bus: No medium found"),
                ..Machine::new()
            },
            "not through su or sudo",
        ),
    ] {
        let error = machine
            .systemd(user_home.path())
            .install(&definition(user_home.path(), StartsAt::Boot))
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(error.ends_with("Nothing was changed"), "{error}");
        assert!(!user_home.path().join(".config").exists());
    }
}

#[test]
fn a_unit_someone_else_wrote_is_left_alone() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let unit = unit_in(user_home.path());
    let theirs = "[Service]\nExecStart=/bin/true\n";
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(&unit, theirs).unwrap();
    let definition = definition(user_home.path(), StartsAt::Boot);

    assert!(matches!(
        systemd.install(&definition),
        Err(ServiceError::Foreign(path)) if path == unit
    ));
    assert!(matches!(
        systemd.remove(&definition.home),
        Err(ServiceError::Foreign(_))
    ));
    assert!(!systemd.has_definition(&definition.home));
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), theirs);
    assert_eq!(machine.changes(), Vec::<String>::new());
}

#[test]
fn removing_the_service_keeps_the_state_home_and_a_second_removal_does_nothing() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let definition = definition(user_home.path(), StartsAt::Boot);
    std::fs::create_dir_all(&definition.home).unwrap();
    let saved = definition.home.join("state.db");
    std::fs::write(&saved, b"layout").unwrap();
    systemd.install(&definition).unwrap();
    machine.changes();

    let removed = systemd.remove(&definition.home).unwrap().unwrap();

    assert_eq!(removed.definitions, [unit_in(user_home.path())]);
    assert!(removed.kept_setting.is_some(), "lingering is still on");
    assert_eq!(
        machine.changes(),
        [
            "systemctl --user disable --now paneflow-server.service",
            "systemctl --user daemon-reload",
            "systemctl --user reset-failed paneflow-server.service",
        ]
    );
    assert!(!unit_in(user_home.path()).exists());
    assert_eq!(std::fs::read(&saved).unwrap(), b"layout");
    assert_eq!(systemd.remove(&definition.home).unwrap(), None);
    assert_eq!(machine.changes(), Vec::<String>::new());
}

#[test]
fn an_updated_paneflow_rewrites_its_own_unit_only_from_inside_the_service() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let mut systemd = machine.systemd(user_home.path());
    let definition = definition(user_home.path(), StartsAt::Login);
    systemd.install(&definition).unwrap();
    machine.changes();
    let moved = Path::new("/opt/paneflow/paneflow");

    systemd.refresh(moved, &definition.home, &[]).unwrap();
    assert_eq!(machine.changes(), Vec::<String>::new());

    systemd.runs_as_the_service = true;
    systemd.refresh(moved, &definition.home, &[]).unwrap();
    assert_eq!(machine.changes(), ["systemctl --user daemon-reload"]);
    let text = std::fs::read_to_string(unit_in(user_home.path())).unwrap();
    assert!(text.contains("ExecStart=:\"/opt/paneflow/paneflow\" server run\n"));
    assert!(text.contains("StartsAt=login\n"), "{text}");
    systemd.refresh(moved, &definition.home, &[]).unwrap();
    assert_eq!(machine.changes(), Vec::<String>::new());
}

#[test]
fn each_state_home_has_its_own_unit() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    systemd
        .install(&definition(user_home.path(), StartsAt::Boot))
        .unwrap();
    let other = user_home.path().join(".paneflow-dev-review");
    assert!(!systemd.has_definition(&other));
    assert_ne!(systemd.unit_name(&other), "paneflow-server.service");
}

#[test]
fn a_service_that_gave_up_says_so_and_only_an_explicit_start_clears_it() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let home = definition(user_home.path(), StartsAt::Boot).home;
    systemd
        .install(&definition(user_home.path(), StartsAt::Boot))
        .unwrap();
    for (shown, activity) in [
        ("active\nSubState=running", Activity::Running),
        ("activating\nSubState=auto-restart", Activity::Restarting),
        ("activating\nSubState=start", Activity::Starting),
        ("deactivating\nSubState=stop-sigterm", Activity::Stopping),
        ("inactive\nSubState=dead", Activity::Stopped),
        ("maintenance\nSubState=cleaning", Activity::Unknown),
        ("failed\nSubState=failed", Activity::Failed),
    ] {
        machine.activity.set(shown);
        assert_eq!(systemd.state(&home).unwrap().unwrap().activity, activity);
        assert_eq!(
            activity.may_have_programs(),
            !matches!(activity, Activity::Stopped | Activity::Failed)
        );
    }
    let state = systemd.state(&home).unwrap().unwrap();
    assert_eq!(serde_json::to_value(&state).unwrap()["restarts"], 4);
    let described = state.describe();
    assert!(described.contains("no longer restarted (4 restarts)"));
    assert!(described.contains("paneflow server restart"));
    machine.changes();

    systemd.start(&home, false).unwrap();
    assert_eq!(
        machine.changes(),
        ["systemctl --user start paneflow-server.service"]
    );
    machine.activity.set("inactive\nSubState=dead");
    systemd.start(&home, false).unwrap();
    assert_eq!(
        machine.changes(),
        [
            "systemctl --user reset-failed paneflow-server.service",
            "systemctl --user start paneflow-server.service",
        ],
        "failures before an orderly stop do not count against the next start"
    );
    machine.activity.set("failed\nSubState=failed");
    systemd.start(&home, true).unwrap();
    assert_eq!(
        machine.changes(),
        [
            "systemctl --user reset-failed paneflow-server.service",
            "systemctl --user start paneflow-server.service",
        ]
    );
}

#[test]
fn a_path_systemd_refuses_as_a_program_goes_through_the_shell() {
    for name in ["Sam's apps", "a\"b", "a\\b"] {
        let text = unit_text(&Definition {
            executable: format!("/opt/{name}/paneflow").into(),
            home: "/home/ada/.paneflow".into(),
            options: Vec::new(),
            starts_at: StartsAt::Boot,
        })
        .unwrap();
        let command = format!(
            r#"ExecStart=:/bin/sh -c "exec \"$0\" \"$@\"" "/opt/{}/paneflow" server run"#,
            name.replace('\\', "\\\\").replace('"', "\\\"")
        );
        assert!(text.lines().any(|line| line == command), "{text}");
    }
    for character in ['\n', '\t', '\u{7f}', '\u{85}', '\u{fdd0}', '\u{ffff}'] {
        let refused = unit_text(&Definition {
            executable: format!("/opt/a{character}b/paneflow").into(),
            home: "/home/ada/.paneflow".into(),
            options: Vec::new(),
            starts_at: StartsAt::Boot,
        });
        assert!(refused.is_err(), "{character:?}");
    }
}

#[test]
fn a_unit_systemd_does_not_accept_is_put_back_as_it_was() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let unit = unit_in(user_home.path());
    let mut asked = definition(user_home.path(), StartsAt::Boot);
    machine.load_state.set("bad-setting");
    let error = systemd.install(&asked).unwrap_err().to_string();
    assert!(error.contains("bad-setting"), "{error}");
    assert!(!unit.exists());
    assert!(!machine.enabled.get());

    machine.load_state.set("loaded");
    systemd.install(&asked).unwrap();
    let accepted = std::fs::read_to_string(&unit).unwrap();
    machine.load_state.set("bad-setting");
    asked.options = vec!["--log-level=debug".into()];
    systemd.install(&asked).unwrap_err();
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), accepted);
}

#[test]
fn a_service_systemd_cannot_stop_is_still_removed() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine {
        stop_fails: true,
        ..Machine::new()
    };
    let systemd = machine.systemd(user_home.path());
    let definition = definition(user_home.path(), StartsAt::Boot);
    systemd.install(&definition).unwrap();
    assert!(systemd.remove(&definition.home).unwrap().is_some());
    assert!(!unit_in(user_home.path()).exists());
    assert!(!machine.enabled.get());

    systemd.install(&definition).unwrap();
    machine.activity.set("active\nSubState=running");
    let error = systemd.remove(&definition.home).unwrap_err().to_string();
    assert!(error.contains("may still run"), "{error}");
    assert!(!unit_in(user_home.path()).exists());
}

#[test]
fn only_a_program_that_is_gone_gives_its_service_to_another_one() {
    let user_home = tempfile::tempdir().unwrap();
    let machine = Machine::new();
    let systemd = machine.systemd(user_home.path());
    let installed = user_home.path().join("installed");
    std::fs::write(&installed, b"").unwrap();
    let moved = user_home.path().join("moved");
    let mut definition = definition(user_home.path(), StartsAt::Login);
    definition.executable = installed.clone();
    definition.options = vec!["--log-level=debug".into()];
    systemd.install(&definition).unwrap();
    machine.changes();

    assert!(!systemd.repair(&moved, &definition.home).unwrap());
    assert_eq!(machine.changes(), Vec::<String>::new());

    std::fs::rename(&installed, &moved).unwrap();
    let state = systemd.state(&definition.home).unwrap().unwrap();
    assert!(state.program_missing);
    assert!(state.describe().contains("is gone"), "{}", state.describe());
    assert!(systemd.repair(&moved, &definition.home).unwrap());
    definition.executable = moved.clone();
    assert_eq!(
        std::fs::read_to_string(unit_in(user_home.path())).unwrap(),
        unit_text(&definition).unwrap()
    );
    assert!(!systemd.repair(&installed, &definition.home).unwrap());
}
