use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{FALLBACK, NAME, SOURCE};

#[cfg(target_os = "linux")]
mod system;
#[cfg(target_os = "linux")]
pub use system::TerminfoSystem;

const GUARD: &str = "paneflow-terminfo.conf";
const HOSTS: &str = "paneflow-terminfo-hosts";
const LIMIT: u64 = 1024 * 1024;
const PROBE_HOST: &str = "paneflow-terminfo-probe.invalid";
const INSTALL_COMMAND: &str =
    "tic -x -o \"$HOME/.terminfo\" /dev/stdin && infocmp xterm-paneflow >/dev/null";

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SshDestination {
    alias: String,
    host: String,
    user: String,
    port: u16,
}

impl SshDestination {
    fn new(alias: &str, host: &str, user: &str, port: &str) -> io::Result<Self> {
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or_else(|| io::Error::other("expected an SSH port between 1 and 65535"))?;
        if user.is_empty()
            || !user
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        {
            return Err(io::Error::other("the SSH account cannot be matched safely"));
        }
        Ok(Self {
            alias: host_name(alias)?,
            host: host_name(host)?,
            user: user.to_owned(),
            port,
        })
    }

    fn stored(line: &str) -> io::Result<Self> {
        let fields: Vec<_> = line.split('\t').collect();
        let [alias, host, user, port] = fields.as_slice() else {
            return Err(io::Error::other("invalid stored SSH destination"));
        };
        Self::new(alias, host, user, port)
    }

    fn effective(alias: &str, settings: &str) -> io::Result<Self> {
        let field = |key| {
            settings
                .lines()
                .find_map(|line| {
                    let (field, value) = line.split_once(' ')?;
                    (key == field).then_some(value)
                })
                .ok_or_else(|| io::Error::other(format!("ssh -G did not report {key}")))
        };
        Self::new(alias, field("hostname")?, field("user")?, field("port")?)
    }

    fn record(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.alias, self.host, self.user, self.port
        )
    }
}

pub struct TerminfoHome {
    home: PathBuf,
}

impl TerminfoHome {
    pub fn from_environment() -> io::Result<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = home
            .filter(|home| home.is_absolute())
            .ok_or_else(|| io::Error::other("HOME must name an absolute account directory"))?;
        Ok(Self {
            home: home.canonicalize()?,
        })
    }

    fn ssh_dir(&self) -> PathBuf {
        self.home.join(".ssh")
    }

    pub fn entry_dir(&self) -> PathBuf {
        self.home.join(".terminfo")
    }

    pub fn guard_file(&self) -> PathBuf {
        self.ssh_dir().join(GUARD)
    }

    pub fn hosts_file(&self) -> PathBuf {
        self.ssh_dir().join(HOSTS)
    }

    fn include_line(&self) -> io::Result<String> {
        let guard = self.guard_file();
        let path = guard
            .to_str()
            .filter(|path| !path.contains(['"', '\\', '%', '$', '*', '?', '[', ']', '\r', '\n']));
        path.map(|path| format!("Include \"{path}\""))
            .ok_or_else(|| {
                io::Error::other("the account directory cannot be used in an SSH Include")
            })
    }

    pub fn host_labels(&self) -> io::Result<Vec<String>> {
        self.hosts()
            .map(|hosts| hosts.iter().map(SshDestination::record).collect())
    }

    fn hosts(&self) -> io::Result<BTreeSet<SshDestination>> {
        let content = read_optional(&self.hosts_file())?;
        content.lines().map(SshDestination::stored).collect()
    }

    pub fn entry_present(&self) -> bool {
        ["x", "78"].iter().any(|directory| {
            paneflow_home::open_regular_for_reading(&self.entry_dir().join(directory).join(NAME))
                .is_ok()
        })
    }

    pub fn guard_present(&self) -> bool {
        let dir = self.ssh_dir();
        let config_path = dir.join("config");
        let guard_path = self.guard_file();
        let Ok(line) = self.include_line() else {
            return false;
        };
        let Ok(hosts) = self.hosts() else {
            return false;
        };
        sane_ssh_mode(&config_path)
            && sane_ssh_mode(&guard_path)
            && read_optional(&config_path).is_ok_and(|config| config.lines().next() == Some(&line))
            && read_optional(&guard_path).is_ok_and(|guard| guard == guard_text(&hosts))
    }

    pub fn install_local(&self, entry_only: bool) -> io::Result<()> {
        let entries = self.entry_dir();
        private_dir(&entries)?;
        with_source(
            Command::new("tic")
                .args(["-x", "-o"])
                .arg(&entries)
                .arg("/dev/stdin"),
            "tic",
        )?;
        let mut infocmp = Command::new("infocmp");
        infocmp
            .arg("-A")
            .arg(&entries)
            .arg(NAME)
            .stdout(Stdio::null());
        paneflow_process::vet(&mut infocmp)?;
        let read = infocmp.status()?;
        if !read.success() {
            return Err(io::Error::other(
                "infocmp could not read the installed entry",
            ));
        }
        if entry_only {
            return Ok(());
        }
        self.check_ssh()?;
        let _lock = self.lock()?;
        self.install_guard(&self.hosts()?)
    }

    pub fn install_on(&self, destination: &str, ssh_args: &[String]) -> io::Result<()> {
        let alias = host_name(destination.rsplit('@').next().unwrap_or_default())?;
        self.check_ssh()?;
        let settings = self.ssh_settings(destination, ssh_args, Some(INSTALL_COMMAND))?;
        let prepared = SshDestination::effective(&alias, &settings)?;
        with_source(
            self.ssh()
                .arg("-T")
                .arg("-o")
                .arg(format!("HostName={}", prepared.host))
                .arg("-l")
                .arg(&prepared.user)
                .arg("-p")
                .arg(prepared.port.to_string())
                .args(ssh_args)
                .arg("--")
                .arg(destination)
                .arg(INSTALL_COMMAND),
            "remote terminfo installation",
        )?;
        let _lock = self.lock()?;
        let mut hosts = self.hosts()?;
        hosts.insert(prepared);
        self.write_hosts(&hosts)?;
        self.install_guard(&hosts)
    }

    pub fn forget(&self, destination: &str) -> io::Result<()> {
        let (user, alias) = destination
            .rsplit_once('@')
            .map_or((None, destination), |(user, alias)| (Some(user), alias));
        let alias = host_name(alias)?;
        let _lock = self.lock()?;
        let mut hosts = self.hosts()?;
        let before = hosts.len();
        hosts.retain(|host| host.alias != alias || user.is_some_and(|user| host.user != user));
        if hosts.len() != before {
            if self.include_is_installed()? {
                self.write_guard(&hosts)?;
            }
            self.write_hosts(&hosts)?;
        }
        Ok(())
    }

    pub fn remove(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        let line = self.include_line()?;
        let config_path = self.ssh_dir().join("config");
        let config = read_optional(&config_path)?;
        let remained = without_include(&config, &line);
        if remained != config {
            paneflow_home::write_atomically(&config_path, remained.as_bytes())?;
        }
        for directory in ["x", "78"] {
            match std::fs::remove_file(self.entry_dir().join(directory).join(NAME)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn lock(&self) -> io::Result<File> {
        let folder = self.ssh_dir();
        private_dir(&folder)?;
        let path = folder.join("paneflow-terminfo.lock");
        reject_link(&path)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        file.lock()?;
        Ok(file)
    }

    fn write_hosts(&self, hosts: &BTreeSet<SshDestination>) -> io::Result<()> {
        let content = hosts
            .iter()
            .map(|host| format!("{}\n", host.record()))
            .collect::<String>();
        let path = self.hosts_file();
        reject_link(&path)?;
        paneflow_home::write_atomically(&path, content.as_bytes())
    }

    fn write_guard(&self, hosts: &BTreeSet<SshDestination>) -> io::Result<()> {
        let path = self.guard_file();
        reject_link(&path)?;
        paneflow_home::write_atomically(&path, guard_text(hosts).as_bytes())
    }

    fn include_is_installed(&self) -> io::Result<bool> {
        let line = self.include_line()?;
        Ok(read_optional(&self.ssh_dir().join("config"))?
            .lines()
            .next()
            == Some(&line))
    }

    fn install_guard(&self, hosts: &BTreeSet<SshDestination>) -> io::Result<()> {
        let config_path = self.ssh_dir().join("config");
        let config = read_optional(&config_path)?;
        let line = self.include_line()?;
        let changed_config = config.lines().next() != Some(&line);
        self.write_guard(hosts)?;
        if changed_config {
            let remainder = without_include(&config, &line);
            paneflow_home::write_atomically(
                &config_path,
                format!("{line}\n{remainder}").as_bytes(),
            )?;
        }
        let verified = self
            .ssh_settings(PROBE_HOST, &[], None)
            .and_then(|settings| {
                if settings.lines().any(|line| {
                    line.strip_prefix("setenv ").is_some_and(|values| {
                        values
                            .split_ascii_whitespace()
                            .any(|value| value == "TERM=xterm-256color")
                    })
                }) {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        "OpenSSH did not apply the terminal fallback",
                    ))
                }
            });
        if verified.is_err() {
            let remainder = without_include(&config, &line);
            paneflow_home::write_atomically(&config_path, remainder.as_bytes())?;
        }
        verified
    }

    fn ssh_settings(
        &self,
        destination: &str,
        args: &[String],
        remote_command: Option<&str>,
    ) -> io::Result<String> {
        let mut ssh = self.ssh();
        ssh.args(["-G", "-T"])
            .args(args)
            .arg("--")
            .arg(destination)
            .args(remote_command)
            .env("TERM", NAME)
            .stdin(Stdio::null());
        paneflow_process::vet(&mut ssh)?;
        let output = ssh.output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "ssh -G failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn ssh(&self) -> Command {
        let mut command = Command::new("ssh");
        let config = self.ssh_dir().join("config");
        if config.is_file() {
            command.arg("-F").arg(config);
        }
        command
    }

    fn check_ssh(&self) -> io::Result<()> {
        let mut ssh = Command::new("ssh");
        ssh.arg("-V");
        paneflow_process::vet(&mut ssh)?;
        let version = ssh.output()?;
        if !version.status.success() || !supports_term(&String::from_utf8_lossy(&version.stderr)) {
            return Err(io::Error::other(
                "the SSH terminal fallback requires OpenSSH 8.7 or later",
            ));
        }
        Ok(())
    }
}

fn without_include(config: &str, include: &str) -> String {
    config
        .split_inclusive('\n')
        .filter(|part| part.trim_end_matches(['\n', '\r']) != include)
        .collect()
}

fn supports_term(version: &str) -> bool {
    let Some((major, minor)) = version
        .strip_prefix("OpenSSH_")
        .and_then(|version| version.split_once('.'))
    else {
        return false;
    };
    let minor = minor
        .split(|ch: char| !ch.is_ascii_digit())
        .next()
        .and_then(|minor| minor.parse::<u32>().ok());
    major
        .parse::<u32>()
        .ok()
        .zip(minor)
        .is_some_and(|version| version >= (8, 7))
}

fn guard_text(hosts: &BTreeSet<SshDestination>) -> String {
    let mut guard = String::new();
    for host in hosts {
        let _ = writeln!(
            guard,
            "Match final originalhost {} host {} user {} exec \"test x$TERM = xxterm-paneflow && test %p = {}\"\n    SetEnv TERM=xterm-paneflow",
            host.alias, host.host, host.user, host.port
        );
    }
    guard.push_str("Match final exec \"test x$TERM = xxterm-paneflow\"\n    SetEnv TERM=xterm-256color\nHost *\n");
    guard
}

fn host_name(host: &str) -> io::Result<String> {
    if !host.is_empty()
        && !host.starts_with('-')
        && host != PROBE_HOST
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        Ok(host.to_ascii_lowercase())
    } else {
        Err(io::Error::other(
            "expected an SSH alias, hostname, or IP address",
        ))
    }
}

fn reject_link(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_symlink() => Err(io::Error::other(format!(
            "{} is a symbolic link",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn read_optional(path: &Path) -> io::Result<String> {
    reject_link(path)?;
    match paneflow_home::read_regular_string_capped(path, LIMIT) {
        Ok(value) => Ok(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    reject_link(path)?;
    paneflow_home::create_private_dir_all(path)
}

fn sane_ssh_mode(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o022 == 0)
}

fn with_source(command: &mut Command, name: &str) -> io::Result<()> {
    paneflow_process::vet(command)?;
    let mut child = command.stdin(Stdio::piped()).spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing input pipe"))
        .and_then(|mut pipe| pipe.write_all(SOURCE.as_bytes()));
    let status = child.wait()?;
    if status.success() {
        written
    } else {
        Err(io::Error::other(format!("{name} exited with {status}")))
    }
}

pub fn terminal_name() -> String {
    if let Some(requested) = super::requested_term() {
        return requested;
    }
    if TerminfoHome::from_environment()
        .is_ok_and(|home| home.entry_present() && home.guard_present())
    {
        return NAME.into();
    }
    #[cfg(target_os = "linux")]
    if TerminfoSystem::default().ready() {
        return NAME.into();
    }
    FALLBACK.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_holds_no_quote_an_older_ssh_would_misread() {
        let host =
            SshDestination::effective("prepared", "hostname host.example\nuser alice\nport 22\n")
                .unwrap();
        let guard = guard_text(&BTreeSet::from([host]));
        let commands: Vec<&str> = guard
            .lines()
            .filter_map(|line| line.split_once(" exec ").map(|(_, command)| command))
            .collect();
        assert_eq!(commands.len(), 2, "{guard}");
        for command in commands {
            let command = command
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'));
            assert!(
                command.is_some_and(|command| !command.contains(['"', '\\'])),
                "{guard}"
            );
        }
    }

    #[test]
    fn a_local_entry_is_advertised_only_with_its_matching_ssh_configuration() {
        let account = tempfile::tempdir().unwrap();
        let home = TerminfoHome {
            home: account.path().canonicalize().unwrap(),
        };
        assert!(!home.entry_present());
        assert!(!home.guard_present());
        home.install_local(false).unwrap();
        assert!(home.entry_present());
        assert!(home.guard_present());
        let config = home.ssh_dir().join("config");
        let original = read_optional(&config).unwrap();
        paneflow_home::write_atomically(
            &config,
            format!(
                "{original}Host prepared\n    HostName host.example\n    User alice\n    Port 22\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let prepared = SshDestination::effective(
            "prepared",
            &home.ssh_settings("prepared", &[], None).unwrap(),
        )
        .unwrap();
        let hosts = BTreeSet::from([prepared]);
        home.write_hosts(&hosts).unwrap();
        assert!(!home.guard_present());
        home.install_guard(&hosts).unwrap();
        let term_is = |alias, args: &[&str], term| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            let settings = home.ssh_settings(alias, &args, None).unwrap();
            assert!(
                settings
                    .lines()
                    .any(|line| line == format!("setenv TERM={term}")),
                "{settings}"
            );
        };
        term_is("prepared", &[], NAME);
        term_is("prepared", &["-l", "bob"], FALLBACK);
        term_is("prepared", &["-p", "2222"], FALLBACK);
        term_is("prepared", &["-oHostName=other.example"], FALLBACK);
        term_is("host.example", &["-l", "alice"], FALLBACK);
        home.forget("bob@prepared").unwrap();
        term_is("prepared", &[], NAME);
        home.forget("alice@prepared").unwrap();
        assert!(home.host_labels().unwrap().is_empty());
        term_is("prepared", &[], FALLBACK);
        home.remove().unwrap();
        assert!(!home.entry_present());
        assert!(!home.guard_present());
    }
}
