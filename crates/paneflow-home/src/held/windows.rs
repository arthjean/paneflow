use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{self, Write as _};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
    FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT,
    FileFsFullSizeInformation, FileRenameInformation, FileRenameInformationEx, NtCreateFile,
    NtFsControlFile, NtQueryVolumeInformationFile, NtSetInformationFile, REPARSE_DATA_BUFFER,
    SYMLINK_FLAG_RELATIVE,
};
use windows_sys::Wdk::System::SystemServices::FILE_FS_FULL_SIZE_INFORMATION;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, HANDLE, NTSTATUS, RtlNtStatusToDosError,
    UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_STANDARD_INFO, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FileAttributeTagInfo,
    FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, FileStandardInfo, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::Kernel::OBJ_DONT_REPARSE;
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
};

use crate::places::{are_the_same_name, file_id_of};

use super::{
    FileState, Held, Names, Room, Use, Walk, failed, failed_with, is_in_use, joined, refused,
};

const LEADS_ELSEWHERE: &str = "leads to another folder";

const LISTING_UNITS: usize = 8 * 1024;

const LONGEST_PATH: usize = 32 * 1024;

const LARGEST_REPARSE_POINT: usize = 16 * 1024;

const NAME_OFFSET: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);

const NEW_NAME_OFFSET: usize = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);

const THE_FOLDER_IT_IS_IN: HANDLE = std::ptr::null_mut();

const TO_LIST: u32 = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

const TO_DELETE: u32 = DELETE | TO_LIST;

const SHARED_WITH_NONE: u32 = 0;

const SHARED_WITH_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

const SHARED_BUT_NEVER_MOVED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

#[derive(Debug)]
pub struct Folder {
    pub(super) handle: File,
    path: PathBuf,
}

#[derive(Debug)]
pub struct NewFile {
    handle: File,
    path: PathBuf,
    can_be_moved: bool,
}

impl NewFile {
    pub fn file(&self) -> &File {
        &self.handle
    }
}

struct Emptied {
    folder: Folder,
    left: Names,
}

struct Opening {
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
}

fn open_itself(path: &Path, access: u32, share: u32) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

pub(super) fn open_to_delete(path: &Path) -> io::Result<()> {
    open_itself(path, TO_DELETE, SHARED_WITH_ALL).map(drop)
}

pub(super) fn open_alone(path: &Path) -> io::Result<()> {
    open_itself(path, TO_DELETE, SHARED_WITH_NONE).map(drop)
}

fn is_open(path: &Path, _is_a_folder: bool) -> Option<io::Error> {
    let error = open_alone(path).err().filter(is_in_use)?;
    Some(failed_with(path, &error, Some(Use::Inside)))
}

fn is_running(path: &Path, is_a_folder: bool) -> Option<io::Error> {
    if is_a_folder {
        return None;
    }
    let error = open_to_change(path).err().filter(is_in_use)?;
    let opened = open_to_delete(path);
    opened
        .is_ok()
        .then(|| failed_with(path, &error, Some(Use::Running)))
}

pub(super) fn first_open_in(folder: PathBuf) -> Option<io::Error> {
    first_in(folder, is_open)
}

pub(super) fn first_running_in(folder: PathBuf) -> Option<io::Error> {
    first_in(folder, is_running)
}

fn first_in(folder: PathBuf, used: impl Fn(&Path, bool) -> Option<io::Error>) -> Option<io::Error> {
    let mut left = vec![folder];
    while let Some(path) = left.pop() {
        let Ok(found) = path.symlink_metadata() else {
            continue;
        };
        if let Some(error) = used(&path, found.is_dir()) {
            return Some(error);
        }
        if found.is_dir() {
            let entries = std::fs::read_dir(&path).into_iter().flatten().flatten();
            left.extend(entries.map(|entry| entry.path()));
        }
    }
    None
}

pub(super) fn open_to_change(path: &Path) -> io::Result<()> {
    open_itself(path, FILE_WRITE_DATA, SHARED_WITH_ALL).map(drop)
}

impl Folder {
    pub fn at(path: &Path) -> io::Result<Self> {
        Self::opened_where_it_says(path, TO_LIST, SHARED_BUT_NEVER_MOVED)?
            .ok_or_else(|| refused(path, LEADS_ELSEWHERE))
    }

    pub fn to_write_in(path: &Path) -> io::Result<Option<Self>> {
        Self::opened_where_it_says(path, TO_LIST, SHARED_WITH_ALL)
    }

    pub fn delete_whole_at(path: &Path) -> io::Result<()> {
        let opened = match Self::opened_where_it_says(path, TO_DELETE, SHARED_WITH_ALL) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        let Some(folder) = opened else {
            let itself = open_itself(path, FILE_READ_ATTRIBUTES, SHARED_WITH_ALL)
                .map_err(|error| failed(path, &error))?;
            refuse_a_mounted_volume(&itself, path)?;
            return Err(refused(path, LEADS_ELSEWHERE));
        };
        folder.walk_to_the_end(&mut Walk::to_delete())
    }

    fn opened_where_it_says(path: &Path, access: u32, share: u32) -> io::Result<Option<Self>> {
        let handle = open_itself(path, access, share).map_err(|error| failed(path, &error))?;
        let opened = Self {
            handle,
            path: path.to_path_buf(),
        };
        let found = opened.final_path()?;
        let is_the_one_asked_for = are_the_same_name(path, &found);
        let is_real = is_the_one_asked_for && is_a_real_folder(&opened.handle, path)?;
        Ok(is_real.then_some(opened))
    }

    pub fn led_to(path: &Path) -> io::Result<Self> {
        let handle = std::fs::OpenOptions::new()
            .access_mode(TO_LIST)
            .share_mode(SHARED_WITH_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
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

    pub fn folder(&self, name: &OsStr) -> io::Result<Self> {
        self.only_a_real_folder(
            name,
            &Opening {
                access: TO_LIST,
                share: SHARED_BUT_NEVER_MOVED,
                disposition: FILE_OPEN,
                options: FILE_OPEN_FOR_BACKUP_INTENT,
            },
        )
    }

    pub fn folder_on_same_mount(&self, name: &OsStr) -> io::Result<Self> {
        self.folder(name)
    }

    pub fn movable_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.only_a_real_folder(
            name,
            &Opening {
                access: TO_LIST,
                share: SHARED_WITH_ALL,
                disposition: FILE_OPEN,
                options: FILE_OPEN_FOR_BACKUP_INTENT,
            },
        )
    }

    pub fn new_private_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.new_folder(name)
    }

    pub fn new_hidden_folder(&self, name: &OsStr) -> io::Result<Self> {
        let folder = self.new_folder(name)?;
        set_attributes(&folder.to_mark()?, FILE_ATTRIBUTE_HIDDEN)
            .map_err(|error| failed(&folder.path, &error))?;
        Ok(folder)
    }

    pub fn kind_of(&self, name: &OsStr) -> io::Result<Option<Held>> {
        let handle = match self.whatever_is_at(name, 0, SHARED_WITH_ALL) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            opened => opened?,
        };
        Ok(Some(
            if is_a_real_folder(&handle, &joined(&self.path, name))? {
                Held::Folder
            } else {
                Held::Other
            },
        ))
    }

    #[allow(clippy::unnecessary_wraps)]
    pub const fn are_one(&self, _one: &OsStr, _other: &OsStr) -> io::Result<bool> {
        Ok(false)
    }

    pub fn to_mark(&self) -> io::Result<File> {
        self.open_units(
            &mut [],
            &self.path,
            &Opening {
                access: FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                share: SHARED_WITH_ALL,
                disposition: FILE_OPEN,
                options: FILE_OPEN_FOR_BACKUP_INTENT,
            },
        )
    }

    pub fn unlock(&self, name: &OsStr) -> io::Result<()> {
        let path = joined(&self.path, name);
        let handle = self.whatever_is_at(name, FILE_WRITE_ATTRIBUTES, SHARED_WITH_ALL)?;
        let mut permissions = handle.metadata()?.permissions();
        if !permissions.readonly()
            || attributes_of(&handle, &path)? & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Ok(());
        }
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        handle
            .set_permissions(permissions)
            .map_err(|error| failed(&path, &error))
    }

    pub fn free_space(&self) -> io::Result<u64> {
        let mut told = FILE_FS_FULL_SIZE_INFORMATION {
            TotalAllocationUnits: 0,
            CallerAvailableAllocationUnits: 0,
            ActualAvailableAllocationUnits: 0,
            SectorsPerAllocationUnit: 0,
            BytesPerSector: 0,
        };
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let answer = unsafe {
            NtQueryVolumeInformationFile(
                self.handle.as_raw_handle(),
                &raw mut status,
                (&raw mut told).cast(),
                size::<FILE_FS_FULL_SIZE_INFORMATION>(),
                FileFsFullSizeInformation,
            )
        };
        if answer < 0 {
            return Err(failed(&self.path, &error_of(answer)));
        }
        Ok(u64::try_from(told.CallerAvailableAllocationUnits)
            .unwrap_or_default()
            .saturating_mul(u64::from(told.SectorsPerAllocationUnit))
            .saturating_mul(u64::from(told.BytesPerSector)))
    }

    pub fn new_link(&self, name: &OsStr, target: &str, to_folder: bool) -> io::Result<()> {
        let path = joined(&self.path, name);
        let content = link_to(target).map_err(|error| failed(&path, &error))?;
        let handle = self.open(
            name,
            &Opening {
                access: FILE_WRITE_ATTRIBUTES | DELETE | SYNCHRONIZE,
                share: FILE_SHARE_READ,
                disposition: FILE_CREATE,
                options: if to_folder {
                    FILE_DIRECTORY_FILE
                } else {
                    FILE_NON_DIRECTORY_FILE
                },
            },
        )?;
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let answer = unsafe {
            NtFsControlFile(
                handle.as_raw_handle(),
                std::ptr::null_mut(),
                None,
                std::ptr::null(),
                &raw mut status,
                FSCTL_SET_REPARSE_POINT,
                content.as_ptr().cast(),
                u32::try_from(size_of_val(content.as_slice())).unwrap_or_default(),
                std::ptr::null_mut(),
                0,
            )
        };
        if answer < 0 {
            let error = failed(&path, &error_of(answer));
            let _ = delete(&handle, &path);
            return Err(error);
        }
        Ok(())
    }

    pub fn move_to(
        &self,
        name: &OsStr,
        to: &Self,
        new_name: &OsStr,
        in_place_of_another: bool,
    ) -> io::Result<()> {
        let moved = self.whatever_is_at(name, DELETE, SHARED_WITH_ALL)?;
        set_name_below(
            &moved,
            to.handle.as_raw_handle(),
            new_name,
            in_place_of_another,
        )
        .map_err(|error| failed(&joined(&to.path, new_name), &error))
    }

    pub fn delete_whole_named(&self, name: &OsStr) -> io::Result<()> {
        self.delete_whole_named_in(name, false, super::ANY_ROOM)
    }

    pub fn delete_whole_named_in(
        &self,
        name: &OsStr,
        unlocking: bool,
        room: Room,
    ) -> io::Result<()> {
        if unlocking {
            let _ = self.unlock(name);
        }
        match self.folder_to_delete(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            opened => opened?.walk_to_the_end(&mut Walk {
                unlocking,
                room,
                ..Walk::to_delete()
            }),
        }
    }

    pub fn new_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.only_a_real_folder(
            name,
            &Opening {
                access: TO_LIST,
                share: SHARED_BUT_NEVER_MOVED,
                disposition: FILE_CREATE,
                options: FILE_DIRECTORY_FILE,
            },
        )
    }

    fn only_a_real_folder(&self, name: &OsStr, opening: &Opening) -> io::Result<Self> {
        let path = joined(&self.path, name);
        let handle = self.open(name, opening)?;
        if !is_a_real_folder(&handle, &path)? {
            refuse_a_mounted_volume(&handle, &path)?;
            return Err(refused(&path, "is a link or a file, not a folder"));
        }
        Ok(Self { handle, path })
    }

    pub fn file(&self, name: &OsStr) -> io::Result<File> {
        self.regular_file(name, FILE_READ_DATA, SHARED_WITH_ALL)
    }

    fn regular_file(&self, name: &OsStr, access: u32, share: u32) -> io::Result<File> {
        let path = joined(&self.path, name);
        let handle = self.whatever_is_at(name, access, share)?;
        let attributes = attributes_of(&handle, &path)?;
        if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(refused(&path, "is a link or a folder, not a file"));
        }
        Ok(handle)
    }

    pub fn to_read(&self, name: &OsStr) -> io::Result<File> {
        self.whatever_is_at(name, FILE_READ_DATA, SHARED_WITH_ALL)
    }

    pub fn metadata_of(&self, name: &OsStr) -> io::Result<Option<Metadata>> {
        match self.whatever_is_at(name, 0, SHARED_WITH_ALL) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            opened => opened?.metadata().map(Some),
        }
    }

    fn whatever_is_at(&self, name: &OsStr, access: u32, share: u32) -> io::Result<File> {
        self.open(
            name,
            &Opening {
                access: access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                share,
                disposition: FILE_OPEN,
                options: FILE_OPEN_FOR_BACKUP_INTENT,
            },
        )
    }

    pub fn new_private_file(&self, name: &OsStr) -> io::Result<NewFile> {
        self.new_empty_file(name, SHARED_WITH_ALL)
    }

    fn new_empty_file(&self, name: &OsStr, share: u32) -> io::Result<NewFile> {
        let handle = self.open(
            name,
            &Opening {
                access: FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE,
                share,
                disposition: FILE_CREATE,
                options: FILE_NON_DIRECTORY_FILE,
            },
        )?;
        Ok(NewFile {
            handle,
            path: joined(&self.path, name),
            can_be_moved: share & FILE_SHARE_DELETE != 0,
        })
    }

    pub fn new_private_file_holding(&self, name: &OsStr, contents: &[u8]) -> io::Result<NewFile> {
        self.new_file(name, contents)
    }

    pub fn new_file(&self, name: &OsStr, contents: &[u8]) -> io::Result<NewFile> {
        let mut file = self.new_empty_file(name, FILE_SHARE_READ)?;
        if let Err(error) = file.handle.write_all(contents) {
            let error = failed(&file.path, &error);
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
        let rename_below =
            |folder: HANDLE| set_name_below(&file.handle, folder, name, in_place_of_another);
        let mut renamed = rename_below(self.handle.as_raw_handle());
        if !file.can_be_moved && renamed.as_ref().is_err_and(super::is_in_use) {
            renamed = rename_below(THE_FOLDER_IT_IS_IN);
        }
        renamed.map_err(|error| failed(&joined(&self.path, name), &error))
    }

    pub fn discard(&self, file: &NewFile) -> io::Result<()> {
        delete(&file.handle, &file.path)
    }

    pub fn file_to_delete(&self, name: &OsStr) -> io::Result<File> {
        self.regular_file(name, FILE_READ_DATA | DELETE, SHARED_WITH_ALL)
    }

    pub fn delete_opened(&self, name: &OsStr, file: &File) -> io::Result<()> {
        delete(file, &joined(&self.path, name))
    }

    pub fn delete_file(&self, name: &OsStr) -> io::Result<()> {
        let path = joined(&self.path, name);
        let file = self.whatever_is_at(name, DELETE, SHARED_WITH_ALL)?;
        if attributes_of(&file, &path)? & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(refused(&path, "is a folder, not a file"));
        }
        delete(&file, &path)
    }

    pub fn sync(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn sync_file(&self, name: &OsStr) -> io::Result<()> {
        self.regular_file(name, FILE_GENERIC_WRITE, SHARED_WITH_ALL)?
            .sync_all()
    }

    pub fn delete_file_holding(&self, name: &OsStr, contents: &[u8]) -> io::Result<bool> {
        use std::io::Read as _;
        let file = match self.regular_file(name, FILE_READ_DATA | DELETE, FILE_SHARE_READ) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            opened => opened?,
        };
        let mut found = Vec::new();
        let most = u64::try_from(contents.len()).unwrap_or(u64::MAX);
        (&file)
            .take(most.saturating_add(1))
            .read_to_end(&mut found)?;
        if found != contents {
            return Ok(false);
        }
        delete(&file, &joined(&self.path, name)).map(|()| true)
    }

    pub(super) fn folder_to_delete(&self, name: &OsStr) -> io::Result<Self> {
        self.only_a_real_folder(
            name,
            &Opening {
                access: TO_DELETE,
                share: SHARED_WITH_ALL,
                disposition: FILE_OPEN,
                options: FILE_OPEN_FOR_BACKUP_INTENT,
            },
        )
    }

    pub(super) fn delete_emptied(&self, folder: &Self) -> io::Result<()> {
        delete(&folder.handle, &folder.path)
    }

    pub(super) fn delete_opened_in(&self, folder: Self, walk: &mut Walk) -> io::Result<()> {
        folder.walk_to_the_end(walk)
    }

    pub(super) fn delete_file_if(
        &self,
        name: &OsStr,
        check: super::known::FileCheck,
    ) -> io::Result<()> {
        let path = joined(&self.path, name);
        let file = match self.regular_file(name, DELETE, SHARED_WITH_ALL) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        check(&path, &state_of(&file, &path)?)?;
        delete(&file, &path)
    }

    pub(super) fn walk(&self, walk: &mut Walk) -> io::Result<()> {
        let itself = Self {
            handle: self
                .handle
                .try_clone()
                .map_err(|error| failed(&self.path, &error))?,
            path: self.path.clone(),
        };
        itself.walk_to_the_end(walk)
    }

    fn walk_to_the_end(self, walk: &mut Walk) -> io::Result<()> {
        let access = if walk.deletes {
            TO_DELETE
        } else {
            FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        let left = self.list_in(walk.room)?;
        let mut above: Vec<Emptied> = Vec::new();
        let mut current = Emptied { folder: self, left };
        loop {
            let Some(name) = current.left.pop() else {
                if walk.deletes {
                    delete(&current.folder.handle, &current.folder.path)?;
                }
                let Some(mut parent) = above.pop() else {
                    return Ok(());
                };
                parent.folder.path = std::mem::take(&mut current.folder.path);
                parent.folder.path.pop();
                current = parent;
                continue;
            };
            let path = joined(&current.folder.path, &name);
            #[cfg(test)]
            if walk.deletes {
                super::tests::about_to_delete(&path);
            }
            if walk.unlocking {
                let _ = current.folder.unlock(&name);
            }
            let opened = current.folder.open(
                &name,
                &Opening {
                    access,
                    share: SHARED_WITH_ALL,
                    disposition: FILE_OPEN,
                    options: FILE_OPEN_FOR_BACKUP_INTENT,
                },
            );
            let handle = match opened {
                Err(error) if !walk.deletes && error.kind() == io::ErrorKind::NotFound => continue,
                opened => opened?,
            };
            if is_a_real_folder(&handle, &path)? {
                let folder = if walk.deletes {
                    Self { handle, path }
                } else {
                    current.folder.movable_folder(&name)?
                };
                let left = folder.list_in(walk.room)?;
                current.folder.path = PathBuf::new();
                above.push(std::mem::replace(&mut current, Emptied { folder, left }));
            } else {
                refuse_a_mounted_volume(&handle, &path)?;
                if let Some(check) = &mut walk.check {
                    check(&path, &state_of(&handle, &path)?)?;
                }
                if walk.deletes {
                    delete(&handle, &path)?;
                }
            }
        }
    }

    fn open(&self, name: &OsStr, opening: &Opening) -> io::Result<File> {
        let path = joined(&self.path, name);
        let mut units: Vec<u16> = name.encode_wide().collect();
        if units.is_empty() || units.contains(&u16::from(b'\\')) {
            return Err(failed(&path, &io::ErrorKind::InvalidFilename.into()));
        }
        let opened = self.open_units(&mut units, &path, opening);
        let is_taken = opening.disposition == FILE_CREATE
            && opened.is_err()
            && self.kind_of(name).is_ok_and(|kind| kind.is_some());
        if is_taken {
            let taken = io::Error::from_raw_os_error(ERROR_ALREADY_EXISTS.cast_signed());
            return Err(failed(&path, &taken));
        }
        opened
    }

    fn open_units(&self, units: &mut [u16], path: &Path, opening: &Opening) -> io::Result<File> {
        let bytes = u16::try_from(units.len() * 2)
            .map_err(|_| failed(path, &io::ErrorKind::InvalidFilename.into()))?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: units.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size::<OBJECT_ATTRIBUTES>(),
            RootDirectory: self.handle.as_raw_handle(),
            ObjectName: &raw const name,
            Attributes: OBJ_DONT_REPARSE.cast_unsigned(),
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let answer = unsafe {
            NtCreateFile(
                &raw mut handle,
                opening.access,
                &raw const attributes,
                &raw mut status,
                std::ptr::null(),
                0,
                opening.share,
                opening.disposition,
                opening.options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if answer < 0 {
            return Err(failed(path, &error_of(answer)));
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    pub fn final_path(&self) -> io::Result<PathBuf> {
        let mut path = vec![0_u16; LONGEST_PATH];
        let length = unsafe {
            GetFinalPathNameByHandleW(
                self.handle.as_raw_handle(),
                path.as_mut_ptr(),
                u32::try_from(path.len()).unwrap_or_default(),
                0,
            )
        };
        match usize::try_from(length) {
            Ok(length) if length > 0 && length < path.len() => {
                Ok(OsString::from_wide(&path[..length]).into())
            }
            _ => Err(failed(&self.path, &io::Error::last_os_error())),
        }
    }

    pub(super) fn list_in(&self, room: Room) -> io::Result<Names> {
        let mut names = Names::default();
        let mut listing = vec![0_u64; LISTING_UNITS];
        let mut class = FileFullDirectoryRestartInfo;
        loop {
            let read = unsafe {
                GetFileInformationByHandleEx(
                    self.handle.as_raw_handle(),
                    class,
                    listing.as_mut_ptr().cast(),
                    u32::try_from(size_of_val(listing.as_slice())).unwrap_or_default(),
                )
            };
            if read == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_NO_MORE_FILES.cast_signed()) {
                    return Ok(names);
                }
                return Err(failed(&self.path, &error));
            }
            class = FileFullDirectoryInfo;
            let mut entry = listing.as_ptr().cast::<u8>();
            loop {
                let (next, name) = unsafe {
                    let info = entry.cast::<FILE_FULL_DIR_INFO>();
                    let units = (*info).FileNameLength as usize / 2;
                    let name =
                        std::slice::from_raw_parts(entry.add(NAME_OFFSET).cast::<u16>(), units);
                    ((*info).NextEntryOffset as usize, OsString::from_wide(name))
                };
                if name != "." && name != ".." {
                    names.push(&name, room)?;
                }
                if next == 0 {
                    break;
                }
                entry = unsafe { entry.add(next) };
            }
        }
    }
}

fn set_attributes(handle: &File, attributes: u32) -> io::Result<()> {
    let info = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        FileAttributes: attributes,
    };
    dispose(handle, FileBasicInfo, &info)
}

fn link_to(target: &str) -> io::Result<Vec<u8>> {
    let target = target.replace('/', r"\");
    let bytes = target.as_bytes();
    let has_a_drive =
        bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':');
    let (leads_to, is_relative) = if let Some(rest) = target.strip_prefix(r"\\?\") {
        (format!(r"\??\{rest}"), false)
    } else if target.starts_with(r"\\.\") || (has_a_drive && bytes.get(2) != Some(&b'\\')) {
        return Err(io::ErrorKind::InvalidFilename.into());
    } else if let Some(share) = target.strip_prefix(r"\\") {
        (format!(r"\??\UNC\{share}"), false)
    } else if has_a_drive {
        (format!(r"\??\{target}"), false)
    } else {
        (target.clone(), true)
    };
    let leads_to: Vec<u16> = leads_to.encode_utf16().collect();
    let told: Vec<u16> = target.encode_utf16().collect();
    let (header, names) = (
        std::mem::offset_of!(REPARSE_DATA_BUFFER, Anonymous),
        size_of::<[u16; 4]>() + size_of::<u32>(),
    );
    let (substitute, print) = (
        size_of_val(leads_to.as_slice()),
        size_of_val(told.as_slice()),
    );
    let data = names + substitute + print;
    if target.is_empty() || header + data > LARGEST_REPARSE_POINT {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    let short = |length: usize| u16::try_from(length).unwrap_or_default().to_le_bytes();
    let mut content = Vec::with_capacity(header + data);
    content.extend(IO_REPARSE_TAG_SYMLINK.to_le_bytes());
    content.extend(short(data));
    content.extend([0; 2]);
    for length in [0, substitute, substitute, print] {
        content.extend(short(length));
    }
    content.extend(
        if is_relative {
            SYMLINK_FLAG_RELATIVE
        } else {
            0
        }
        .to_le_bytes(),
    );
    content.extend(
        leads_to
            .iter()
            .chain(&told)
            .flat_map(|unit| unit.to_le_bytes()),
    );
    Ok(content)
}

fn set_name_below(
    file: &File,
    folder: HANDLE,
    name: &OsStr,
    in_place_of_another: bool,
) -> io::Result<()> {
    let replace = if in_place_of_another {
        FILE_RENAME_REPLACE_IF_EXISTS
    } else {
        0
    };
    let posix = replace | FILE_RENAME_POSIX_SEMANTICS;
    let renamed = set_name(file, folder, name, FileRenameInformationEx, posix);
    if renamed.as_ref().is_err_and(is_unsupported) {
        return set_name(file, folder, name, FileRenameInformation, replace);
    }
    renamed
}

fn set_name(file: &File, folder: HANDLE, name: &OsStr, class: i32, flags: u32) -> io::Result<()> {
    let units: Vec<u16> = name.encode_wide().collect();
    let length = size_of::<FILE_RENAME_INFORMATION>() + size_of_val(units.as_slice());
    let mut rename = vec![0_u64; length.div_ceil(size_of::<u64>())];
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    let answer = unsafe {
        let rename = rename.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        (*rename).Anonymous.Flags = flags;
        (*rename).RootDirectory = folder;
        (*rename).FileNameLength = u32::try_from(size_of_val(units.as_slice())).unwrap_or_default();
        let named = rename.cast::<u8>().add(NEW_NAME_OFFSET).cast::<u16>();
        std::ptr::copy_nonoverlapping(units.as_ptr(), named, units.len());
        NtSetInformationFile(
            file.as_raw_handle(),
            &raw mut status,
            rename.cast(),
            u32::try_from(length).unwrap_or_default(),
            class,
        )
    };
    if answer < 0 {
        return Err(error_of(answer));
    }
    Ok(())
}

fn error_of(status: NTSTATUS) -> io::Error {
    let code = unsafe { RtlNtStatusToDosError(status) };
    io::Error::from_raw_os_error(code.cast_signed())
}

fn size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or_default()
}

fn attributes_of(handle: &File, path: &Path) -> io::Result<u32> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    let read = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size::<FILE_ATTRIBUTE_TAG_INFO>(),
        )
    };
    if read == 0 {
        return Err(failed(path, &io::Error::last_os_error()));
    }
    Ok(info.FileAttributes)
}

fn told_by<T>(handle: &File, path: &Path, class: i32) -> io::Result<T> {
    let mut told = std::mem::MaybeUninit::<T>::zeroed();
    let read = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            class,
            told.as_mut_ptr().cast(),
            size::<T>(),
        )
    };
    if read == 0 {
        return Err(failed(path, &io::Error::last_os_error()));
    }
    Ok(unsafe { told.assume_init() })
}

fn state_of(handle: &File, path: &Path) -> io::Result<FileState> {
    let tag: FILE_ATTRIBUTE_TAG_INFO = told_by(handle, path, FileAttributeTagInfo)?;
    let times: FILE_BASIC_INFO = told_by(handle, path, FileBasicInfo)?;
    let sizes: FILE_STANDARD_INFO = told_by(handle, path, FileStandardInfo)?;
    let file = file_id_of(handle).map_err(|error| failed(path, &error))?;
    let is_the_only_name = sizes.NumberOfLinks == 1;
    Ok(FileState {
        kind: tag.ReparseTag.into(),
        size: sizes.EndOfFile.cast_unsigned(),
        written: times.LastWriteTime.into(),
        changed: is_the_only_name.then_some(times.ChangeTime.into()),
        file,
    })
}

fn is_a_real_folder(handle: &File, path: &Path) -> io::Result<bool> {
    let attributes = attributes_of(handle, path)?;
    Ok(
        attributes & FILE_ATTRIBUTE_DIRECTORY != 0
            && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
    )
}

fn refuse_a_mounted_volume(handle: &File, path: &Path) -> io::Result<()> {
    let told: FILE_ATTRIBUTE_TAG_INFO = told_by(handle, path, FileAttributeTagInfo)?;
    let leads_to = told.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && told.ReparseTag == IO_REPARSE_TAG_MOUNT_POINT;
    if leads_to && is_a_volume(&target_of_a_mount_point(handle, path)?) {
        return Err(refused(path, "is a mount point"));
    }
    Ok(())
}

fn target_of_a_mount_point(handle: &File, path: &Path) -> io::Result<String> {
    const LARGEST_IN_UNITS: usize = LARGEST_REPARSE_POINT / size_of::<u16>();
    let unit = |offset: usize| offset / size_of::<u16>();
    let mut point = vec![0_u32; LARGEST_REPARSE_POINT / size_of::<u32>()];
    let mut returned = 0;
    let read = unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            point.as_mut_ptr().cast(),
            u32::try_from(LARGEST_REPARSE_POINT).unwrap_or_default(),
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        return Err(failed(path, &io::Error::last_os_error()));
    }
    let units =
        unsafe { std::slice::from_raw_parts(point.as_ptr().cast::<u16>(), LARGEST_IN_UNITS) };
    let lengths = unit(std::mem::offset_of!(REPARSE_DATA_BUFFER, Anonymous));
    let names = lengths + size_of::<[u16; 4]>() / size_of::<u16>();
    let start = names + unit(units[lengths].into());
    units
        .get(start..start + unit(units[lengths + 1].into()))
        .map(String::from_utf16_lossy)
        .ok_or_else(|| failed(path, &io::ErrorKind::InvalidData.into()))
}

pub(super) fn is_a_volume(target: &str) -> bool {
    const IDENTIFIER: usize = "11111111-2222-3333-4444-555555555555".len();
    let name = target
        .strip_prefix(r"\??\")
        .or_else(|| target.strip_prefix(r"\\?\"))
        .map(str::to_ascii_lowercase);
    name.as_deref()
        .and_then(|name| name.strip_prefix("volume{"))
        .and_then(|name| name.get(IDENTIFIER..))
        .is_some_and(|rest| matches!(rest, "}" | r"}\"))
}

fn delete(handle: &File, path: &Path) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    let Err(error) = dispose(handle, FileDispositionInfoEx, &info) else {
        return Ok(());
    };
    if error.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed()) {
        return Err(super::failed_with(path, &error, Some(super::Use::Running)));
    }
    if is_unsupported(&error) {
        dispose(
            handle,
            FileDispositionInfo,
            &FILE_DISPOSITION_INFO { DeleteFile: 1 },
        )
    } else {
        Err(error)
    }
    .map_err(|error| failed(path, &error))
}

fn is_unsupported(error: &io::Error) -> bool {
    [
        ERROR_INVALID_FUNCTION,
        ERROR_INVALID_PARAMETER,
        ERROR_NOT_SUPPORTED,
    ]
    .iter()
    .any(|code| error.raw_os_error() == Some(code.cast_signed()))
}

fn dispose<T>(handle: &File, class: i32, info: &T) -> io::Result<()> {
    let deleted = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle(),
            class,
            std::ptr::from_ref(info).cast(),
            size::<T>(),
        )
    };
    if deleted == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
