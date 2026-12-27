use std::path::Path;

use super::seatbelt::profile;
use super::{SandboxPlan, Wrapped};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

const PREFLIGHT_PROGRAM: &str = "/usr/bin/true";

fn preflight(sandbox_exec: &Path, profile: &str) -> Result<(), String> {
    let output = std::process::Command::new(sandbox_exec)
        .args(["-p", profile, PREFLIGHT_PROGRAM])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("{} cannot run: {error}", sandbox_exec.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(format!(
        "sandbox-exec refused the sandbox profile ({}): {}",
        output.status,
        if detail.is_empty() {
            "no error was printed"
        } else {
            detail.as_str()
        }
    ))
}

pub fn wrap(plan: &SandboxPlan, shell: &str, args: &[String]) -> Result<Wrapped, String> {
    wrap_with(plan, Path::new(SANDBOX_EXEC), shell, args)
}

fn wrap_with(
    plan: &SandboxPlan,
    sandbox_exec: &Path,
    shell: &str,
    args: &[String],
) -> Result<Wrapped, String> {
    if !sandbox_exec.is_file() {
        return Err(format!(
            "the sandbox needs {}, which is missing",
            sandbox_exec.display()
        ));
    }
    let profile = profile(plan);
    preflight(sandbox_exec, &profile)?;
    plan.session_data()?;
    let mut wrapped = vec!["-p".to_string(), profile, shell.to_string()];
    wrapped.extend(args.iter().cloned());
    Ok(Wrapped {
        program: sandbox_exec.display().to_string(),
        args: wrapped,
        env: Vec::new(),
        folder: plan.cwd.clone(),
        folder_sid: None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::seatbelt::quoted;
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_profile_denies_the_shared_sockets_and_other_panes_but_allows_its_own() {
        let home = PathBuf::from("/Users/u/.paneflow-dev");
        let plan = SandboxPlan::new(
            &home,
            "s-1",
            Path::new("/Users/u/project"),
            [PathBuf::from("/var/folders/x/T/paneflow-host-1.sock")],
        );
        let profile = profile(&plan);
        let deny_panes = profile
            .find("(deny network-outbound (remote unix-socket (subpath \"/Users/u/.paneflow-dev/panes\")))")
            .unwrap();
        let allow_own = profile
            .find(&format!(
                "(allow network-outbound (remote unix-socket (subpath {})))",
                quoted(&paneflow_home::pane_dir_in(&home, "s-1"))
            ))
            .unwrap();
        assert!(deny_panes < allow_own);
        assert!(profile.contains("(path-literal \"/var/folders/x/T/paneflow-host-1.sock\")"));
        assert!(profile.contains("(deny signal)\n(allow signal (target same-sandbox))"));
        assert!(
            profile.contains("(deny process-info*)\n(allow process-info* (target same-sandbox))")
        );
        assert!(profile.starts_with("(version 1)\n(allow default)"));
    }

    #[test]
    fn a_shared_socket_stays_denied_wherever_it_lies() {
        let home = PathBuf::from("/Users/u/.paneflow-dev");
        let own = paneflow_home::pane_dir_in(&home, "s-1");
        for dir in [&home, &own] {
            let socket = dir.join("server.sock");
            let plan = SandboxPlan::new(
                &home,
                "s-1",
                Path::new("/Users/u/project"),
                [socket.clone()],
            );
            let profile = profile(&plan);
            let connect = profile
                .find(&format!(
                    "(deny network-outbound (remote unix-socket (path-literal {})))",
                    quoted(&socket)
                ))
                .unwrap();
            let change = profile
                .find(&format!("(deny file-write* (literal {}))", quoted(&socket)))
                .unwrap();
            assert!(
                connect > profile.rfind("(allow network-outbound").unwrap(),
                "{profile}"
            );
            assert!(
                change > profile.rfind("(allow file-write*").unwrap(),
                "{profile}"
            );
        }
    }

    #[test]
    fn a_link_swapped_in_after_the_check_adds_no_folder_to_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap().join("home");
        let worktree = home.join("worktrees").join("app").join("w");
        let scripts = home.join("lua");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(scripts.join("sub")).unwrap();
        std::os::unix::fs::symlink(&scripts, worktree.join("swapped")).unwrap();
        let checked = worktree.join("swapped").join("sub");
        let plan = SandboxPlan::new(&home, "s-1", &checked, [home.join("host.sock")]);
        let profile = profile(&plan);
        let writable = |folder: &Path| {
            profile.contains(&format!("(allow file-write* (subpath {}))", quoted(folder)))
        };
        assert!(writable(&checked), "{profile}");
        assert!(!writable(&scripts.join("sub")), "{profile}");
    }

    fn plan_in(home: &Path) -> SandboxPlan {
        SandboxPlan::new(home, "s-1", home, [home.join("host.sock")])
    }

    #[test]
    fn the_profile_fixes_each_shared_socket_and_its_directories_in_place() {
        let plan = SandboxPlan::new(
            Path::new("/Users/u/.paneflow-dev"),
            "s-1",
            Path::new("/Users/u/project"),
            [PathBuf::from("/var/folders/x/T/paneflow-host-1.sock")],
        );
        let profile = profile(&plan);
        for path in [
            "/var/folders/x/T/paneflow-host-1.sock",
            "/var/folders/x/T",
            "/var/folders/x",
            "/var",
            "/Users/u/.paneflow-dev",
            "/Users/u",
        ] {
            assert!(
                profile.contains(&format!("(deny file-write* (literal \"{path}\"))")),
                "{path}: {profile}"
            );
        }
        assert!(!profile.contains("(literal \"/\")"), "{profile}");
    }

    fn sandboxed(profile: &str, script: &str) -> std::process::Output {
        std::process::Command::new(SANDBOX_EXEC)
            .args(["-p", profile, "/bin/sh", "-c", script])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    #[test]
    fn a_pane_cannot_move_a_shared_socket_or_its_directory_to_reach_it_under_another_name() {
        let scratch = tempfile::Builder::new()
            .prefix("pfm")
            .tempdir_in("/tmp")
            .unwrap();
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let runtime = root.join("u").join("T");
        std::fs::create_dir_all(&runtime).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let socket = runtime.join("host.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let plan = SandboxPlan::new(&home, "s-1", &root, [socket.clone()]);
        let profile = profile(&plan);
        let user_dir = runtime.parent().unwrap();
        for (source, target) in [
            (socket.clone(), runtime.join("moved.sock")),
            (runtime.clone(), user_dir.join("T2")),
            (user_dir.to_path_buf(), root.join("u2")),
            (home.clone(), root.join("home2")),
        ] {
            let output = sandboxed(
                &profile,
                &format!("mv '{}' '{}'", source.display(), target.display()),
            );
            assert!(!output.status.success(), "{source:?} moved: {output:?}");
            assert!(source.exists(), "{source:?}");
        }
        let output = sandboxed(&profile, &format!("rm -f '{}'", socket.display()));
        assert!(socket.exists(), "the socket was removed: {output:?}");
        let scratch_file = runtime.join("scratch");
        let output = sandboxed(
            &profile,
            &format!(
                "touch '{0}' && mv '{0}' '{0}2' && mkdir '{1}' && rmdir '{1}'",
                scratch_file.display(),
                runtime.join("d").display()
            ),
        );
        assert!(
            output.status.success(),
            "the runtime directory stays writable: {output:?}"
        );
    }

    #[test]
    fn a_pane_writes_in_its_own_folder_but_never_puts_anything_in_its_place() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().canonicalize().unwrap();
        let plan = plan_in(&home);
        let own = plan.pane_dir.clone();
        std::fs::create_dir_all(&own).unwrap();
        let profile = profile(&plan);
        let folder = own.display();
        let written = sandboxed(
            &profile,
            &format!("mkdir '{folder}/d' && rmdir '{folder}/d'"),
        );
        assert!(written.status.success(), "{written:?}");
        for script in [
            format!("rmdir '{folder}'"),
            format!("mv '{folder}' '{folder}/../moved'"),
            format!("mv '{folder}' /tmp/moved-out-of-the-home"),
        ] {
            let refused = sandboxed(&profile, &script);
            assert!(!refused.status.success(), "{script}: {refused:?}");
            assert!(own.is_dir(), "{script}");
        }
        std::fs::remove_dir(&own).unwrap();
        for script in [
            format!("mkdir '{folder}'"),
            format!("ln -s /tmp '{folder}'"),
            format!(": > '{folder}'"),
        ] {
            let refused = sandboxed(&profile, &script);
            assert!(!refused.status.success(), "{script}: {refused:?}");
            assert!(own.symlink_metadata().is_err(), "{script}");
        }
    }

    #[test]
    fn a_pane_of_a_linked_home_writes_only_in_its_own_folder_of_the_real_home() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let real = root.join("disk").join("home");
        std::fs::create_dir_all(&real).unwrap();
        let linked = root.join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let plan = plan_in(&linked);
        let profile = profile(&plan);
        std::fs::create_dir_all(&plan.pane_dir).unwrap();
        let neighbor = paneflow_home::pane_dir_in(&real, "s-2");
        std::fs::create_dir_all(&neighbor).unwrap();
        for home in [&real, &linked] {
            let own = paneflow_home::pane_dir_in(home, "s-1").join("written");
            let allowed = sandboxed(&profile, &format!(": > '{}'", own.display()));
            assert!(allowed.status.success(), "{own:?}: {allowed:?}");
            let neighbor = paneflow_home::pane_dir_in(home, "s-2").join("written");
            for closed in [home.join("written"), neighbor] {
                let refused = sandboxed(&profile, &format!(": > '{}'", closed.display()));
                assert!(!refused.status.success(), "{closed:?}: {refused:?}");
                assert!(!closed.exists(), "{closed:?}");
            }
        }
    }

    #[test]
    fn a_missing_sandbox_exec_fails_the_launch_naming_it() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("sandbox-exec");
        let error = wrap_with(&plan_in(home.path()), &missing, "/bin/sh", &[]).unwrap_err();
        assert!(error.contains("which is missing"), "{error}");
        assert!(error.contains(&missing.display().to_string()), "{error}");
    }

    #[test]
    fn a_profile_sandbox_exec_cannot_parse_fails_the_preflight_with_its_error() {
        let error = preflight(
            Path::new(SANDBOX_EXEC),
            "(version 1)(allow bogus-operation)",
        )
        .unwrap_err();
        assert!(
            error.starts_with("sandbox-exec refused the sandbox profile"),
            "{error}"
        );
        assert!(error.contains("bogus-operation"), "{error}");
    }

    #[test]
    fn the_generated_profile_passes_the_preflight() {
        let home = tempfile::tempdir().unwrap();
        let wrapped = wrap(&plan_in(home.path()), "/bin/sh", &["-l".into()]).unwrap();
        assert_eq!(wrapped.program, SANDBOX_EXEC);
        assert_eq!(wrapped.args[0], "-p");
        assert_eq!(&wrapped.args[2..], ["/bin/sh", "-l"]);
    }

    #[test]
    fn a_quote_in_a_path_cannot_close_the_profile_string() {
        assert_eq!(quoted(Path::new("/a\"b\\c")), "\"/a\\\"b\\\\c\"");
    }
}
