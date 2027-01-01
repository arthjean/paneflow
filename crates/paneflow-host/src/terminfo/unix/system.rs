use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest as _, Sha256};

use super::{GUARD, LIMIT, NAME, guard_text, with_source};

pub struct TerminfoSystem {
    entries: PathBuf,
    ssh: PathBuf,
    owner: u32,
}

impl Default for TerminfoSystem {
    fn default() -> Self {
        Self {
            entries: PathBuf::from("/usr/share/terminfo"),
            ssh: PathBuf::from("/etc/ssh"),
            owner: 0,
        }
    }
}

impl TerminfoSystem {
    pub fn entry_dir(&self) -> &Path {
        &self.entries
    }

    fn guards(&self) -> PathBuf {
        self.ssh.join("ssh_config.d")
    }

    pub fn guard_file(&self) -> PathBuf {
        self.guards().join(GUARD)
    }

    fn entry(&self, directory: &str) -> PathBuf {
        self.entries.join(directory).join(NAME)
    }

    pub fn entry_present(&self) -> bool {
        ["x", "78"]
            .into_iter()
            .any(|directory| regular(&self.entry(directory)).ok().flatten().is_some())
    }

    pub fn ready(&self) -> bool {
        self.entry_present()
            && self.has_global_include().unwrap_or(false)
            && self.guard_active()
            && can_read_entry(&self.entries).unwrap_or(false)
    }

    fn guard_active(&self) -> bool {
        paneflow_home::read_regular_string_capped(&self.guard_file(), LIMIT)
            .is_ok_and(|contents| contents == guard_text(&Default::default()))
    }

    fn has_global_include(&self) -> io::Result<bool> {
        let config =
            paneflow_home::read_regular_string_capped(&self.ssh.join("ssh_config"), LIMIT)?;
        let wildcard = self.guards().join("*.conf");
        let guard = self.guard_file();
        Ok(config
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default())
            .map(|line| line.split_whitespace())
            .map(|mut words| (words.next().unwrap_or_default(), words))
            .take_while(|(keyword, _)| {
                !keyword.eq_ignore_ascii_case("host") && !keyword.eq_ignore_ascii_case("match")
            })
            .filter(|(keyword, _)| keyword.eq_ignore_ascii_case("include"))
            .flat_map(|(_, words)| words)
            .any(|pattern| {
                let path = Path::new(pattern.trim_matches('"'));
                let path = if path.is_absolute() {
                    path.to_owned()
                } else {
                    self.ssh.join(path)
                };
                path == wildcard || path == guard
            }))
    }

    pub fn install(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        if !self.has_global_include()? {
            return Err(io::Error::other(format!(
                "enable the global SSH Include for {} before installing the system entry",
                self.guards().display()
            )));
        }

        let entry = if self.entry_present() {
            if !can_read_entry(&self.entries)? {
                return Err(io::Error::other(
                    "the existing system terminfo entry cannot be read",
                ));
            }
            None
        } else {
            Some(self.install_entry()?)
        };
        let guard = self.guard_file();
        let install_guard = || {
            let contents = guard_text(&Default::default());
            if regular(&guard)?.is_some() {
                if paneflow_home::read_regular_string_capped(&guard, LIMIT)? == contents {
                    return Ok(());
                }
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already contains SSH configuration", guard.display()),
                ));
            }
            let mut file = tempfile::NamedTempFile::new_in(self.guards())?;
            file.write_all(contents.as_bytes())?;
            publish(file.path(), &guard)
        };
        if let Err(error) = install_guard() {
            if let Some(entry) = entry {
                remove_owned(&entry)?;
            }
            return Err(error);
        }
        Ok(())
    }

    fn install_entry(&self) -> io::Result<PathBuf> {
        let staging = tempfile::tempdir_in(&self.entries)?;
        with_source(
            Command::new("/usr/bin/tic")
                .env_clear()
                .args(["-x", "-o"])
                .arg(staging.path())
                .arg("/dev/stdin"),
            "tic",
        )?;
        if !can_read_entry(staging.path())? {
            return Err(io::Error::other("infocmp could not read the system entry"));
        }
        for directory in ["x", "78"] {
            let compiled = staging.path().join(directory).join(NAME);
            if regular(&compiled)?.is_some() {
                let target = self.entry(directory);
                let folder = self.entries.join(directory);
                match fs::create_dir(&folder) {
                    Ok(()) => fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                self.check_dir(&folder)?;
                publish(&compiled, &target)?;
                return Ok(target);
            }
        }
        Err(io::Error::other("tic did not produce the system entry"))
    }

    pub fn remove(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        remove_owned(&self.guard_file())?;
        for directory in ["x", "78"] {
            let folder = self.entries.join(directory);
            match self.check_dir(&folder) {
                Ok(()) => remove_owned(&self.entry(directory))?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn lock(&self) -> io::Result<File> {
        if unsafe { libc::geteuid() } != self.owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "changing the system terminfo entry needs administrator rights; run the command with sudo",
            ));
        }
        for directory in [&self.entries, &self.ssh, &self.guards()] {
            self.check_dir(directory)?;
        }
        let file = File::open(self.guards())?;
        file.lock()?;
        Ok(file)
    }

    fn check_dir(&self, path: &Path) -> io::Result<()> {
        let stat = fs::symlink_metadata(path)?;
        if !stat.is_dir() || stat.uid() != self.owner || stat.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a trusted system directory", path.display()),
            ));
        }
        Ok(())
    }
}

fn can_read_entry(directory: &Path) -> io::Result<bool> {
    Command::new("/usr/bin/infocmp")
        .env_clear()
        .arg("-A")
        .arg(directory)
        .arg(NAME)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
}

fn regular(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(stat) if stat.is_file() => Ok(Some(stat)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn receipt(path: &Path) -> PathBuf {
    path.with_extension("paneflow-owner")
}

fn fingerprint(path: &Path) -> io::Result<String> {
    let (file, stat) = paneflow_home::open_regular_for_reading(path)?;
    let mut digest = Sha256::new();
    io::copy(&mut std::io::Read::take(file, LIMIT + 1), &mut digest).and_then(|bytes| {
        if bytes > LIMIT {
            return Err(io::Error::other("the managed system file is too large"));
        }
        Ok(format!(
            "{}:{}:{:x}\n",
            stat.dev(),
            stat.ino(),
            digest.finalize()
        ))
    })
}

fn publish(source: &Path, target: &Path) -> io::Result<()> {
    let receipt = receipt(target);
    fs::set_permissions(source, fs::Permissions::from_mode(0o644))?;
    File::open(source)?.sync_all()?;
    let directory = receipt
        .parent()
        .ok_or_else(|| io::Error::other("missing system directory"))?;
    let mut record = tempfile::NamedTempFile::new_in(directory)?;
    record.write_all(fingerprint(source)?.as_bytes())?;
    record
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    record.as_file().sync_all()?;
    record.persist_noclobber(&receipt)?;
    if let Err(error) = fs::hard_link(source, target) {
        fs::remove_file(receipt)?;
        return Err(error);
    }
    Ok(())
}

fn remove_owned(target: &Path) -> io::Result<()> {
    let receipt = receipt(target);
    if regular(&receipt)?.is_none() {
        return Ok(());
    }
    if regular(target)?.is_some()
        && fingerprint(target)? == paneflow_home::read_regular_string_capped(&receipt, 192)?
    {
        fs::remove_file(target)?;
    }
    fs::remove_file(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(root: &Path) -> TerminfoSystem {
        let system = TerminfoSystem {
            entries: root.join("terminfo"),
            ssh: root.join("ssh"),
            owner: fs::metadata(root).unwrap().uid(),
        };
        fs::create_dir(&system.entries).unwrap();
        fs::create_dir_all(system.guards()).unwrap();
        for directory in [&system.entries, &system.ssh, &system.guards()] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            system.ssh.join("ssh_config"),
            format!(
                "Include {}/*.conf\nHost *\n    Port 22\n",
                system.guards().display()
            ),
        )
        .unwrap();
        system
    }

    #[test]
    fn a_system_entry_and_its_ssh_guard_are_consumable_and_removable() {
        let root = tempfile::tempdir().unwrap();
        let system = setup(root.path());
        let config_path = system.ssh.join("ssh_config");
        let original_config = fs::read(&config_path).unwrap();
        assert!(!system.ready());
        system.install().unwrap();
        system.install().unwrap();
        assert!(system.ready());
        let entry = Command::new("/usr/bin/infocmp")
            .arg("-A")
            .arg(system.entry_dir())
            .arg(NAME)
            .output()
            .unwrap();
        assert!(entry.status.success());
        assert!(String::from_utf8_lossy(&entry.stdout).contains("xterm-paneflow|"));
        let ssh = Command::new("/usr/bin/ssh")
            .args(["-G", "-F"])
            .arg(&config_path)
            .arg("localhost")
            .env("TERM", NAME)
            .output()
            .unwrap();
        assert!(ssh.status.success(), "{:?}", ssh.stderr);
        assert!(String::from_utf8_lossy(&ssh.stdout).contains("setenv TERM=xterm-256color"));
        system.remove().unwrap();
        system.remove().unwrap();
        assert!(!system.ready());
        assert!(!system.entry_present());
        assert!(!system.guard_file().exists());
        assert_eq!(fs::read(config_path).unwrap(), original_config);
    }

    #[test]
    fn system_changes_preserve_other_entries_and_ssh_edits() {
        let root = tempfile::tempdir().unwrap();
        let system = setup(root.path());
        let guard = system.guard_file();
        fs::write(&guard, "Host other\n").unwrap();
        assert_eq!(
            system.install().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!system.entry_present());
        assert_eq!(fs::read_to_string(&guard).unwrap(), "Host other\n");
        fs::remove_file(&guard).unwrap();
        let packaged = system.install_entry().unwrap();
        let valid = fs::read(&packaged).unwrap();
        fs::remove_file(receipt(&packaged)).unwrap();
        fs::write(&packaged, "unreadable package-owned entry").unwrap();
        assert!(system.install().is_err());
        assert!(!guard.exists());
        assert_eq!(
            fs::read_to_string(&packaged).unwrap(),
            "unreadable package-owned entry"
        );
        fs::write(&packaged, &valid).unwrap();
        system.install().unwrap();
        assert!(system.ready());
        fs::write(&packaged, "unreadable package-owned entry").unwrap();
        assert!(!system.ready());
        fs::write(&guard, "Host changed\n").unwrap();
        system.remove().unwrap();
        assert_eq!(
            fs::read_to_string(packaged).unwrap(),
            "unreadable package-owned entry"
        );
        assert_eq!(fs::read_to_string(&guard).unwrap(), "Host changed\n");
        assert!(!system.ready());
    }
}
