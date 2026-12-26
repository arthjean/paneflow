use std::fs::File;
use std::io::{Error, ErrorKind, Read as _, Result, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use paneflow_home::held::Folder;

use crate::sandbox::SandboxPlan;

const TEMPORARY_NAME: &str = "tty-graphics-protocol";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_CHUNK_FRAME: usize = 12;
const PNG_HEADER_BYTES: usize = 13;

#[cfg(windows)]
pub(crate) fn plain_windows_path(path: &[u8]) -> Result<PathBuf> {
    platform::local_path(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Medium {
    File,
    TemporaryFile,
    #[cfg(unix)]
    SharedMemory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Section {
    pub(crate) offset: u64,
    pub(crate) length: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ImageSources {
    temporary_folders: Vec<PathBuf>,
    only_in: Option<Vec<PathBuf>>,
}

impl ImageSources {
    pub(crate) fn of(sandbox: Option<&SandboxPlan>) -> Self {
        match sandbox {
            None => Self::everywhere(vec![std::env::temp_dir()]),
            Some(plan) => Self::only_in(vec![
                plan.cwd.clone(),
                plan.pane_dir.clone(),
                plan.session_data_dir.clone(),
            ]),
        }
    }

    pub(crate) fn everywhere(mut temporary_folders: Vec<PathBuf>) -> Self {
        if cfg!(unix) {
            temporary_folders.extend(["/tmp", "/dev/shm"].map(PathBuf::from));
        }
        Self {
            temporary_folders,
            only_in: None,
        }
    }

    pub(crate) fn only_in(folders: Vec<PathBuf>) -> Self {
        Self {
            temporary_folders: folders.clone(),
            only_in: Some(folders),
        }
    }

    pub(crate) fn read(
        &self,
        medium: Medium,
        path: &[u8],
        section: Section,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        #[cfg(unix)]
        if medium == Medium::SharedMemory {
            if self.only_in.is_some() {
                return Err(refused("a sandboxed program shares no memory"));
            }
            return platform::shared_memory(path, section, max_bytes);
        }
        let asked = platform::local_path(path)?;
        if !asked.is_absolute() {
            return Err(refused("the path is not absolute"));
        }
        let mut file = platform::open(&asked)?;
        let found = platform::final_path(&file)?;
        platform::check_opened(&file, &found)?;
        if self
            .only_in
            .as_ref()
            .is_some_and(|folders| !is_in(&found, folders))
        {
            return Err(refused(
                "a sandboxed program shows files of its own folders only",
            ));
        }
        if !file.metadata()?.is_file() {
            return Err(refused("not a regular file"));
        }
        if medium == Medium::File {
            let mut signature = [0; PNG_SIGNATURE.len()];
            file.seek(SeekFrom::Start(section.offset))?;
            file.read_exact(&mut signature)?;
            if signature != PNG_SIGNATURE {
                return Err(refused("not a PNG"));
            }
            let bytes = read_section(&mut file, section, max_bytes)?;
            return png_alone(bytes).ok_or_else(|| refused("not a whole PNG"));
        }
        if !found.to_string_lossy().contains(TEMPORARY_NAME) {
            return Err(refused("the temporary file is not named for images"));
        }
        if !is_in(&found, &self.temporary_folders) {
            return Err(refused("the file is not in a temporary folder"));
        }
        drop(file);
        #[cfg(test)]
        tests::about_to_delete();
        let (Some(folder), Some(name)) = (found.parent(), found.file_name()) else {
            return Err(refused("the file is in no folder"));
        };
        let folder = Folder::at(folder)?;
        let deletable = folder.file_to_delete(name);
        let is_deletable = deletable.is_ok();
        let mut file = deletable.or_else(|_| folder.file(name))?;
        platform::check_opened(&file, &found)?;
        #[cfg(test)]
        tests::about_to_delete();
        let bytes = read_section(&mut file, section, max_bytes);
        if is_deletable && let Err(error) = folder.delete_opened(name, &file) {
            log::debug!("paneflow-host: a shown temporary image stays on disk: {error}");
        }
        bytes
    }
}

fn refused(why: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, why)
}

fn is_in(found: &Path, folders: &[PathBuf]) -> bool {
    folders.iter().any(|folder| {
        std::fs::canonicalize(folder)
            .is_ok_and(|folder| folder.parent().is_some() && found.starts_with(folder))
    })
}

fn read_section(file: &mut File, section: Section, max_bytes: usize) -> Result<Vec<u8>> {
    let wanted = section_length(file.metadata()?.len(), section, max_bytes)?;
    file.seek(SeekFrom::Start(section.offset))?;
    let mut bytes = vec![0; wanted];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn section_length(size: u64, section: Section, max_bytes: usize) -> Result<usize> {
    let available = size
        .checked_sub(section.offset)
        .ok_or_else(|| refused("the image starts past the end of the file"))?;
    let length = section.length.unwrap_or(available);
    usize::try_from(length)
        .ok()
        .filter(|wanted| length <= available && *wanted <= max_bytes)
        .ok_or_else(|| refused("the image is shorter than announced or too large"))
}

fn png_alone(mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    let length = png_length(&bytes)?;
    bytes.truncate(length);
    Some(bytes)
}

fn png_length(bytes: &[u8]) -> Option<usize> {
    let mut at = PNG_SIGNATURE.len();
    if !bytes.starts_with(PNG_SIGNATURE) {
        return None;
    }
    let mut chunks = 0;
    loop {
        let (length, rest) = bytes.get(at..)?.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        let (kind, rest) = rest.split_first_chunk::<4>()?;
        let data = rest.get(..length)?;
        let checksum = rest.get(length..)?.first_chunk::<4>()?;
        let mut sum = flate2::Crc::new();
        sum.update(kind);
        sum.update(data);
        if sum.sum() != u32::from_be_bytes(*checksum)
            || (chunks == 0) != (kind == b"IHDR" && length == PNG_HEADER_BYTES)
        {
            return None;
        }
        at += length + PNG_CHUNK_FRAME;
        chunks += 1;
        if kind == b"IEND" {
            return Some(at);
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::OsStr;
    use std::fs::{File, OpenOptions};
    use std::io::Result;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};

    pub(super) fn local_path(path: &[u8]) -> Result<PathBuf> {
        if path.contains(&0) {
            return Err(super::refused("the path holds a null byte"));
        }
        Ok(PathBuf::from(OsStr::from_bytes(path)))
    }

    pub(super) fn open(path: &Path) -> Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn final_path(file: &File) -> Result<PathBuf> {
        use std::os::fd::AsRawFd as _;
        let mut path = vec![0_u8; libc::PATH_MAX as usize];
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let end = path.iter().position(|byte| *byte == 0);
        path.truncate(end.unwrap_or(path.len()));
        Ok(PathBuf::from(OsStr::from_bytes(&path)))
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn final_path(file: &File) -> Result<PathBuf> {
        use std::os::fd::AsRawFd as _;
        std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
    }

    pub(super) fn shared_memory(
        name: &[u8],
        section: super::Section,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        use std::os::fd::FromRawFd as _;
        let name = std::ffi::CString::new(name)
            .map_err(|_| super::refused("the name holds a null byte"))?;
        let descriptor = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0) };
        if descriptor < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut memory = unsafe { File::from_raw_fd(descriptor) };
        let bytes = read_shared(&mut memory, section, max_bytes);
        if unsafe { libc::shm_unlink(name.as_ptr()) } < 0 {
            let error = std::io::Error::last_os_error();
            log::debug!("paneflow-host: shown shared memory stays: {error}");
        }
        bytes
    }

    #[cfg(not(target_os = "macos"))]
    fn read_shared(
        memory: &mut File,
        section: super::Section,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        if !memory.metadata()?.is_file() {
            return Err(super::refused("not shared memory"));
        }
        super::read_section(memory, section, max_bytes)
    }

    #[cfg(target_os = "macos")]
    fn read_shared(
        memory: &mut File,
        section: super::Section,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        use std::os::fd::AsRawFd as _;
        let size = memory.metadata()?.len();
        let wanted = super::section_length(size, section, max_bytes)?;
        let too_large = |_| super::refused("the shared memory is too large");
        let size = usize::try_from(size).map_err(too_large)?;
        let offset = usize::try_from(section.offset).map_err(too_large)?;
        if wanted == 0 {
            return Ok(Vec::new());
        }
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                memory.as_raw_fd(),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        let mut bytes = vec![0_u8; wanted];
        unsafe {
            std::ptr::copy_nonoverlapping(map.cast::<u8>().add(offset), bytes.as_mut_ptr(), wanted);
            libc::munmap(map, size);
        }
        Ok(bytes)
    }

    pub(super) fn check_opened(_file: &File, found: &Path) -> Result<()> {
        let hidden = ["/proc", "/sys"].iter().any(|root| found.starts_with(root));
        if hidden || (found.starts_with("/dev") && !found.starts_with("/dev/shm")) {
            return Err(super::refused("a system path is not an image"));
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::windows::ffi::OsStringExt as _;
    use std::os::windows::fs::MetadataExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::{Component, Path, PathBuf, Prefix};

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, GetFinalPathNameByHandleW,
    };

    const NOT_ON_THIS_DISK: u32 = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_RECALL_ON_OPEN;

    pub(super) fn local_path(path: &[u8]) -> Result<PathBuf> {
        let text =
            std::str::from_utf8(path).map_err(|_| super::refused("the path is not valid UTF-8"))?;
        let path = PathBuf::from(text);
        let mut components = path.components();
        let on_a_drive = matches!(
            components.next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
        );
        let names_a_device = components.any(|component| {
            let name = component.as_os_str().to_string_lossy();
            name.contains([':', '\0']) || is_device(&name)
        });
        if !on_a_drive || names_a_device {
            return Err(super::refused("not a plain path on a local drive"));
        }
        Ok(path)
    }

    fn is_device(name: &str) -> bool {
        let stem = name.split('.').next().unwrap_or_default().trim_end();
        let stem = stem.to_ascii_uppercase();
        let numbered = |port: &str| {
            stem.strip_prefix(port).is_some_and(|number| {
                let mut digits = number.chars();
                digits
                    .next()
                    .is_some_and(|digit| digit.is_ascii_digit() || "¹²³".contains(digit))
                    && digits.next().is_none()
            })
        };
        matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || numbered("COM")
            || numbered("LPT")
    }

    pub(super) fn open(path: &Path) -> Result<File> {
        File::open(path)
    }

    pub(super) fn final_path(file: &File) -> Result<PathBuf> {
        let mut text = vec![0_u16; 512];
        loop {
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    text.as_mut_ptr(),
                    text.len() as u32,
                    0,
                )
            } as usize;
            if length == 0 {
                return Err(Error::last_os_error());
            }
            if length < text.len() {
                text.truncate(length);
                return Ok(std::ffi::OsString::from_wide(&text).into());
            }
            text.resize(length + 1, 0);
        }
    }

    pub(super) fn check_opened(file: &File, found: &Path) -> Result<()> {
        let on_a_drive = matches!(
            found.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_))
        );
        if !on_a_drive || file.metadata()?.file_attributes() & NOT_ON_THIS_DISK != 0 {
            return Err(super::refused("the file is not on a local drive"));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const ROOM: usize = 1024 * 1024;

    type Act = Box<dyn FnMut()>;

    thread_local! {
        static BEFORE_THE_DELETION: std::cell::RefCell<Option<Act>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn about_to_delete() {
        BEFORE_THE_DELETION.with_borrow_mut(|act| {
            if let Some(act) = act {
                act();
            }
        });
    }

    pub(crate) fn png() -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        let header = [0, 0, 0, 16, 0, 0, 0, 32, 8, 2, 0, 0, 0];
        let row = [&[0_u8][..], &[255, 0, 0].repeat(16)].concat();
        let mut pixels = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        for _ in 0..32 {
            std::io::Write::write_all(&mut pixels, &row).unwrap();
        }
        let pixels = pixels.finish().unwrap();
        for (kind, data) in [
            (b"IHDR", &header[..]),
            (b"IDAT", &pixels[..]),
            (b"IEND", &[]),
        ] {
            let mut sum = flate2::Crc::new();
            sum.update(kind);
            sum.update(data);
            bytes.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            bytes.extend_from_slice(kind);
            bytes.extend_from_slice(data);
            bytes.extend_from_slice(&sum.sum().to_be_bytes());
        }
        bytes
    }

    pub(crate) fn path_bytes(path: &Path) -> &[u8] {
        path.as_os_str().as_encoded_bytes()
    }

    fn whole(sources: &ImageSources, medium: Medium, path: &Path) -> Result<Vec<u8>> {
        sources.read(medium, path_bytes(path), Section::default(), ROOM)
    }

    #[test]
    fn a_file_is_read_only_when_it_is_a_png_and_nothing_after_it_leaves() {
        let folder = tempfile::tempdir().unwrap();
        let sources = ImageSources::everywhere(Vec::new());
        let path = folder.path().join("shown.png");
        std::fs::write(&path, [&png()[..], b"a secret behind the picture"].concat()).unwrap();
        assert_eq!(whole(&sources, Medium::File, &path).unwrap(), png());
        assert!(path.exists());

        let mut wrong_sum = png();
        wrong_sum[20] ^= 1;
        let hidden = [&png()[..PNG_SIGNATURE.len()], b"password=1234"].concat();
        for bytes in [
            &b"password=1234"[..],
            &hidden,
            &wrong_sum,
            &png()[..40],
            b"",
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert!(whole(&sources, Medium::File, &path).is_err());
        }
    }

    #[cfg(unix)]
    pub(crate) fn shared_memory(bytes: &[u8]) -> String {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "/pf-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let named = std::ffi::CString::new(name.clone()).unwrap();
        let descriptor = unsafe {
            libc::shm_open(
                named.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            )
        };
        assert!(descriptor >= 0, "{}", Error::last_os_error());
        let memory = unsafe { File::from_raw_fd(descriptor) };
        memory.set_len(bytes.len() as u64).unwrap();
        unsafe {
            let map = libc::mmap(
                std::ptr::null_mut(),
                bytes.len(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                memory.as_raw_fd(),
                0,
            );
            assert_ne!(map, libc::MAP_FAILED, "{}", Error::last_os_error());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), map.cast(), bytes.len());
            libc::munmap(map, bytes.len());
        }
        name
    }

    #[cfg(unix)]
    #[test]
    fn shared_memory_is_read_once_within_its_limit_and_never_for_a_sandbox() {
        let everywhere = ImageSources::everywhere(Vec::new());
        let part = Section {
            offset: 2,
            length: Some(3),
        };
        let read = |sources: &ImageSources, name: &str, room| {
            sources.read(Medium::SharedMemory, name.as_bytes(), part, room)
        };
        let name = shared_memory(b"0123456789");
        let sandboxed = ImageSources::only_in(vec![std::env::temp_dir()]);
        assert!(read(&sandboxed, &name, ROOM).is_err());
        assert_eq!(read(&everywhere, &name, ROOM).unwrap(), b"234");
        assert!(read(&everywhere, &name, ROOM).is_err(), "it is removed");
        assert!(read(&everywhere, &shared_memory(b"0123456789"), 2).is_err());
    }

    #[test]
    fn a_section_is_exact_and_bounded() {
        let folder = tempfile::tempdir().unwrap();
        let sources = ImageSources::everywhere(vec![folder.path().to_path_buf()]);
        let path = folder.path().join("tty-graphics-protocol-1");
        let read = |offset, length, room| {
            std::fs::write(&path, b"0123456789").unwrap();
            sources.read(
                Medium::TemporaryFile,
                path_bytes(&path),
                Section { offset, length },
                room,
            )
        };
        assert_eq!(read(2, Some(3), ROOM).unwrap(), b"234");
        assert_eq!(read(7, None, ROOM).unwrap(), b"789");
        for (offset, length, room) in [
            (0, Some(11), ROOM),
            (11, None, ROOM),
            (0, None, 9),
            (4, Some(u64::MAX), ROOM),
        ] {
            assert!(read(offset, length, room).is_err());
            assert!(!path.exists(), "a refused temporary file is still removed");
        }
    }

    #[test]
    fn only_a_named_file_of_a_temporary_folder_is_taken_and_removed() {
        let temporary = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::Builder::new()
            .prefix("tty-graphics-protocol")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let sources = ImageSources::everywhere(vec![temporary.path().to_path_buf()]);
        let named = temporary.path().join("tty-graphics-protocol-1");
        let unnamed = temporary.path().join("notes.txt");
        let outside = elsewhere.path().join("tty-graphics-protocol-1");
        for path in [&named, &unnamed, &outside] {
            std::fs::write(path, b"pixels").unwrap();
        }
        assert_eq!(
            whole(&sources, Medium::TemporaryFile, &named).unwrap(),
            b"pixels"
        );
        assert!(!named.exists());
        for path in [&unnamed, &outside] {
            assert!(whole(&sources, Medium::TemporaryFile, path).is_err());
            assert!(path.exists());
        }
    }

    #[test]
    fn a_folder_swapped_for_a_link_while_its_image_is_read_never_costs_a_file_elsewhere() {
        for step in 0..2 {
            let root = tempfile::tempdir().unwrap();
            let sources = ImageSources::everywhere(vec![root.path().to_path_buf()]);
            let outside = tempfile::tempdir().unwrap();
            let kept = outside.path().join("image");
            std::fs::write(&kept, "kept").unwrap();
            let named = root.path().join("tty-graphics-protocol-d");
            std::fs::create_dir(&named).unwrap();
            std::fs::write(named.join("image"), "shown").unwrap();
            let (swapped, target) = (named.clone(), outside.path().to_path_buf());
            let moved = root.path().join("moved");
            let mut now = 0;
            BEFORE_THE_DELETION.set(Some(Box::new(move || {
                if now == step && std::fs::rename(&swapped, &moved).is_ok() {
                    paneflow_home::links::link_directory(&target, &swapped).unwrap();
                }
                now += 1;
            })));

            let shown = whole(&sources, Medium::TemporaryFile, &named.join("image"));

            assert!(shown.is_err() || shown.unwrap() == b"shown", "step {step}");
            assert_eq!(std::fs::read(&kept).unwrap(), b"kept", "step {step}");
        }
    }

    #[test]
    fn a_sandboxed_program_reaches_its_own_folders_only() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sources = ImageSources::only_in(vec![inside.path().to_path_buf()]);
        for (folder, allowed) in [(&inside, true), (&outside, false)] {
            let shown = folder.path().join("shown.png");
            let passed = folder.path().join("tty-graphics-protocol-1");
            std::fs::write(&shown, png()).unwrap();
            std::fs::write(&passed, png()).unwrap();
            assert_eq!(whole(&sources, Medium::File, &shown).is_ok(), allowed);
            assert_eq!(
                whole(&sources, Medium::TemporaryFile, &passed).is_ok(),
                allowed
            );
            assert_eq!(passed.exists(), !allowed);
        }
        let climbing = inside
            .path()
            .join("..")
            .join(outside.path().file_name().unwrap())
            .join("shown.png");
        assert!(climbing.exists());
        assert!(whole(&sources, Medium::File, &climbing).is_err());
    }

    #[test]
    fn a_folder_and_a_relative_path_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let sources = ImageSources::everywhere(vec![folder.path().to_path_buf()]);
        for path in [folder.path(), Path::new("shown.png"), Path::new("")] {
            assert!(whole(&sources, Medium::File, path).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_path_that_leaves_the_local_drives_is_refused_before_it_is_opened() {
        for path in [
            r"\\server\share\a.png",
            "//server/share/a.png",
            r"\\?\C:\a.png",
            r"\\.\pipe\a",
            r"\??\C:\a.png",
            r"C:a.png",
            r"\a.png",
            r"C:\a.png:stream",
            r"C:\NUL",
            r"C:\con.png",
            r"C:\folder\COM1 .png",
            "C:\\LPT\u{b9}",
        ] {
            let refused = platform::local_path(path.as_bytes())
                .map(|path| path.is_absolute())
                .unwrap_or(false);
            assert!(!refused, "{path}");
        }
        assert!(platform::local_path(b"C:/folder/console.png").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_or_a_system_file_is_refused_without_waiting() {
        use std::os::unix::ffi::OsStrExt as _;
        let folder = tempfile::tempdir().unwrap();
        let sources = ImageSources::everywhere(vec![folder.path().to_path_buf()]);
        let pipe = folder.path().join("tty-graphics-protocol-pipe");
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let link = folder.path().join("tty-graphics-protocol-link");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        for path in [pipe, link, PathBuf::from("/dev/zero")] {
            assert!(whole(&sources, Medium::TemporaryFile, &path).is_err());
            assert!(path.exists());
        }
    }
}
