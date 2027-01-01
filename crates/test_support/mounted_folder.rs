#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

const FILES: [&str; 2] = ["keep.txt", "folder/keep.txt"];

#[cfg(unix)]
fn ran(command: &mut Command) -> Result<(), String> {
    let output = command.output().map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!("{command:?}: {output:?}"))
}

#[cfg(unix)]
fn plant_in(folder: &Path) {
    std::fs::create_dir(folder.join("folder")).unwrap();
    for file in FILES {
        std::fs::write(folder.join(file), file).unwrap();
    }
}

#[cfg(unix)]
fn rights_of(folder: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    folder.metadata().unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn give_rights(folder: &Path, rights: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(rights)).unwrap();
}

#[cfg(target_os = "linux")]
pub fn where_folders_can_be_mounted(test: &str, check: impl FnOnce()) {
    const INSIDE: &str = "PANEFLOW_TEST_FOLDERS_CAN_BE_MOUNTED";
    const AS_ITSELF: &[&str] = &["unshare", "--map-root-user", "--mount"];
    const AS_ROOT: &[&str] = &["sudo", "-n", "unshare", "--mount"];
    if std::env::var_os(INSIDE).is_some() {
        return check();
    }
    let is_ci = std::env::var_os("CI").is_some();
    let command = |way: &[&str]| {
        let mut command = Command::new(way[0]);
        command.args(&way[1..]);
        command
    };
    let mut refusals = Vec::new();
    let ways = [Some(AS_ITSELF), is_ci.then_some(AS_ROOT)];
    let way = ways.into_iter().flatten().find(|way| {
        ran(command(way).args(["mount", "--bind", "/tmp", "/tmp"]))
            .map_err(|refusal| refusals.push(refusal))
            .is_ok()
    });
    let Some(way) = way else {
        assert!(!is_ci, "no folder can be mounted here: {refusals:?}");
        eprintln!("NOT CHECKED: {test} can mount no folder here: {refusals:?}");
        return;
    };
    let output = command(way)
        .args(["env", &format!("{INSIDE}=1")])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && told.contains("1 passed"),
        "{told}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(not(target_os = "linux"))]
pub fn where_folders_can_be_mounted(_test: &str, check: impl FnOnce()) {
    check();
}

#[derive(Debug)]
pub struct Outside {
    source: PathBuf,
    mounted: Option<(PathBuf, u32)>,
}

impl Outside {
    pub fn in_folder(scratch: &Path) -> Self {
        Self {
            source: Self::made_in(scratch),
            mounted: None,
        }
    }

    pub fn mount(&mut self, at: &Path, rights: u32) {
        assert_eq!(self.mounted, None);
        self.attach(at);
        self.mounted = Some((at.to_path_buf(), rights));
        #[cfg(unix)]
        give_rights(at, rights);
    }

    pub fn is_mounted(&self) -> bool {
        self.mounted.is_some()
    }

    #[cfg(unix)]
    pub fn check_it_is_whole(&self) {
        #[cfg(target_os = "linux")]
        for file in FILES {
            let kept = std::fs::read(self.source.join(file));
            assert!(kept.is_ok(), "{file} was erased outside: {kept:?}");
        }
        let (at, rights) = self.mounted.as_ref().unwrap();
        assert_eq!(rights_of(at), *rights, "{}", at.display());
        give_rights(at, 0o700);
        for file in FILES {
            let kept = std::fs::read(at.join(file));
            assert_eq!(kept.unwrap(), file.as_bytes(), "{}", at.display());
        }
        give_rights(at, *rights);
    }

    #[cfg(windows)]
    pub fn check_it_is_whole(&self) {
        let (at, _) = self.mounted.as_ref().unwrap();
        let volume = std::fs::read_link(at).unwrap();
        assert!(volume.to_str().unwrap().contains(NO_VOLUME), "{volume:?}");
    }

    pub fn unmount(&mut self) {
        if let Some((at, _)) = self.mounted.take() {
            Self::detach(&at).unwrap();
        }
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        if let Some((at, _)) = self.mounted.take() {
            let _ = Self::detach(&at);
        }
    }
}

#[cfg(target_os = "linux")]
impl Outside {
    fn made_in(scratch: &Path) -> PathBuf {
        let source = scratch.join("outside");
        std::fs::create_dir(&source).unwrap();
        plant_in(&source);
        source
    }

    fn attach(&self, at: &Path) {
        use std::os::unix::fs::MetadataExt as _;
        let disk = at.metadata().unwrap().dev();
        ran(Command::new("mount").arg("--bind").args([&self.source, at])).unwrap();
        assert_eq!(at.metadata().unwrap().dev(), disk);
    }

    fn detach(at: &Path) -> Result<(), String> {
        ran(Command::new("umount").arg(at))
    }
}

#[cfg(target_os = "macos")]
impl Outside {
    fn made_in(scratch: &Path) -> PathBuf {
        let source = scratch.join("outside.dmg");
        hdiutil(|command| {
            command
                .args(["create", "-size", "10m", "-fs", "HFS+", "-ov"])
                .args(["-volname", "paneflow-test"])
                .arg(&source)
        })
        .unwrap();
        let filled = Self {
            source,
            mounted: None,
        };
        let at = scratch.join("filled");
        std::fs::create_dir(&at).unwrap();
        filled.attach(&at);
        plant_in(&at);
        Self::detach(&at).unwrap();
        std::fs::remove_dir(&at).unwrap();
        filled.source.clone()
    }

    fn attach(&self, at: &Path) {
        hdiutil(|command| {
            command
                .args(["attach", "-nobrowse", "-noautoopen", "-owners", "off"])
                .arg("-mountpoint")
                .args([at, &self.source])
        })
        .unwrap();
    }

    fn detach(at: &Path) -> Result<(), String> {
        hdiutil(|command| command.args(["detach", "-force"]).arg(at))
            .or_else(|failure| if is_a_mount(at) { Err(failure) } else { Ok(()) })
    }
}

#[cfg(target_os = "macos")]
fn is_a_mount(at: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let volume_of = |folder: &Path| folder.metadata().map(|found| found.dev());
    match (volume_of(at), at.parent().map(volume_of)) {
        (Ok(own), Some(Ok(around))) => own != around,
        _ => true,
    }
}

#[cfg(target_os = "macos")]
fn hdiutil(asked: impl Fn(&mut Command) -> &mut Command) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match ran(asked(&mut Command::new("hdiutil"))) {
            Err(_) if tries < 5 => tries += 1,
            done => return done,
        }
        std::thread::sleep(std::time::Duration::from_secs(tries));
    }
}

#[cfg(windows)]
const NO_VOLUME: &str = "Volume{11111111-2222-3333-4444-555555555555}";

#[cfg(windows)]
impl Outside {
    fn made_in(scratch: &Path) -> PathBuf {
        scratch.to_path_buf()
    }

    fn attach(&self, at: &Path) {
        use std::os::windows::fs::OpenOptionsExt as _;
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
        use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

        let name: Vec<u16> = format!(r"\??\{NO_VOLUME}\").encode_utf16().collect();
        let bytes = |units: usize| u16::try_from(units * 2).unwrap();
        let path = [name.as_slice(), &[0, 0]].concat();
        let names = [0, bytes(name.len()), bytes(name.len() + 1), 0];
        let length = bytes(names.len() + path.len());
        let mut point = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
        for unit in [length, 0].into_iter().chain(names).chain(path) {
            point.extend(unit.to_le_bytes());
        }
        let folder = std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(at)
            .unwrap();
        let mut returned = 0;
        let mounted = unsafe {
            DeviceIoControl(
                folder.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                point.as_ptr().cast(),
                u32::try_from(point.len()).unwrap(),
                std::ptr::null_mut(),
                0,
                &raw mut returned,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(mounted, 0, "{}", std::io::Error::last_os_error());
    }

    fn detach(at: &Path) -> Result<(), String> {
        std::fs::remove_dir(at).map_err(|error| error.to_string())
    }
}
