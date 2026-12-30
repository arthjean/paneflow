use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, IntoRawFd as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use super::{
    ANY_ROOM, FileState, Held, Names, Room, Walk, cause, changed, failed, joined, refused,
};

const FILE_MODE: libc::c_uint = 0o666;

const OWNER_ONLY: libc::c_uint = 0o600;

const FOLDER_MODE: libc::mode_t = 0o777;

const PRIVATE_FOLDER_MODE: libc::mode_t = 0o700;

#[cfg(target_os = "macos")]
const ONLY_ITS_PLACE: libc::c_int = 0;

#[cfg(not(target_os = "macos"))]
const ONLY_ITS_PLACE: libc::c_int = libc::O_PATH;

const A_FOLDER: libc::c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW;

const LEADS_ELSEWHERE: &str = "leads to another folder";

const IS_A_MOUNT_POINT: &str = "is a mount point";

const TO_CREATE: libc::c_int = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;

#[derive(Debug)]
pub struct Folder {
    pub(super) handle: File,
    path: PathBuf,
}

#[derive(Debug)]
pub struct NewFile {
    handle: File,
    path: PathBuf,
}

struct Above {
    device: u64,
    inode: u64,
    left: Names,
    entered: OsString,
}

impl NewFile {
    pub fn file(&self) -> &File {
        &self.handle
    }
}

impl Folder {
    pub fn at(path: &Path) -> io::Result<Self> {
        Self::to_write_in(path)?.ok_or_else(|| refused(path, LEADS_ELSEWHERE))
    }

    pub fn to_write_in(path: &Path) -> io::Result<Option<Self>> {
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(ONLY_ITS_PLACE | A_FOLDER)
            .open(path);
        if opened.as_ref().is_err_and(is_not_a_real_folder) {
            return Ok(None);
        }
        let folder = Self {
            handle: opened.map_err(|error| failed(path, &error))?,
            path: path.to_path_buf(),
        };
        Ok((folder.final_path()? == path).then_some(folder))
    }

    pub fn led_to(path: &Path) -> io::Result<Self> {
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(ONLY_ITS_PLACE | libc::O_DIRECTORY)
            .open(path)
            .map_err(|error| failed(path, &error))?;
        Ok(Self {
            handle,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(not(target_os = "macos"))]
    pub fn final_path(&self) -> io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{}", self.handle.as_raw_fd()))
    }

    #[cfg(target_os = "macos")]
    pub fn final_path(&self) -> io::Result<PathBuf> {
        let mut path = vec![0_u8; libc::PATH_MAX as usize];
        let folder = self.handle.as_raw_fd();
        if unsafe { libc::fcntl(folder, libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
            return Err(failed(&self.path, &io::Error::last_os_error()));
        }
        let length = path
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(path.len());
        Ok(OsStr::from_bytes(&path[..length]).into())
    }

    pub fn folder(&self, name: &OsStr) -> io::Result<Self> {
        let path = joined(&self.path, name);
        let handle = open(&self.handle, name, ONLY_ITS_PLACE | A_FOLDER, 0)
            .map_err(|error| failed(&path, &error))?;
        Ok(Self { handle, path })
    }

    pub fn folder_on_same_mount(&self, name: &OsStr) -> io::Result<Self> {
        self.folder_on(&self.mount()?, name, false)
    }

    fn mount(&self) -> io::Result<Mount> {
        Mount::of(&self.handle).map_err(|error| {
            failed(
                &self.path,
                &io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("mount identity is unavailable: {error}"),
                ),
            )
        })
    }

    fn check_it_is_on(&self, mount: &Mount) -> io::Result<()> {
        if self.mount()? == *mount {
            Ok(())
        } else {
            Err(refused(&self.path, IS_A_MOUNT_POINT))
        }
    }

    fn folder_on(&self, mount: &Mount, name: &OsStr, unlocking: bool) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        let folder = self.folder(name)?;
        #[cfg(not(target_os = "linux"))]
        let folder = match self.folder(name) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                self.unlock_closed(mount, name, unlocking)?;
                self.folder(name)?
            }
            opened => opened?,
        };
        folder.check_it_is_on(mount)?;
        if unlocking {
            let _ = folder.unlock_opened();
        }
        Ok(folder)
    }

    #[cfg(not(target_os = "linux"))]
    fn unlock_closed(&self, mount: &Mount, name: &OsStr, unlocking: bool) -> io::Result<()> {
        let Some(told) = self.told_of(name)? else {
            return Ok(());
        };
        if told.st_mode & libc::S_IFMT != libc::S_IFDIR {
            return Ok(());
        }
        let path = joined(&self.path, name);
        if !mount.is_on(told.st_dev) {
            return Err(refused(&path, IS_A_MOUNT_POINT));
        }
        if !unlocking {
            return Ok(());
        }
        let named = c_name(name)?;
        done(unsafe {
            libc::fchmodat(
                self.handle.as_raw_fd(),
                named.as_ptr(),
                PRIVATE_FOLDER_MODE,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })
        .map_err(|error| failed(&path, &error))
    }

    fn unlock_opened(&self) -> io::Result<()> {
        let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        #[cfg(target_os = "linux")]
        let unlocked = std::fs::set_permissions(
            format!("/proc/self/fd/{}", self.handle.as_raw_fd()),
            private,
        );
        #[cfg(not(target_os = "linux"))]
        let unlocked = self.handle.set_permissions(private);
        unlocked.map_err(|error| failed(&self.path, &error))
    }

    pub fn movable_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.folder(name)
    }

    pub fn new_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.make_folder(name, FOLDER_MODE)
    }

    pub fn new_private_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.make_folder(name, PRIVATE_FOLDER_MODE)
    }

    pub fn new_hidden_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.make_folder(name, PRIVATE_FOLDER_MODE)
    }

    fn make_folder(&self, name: &OsStr, mode: libc::mode_t) -> io::Result<Self> {
        let path = joined(&self.path, name);
        let named = c_name(name).map_err(|error| failed(&path, &error))?;
        let made = unsafe { libc::mkdirat(self.handle.as_raw_fd(), named.as_ptr(), mode) };
        if made != 0 {
            return Err(failed(&path, &io::Error::last_os_error()));
        }
        self.folder(name)
    }

    pub fn file(&self, name: &OsStr) -> io::Result<File> {
        let file = self.to_read(name)?;
        if !file.metadata()?.is_file() {
            return Err(refused(&joined(&self.path, name), "is not a file"));
        }
        Ok(file)
    }

    pub fn to_read(&self, name: &OsStr) -> io::Result<File> {
        open(&self.handle, name, libc::O_RDONLY | libc::O_NONBLOCK, 0)
            .map_err(|error| failed(&joined(&self.path, name), &error))
    }

    pub fn metadata_of(&self, name: &OsStr) -> io::Result<Option<Metadata>> {
        match self.to_read(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            opened => opened?.metadata().map(Some),
        }
    }

    fn told_of(&self, name: &OsStr) -> io::Result<Option<libc::stat>> {
        let named = c_name(name)?;
        let mut told = std::mem::MaybeUninit::<libc::stat>::zeroed();
        let read = unsafe {
            libc::fstatat(
                self.handle.as_raw_fd(),
                named.as_ptr(),
                told.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if read == 0 {
            return Ok(Some(unsafe { told.assume_init() }));
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::NotFound {
            return Ok(None);
        }
        Err(failed(&joined(&self.path, name), &error))
    }

    pub fn kind_of(&self, name: &OsStr) -> io::Result<Option<Held>> {
        Ok(self.told_of(name)?.map(|told| {
            if told.st_mode & libc::S_IFMT == libc::S_IFDIR {
                Held::Folder
            } else {
                Held::Other
            }
        }))
    }

    pub fn are_one(&self, one: &OsStr, other: &OsStr) -> io::Result<bool> {
        let id = |name| {
            self.told_of(name)
                .map(|told| told.map(|told| (told.st_dev, told.st_ino)))
        };
        let one = id(one)?;
        Ok(one.is_some() && one == id(other)?)
    }

    pub fn to_mark(&self) -> io::Result<File> {
        open(&self.handle, OsStr::new("."), A_FOLDER, 0).map_err(|error| failed(&self.path, &error))
    }

    pub fn unlock(&self, name: &OsStr) -> io::Result<()> {
        match self.folder_on(&self.mount()?, name, true) {
            Err(error) if is_not_a_real_folder(&error) => Ok(()),
            opened => opened.map(drop),
        }
    }

    pub fn free_space(&self) -> io::Result<u64> {
        let mut told = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        done(unsafe { libc::fstatvfs(self.handle.as_raw_fd(), told.as_mut_ptr()) })
            .map_err(|error| failed(&self.path, &error))?;
        let told = unsafe { told.assume_init() };
        #[allow(clippy::useless_conversion, clippy::unnecessary_cast)]
        let free = (told.f_bavail as u64).saturating_mul(told.f_frsize as u64);
        Ok(free)
    }

    pub fn new_link(&self, name: &OsStr, target: &str, _to_folder: bool) -> io::Result<()> {
        let path = joined(&self.path, name);
        let named = c_name(name).map_err(|error| failed(&path, &error))?;
        let target = CString::new(target)
            .map_err(|_| failed(&path, &io::ErrorKind::InvalidFilename.into()))?;
        done(unsafe { libc::symlinkat(target.as_ptr(), self.handle.as_raw_fd(), named.as_ptr()) })
            .map_err(|error| failed(&path, &error))
    }

    pub fn move_to(
        &self,
        name: &OsStr,
        to: &Self,
        new_name: &OsStr,
        in_place_of_another: bool,
    ) -> io::Result<()> {
        let moved = if in_place_of_another {
            self.rename_over(name, to, new_name)
        } else {
            match self.rename_unless_taken(name, to, new_name) {
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP) | None
                    ) =>
                {
                    self.rename_in_steps(name, to, new_name)
                }
                moved => moved,
            }
        };
        moved.map_err(|error| failed(&joined(&to.path, new_name), &error))
    }

    fn rename_over(&self, name: &OsStr, to: &Self, new_name: &OsStr) -> io::Result<()> {
        let (from, new) = (c_name(name)?, c_name(new_name)?);
        done(unsafe {
            libc::renameat(
                self.handle.as_raw_fd(),
                from.as_ptr(),
                to.handle.as_raw_fd(),
                new.as_ptr(),
            )
        })
    }

    #[cfg(target_os = "linux")]
    fn rename_unless_taken(&self, name: &OsStr, to: &Self, new_name: &OsStr) -> io::Result<()> {
        let (from, new) = (c_name(name)?, c_name(new_name)?);
        let moved = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                self.handle.as_raw_fd(),
                from.as_ptr(),
                to.handle.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        done(if moved == 0 { 0 } else { -1 })
    }

    #[cfg(target_os = "macos")]
    fn rename_unless_taken(&self, name: &OsStr, to: &Self, new_name: &OsStr) -> io::Result<()> {
        let (from, new) = (c_name(name)?, c_name(new_name)?);
        done(unsafe {
            libc::renameatx_np(
                self.handle.as_raw_fd(),
                from.as_ptr(),
                to.handle.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_EXCL,
            )
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn rename_unless_taken(&self, _: &OsStr, _: &Self, _: &OsStr) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn rename_in_steps(
        &self,
        name: &OsStr,
        to: &Self,
        new_name: &OsStr,
    ) -> io::Result<()> {
        let (from, new) = (c_name(name)?, c_name(new_name)?);
        let folder = to.handle.as_raw_fd();
        if self.kind_of(name)? == Some(Held::Folder) {
            done(unsafe { libc::mkdirat(folder, new.as_ptr(), PRIVATE_FOLDER_MODE) })?;
            return self.rename_over(name, to, new_name).inspect_err(|_| {
                let _ = to.unlink(new_name, libc::AT_REMOVEDIR);
            });
        }
        done(unsafe {
            libc::linkat(
                self.handle.as_raw_fd(),
                from.as_ptr(),
                folder,
                new.as_ptr(),
                0,
            )
        })?;
        self.unlink(name, 0)
    }

    pub fn delete_whole_named(&self, name: &OsStr) -> io::Result<()> {
        self.delete_whole_named_in(name, false, ANY_ROOM)
    }

    pub fn delete_whole_named_in(
        &self,
        name: &OsStr,
        unlocking: bool,
        room: Room,
    ) -> io::Result<()> {
        let folder = match self.folder_on(&self.mount()?, name, unlocking) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        self.delete_opened_in(
            folder,
            &mut Walk {
                unlocking,
                room,
                ..Walk::to_delete()
            },
        )
    }

    pub fn new_private_file(&self, name: &OsStr) -> io::Result<NewFile> {
        self.new_empty_file(name, OWNER_ONLY)
    }

    fn new_empty_file(&self, name: &OsStr, mode: libc::c_uint) -> io::Result<NewFile> {
        let path = joined(&self.path, name);
        let handle =
            open(&self.handle, name, TO_CREATE, mode).map_err(|error| failed(&path, &error))?;
        Ok(NewFile { handle, path })
    }

    pub fn new_private_file_holding(&self, name: &OsStr, contents: &[u8]) -> io::Result<NewFile> {
        let file = self.new_private_file(name)?;
        self.filled(file, contents)
    }

    pub fn new_file(&self, name: &OsStr, contents: &[u8]) -> io::Result<NewFile> {
        let file = self.new_empty_file(name, FILE_MODE)?;
        self.filled(file, contents)
    }

    fn filled(&self, file: NewFile, contents: &[u8]) -> io::Result<NewFile> {
        let written = (&file.handle)
            .write_all(contents)
            .map_err(|error| failed(&file.path, &error));
        if let Err(error) = written {
            let _ = self.discard(&file);
            return Err(error);
        }
        Ok(file)
    }

    pub fn publish(
        &self,
        file: &NewFile,
        name: &OsStr,
        in_place_of_another: bool,
    ) -> io::Result<()> {
        let folder = self.handle.as_raw_fd();
        let from = c_name(file.path.file_name().unwrap_or_default())?;
        let to = c_name(name)?;
        let done = unsafe {
            if in_place_of_another {
                libc::renameat(folder, from.as_ptr(), folder, to.as_ptr())
            } else {
                libc::linkat(folder, from.as_ptr(), folder, to.as_ptr(), 0)
            }
        };
        if done != 0 {
            let error = io::Error::last_os_error();
            return Err(failed(&joined(&self.path, name), &error));
        }
        if !in_place_of_another {
            let _ = self.discard(file);
        }
        Ok(())
    }

    pub fn discard(&self, file: &NewFile) -> io::Result<()> {
        self.unlink(file.path.file_name().unwrap_or_default(), 0)
    }

    pub fn file_to_delete(&self, name: &OsStr) -> io::Result<File> {
        self.file(name)
    }

    pub fn delete_opened(&self, name: &OsStr, file: &File) -> io::Result<()> {
        let (opened, named) = (file.metadata()?, self.file(name)?.metadata()?);
        if (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
            return Err(changed(&joined(&self.path, name)));
        }
        self.unlink(name, 0)
    }

    pub fn delete_file(&self, name: &OsStr) -> io::Result<()> {
        let named = c_name(name)?;
        if unsafe { libc::unlinkat(self.handle.as_raw_fd(), named.as_ptr(), 0) } != 0 {
            let error = io::Error::last_os_error();
            return Err(failed(&joined(&self.path, name), &error));
        }
        Ok(())
    }

    pub fn sync(&self) -> io::Result<()> {
        open(&self.handle, OsStr::new("."), A_FOLDER, 0)?.sync_all()
    }

    pub fn sync_file(&self, name: &OsStr) -> io::Result<()> {
        self.file(name)?.sync_all()
    }

    pub fn delete_file_holding(&self, name: &OsStr, contents: &[u8]) -> io::Result<bool> {
        let file = match self.file(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            opened => opened?,
        };
        let mut found = Vec::new();
        let most = u64::try_from(contents.len()).unwrap_or(u64::MAX);
        file.take(most.saturating_add(1)).read_to_end(&mut found)?;
        if found != contents {
            return Ok(false);
        }
        self.unlink(name, 0).map(|()| true)
    }

    pub(super) fn delete_emptied(&self, folder: &Self) -> io::Result<()> {
        self.unlink(
            folder.path.file_name().unwrap_or_default(),
            libc::AT_REMOVEDIR,
        )
    }

    pub(super) fn folder_to_delete(&self, name: &OsStr) -> io::Result<Self> {
        self.folder_on_same_mount(name)
    }

    pub(super) fn delete_opened_in(&self, folder: Self, walk: &mut Walk) -> io::Result<()> {
        folder.walk(walk)?;
        self.delete_emptied(&folder)
    }

    pub(super) fn delete_file_if(
        &self,
        name: &OsStr,
        check: super::known::FileCheck,
    ) -> io::Result<()> {
        if let Some(told) = self.told_of(name)? {
            check(&joined(&self.path, name), &state_of(&told))?;
        }
        self.unlink(name, 0)
    }

    pub fn delete_whole_at(path: &Path) -> io::Result<()> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(failed(path, &io::ErrorKind::InvalidInput.into()));
        };
        let parent = match Self::at(parent) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        let folder = match parent.folder_to_delete(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) if is_not_a_real_folder(&error) => {
                return Err(refused(path, LEADS_ELSEWHERE));
            }
            opened => opened?,
        };
        parent.delete_opened_in(folder, &mut Walk::to_delete())
    }

    pub(super) fn walk(&self, walk: &mut Walk) -> io::Result<()> {
        let mut current = Self {
            handle: self.handle.try_clone()?,
            path: self.path.clone(),
        };
        let mount = self.mount()?;
        let mut left = self.list_in(walk.room)?;
        let mut above: Vec<Above> = Vec::new();
        loop {
            while let Some(name) = left.pop() {
                #[cfg(test)]
                if walk.deletes {
                    super::tests::about_to_delete(&joined(&current.path, &name));
                }
                let inside = match current.folder_on(&mount, &name, walk.unlocking) {
                    Ok(inside) => inside,
                    Err(error) => {
                        current.pass_a_file(&name, error, walk)?;
                        continue;
                    }
                };
                let held = current.handle.metadata()?;
                above.push(Above {
                    device: held.dev(),
                    inode: held.ino(),
                    left: std::mem::replace(&mut left, inside.list_in(walk.room)?),
                    entered: name,
                });
                current = inside;
            }
            let Some(parent) = above.pop() else {
                return Ok(());
            };
            current = current.back_in(&parent, &mount)?;
            if walk.deletes {
                current.unlink(&parent.entered, libc::AT_REMOVEDIR)?;
            }
            left = parent.left;
        }
    }

    fn pass_a_file(&self, name: &OsStr, not_entered: io::Error, walk: &mut Walk) -> io::Result<()> {
        if walk.check.is_some() || !is_not_a_real_folder(&not_entered) {
            let Some(told) = self.told_of(name)? else {
                return Ok(());
            };
            if told.st_mode & libc::S_IFMT == libc::S_IFDIR {
                return Err(not_entered);
            }
            if let Some(check) = &mut walk.check {
                check(&joined(&self.path, name), &state_of(&told))?;
            }
        }
        if walk.deletes {
            self.unlink(name, 0)?;
        }
        Ok(())
    }

    fn back_in(mut self, parent: &Above, mount: &Mount) -> io::Result<Self> {
        let flags = ONLY_ITS_PLACE | A_FOLDER;
        let handle = open(&self.handle, OsStr::new(".."), flags, 0)
            .map_err(|error| failed(&self.path, &error))?;
        self.path.pop();
        let above = Self {
            handle,
            path: self.path,
        };
        above.check_it_is_on(mount)?;
        let found = above.handle.metadata()?;
        if (found.dev(), found.ino()) != (parent.device, parent.inode) {
            return Err(changed(&above.path.join(&parent.entered)));
        }
        Ok(above)
    }

    fn is_mounted_over(&self, name: &OsStr) -> bool {
        open(&self.handle, name, ONLY_ITS_PLACE | libc::O_NONBLOCK, 0)
            .and_then(|mounted| Ok(Mount::of(&mounted)? != Mount::of(&self.handle)?))
            .unwrap_or(false)
    }

    fn unlink(&self, name: &OsStr, flags: libc::c_int) -> io::Result<()> {
        let named = c_name(name)?;
        let gone = unsafe { libc::unlinkat(self.handle.as_raw_fd(), named.as_ptr(), flags) };
        if gone != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EBUSY) && self.is_mounted_over(name) {
                return Err(refused(&joined(&self.path, name), IS_A_MOUNT_POINT));
            }
            if error.kind() != io::ErrorKind::NotFound {
                return Err(failed(&joined(&self.path, name), &error));
            }
        }
        Ok(())
    }

    pub(super) fn list_in(&self, room: Room) -> io::Result<Names> {
        let again = open(&self.handle, OsStr::new("."), A_FOLDER, 0)
            .map_err(|error| failed(&self.path, &error))?
            .into_raw_fd();
        let listing = unsafe { libc::fdopendir(again) };
        if listing.is_null() {
            let error = io::Error::last_os_error();
            drop(unsafe { File::from_raw_fd(again) });
            return Err(failed(&self.path, &error));
        }
        let mut names = Names::default();
        let mut kept = Ok(());
        while kept.is_ok() {
            let entry = unsafe { libc::readdir(listing) };
            if entry.is_null() {
                break;
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if name != b"." && name != b".." {
                kept = names.push(OsStr::from_bytes(name), room);
            }
        }
        unsafe { libc::closedir(listing) };
        kept.map(|()| names)
    }
}

fn state_of(told: &libc::stat) -> FileState {
    let nanoseconds = |seconds: libc::time_t, more: libc::c_long| {
        i128::from(seconds) * 1_000_000_000 + i128::from(more)
    };
    let is_the_only_name = told.st_nlink == 1;
    FileState {
        kind: told.st_mode.into(),
        size: told.st_size.cast_unsigned(),
        written: nanoseconds(told.st_mtime, told.st_mtime_nsec),
        changed: is_the_only_name.then(|| nanoseconds(told.st_ctime, told.st_ctime_nsec)),
        file: u128::from(told.st_ino),
    }
}

fn done(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn is_not_a_real_folder(error: &io::Error) -> bool {
    matches!(
        cause(error).raw_os_error(),
        Some(libc::ELOOP | libc::ENOTDIR)
    )
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct Mount(u64);

#[cfg(target_os = "linux")]
impl Mount {
    fn of(file: &File) -> io::Result<Self> {
        let told = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
        #[cfg(test)]
        let told = super::tests::told_by_this_kernel(told);
        told.lines()
            .find_map(|line| line.strip_prefix("mnt_id:"))
            .and_then(|id| id.trim().parse().ok())
            .map(Self)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this kernel does not tell on which mount a folder is",
                )
            })
    }
}

#[cfg(target_os = "macos")]
#[derive(PartialEq, Eq)]
struct Mount {
    device: libc::dev_t,
    at: [libc::c_char; 1024],
}

#[cfg(target_os = "macos")]
impl Mount {
    fn of(file: &File) -> io::Result<Self> {
        let mut told = std::mem::MaybeUninit::<libc::stat>::zeroed();
        done(unsafe { libc::fstat(file.as_raw_fd(), told.as_mut_ptr()) })?;
        let mut mounted = std::mem::MaybeUninit::<libc::statfs>::zeroed();
        done(unsafe { libc::fstatfs(file.as_raw_fd(), mounted.as_mut_ptr()) })?;
        Ok(Self {
            device: unsafe { told.assume_init() }.st_dev,
            at: unsafe { mounted.assume_init() }.f_mntonname,
        })
    }

    fn is_on(&self, device: libc::dev_t) -> bool {
        self.device == device
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[derive(PartialEq, Eq)]
struct Mount;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Mount {
    fn of(_: &File) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn is_on(&self, _: libc::dev_t) -> bool {
        false
    }
}

fn c_name(name: &OsStr) -> io::Result<CString> {
    if name.is_empty() || name.as_bytes().contains(&b'/') {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidFilename.into())
}

fn open(folder: &File, name: &OsStr, flags: libc::c_int, mode: libc::c_uint) -> io::Result<File> {
    let name = c_name(name)?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let handle = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags, mode) };
    if handle < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(handle) })
}
