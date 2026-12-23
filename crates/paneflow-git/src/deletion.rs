#[cfg(not(windows))]
use std::{ffi::OsStr, io, path::Path};

#[cfg(not(windows))]
pub(crate) fn delete_folder(folder: &Path, last: Option<&OsStr>) -> io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if Some(entry.file_name().as_os_str()) == last {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    std::fs::remove_dir_all(folder)
}

#[cfg(windows)]
pub(crate) use handles::delete_folder;

#[cfg(windows)]
pub(crate) mod handles {
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
    use std::path::{Path, PathBuf};

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
        FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT,
        FileRenameInformation, FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED,
        HANDLE, RtlNtStatusToDosError, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
        FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileAttributeTagInfo, FileDispositionInfo, FileDispositionInfoEx,
        FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, SYNCHRONIZE, SetFileInformationByHandle,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    const LISTING_UNITS: usize = 8 * 1024;

    const LONGEST_PATH: usize = 32 * 1024;

    const NAME_OFFSET: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);

    const DELETION: u32 = DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

    pub(crate) struct Opened {
        pub handle: File,
        shown: PathBuf,
    }

    struct Emptied {
        folder: Opened,
        left: Vec<OsString>,
    }

    pub(crate) fn delete_folder(folder: &Path, last: Option<&OsStr>) -> io::Result<()> {
        let root = match opened_where_it_says(folder, DELETION) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{} leads to another folder", folder.display()),
                )
            })?,
        };
        let mut names = names_in(&root)?;
        if let Some(last) = last
            && let Some(at) = names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(last))
        {
            let last = names.remove(at);
            names.insert(0, last);
        }
        let mut open = vec![Emptied {
            folder: root,
            left: names,
        }];
        while let Some(current) = open.last_mut() {
            let Some(name) = current.left.pop() else {
                if let Some(done) = open.pop() {
                    delete(&done.folder)?;
                }
                continue;
            };
            let child = open_in(&current.folder, &name, DELETION, FILE_OPEN)?;
            if is_a_real_folder(&child)? {
                let left = names_in(&child)?;
                open.push(Emptied {
                    folder: child,
                    left,
                });
            } else {
                delete(&child)?;
            }
        }
        Ok(())
    }

    fn failed(shown: &Path, error: &io::Error) -> io::Error {
        let shown = crate::repo::strip_verbatim_prefix(shown.to_path_buf());
        io::Error::new(error.kind(), format!("{}: {error}", shown.display()))
    }

    pub(crate) fn opened_where_it_says(folder: &Path, access: u32) -> io::Result<Option<Opened>> {
        let handle = std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(folder)
            .map_err(|error| failed(folder, &error))?;
        let opened = Opened {
            handle,
            shown: folder.to_path_buf(),
        };
        let found = final_path(&opened)?;
        let is_the_one_asked_for = paneflow_home::is_spelled_inside(folder, &found)
            && paneflow_home::is_spelled_inside(&found, folder);
        Ok((is_the_one_asked_for && is_a_real_folder(&opened)?).then_some(opened))
    }

    pub(crate) fn open_in(
        parent: &Opened,
        name: &OsStr,
        access: u32,
        disposition: u32,
    ) -> io::Result<Opened> {
        let shown = parent.shown.join(name);
        let mut units: Vec<u16> = name.encode_wide().collect();
        let bytes = u16::try_from(units.len() * 2)
            .map_err(|_| failed(&shown, &io::ErrorKind::InvalidFilename.into()))?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: units.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size::<OBJECT_ATTRIBUTES>(),
            RootDirectory: parent.handle.as_raw_handle(),
            ObjectName: &raw const name,
            Attributes: 0,
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let answer = unsafe {
            NtCreateFile(
                &raw mut handle,
                access,
                &raw const attributes,
                &raw mut status,
                std::ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                disposition,
                FILE_OPEN_REPARSE_POINT
                    | FILE_OPEN_FOR_BACKUP_INTENT
                    | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if answer < 0 {
            let code = unsafe { RtlNtStatusToDosError(answer) };
            let error = io::Error::from_raw_os_error(code.cast_signed());
            return Err(failed(&shown, &error));
        }
        Ok(Opened {
            handle: unsafe { File::from_raw_handle(handle) },
            shown,
        })
    }

    fn size<T>() -> u32 {
        u32::try_from(size_of::<T>()).unwrap_or_default()
    }

    fn final_path(opened: &Opened) -> io::Result<PathBuf> {
        let mut path = vec![0_u16; LONGEST_PATH];
        let length = unsafe {
            GetFinalPathNameByHandleW(
                opened.handle.as_raw_handle(),
                path.as_mut_ptr(),
                u32::try_from(path.len()).unwrap_or_default(),
                0,
            )
        };
        match usize::try_from(length) {
            Ok(length) if length > 0 && length < path.len() => {
                Ok(OsString::from_wide(&path[..length]).into())
            }
            _ => Err(failed(&opened.shown, &io::Error::last_os_error())),
        }
    }

    fn is_a_real_folder(opened: &Opened) -> io::Result<bool> {
        let mut info = FILE_ATTRIBUTE_TAG_INFO {
            FileAttributes: 0,
            ReparseTag: 0,
        };
        let read = unsafe {
            GetFileInformationByHandleEx(
                opened.handle.as_raw_handle(),
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                size::<FILE_ATTRIBUTE_TAG_INFO>(),
            )
        };
        if read == 0 {
            return Err(failed(&opened.shown, &io::Error::last_os_error()));
        }
        Ok(info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
            && info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0)
    }

    fn names_in(opened: &Opened) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
        let mut listing = vec![0_u64; LISTING_UNITS];
        let mut class = FileFullDirectoryRestartInfo;
        loop {
            let read = unsafe {
                GetFileInformationByHandleEx(
                    opened.handle.as_raw_handle(),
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
                return Err(failed(&opened.shown, &error));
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

    pub(crate) fn delete(opened: &Opened) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        let Err(error) = dispose(opened, FileDispositionInfoEx, &info) else {
            return Ok(());
        };
        if is_unsupported(&error) {
            dispose(
                opened,
                FileDispositionInfo,
                &FILE_DISPOSITION_INFO { DeleteFile: 1 },
            )
        } else {
            Err(error)
        }
        .map_err(|error| failed(&opened.shown, &error))
    }

    pub(crate) fn rename_in(folder: &Opened, file: &Opened, name: &OsStr) -> io::Result<()> {
        let flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        let renamed = set_name(folder, file, name, FileRenameInformationEx, flags);
        if !renamed.as_ref().is_err_and(is_unsupported) {
            return renamed;
        }
        let replace = FILE_RENAME_REPLACE_IF_EXISTS;
        set_name(folder, file, name, FileRenameInformation, replace)
    }

    fn set_name(
        folder: &Opened,
        file: &Opened,
        name: &OsStr,
        class: i32,
        flags: u32,
    ) -> io::Result<()> {
        const NEW_NAME_OFFSET: usize = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
        let units: Vec<u16> = name.encode_wide().collect();
        let length = size_of::<FILE_RENAME_INFORMATION>() + size_of_val(units.as_slice());
        let mut buffer = vec![0_u64; length.div_ceil(size_of::<u64>())];
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let answer = unsafe {
            let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
            (*info).Anonymous.Flags = flags;
            (*info).RootDirectory = folder.handle.as_raw_handle();
            (*info).FileNameLength =
                u32::try_from(size_of_val(units.as_slice())).unwrap_or_default();
            let start = info.cast::<u8>().add(NEW_NAME_OFFSET).cast::<u16>();
            std::ptr::copy_nonoverlapping(units.as_ptr(), start, units.len());
            NtSetInformationFile(
                file.handle.as_raw_handle(),
                &raw mut status,
                info.cast(),
                u32::try_from(length).unwrap_or_default(),
                class,
            )
        };
        if answer < 0 {
            let code = unsafe { RtlNtStatusToDosError(answer) };
            return Err(io::Error::from_raw_os_error(code.cast_signed()));
        }
        Ok(())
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

    fn dispose<T>(opened: &Opened, class: i32, info: &T) -> io::Result<()> {
        let deleted = unsafe {
            SetFileInformationByHandle(
                opened.handle.as_raw_handle(),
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_goes_whole_and_what_its_links_lead_to_stays() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let folder = real.join("folder");
        let outside = real.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "").unwrap();
        for number in 0..2000 {
            let inside = folder.join(format!("{}", number % 7));
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::write(inside.join(format!("a-file-{number}")), "").unwrap();
        }
        let read_only = folder.join("read-only");
        std::fs::write(&read_only, "").unwrap();
        let mut permissions = read_only.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&read_only, permissions).unwrap();
        let target = crate::repo::strip_verbatim_prefix(outside.clone());
        crate::private_config::link_directory(&target, &folder.join("0/link")).unwrap();

        delete_folder(&folder, None).unwrap();

        assert!(!folder.exists());
        assert!(outside.join("kept").exists());
        delete_folder(&folder, None).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_reached_through_a_link_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let outside = real.join("outside");
        std::fs::create_dir_all(outside.join("named")).unwrap();
        let target = crate::repo::strip_verbatim_prefix(outside.clone());
        crate::private_config::link_directory(&target, &real.join("link")).unwrap();

        for folder in [real.join("link"), real.join("link/named")] {
            let error = delete_folder(&folder, None).unwrap_err().to_string();
            assert!(error.contains("leads to another folder"), "{error}");
        }

        assert!(outside.join("named").exists());
    }
}
