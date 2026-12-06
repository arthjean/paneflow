#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxReport {
    pub renderers: usize,
    pub sandboxed: usize,
}

impl SandboxReport {
    pub fn all_sandboxed(&self) -> bool {
        self.sandboxed == self.renderers
    }

    pub fn describe(&self) -> String {
        format!(
            "{} of {} renderer processes run {}",
            self.sandboxed, self.renderers, SANDBOX_DESCRIPTION
        )
    }
}

#[cfg(target_os = "linux")]
const SANDBOX_DESCRIPTION: &str = "in a PID namespace of their own under seccomp-bpf";

#[cfg(target_os = "macos")]
const SANDBOX_DESCRIPTION: &str = "under the macOS sandbox (Seatbelt)";

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const SANDBOX_DESCRIPTION: &str = "under the Chromium sandbox";

#[cfg(target_os = "linux")]
pub fn sandbox_report(host: u32) -> Option<SandboxReport> {
    let table = process_table();
    let children = |parent: u32| {
        table
            .iter()
            .filter(move |(_, ppid)| *ppid == parent)
            .map(|(pid, _)| *pid)
    };
    let mut renderers = 0;
    let mut sandboxed = 0;
    for zygote in children(host).filter(|pid| is_sandboxed_zygote(*pid)) {
        let mut frontier: Vec<(u32, usize)> = children(zygote).map(|pid| (pid, 1)).collect();
        while let Some((pid, depth)) = frontier.pop() {
            let below: Vec<u32> = children(pid).collect();
            if below.is_empty() && depth >= 2 {
                renderers += 1;
                if is_sandboxed(pid) {
                    sandboxed += 1;
                }
            }
            frontier.extend(below.into_iter().map(|child| (child, depth + 1)));
        }
    }
    Some(SandboxReport {
        renderers,
        sandboxed,
    })
}

#[cfg(target_os = "linux")]
fn is_sandboxed_zygote(pid: u32) -> bool {
    let command = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let mut arguments = command.split(|byte| *byte == 0);
    let mut zygote = false;
    for argument in arguments.by_ref() {
        if argument == b"--no-zygote-sandbox" {
            return false;
        }
        zygote |= argument == b"--type=zygote";
    }
    zygote
}

#[cfg(target_os = "macos")]
pub fn sandbox_report(host: u32) -> Option<SandboxReport> {
    let renderers: Vec<u32> = descendants(host)
        .into_iter()
        .filter(|pid| {
            macos::arguments(*pid)
                .is_some_and(|arguments| arguments.iter().any(|a| a == "--type=renderer"))
        })
        .collect();
    let sandboxed = renderers.iter().filter(|pid| is_sandboxed(**pid)).count();
    Some(SandboxReport {
        renderers: renderers.len(),
        sandboxed,
    })
}

#[cfg(target_os = "macos")]
pub fn is_sandboxed(pid: u32) -> bool {
    macos::is_sandboxed(pid)
}

#[cfg(target_os = "macos")]
fn process_table() -> Vec<(u32, u32)> {
    macos::process_table()
}

#[cfg(target_os = "macos")]
pub use macos::{arguments as command_arguments, environment as command_environment};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn sandbox_report(_host: u32) -> Option<SandboxReport> {
    None
}

#[cfg(target_os = "linux")]
pub fn is_sandboxed(pid: u32) -> bool {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name).map(str::trim))
            .unwrap_or_default()
            .to_string()
    };
    let seccomp_filter = field("Seccomp:") == "2";
    let own_pid_namespace = field("NSpid:").split_whitespace().count() > 1;
    seccomp_filter && own_pid_namespace
}

#[cfg(target_os = "linux")]
fn process_table() -> Vec<(u32, u32)> {
    std::fs::read_dir("/proc")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
                .filter_map(|pid| Some((pid, parent_of(pid)?)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn descendants(root: u32) -> Vec<u32> {
    let table = process_table();
    let mut found = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, ppid) in &table {
            if *ppid == parent && *pid != root && !found.contains(pid) {
                found.push(*pid);
                frontier.push(*pid);
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = stat.rsplit_once(')')?.1;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_int};

    unsafe extern "C" {
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, filter: c_int, ...) -> c_int;
    }

    const SANDBOX_FILTER_NONE: c_int = 0;

    pub(super) fn is_sandboxed(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        unsafe { sandbox_check(pid, std::ptr::null(), SANDBOX_FILTER_NONE) == 1 }
    }

    pub(super) fn process_table() -> Vec<(u32, u32)> {
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let Ok(capacity) = usize::try_from(count) else {
            return Vec::new();
        };
        let mut pids = vec![0 as libc::pid_t; capacity + 64];
        let bytes =
            c_int::try_from(pids.len() * std::mem::size_of::<libc::pid_t>()).unwrap_or(c_int::MAX);
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(usize::try_from(listed).unwrap_or(0));
        pids.into_iter()
            .filter_map(|pid| {
                let parent = parent_of(pid)?;
                Some((u32::try_from(pid).ok()?, parent))
            })
            .collect()
    }

    fn parent_of(pid: libc::pid_t) -> Option<u32> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        (written == size).then_some(info.pbi_ppid)
    }

    pub fn arguments(pid: u32) -> Option<Vec<String>> {
        let (arguments, _) = arguments_and_environment(pid)?;
        Some(arguments)
    }

    pub fn environment(pid: u32) -> Option<Vec<String>> {
        let (_, environment) = arguments_and_environment(pid)?;
        Some(environment)
    }

    pub(super) fn arguments_and_environment(pid: u32) -> Option<(Vec<String>, Vec<String>)> {
        let mut mib = [
            libc::CTL_KERN,
            libc::KERN_PROCARGS2,
            libc::c_int::try_from(pid).ok()?,
        ];
        let mut size: libc::size_t = 0;
        let probed = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if probed != 0 || size < 4 {
            return None;
        }
        let mut buffer = vec![0u8; size];
        let read = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            return None;
        }
        buffer.truncate(size);
        parse_procargs(&buffer)
    }

    pub(super) fn parse_procargs(buffer: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
        let count = usize::try_from(i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?)).ok()?;
        let rest = buffer.get(4..)?;
        let path_end = rest.iter().position(|byte| *byte == 0)?;
        let mut strings = rest[path_end..]
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned());
        let arguments: Vec<String> = strings.by_ref().take(count).collect();
        let environment: Vec<String> = strings.collect();
        Some((arguments, environment))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn this_test_process_reads_its_own_arguments_and_environment() {
            let (arguments, environment) = arguments_and_environment(std::process::id()).unwrap();
            let own: Vec<String> = std::env::args().collect();
            assert_eq!(arguments, own);
            let home = format!("HOME={}", std::env::var("HOME").unwrap());
            assert!(environment.contains(&home));
        }

        #[test]
        fn a_procargs_buffer_splits_into_arguments_then_environment() {
            let mut buffer = 2i32.to_ne_bytes().to_vec();
            buffer.extend_from_slice(b"/bin/exe\0\0\0/bin/exe\0--type=renderer\0A=1\0B=2\0\0");
            let (arguments, environment) = parse_procargs(&buffer).unwrap();
            assert_eq!(arguments, ["/bin/exe", "--type=renderer"]);
            assert_eq!(environment, ["A=1", "B=2"]);
        }

        #[test]
        fn the_parent_of_this_process_is_in_the_table() {
            let table = process_table();
            let me = std::process::id();
            let parent = table
                .iter()
                .find(|(pid, _)| *pid == me)
                .map(|(_, ppid)| *ppid);
            assert_eq!(parent, Some(std::os::unix::process::parent_id()));
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn this_test_process_is_not_sandboxed() {
        assert!(!is_sandboxed(std::process::id()));
    }

    #[test]
    fn a_process_without_renderers_reports_none() {
        let report = sandbox_report(std::process::id()).unwrap();
        assert_eq!(report.renderers, 0);
        assert!(report.all_sandboxed());
    }
}
