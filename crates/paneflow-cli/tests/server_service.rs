#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Stdio};

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .env_remove("PANEFLOW_AUTOSTART")
        .stdin(Stdio::null());
    command
}

#[test]
fn a_system_without_a_service_manager_refuses_to_install_and_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("state");
    for args in [
        &["server", "install"][..],
        &["server", "install", "--user", "--json"],
        &["server", "uninstall", "--yes"],
        &["server", "uninstall", "--user", "--json", "--yes"],
    ] {
        let mut asked = command(&state, args);
        #[cfg(windows)]
        asked.env("PANEFLOW_DISABLE_SERVICE_MANAGER", "1");
        asked
            .env("PATH", home.path())
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME");
        let refused = asked.output().unwrap();
        let said = String::from_utf8_lossy(&refused.stderr);
        if cfg!(target_os = "linux") && args[1] == "uninstall" {
            assert!(refused.status.success(), "{args:?}: {said}");
            continue;
        }
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {said}");
        let manager = if cfg!(windows) {
            "service manager"
        } else {
            "systemd"
        };
        assert!(said.contains(manager), "{args:?}: {said}");
        assert!(said.contains("Nothing was changed"), "{args:?}: {said}");
    }
    assert!(!home.path().join(".config").exists());
    #[cfg(windows)]
    assert!(!state.exists());
}

#[cfg(windows)]
#[test]
fn a_stale_login_command_cannot_start_an_unmanaged_server_or_create_a_profile() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("missing");
    let result = command(
        &home.path().join("other"),
        &["server", "start", "--login-home"],
    )
    .arg(&state)
    .args(["--", "--log-level", "debug"])
    .output()
    .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("No server is installed"));
    assert!(!state.exists());
    assert!(!home.path().join("other").exists());
}

#[cfg(windows)]
#[test]
fn only_a_local_install_can_request_boot_instead_of_login() {
    let home = tempfile::tempdir().unwrap();
    for other in ["--user", "ssh://dev@studio"] {
        let refused = command(home.path(), &["server", "install", "--boot", other])
            .env("PANEFLOW_DISABLE_SERVICE_MANAGER", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(2), "{said}");
        assert!(said.contains("--boot"), "{said}");
    }
}

#[cfg(target_os = "linux")]
mod served {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixDatagram;
    use std::process::Child;
    use std::time::{Duration, Instant};

    use paneflow_host::HostClient;
    use paneflow_host::protocol::ClientHello;
    use serde_json::json;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(60);

    struct Service(Child);

    impl Drop for Service {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Service {
        fn start(home: &Path) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("notify");
            let supervisor = UnixDatagram::bind(&socket).unwrap();
            supervisor.set_read_timeout(Some(PATIENCE)).unwrap();
            let login_shell = folder.path().join("sh");
            let seen = folder.path().join("seen");
            std::fs::write(
                &login_shell,
                format!(
                    "#!/bin/sh\nenv > '{}'\nexec /bin/sh \"$@\"\n",
                    seen.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&login_shell, std::fs::Permissions::from_mode(0o755)).unwrap();
            let service = Self(
                command(home, &["server", "run"])
                    .env("SHELL", &login_shell)
                    .env("NOTIFY_SOCKET", &socket)
                    .env("INVOCATION_ID", "test")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let mut heard = [0; 32];
            let length = supervisor.recv(&mut heard).unwrap();
            assert_eq!(&heard[..length], b"READY=1");
            let seen = std::fs::read_to_string(&seen).unwrap();
            assert!(!seen.contains("NOTIFY_SOCKET"), "{seen}");
            assert!(!seen.contains("INVOCATION_ID"), "{seen}");
            service
        }

        fn ask_to_stop(mut self) -> Option<i32> {
            let pid = i32::try_from(self.0.id()).unwrap();
            assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
            let deadline = Instant::now() + PATIENCE;
            while Instant::now() < deadline {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status.code();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("the service ignored the request to stop");
        }
    }

    #[test]
    fn the_service_is_ready_stops_on_request_and_leaks_no_supervisor_variable() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let service = Service::start(home);
        assert_eq!(
            HostClient::connect(
                &paneflow_home::host_endpoint_path(home),
                &ClientHello::local("service-test"),
            )
            .unwrap()
            .identity()
            .pid,
            service.0.id(),
            "systemd follows the server itself"
        );
        let mut client = HostClient::connect(
            &paneflow_home::host_endpoint_path(home),
            &ClientHello::local("service-test"),
        )
        .unwrap();
        let seen = home.join("seen");
        client
            .call(
                "session.create",
                json!({
                    "cwd": home,
                    "shell": "/bin/sh",
                    "args": ["-c", format!("env > '{0}.part' && mv '{0}.part' '{0}'; sleep 600", seen.display())],
                }),
            )
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !seen.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = std::fs::read_to_string(&seen).unwrap();
        assert!(!seen.contains("NOTIFY_SOCKET"), "{seen}");
        assert!(!seen.contains("INVOCATION_ID"), "{seen}");
        drop(client);

        assert!(
            paneflow_host::tmux_compat::compat_dir_in(home)
                .join("tmux")
                .is_symlink()
        );
        assert!(home.join("bin/paneflow-ai-hook").is_file());
        assert_eq!(service.ask_to_stop(), Some(143));
        assert!(!paneflow_home::host_dir_in(home).join("restoring").exists());
        let mut service = Service::start(home);
        let stopped = command(home, &["server", "stop", "--yes"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&stopped.stderr);
        assert!(stopped.status.success(), "{said}");
        assert_eq!(service.0.wait().unwrap().code(), Some(0));
    }
}

#[cfg(target_os = "linux")]
mod asked {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    const SYSTEMCTL: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/asked"
case "$*" in
    *UnitPath*) echo "$HOME/.config/systemd/user" ;;
    *LoadState*) echo loaded ;;
    *" show "*) printf 'ActiveState=%s\nUnitFileState=enabled\n' "$(cat "$HOME/activity")" ;;
    *" start "*) grep '^ExecStart=' "$HOME/.config/systemd/user/"*.service > "$HOME/started"; exit 1 ;;
esac
"#;

    fn paneflow(user: &Path, args: &[&str]) -> (Option<i32>, String) {
        let output = command(&user.join("state"), args)
            .env("HOME", user)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", user.join("programs").display()),
            )
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn account() -> tempfile::TempDir {
        let user = tempfile::tempdir().unwrap();
        let programs = user.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        for (name, text) in [
            ("systemctl", SYSTEMCTL),
            ("loginctl", "#!/bin/sh\necho yes\n"),
        ] {
            let program = programs.join(name);
            std::fs::write(&program, text).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(user.path().join("activity"), "inactive").unwrap();
        user
    }

    fn unit(user: &Path) -> std::path::PathBuf {
        std::fs::read_dir(user.join(".config/systemd/user"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    }

    #[test]
    fn an_uninstall_asks_first_whenever_programs_may_run() {
        let user = account();
        let user = user.path();
        paneflow(user, &["server", "install"]);
        for activity in [
            "active",
            "activating",
            "deactivating",
            "reloading",
            "maintenance",
            "",
        ] {
            std::fs::write(user.join("activity"), activity).unwrap();
            let (code, said) = paneflow(user, &["server", "uninstall"]);
            assert_eq!(code, Some(1), "{activity}: {said}");
            assert!(said.contains("--yes"), "{activity}: {said}");
            assert!(unit(user).is_file());
        }
        std::fs::write(user.join("activity"), "inactive").unwrap();
        let (code, said) = paneflow(user, &["server", "uninstall"]);
        assert_eq!(code, Some(0), "{said}");
    }

    #[test]
    fn a_command_from_the_new_place_repairs_the_service_of_a_moved_paneflow() {
        let user = account();
        let user = user.path();
        paneflow(user, &["server", "install"]);
        let unit = unit(user);
        let installed = std::fs::read_to_string(&unit).unwrap();
        let here = std::fs::canonicalize(crate::paneflow_executable())
            .unwrap()
            .display()
            .to_string();
        assert!(installed.contains(&here), "{installed}");
        let gone = "/nowhere/paneflow";
        std::fs::write(&unit, installed.replace(&here, gone)).unwrap();

        paneflow(user, &["host", "start"]);

        let started = std::fs::read_to_string(user.join("started")).unwrap();
        assert!(started.contains(&here), "{started}");
        let working = installed.replace(&here, "/bin/sh");
        std::fs::write(&unit, &working).unwrap();
        paneflow(user, &["host", "start"]);
        assert_eq!(std::fs::read_to_string(&unit).unwrap(), working);
    }

    #[test]
    fn a_relative_configuration_file_is_refused_before_the_install() {
        let user = account();
        let user = user.path();
        std::fs::write(user.join("only.lua"), b"").unwrap();
        let output = command(
            &user.join("state"),
            &["server", "install", "--", "--config", "only.lua"],
        )
        .current_dir(user)
        .env("HOME", user)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", user.join("programs").display()),
        )
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(said.contains("give the full path of only.lua"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
        assert!(!user.join(".config").exists());
    }
}
