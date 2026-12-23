use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{Error, ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::command::{GitProfile, git};
use crate::snapshot::write_private_file;

const WORKTREES: &str = "worktrees";

const LFS_STORE: &str = "lfs";

const LINKED_DIRECTORIES: &[&str] = &[
    "info", LFS_STORE, "logs", "modules", "objects", "refs", "reftable", WORKTREES,
];

const COPIED_FILE_CAP: u64 = 256 * 1024 * 1024;

const CONFIG_DEADLINE: Duration = Duration::from_secs(5);

const CONFIG_STDOUT_CAP: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub key: String,
    pub value: Option<String>,
    pub of_one_worktree: bool,
}

pub(crate) struct Layout<'a> {
    pub git_dir: &'a Path,
    pub common_dir: &'a Path,
    pub work_tree: Option<&'a Path>,
    pub bare: bool,
    pub only_reads: bool,
}

pub(crate) struct PrivateConfig {
    root: PathBuf,
    view: PathBuf,
    common_dir: PathBuf,
    written: String,
    lists_worktrees: bool,
    only_reads: bool,
}

impl PrivateConfig {
    pub(crate) fn give_to(
        command: &mut Command,
        layout: &Layout<'_>,
        settings: &[Setting],
    ) -> IoResult<Self> {
        let [subcommand, operation] = crate::command::subcommand_and_operation(command);
        let about_worktrees = subcommand.as_deref() == Some("worktree");
        let adds_a_worktree = about_worktrees && operation.as_deref() == Some("add");
        let written = rendered(settings.iter().filter(|setting| {
            !(adds_a_worktree && setting.of_one_worktree)
                || crate::hardening::is_sparse_checkout_setting(&setting.key)
        }))?;
        let root = crate::snapshot::private_scratch_folder("config")?;
        let root = crate::repo::canonicalize_or(&root);
        let view = root.join(
            if layout.common_dir.file_name() == Some(OsStr::new(".git")) {
                ".git"
            } else {
                "repository"
            },
        );
        let private = Self {
            root,
            view,
            common_dir: layout.common_dir.to_path_buf(),
            written,
            lists_worktrees: about_worktrees,
            only_reads: layout.only_reads,
        };
        std::fs::create_dir(&private.view)?;
        write_private_file(&private.config(), private.written.as_bytes())?;
        if !layout.bare {
            private.copy("HEAD")?;
        }
        private.copy("shallow")?;
        if about_worktrees {
            private.copy("packed-refs")?;
        }
        if adds_a_worktree {
            std::fs::create_dir_all(private.common_dir.join(WORKTREES))?;
        }
        for name in LINKED_DIRECTORIES {
            let target = private.common_dir.join(name);
            let is_written_by_a_filter = name == &LFS_STORE && layout.only_reads;
            if target.is_dir() && !is_written_by_a_filter {
                link_directory(&target, &private.view.join(name))?;
            }
        }
        let names_its_objects = command
            .get_envs()
            .any(|(key, value)| key == "GIT_OBJECT_DIRECTORY" && value.is_some());
        command
            .env("GIT_DIR", layout.git_dir)
            .env("GIT_COMMON_DIR", &private.view);
        if !names_its_objects {
            command.env("GIT_OBJECT_DIRECTORY", layout.common_dir.join("objects"));
        }
        if let Some(work_tree) = layout.work_tree {
            command.env("GIT_WORK_TREE", work_tree);
        } else if layout.bare && !adds_a_worktree {
            command.env("GIT_IMPLICIT_WORK_TREE", "0");
        }
        Ok(private)
    }

    pub(crate) fn keep(&self, name: &str, contents: &[u8]) -> IoResult<PathBuf> {
        let copy = self.root.join(name);
        write_private_file(&copy, contents)?;
        Ok(copy)
    }

    fn config(&self) -> PathBuf {
        self.view.join("config")
    }

    fn copy(&self, name: &str) -> IoResult<()> {
        match paneflow_home::read_regular_capped(&self.common_dir.join(name), COPIED_FILE_CAP) {
            Ok(bytes) => write_private_file(&self.view.join(name), &bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn finish(self, output: &mut paneflow_process::BoundedOutput) {
        self.name_the_repository_in(&mut output.stderr);
        if self.lists_worktrees {
            self.name_the_repository_in(&mut output.stdout);
        }
        if self.only_reads {
            return;
        }
        if let Err(error) = self.keep_the_tracking_git_set_up() {
            log::warn!(
                "git: cannot record what new branches track in {}: {error}",
                self.common_dir.display()
            );
        }
    }

    fn name_the_repository_in(&self, text: &mut Vec<u8>) {
        replace_all(text, &printed(&self.view), &printed(&self.common_dir));
        if let Some(main) = self.common_dir.parent() {
            replace_all(text, &printed(&self.root), &printed(main));
        }
    }

    fn keep_the_tracking_git_set_up(&self) -> Result<(), String> {
        let now = std::fs::read(self.config()).map_err(|error| error.to_string())?;
        if now == self.written.as_bytes() {
            return Ok(());
        }
        let before = self.root.join("written");
        write_private_file(&before, self.written.as_bytes()).map_err(|error| error.to_string())?;
        let known = tracking_in(&before)?;
        for (key, value) in tracking_in(&self.config())?.difference(&known) {
            config_file(&self.common_dir.join("config"), &["--add", key, value])?;
        }
        Ok(())
    }
}

impl Drop for PrivateConfig {
    fn drop(&mut self) {
        for name in LINKED_DIRECTORIES {
            let _ = unlink_directory(&self.view.join(name));
        }
        if let Err(error) = std::fs::remove_dir_all(&self.root) {
            log::debug!("git: cannot remove {}: {error}", self.root.display());
        }
    }
}

pub(crate) fn printed(path: &Path) -> Vec<u8> {
    let mut text = path.as_os_str().as_encoded_bytes().to_vec();
    if cfg!(windows) {
        for byte in &mut text {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    text
}

pub(crate) fn replace_all(text: &mut Vec<u8>, from: &[u8], to: &[u8]) {
    let mut start = 0;
    while let Some(found) = text[start..]
        .windows(from.len())
        .position(|window| window == from)
    {
        let at = start + found;
        text.splice(at..at + from.len(), to.iter().copied());
        start = at + to.len();
    }
}

pub(crate) fn config_file(file: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = git(GitProfile::Probe, ["config", "--file"]);
    command
        .arg(file)
        .args(args)
        .env("GIT_DIR", crate::command::no_repository());
    crate::command::record_spawn(&command);
    let output = paneflow_process::run_with_timeout(command, CONFIG_DEADLINE, CONFIG_STDOUT_CAP)
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

pub(crate) fn tracking_in(file: &Path) -> Result<BTreeSet<(String, String)>, String> {
    let listed = config_file(file, &["--list", "-z"])?;
    Ok(String::from_utf8_lossy(&listed)
        .split('\0')
        .filter(|entry| entry.starts_with("branch."))
        .filter_map(|entry| entry.split_once('\n'))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect())
}

pub(crate) fn rendered<'a>(settings: impl Iterator<Item = &'a Setting>) -> IoResult<String> {
    let mut text = String::new();
    for Setting { key, value, .. } in settings {
        let unusable = || {
            Error::new(
                ErrorKind::InvalidData,
                format!("Paneflow cannot copy its setting {key:?}"),
            )
        };
        let (section, name) = key.split_once('.').ok_or_else(unusable)?;
        match name.rsplit_once('.') {
            None => text.push_str(&format!("[{section}]\n\t{name}")),
            Some((subsection, _)) if subsection.contains('\n') => return Err(unusable()),
            Some((subsection, name)) => {
                let subsection = subsection.replace('\\', "\\\\").replace('"', "\\\"");
                text.push_str(&format!("[{section} \"{subsection}\"]\n\t{name}"));
            }
        }
        if let Some(value) = value {
            let value = value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            text.push_str(&format!(" = \"{value}\""));
        }
        text.push('\n');
    }
    Ok(text)
}

#[cfg(unix)]
pub(crate) fn link_directory(target: &Path, link: &Path) -> IoResult<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(unix)]
pub(crate) fn unlink_directory(link: &Path) -> IoResult<()> {
    std::fs::remove_file(link)
}

#[cfg(windows)]
pub(crate) fn unlink_directory(link: &Path) -> IoResult<()> {
    std::fs::remove_dir(link)
}

#[cfg(windows)]
pub(crate) fn link_directory(target: &Path, link: &Path) -> IoResult<()> {
    std::fs::create_dir(link)?;
    turn_into_a_link(link, target).inspect_err(|_| {
        let _ = std::fs::remove_dir(link);
    })
}

#[cfg(windows)]
pub(crate) fn turn_into_a_link(folder: &Path, target: &Path) -> IoResult<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let on_a_drive = matches!(
        target.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
    );
    if !on_a_drive {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!("{} is not on a local drive", target.display()),
        ));
    }
    let shown: Vec<u16> = target.as_os_str().encode_wide().collect();
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(shown.iter().copied())
        .collect();
    let too_long = |_| {
        Error::new(
            ErrorKind::InvalidInput,
            "the path of its folder is too long",
        )
    };
    let bytes = |units: usize| u16::try_from(units * 2).map_err(too_long);
    let names = [
        0,
        bytes(substitute.len())?,
        bytes(substitute.len() + 1)?,
        bytes(shown.len())?,
    ];
    let path = [substitute.as_slice(), &[0], shown.as_slice(), &[0]].concat();
    let length = bytes(names.len() + path.len())?;
    let mut point = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    for unit in [length, 0].into_iter().chain(names).chain(path) {
        point.extend(unit.to_le_bytes());
    }
    let size = u32::try_from(point.len()).map_err(too_long)?;

    let folder = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)?;
    let mut returned = 0;
    let linked = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            point.as_ptr().cast(),
            size,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if linked == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_reads_back_every_setting_it_listed() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config");
        let setting = |key: &str, value: Option<&str>| Setting {
            key: key.to_string(),
            value: value.map(str::to_string),
            of_one_worktree: false,
        };
        let settings = [
            setting("core.bare", None),
            setting("core.empty", Some("")),
            setting(
                "remote.a \"b\" \\c.d.url",
                Some("C:\\x \"y\" # z ; \t\n end "),
            ),
            setting("remote.a \"b\" \\c.d.url", Some("second")),
        ];
        std::fs::write(&file, rendered(settings.iter()).unwrap()).unwrap();

        let listed = config_file(&file, &["--list", "-z"]).unwrap();

        let expected: String = settings
            .iter()
            .map(|setting| match &setting.value {
                Some(value) => format!("{}\n{value}\0", setting.key),
                None => format!("{}\0", setting.key),
            })
            .collect();
        assert_eq!(String::from_utf8(listed).unwrap(), expected);
    }
}
