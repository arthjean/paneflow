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
            "{} of {} renderer processes run in a PID namespace of their own under seccomp-bpf",
            self.sandboxed, self.renderers
        )
    }
}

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

#[cfg(not(target_os = "linux"))]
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

#[cfg(target_os = "linux")]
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

#[cfg(all(test, target_os = "linux"))]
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
