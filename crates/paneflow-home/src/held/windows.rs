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
    FileRenameInformation, FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED,
    HANDLE, NTSTATUS, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
    FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo,
    FileDispositionInfo, FileDispositionInfoEx, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Kernel::OBJ_DONT_REPARSE;

use super::{failed, refused, replaced};

const LEADS_ELSEWHERE: &str = "leads to another folder";

const LISTING_UNITS: usize = 8 * 1024;

const LONGEST_PATH: usize = 32 * 1024;

const NAME_OFFSET: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);

const NEW_NAME_OFFSET: usize = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);

const THE_FOLDER_IT_IS_IN: HANDLE = std::ptr::null_mut();

const TO_LIST: u32 = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

const SHARED_WITH_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

const SHARED_BUT_NEVER_MOVED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

#[derive(Debug)]
pub struct Folder {
    handle: File,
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
    left: Vec<OsString>,
}

struct Opening {
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
}

impl Folder {
    pub fn at(path: &Path) -> io::Result<Self> {
        Self::opened_where_it_says(path, TO_LIST, SHARED_BUT_NEVER_MOVED)?
            .ok_or_else(|| refused(path, LEADS_ELSEWHERE))
    }

    pub fn to_write_in(path: &Path) -> io::Result<Option<Self>> {
        Self::opened_where_it_says(path, TO_LIST, SHARED_WITH_ALL)
    }

    pub(super) fn delete_whole_if(
        path: &Path,
        last: Option<&OsStr>,
        is_the_one: impl FnOnce(&File) -> io::Result<bool>,
    ) -> io::Result<()> {
        let opened = match Self::opened_where_it_says(path, DELETE | TO_LIST, SHARED_WITH_ALL) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        let folder = opened.ok_or_else(|| refused(path, LEADS_ELSEWHERE))?;
        if !is_the_one(&folder.handle)? {
            return Err(replaced(path));
        }
        folder.delete_with_what_it_holds(last)
    }

    fn opened_where_it_says(path: &Path, access: u32, share: u32) -> io::Result<Option<Self>> {
        let handle = std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(share)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .map_err(|error| failed(path, &error))?;
        let opened = Self {
            handle,
            path: path.to_path_buf(),
        };
        let found = opened.final_path()?;
        let is_the_one_asked_for =
            crate::is_spelled_inside(path, &found) && crate::is_spelled_inside(&found, path);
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

    pub fn new_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.only_a_real_folder(
            name,
            &Opening {
                access: DELETE | TO_LIST,
                share: SHARED_BUT_NEVER_MOVED,
                disposition: FILE_CREATE,
                options: FILE_DIRECTORY_FILE,
            },
        )
    }

    fn only_a_real_folder(&self, name: &OsStr, opening: &Opening) -> io::Result<Self> {
        let path = self.path.join(name);
        let handle = self.open(name, opening)?;
        if !is_a_real_folder(&handle, &path)? {
            return Err(refused(&path, "is a link or a file, not a folder"));
        }
        Ok(Self { handle, path })
    }

    pub fn file(&self, name: &OsStr) -> io::Result<File> {
        self.regular_file(name, FILE_READ_DATA, SHARED_WITH_ALL)
    }

    fn regular_file(&self, name: &OsStr, access: u32, share: u32) -> io::Result<File> {
        let path = self.path.join(name);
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
            path: self.path.join(name),
            can_be_moved: share & FILE_SHARE_DELETE != 0,
        })
    }

    pub fn new_file_like(
        &self,
        name: &OsStr,
        contents: &[u8],
        _existing: &Metadata,
    ) -> io::Result<NewFile> {
        self.new_file(name, contents)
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
        let replace = if in_place_of_another {
            FILE_RENAME_REPLACE_IF_EXISTS
        } else {
            0
        };
        let rename_below = |folder: HANDLE| {
            let posix = replace | FILE_RENAME_POSIX_SEMANTICS;
            let renamed = set_name(file, folder, name, FileRenameInformationEx, posix);
            if renamed.as_ref().is_err_and(is_unsupported) {
                return set_name(file, folder, name, FileRenameInformation, replace);
            }
            renamed
        };
        let mut renamed = rename_below(self.handle.as_raw_handle());
        if !file.can_be_moved && renamed.as_ref().is_err_and(super::is_in_use) {
            renamed = rename_below(THE_FOLDER_IT_IS_IN);
        }
        renamed.map_err(|error| failed(&self.path.join(name), &error))
    }

    pub fn discard(&self, file: &NewFile) -> io::Result<()> {
        delete(&file.handle, &file.path)
    }

    pub fn file_to_delete(&self, name: &OsStr) -> io::Result<File> {
        self.regular_file(name, FILE_READ_DATA | DELETE, SHARED_WITH_ALL)
    }

    pub fn delete_opened(&self, name: &OsStr, file: &File) -> io::Result<()> {
        delete(file, &self.path.join(name))
    }

    pub fn delete_file(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path.join(name);
        let file = self.whatever_is_at(name, DELETE, SHARED_WITH_ALL)?;
        if attributes_of(&file, &path)? & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(refused(&path, "is a folder, not a file"));
        }
        delete(&file, &path)
    }

    pub fn sync(&self) -> io::Result<()> {
        Ok(())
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
        delete(&file, &self.path.join(name)).map(|()| true)
    }

    pub fn delete_if_empty(&self, folder: &Self) -> io::Result<()> {
        delete(&folder.handle, &folder.path)
    }

    pub fn delete_whole(&self, folder: &Self) -> io::Result<()> {
        let folder = Self {
            handle: folder.handle.try_clone()?,
            path: folder.path.clone(),
        };
        folder.delete_with_what_it_holds(None)
    }

    fn delete_with_what_it_holds(self, last: Option<&OsStr>) -> io::Result<()> {
        let mut names = self.names()?;
        if let Some(last) = last
            && let Some(at) = names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(last))
        {
            let last = names.remove(at);
            names.insert(0, last);
        }
        let mut open = vec![Emptied {
            folder: self,
            left: names,
        }];
        while let Some(current) = open.last_mut() {
            let Some(name) = current.left.pop() else {
                if let Some(done) = open.pop() {
                    delete(&done.folder.handle, &done.folder.path)?;
                }
                continue;
            };
            let path = current.folder.path.join(&name);
            #[cfg(test)]
            super::tests::about_to_delete(&path);
            let handle = current.folder.open(
                &name,
                &Opening {
                    access: DELETE | TO_LIST,
                    share: SHARED_WITH_ALL,
                    disposition: FILE_OPEN,
                    options: FILE_OPEN_FOR_BACKUP_INTENT,
                },
            )?;
            if is_a_real_folder(&handle, &path)? {
                let folder = Self { handle, path };
                let left = folder.names()?;
                open.push(Emptied { folder, left });
            } else {
                delete(&handle, &path)?;
            }
        }
        Ok(())
    }

    fn open(&self, name: &OsStr, opening: &Opening) -> io::Result<File> {
        let path = self.path.join(name);
        let mut units: Vec<u16> = name.encode_wide().collect();
        let bytes = u16::try_from(units.len() * 2)
            .ok()
            .filter(|bytes| *bytes > 0 && !units.contains(&u16::from(b'\\')))
            .ok_or_else(|| failed(&path, &io::ErrorKind::InvalidFilename.into()))?;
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
            return Err(failed(&path, &error_of(answer)));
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

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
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
                    names.push(name);
                }
                if next == 0 {
                    break;
                }
                entry = unsafe { entry.add(next) };
            }
        }
    }
}

fn set_name(
    file: &NewFile,
    folder: HANDLE,
    name: &OsStr,
    class: i32,
    flags: u32,
) -> io::Result<()> {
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
            file.handle.as_raw_handle(),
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

fn is_a_real_folder(handle: &File, path: &Path) -> io::Result<bool> {
    let attributes = attributes_of(handle, path)?;
    Ok(
        attributes & FILE_ATTRIBUTE_DIRECTORY != 0
            && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
    )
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
