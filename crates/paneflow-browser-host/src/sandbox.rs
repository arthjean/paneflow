pub const FORCE_PROBE_ENV: &str = "PANEFLOW_BROWSER_SANDBOX_PROBE";

pub const APPARMOR_REMEDY: &str = "Install Paneflow from its .deb package: it installs the browser engine as the system package paneflow-browser-runtime under /usr/lib/paneflow/browser-runtime, whose AppArmor profile grants user namespaces to the host there and nowhere else (from Paneflow's APT repository: `sudo apt install paneflow-browser-runtime`). A browser host under your home gets no such grant. Paneflow never starts Chromium without its sandbox.";

#[cfg(any(target_os = "linux", test))]
pub const LAUNCH_PROFILE_PREFIX: &str = "paneflow-browser-runtime-";

#[cfg(target_os = "linux")]
pub const REEXEC_ENV: &str = "PANEFLOW_BROWSER_HOST_REEXEC";

pub const USERNS_REMEDY: &str = "Allow unprivileged user namespaces (sysctl user.max_user_namespaces above 0, and kernel.unprivileged_userns_clone=1 where the kernel has it), or make the runtime's chrome-sandbox owned by root with mode 4755. Paneflow never starts Chromium without its sandbox.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: String,
    pub remedy: String,
}

#[cfg(any(target_os = "linux", test))]
pub fn in_launch_profile(label: &str) -> bool {
    let name = label.split(" (").next().unwrap_or(label).trim();
    name.starts_with(LAUNCH_PROFILE_PREFIX) && !name.contains("//")
}

pub fn leave_launch_profile() -> Result<(), String> {
    platform::leave_launch_profile()
}

pub fn preflight() -> Result<(), Unavailable> {
    if cfg!(debug_assertions) && std::env::var(FORCE_PROBE_ENV).as_deref() == Ok("fail") {
        return Err(diagnose(true));
    }
    platform::preflight()
}

fn diagnose(apparmor_restricts: bool) -> Unavailable {
    if apparmor_restricts {
        Unavailable {
            reason: "AppArmor restricts unprivileged user namespaces (kernel.apparmor_restrict_unprivileged_userns=1) and no profile lets the browser host create one".to_string(),
            remedy: APPARMOR_REMEDY.to_string(),
        }
    } else {
        Unavailable {
            reason: "this system does not let the browser host create a user namespace, and the setuid sandbox helper is not installed".to_string(),
            remedy: USERNS_REMEDY.to_string(),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::ffi::CString;
    use std::os::unix::fs::MetadataExt;

    use super::{REEXEC_ENV, Unavailable, diagnose, in_launch_profile};

    const SETUID_HELPER: &str = "chrome-sandbox";
    const APPARMOR_SWITCH: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

    const LABEL_FILES: [&str; 2] = [
        "/proc/self/attr/apparmor/current",
        "/proc/self/attr/current",
    ];

    fn apparmor_label() -> Option<String> {
        LABEL_FILES.iter().find_map(|path| {
            std::fs::read_to_string(path)
                .ok()
                .map(|label| label.trim_end_matches(['\n', '\0']).to_string())
        })
    }

    pub fn leave_launch_profile() -> Result<(), String> {
        use std::os::unix::process::CommandExt;

        let Some(label) = apparmor_label().filter(|label| in_launch_profile(label)) else {
            return Ok(());
        };
        if std::env::var_os(REEXEC_ENV).is_some() {
            return Err(format!(
                "the AppArmor profile {label} did not hand the browser host to its sandbox profile"
            ));
        }
        let mut arguments = std::env::args_os();
        let mut command = std::process::Command::new("/proc/self/exe");
        if let Some(name) = arguments.next() {
            command.arg0(name);
        }
        let error = command.args(arguments).env(REEXEC_ENV, "1").exec();
        Err(format!(
            "cannot start the browser host again under its sandbox profile: {error}"
        ))
    }

    pub fn preflight() -> Result<(), Unavailable> {
        if user_namespaces_work() || setuid_helper_ready() {
            return Ok(());
        }
        let restricted =
            std::fs::read_to_string(APPARMOR_SWITCH).is_ok_and(|value| value.trim() == "1");
        Err(diagnose(restricted))
    }

    fn setuid_helper_ready() -> bool {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(SETUID_HELPER)))
            .and_then(|helper| std::fs::metadata(helper).ok())
            .is_some_and(|metadata| metadata.uid() == 0 && metadata.mode() & 0o7777 == 0o4755)
    }

    fn user_namespaces_work() -> bool {
        let uid = unsafe { libc::geteuid() };
        let gid = unsafe { libc::getegid() };
        let (Ok(setgroups), Ok(uid_map), Ok(gid_map)) = (
            CString::new("/proc/self/setgroups"),
            CString::new("/proc/self/uid_map"),
            CString::new("/proc/self/gid_map"),
        ) else {
            return false;
        };
        let deny = b"deny";
        let uid_line = format!("0 {uid} 1").into_bytes();
        let gid_line = format!("0 {gid} 1").into_bytes();
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return false;
        }
        if pid == 0 {
            let code = unsafe {
                if libc::unshare(libc::CLONE_NEWUSER) != 0 {
                    1
                } else if !write_all(&setgroups, deny)
                    || !write_all(&uid_map, &uid_line)
                    || !write_all(&gid_map, &gid_line)
                {
                    2
                } else {
                    0
                }
            };
            unsafe { libc::_exit(code) };
        }
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        waited == pid && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }

    unsafe fn write_all(path: &CString, data: &[u8]) -> bool {
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return false;
        }
        let written = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        unsafe { libc::close(fd) };
        usize::try_from(written).is_ok_and(|written| written == data.len())
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::Unavailable;

    pub fn leave_launch_profile() -> Result<(), String> {
        Ok(())
    }

    pub fn preflight() -> Result<(), Unavailable> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_development_machine_passes_the_preflight() {
        if std::env::var_os(FORCE_PROBE_ENV).is_some() {
            return;
        }
        assert_eq!(preflight(), Ok(()));
    }

    #[test]
    fn an_apparmor_restriction_names_the_runtime_package() {
        let unavailable = diagnose(true);
        assert!(unavailable.reason.contains("AppArmor"));
        assert!(unavailable.remedy.contains("paneflow-browser-runtime"));
        assert!(
            unavailable
                .remedy
                .contains("/usr/lib/paneflow/browser-runtime")
        );
        assert!(unavailable.remedy.contains(".deb"));
        assert!(!unavailable.remedy.contains("apparmor_parser"));
    }

    #[test]
    fn only_the_top_profile_of_a_packaged_runtime_is_a_launch_profile() {
        assert!(in_launch_profile(
            "paneflow-browser-runtime-0.2.0 (enforce)"
        ));
        assert!(in_launch_profile("paneflow-browser-runtime-1.0.0-rc.1"));
        assert!(!in_launch_profile(
            "paneflow-browser-runtime-0.2.0//sandbox (enforce)"
        ));
        assert!(!in_launch_profile("unconfined"));
        assert!(!in_launch_profile("paneflow-browser-host (unconfined)"));
        assert!(!in_launch_profile(
            "snap.paneflow-browser-runtime-0.2.0 (enforce)"
        ));
    }

    #[test]
    fn an_unconfined_host_starts_without_starting_again() {
        assert_eq!(leave_launch_profile(), Ok(()));
    }

    #[test]
    fn a_kernel_without_user_namespaces_names_the_sysctl() {
        let unavailable = diagnose(false);
        assert!(unavailable.remedy.contains("user.max_user_namespaces"));
    }
}
