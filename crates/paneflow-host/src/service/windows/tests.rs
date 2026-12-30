use super::*;

fn definition(starts_at: StartsAt) -> Definition {
    Definition {
        executable: r"C:\Program Files\PaneFlow\paneflow.exe".into(),
        home: r"C:\Users\Zoë\A&B".into(),
        options: vec!["--label".into(), "terminal \"A\" \\".into(), String::new()],
        starts_at,
    }
}

#[test]
fn the_registered_command_preserves_the_home_and_options_in_both_modes() {
    for mode in [StartsAt::Boot, StartsAt::Login] {
        let definition = definition(mode);
        let command = Command::new(&definition).unwrap();
        let line = command.line();
        let executable = if mode == StartsAt::Boot {
            assert!(line.starts_with(
                r#""C:\Program Files\PaneFlow\paneflow-server.exe" "--home" "C:\Users\Zoë\A&B" "serve""#
            ));
            SERVER_EXECUTABLE_FILE_NAME
        } else {
            assert!(line.starts_with(
                r#""C:\Program Files\PaneFlow\paneflow.exe" "server" "start" "--login-home" "C:\Users\Zoë\A&B" "--""#
            ));
            "paneflow.exe"
        };
        assert_eq!(line.contains(DISPATCHER), mode == StartsAt::Boot);
        assert!(!line.contains(REDUCED_RIGHTS_FLAG));
        assert_eq!(
            Command::read(&line, &definition.home, mode).unwrap(),
            definition
        );
        assert!(matches!(
            Command::read(&line, Path::new(r"C:\other"), mode),
            Err(ServiceError::Foreign(_))
        ));
        assert!(matches!(
            Command::read(
                &line.replace(executable, "other.exe"),
                &definition.home,
                mode
            ),
            Err(ServiceError::Foreign(_))
        ));
    }
}

#[test]
fn run_without_options_has_no_separator_and_refuses_commands_windows_would_truncate() {
    let mut definition = definition(StartsAt::Login);
    definition.options.clear();
    let command = Command::new(&definition).unwrap();
    assert_eq!(
        command.line(),
        r#""C:\Program Files\PaneFlow\paneflow.exe" "server" "start" "--login-home" "C:\Users\Zoë\A&B""#
    );
    assert_eq!(
        Command::read(&command.line(), &definition.home, StartsAt::Login).unwrap(),
        definition
    );
    definition.options.push("a".repeat(260));
    assert!(Command::new(&definition).is_err());
}

#[test]
fn another_spelling_of_the_same_windows_profile_reuses_its_registration() {
    for mode in [StartsAt::Boot, StartsAt::Login] {
        let original = definition(mode);
        let mut asked = original.clone();
        asked.home = "c:/users/ZOË/a&b/".into();
        asked.executable = "c:/program files/paneflow/paneflow.exe".into();
        let line = Command::new(&original).unwrap().line();
        let registration = Registration {
            definition: Command::read(&line, &asked.home, mode).unwrap(),
            enabled: true,
            restarts: None,
            activity: Activity::Stopped,
        };
        assert_eq!(registration.definition, original);
        assert!(!needs_install(Some(&registration), &asked).unwrap());
    }
}

#[test]
fn status_identifies_the_actual_server_and_does_not_invent_a_restart_count() {
    let profile = tempfile::tempdir().unwrap();
    let home = profile.path();
    std::fs::create_dir_all(paneflow_home::host_dir_in(home)).unwrap();
    let record = serde_json::json!({
        "name": "paneflow-host", "version": "1", "protocol": 1,
        "host_instance": crate::HostInstanceToken::new(),
        "engine": crate::protocol::local_engine_identity(),
        "pid": 914, "home": home, "endpoint": paneflow_home::host_endpoint_path(home),
        "started_at_ms": 1,
    });
    std::fs::write(
        paneflow_home::host_instance_record_path_in(home),
        record.to_string(),
    )
    .unwrap();
    for mode in [StartsAt::Boot, StartsAt::Login] {
        let report = |activity| {
            Registration {
                definition: Definition {
                    home: home.to_owned(),
                    ..definition(mode)
                },
                enabled: true,
                restarts: None,
                activity,
            }
            .state()
        };
        let running = serde_json::to_value(report(Activity::Running)).unwrap();
        assert_eq!(running["pid"], 914);
        assert!(running.get("restarts").is_none());
        let failed = report(Activity::Failed);
        assert_eq!(failed.pid, None);
        assert!(failed.describe().contains("Windows may retry"));
        assert!(!failed.describe().contains("no longer restarted"));
    }
}

#[test]
fn options_cannot_override_the_service_account_or_dispatcher() {
    for option in [
        "--windows-service=other",
        "--elevated",
        "--reduced-rights",
        "--home",
        "--as-service",
        "--ready-stdout",
        "--check-options",
        "%USERNAME%",
        "--windows-login",
        "one\ntwo",
    ] {
        let mut asked = definition(StartsAt::Boot);
        asked.options.push(option.into());
        assert!(Command::new(&asked).is_err(), "{option}");
    }
}

#[test]
fn an_identical_install_never_rewrites_windows_state_or_requests_credentials() {
    for mode in [StartsAt::Login, StartsAt::Boot] {
        let asked = definition(mode);
        let mut current = Registration {
            definition: asked.clone(),
            enabled: true,
            restarts: None,
            activity: Activity::Running,
        };
        assert!(needs_install(None, &asked).unwrap());
        assert!(!needs_install(Some(&current), &asked).unwrap());
        current.enabled = false;
        assert!(needs_install(Some(&current), &asked).unwrap());
        current.enabled = true;
        current.definition.options.clear();
        assert!(needs_install(Some(&current), &asked).unwrap());
        current.definition.starts_at = if mode == StartsAt::Boot {
            StartsAt::Login
        } else {
            StartsAt::Boot
        };
        assert!(needs_install(Some(&current), &asked).is_err());
    }
}

#[test]
fn a_login_server_cannot_switch_installations_while_its_supervisor_is_alive() {
    let mut next = definition(StartsAt::Login);
    let mut current = Registration {
        definition: next.clone(),
        enabled: true,
        restarts: None,
        activity: Activity::Restarting,
    };
    next.executable = r"C:\other\paneflow.exe".into();
    assert!(needs_install(Some(&current), &next).is_err());
    current.activity = Activity::Stopped;
    assert!(needs_install(Some(&current), &next).unwrap());
    next.executable = r"C:\other\paneflow-cli.exe".into();
    assert!(Command::new(&next).is_err());
}

#[test]
fn each_home_has_an_independent_registration_outside_its_data_folder() {
    let profile = tempfile::tempdir().unwrap();
    let other = profile.path().join("other");
    assert_ne!(name(profile.path()), name(&other));
    assert_ne!(
        location(profile.path(), StartsAt::Login),
        location(profile.path(), StartsAt::Boot)
    );
    assert!(!location(profile.path(), StartsAt::Boot).starts_with(profile.path()));
    assert!(!location(profile.path(), StartsAt::Login).starts_with(profile.path()));
}
