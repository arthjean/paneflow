use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

use crate::FolderIdentity;

mod known;
mod names;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use known::{FileState, Walk};
pub use known::{KnownFiles, is_unknown};
pub use names::{Names, Room};
#[cfg(unix)]
pub use unix::{Folder, NewFile};
#[cfg(windows)]
pub use windows::{Folder, NewFile};

const MOST_TRIES: usize = 8;

const ANY_ROOM: Room = &|_| true;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Folder,
    Other,
}

#[derive(Debug)]
struct At {
    path: PathBuf,
    error: io::Error,
    in_use: Option<Use>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Open,
    #[cfg(windows)]
    Inside,
    #[cfg(windows)]
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InUse {
    path: PathBuf,
    how: Use,
}

impl InUse {
    pub fn told_by(error: &io::Error) -> Option<Self> {
        let at = error.get_ref()?.downcast_ref::<At>()?;
        at.in_use.map(|how| Self {
            path: at.path.clone(),
            how,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(windows)]
    pub fn open_again(&self) -> io::Result<()> {
        let opened = match self.how {
            Use::Open => windows::open_to_delete(&self.path),
            Use::Inside => windows::open_alone(&self.path),
            Use::Running => windows::open_to_delete(&self.path)
                .and_then(|()| windows::open_to_change(&self.path)),
        };
        opened.map_err(|error| failed(&self.path, &error))
    }

    #[cfg(unix)]
    pub fn open_again(&self) -> io::Result<()> {
        Ok(())
    }
}

impl fmt::Display for At {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", shown(&self.path), self.error)
    }
}

impl std::error::Error for At {}

pub fn cause(error: &io::Error) -> &io::Error {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<At>())
        .map_or(error, |at| &at.error)
}

impl Folder {
    pub fn list(&self) -> io::Result<Names> {
        self.list_in(ANY_ROOM)
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        Ok(self.list()?.iter().map(OsStr::to_owned).collect())
    }

    pub fn identity(&self) -> io::Result<FolderIdentity> {
        FolderIdentity::of_opened(&self.handle).map_err(|error| failed(self.path(), &error))
    }

    pub fn delete_known_if_empty(&self, name: &OsStr, known: &FolderIdentity) -> io::Result<()> {
        match self.known_to_delete(name, known) {
            Err(error)
                if error.kind() == io::ErrorKind::ResourceBusy
                    && self.holds_something_in(name, known) =>
            {
                Err(failed(
                    &joined(self.path(), name),
                    &io::ErrorKind::DirectoryNotEmpty.into(),
                ))
            }
            opened => opened?.map_or(Ok(()), |folder| self.delete_emptied(&folder)),
        }
    }

    fn holds_something_in(&self, name: &OsStr, known: &FolderIdentity) -> bool {
        self.movable_folder(name).is_ok_and(|folder| {
            folder.identity().is_ok_and(|now| now == *known)
                && folder.names().is_ok_and(|names| !names.is_empty())
        })
    }

    pub fn rename_known(
        &self,
        name: &OsStr,
        known: &FolderIdentity,
        to: &Self,
        new_name: &OsStr,
    ) -> io::Result<()> {
        let path = joined(self.path(), name);
        if self.known_to_delete(name, known)?.is_none() {
            return Err(failed(&path, &io::ErrorKind::NotFound.into()));
        }
        #[cfg(windows)]
        if let Some(running) = windows::first_running_in(path.clone()) {
            return Err(running);
        }
        if let Err(error) = self.move_to(name, to, new_name, false) {
            #[cfg(windows)]
            if error.kind() == io::ErrorKind::PermissionDenied
                && let Some(open) = windows::first_open_in(path.clone())
            {
                return Err(open);
            }
            return Err(failed(&path, cause(&error)));
        }
        let moved = to
            .movable_folder(new_name)
            .and_then(|moved| moved.identity());
        if moved.is_ok_and(|moved| moved == *known) {
            return Ok(());
        }
        to.move_to(new_name, self, name, false)?;
        Err(replaced(&path))
    }

    fn known_to_delete(&self, name: &OsStr, known: &FolderIdentity) -> io::Result<Option<Self>> {
        let folder = match self.folder_to_delete(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            opened => opened?,
        };
        if folder.identity()? != *known {
            return Err(replaced(folder.path()));
        }
        Ok(Some(folder))
    }

    pub fn folder_or_new(&self, name: &OsStr) -> io::Result<(Self, bool)> {
        for _ in 0..MOST_TRIES {
            match self.folder(name) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                opened => return opened.map(|folder| (folder, false)),
            }
            match self.new_folder(name) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                made => return made.map(|folder| (folder, true)),
            }
        }
        Err(changed(&joined(self.path(), name)))
    }

    pub fn read(&self, name: &OsStr, cap: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self.read_with_metadata(name, cap)?.map(|(bytes, _)| bytes))
    }

    pub fn read_with_metadata(
        &self,
        name: &OsStr,
        cap: u64,
    ) -> io::Result<Option<(Vec<u8>, Metadata)>> {
        use std::io::Read as _;
        let file = match self.file(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            opened => opened?,
        };
        let metadata = file.metadata()?;
        let mut bytes = Vec::new();
        file.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
            return Err(refused(&joined(self.path(), name), "is too large"));
        }
        Ok(Some((bytes, metadata)))
    }
}

fn joined(path: &Path, name: &OsStr) -> PathBuf {
    let mut joined = PathBuf::with_capacity(path.as_os_str().len() + 1 + name.len());
    joined.push(path);
    joined.push(name);
    joined
}

fn shown(path: &Path) -> String {
    crate::strip_verbatim_prefix(path.to_path_buf())
        .display()
        .to_string()
}

fn refused(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} {reason}", shown(path)),
    )
}

fn changed(path: &Path) -> io::Error {
    refused(path, "changed while Paneflow used it")
}

fn replaced(path: &Path) -> io::Error {
    refused(path, "is no longer the folder it was")
}

fn failed(path: &Path, error: &io::Error) -> io::Error {
    failed_with(path, error, is_in_use(error).then_some(Use::Open))
}

fn failed_with(path: &Path, error: &io::Error, in_use: Option<Use>) -> io::Error {
    let kind = if is_in_use(error) {
        io::ErrorKind::ResourceBusy
    } else {
        error.kind()
    };
    let error = match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code),
        None => io::Error::new(error.kind(), error.to_string()),
    };
    io::Error::new(
        kind,
        At {
            path: path.to_path_buf(),
            error,
            in_use,
        },
    )
}

#[cfg(windows)]
fn is_in_use(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed())
}

#[cfg(unix)]
fn is_in_use(_error: &io::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::*;
    use crate::links::{link_directory, unlink_directory};
    use crate::mounted_folder::{Outside, where_folders_can_be_mounted};

    type Act = Box<dyn FnMut(&Path)>;

    thread_local! {
        static BEFORE_EACH_DELETION: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    pub(super) fn about_to_delete(path: &Path) {
        BEFORE_EACH_DELETION.with_borrow_mut(|act| {
            if let Some(act) = act {
                act(path);
            }
        });
    }

    fn while_deleting<T>(act: impl FnMut(&Path) + 'static, delete: impl FnOnce() -> T) -> T {
        BEFORE_EACH_DELETION.set(Some(Box::new(act)));
        let deleted = delete();
        BEFORE_EACH_DELETION.set(None);
        deleted
    }

    #[cfg(target_os = "linux")]
    thread_local! {
        static KERNEL_TELLS_MOUNTS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    }

    #[cfg(target_os = "linux")]
    pub(super) fn told_by_this_kernel(told: String) -> String {
        if KERNEL_TELLS_MOUNTS.get() {
            return told;
        }
        let kept = told.lines().filter(|line| !line.starts_with("mnt_id:"));
        kept.collect::<Vec<_>>().join("\n")
    }

    const FILES: [&str; 6] = [
        "top/above/.git",
        "top/above/folder/.git",
        "top/above/folder/file",
        "top/above/folder/sub/file",
        "top/above/folder/sub/deep/file",
        "top/above/folder/sub/deep/other",
    ];

    fn plant_files_in(root: &Path) {
        for file in FILES {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "kept").unwrap();
        }
    }

    fn real_folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        (dir, real)
    }

    fn is_empty(folder: &Path) -> bool {
        std::fs::read_dir(folder).unwrap().next().is_none()
    }

    #[test]
    fn a_link_is_never_opened_made_through_or_read() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        std::fs::create_dir_all(real.join("in")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        link_directory(&outside, &real.join("in/link")).unwrap();

        assert!(Folder::at(&real.join("in/link")).is_err());
        let folder = Folder::at(&real.join("in")).unwrap();
        let link = OsStr::new("link");
        assert!(folder.folder(link).is_err());
        assert!(folder.folder_or_new(link).is_err());
        assert!(folder.new_folder(link).is_err());
        assert!(folder.new_file(link, b"written").is_err());
        assert!(folder.read(link, 10).is_err());

        assert!(is_empty(&outside));
    }

    #[test]
    fn a_name_that_is_taken_is_never_written_over() {
        let (_dir, real) = real_folder();
        std::fs::write(real.join("taken"), "kept").unwrap();
        let folder = Folder::at(&real).unwrap();
        let taken = OsStr::new("taken");

        let error = folder.new_file(taken, b"new").err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        let file = folder.new_file(OsStr::new("lock"), b"new").unwrap();
        let error = folder.publish(&file, taken, false).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        folder.discard(&file).unwrap();
        drop(file);

        assert_eq!(std::fs::read(real.join("taken")).unwrap(), b"kept");
        assert_eq!(std::fs::read_dir(&real).unwrap().count(), 1);
        assert!(!folder.delete_file_holding(taken, b"new").unwrap());
        assert!(folder.delete_file_holding(taken, b"kept").unwrap());
        assert!(is_empty(&real));
    }

    #[test]
    fn a_held_folder_turned_into_a_link_is_never_written_through() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        let inside = real.join("inside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&inside).unwrap();
        let folder = Folder::at(&inside).unwrap();

        let swapped = std::fs::remove_dir(&inside)
            .and_then(|()| link_directory(&outside, &inside))
            .is_ok();
        #[cfg(windows)]
        assert!(!swapped);
        #[cfg(windows)]
        crate::links::turn_into_a_link(&inside, &outside).unwrap();
        #[cfg(unix)]
        assert!(swapped);

        assert!(folder.new_file(OsStr::new("file"), b"written").is_err());
        assert!(folder.new_folder(OsStr::new("folder")).is_err());
        assert!(is_empty(&outside));
        drop(folder);
        unlink_directory(&inside).unwrap();
    }

    #[test]
    fn a_move_never_replaces_unasked_and_never_goes_through_a_link() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        for folder in ["outside", "from", "to", "to/inside", "from/full"] {
            std::fs::create_dir(real.join(folder)).unwrap();
        }
        for file in ["from/a", "from/b", "from/full/x"] {
            std::fs::write(real.join(file), file).unwrap();
        }
        std::fs::write(real.join("to/b"), "kept").unwrap();
        let name = OsStr::new;
        let from = Folder::at(&real.join("from")).unwrap();
        let to = Folder::to_write_in(&real.join("to")).unwrap().unwrap();
        let read = |file: &str| std::fs::read_to_string(real.join(file)).unwrap();

        for (moved, over) in [
            ("a", "b"),
            ("a", "inside"),
            ("full", "inside"),
            ("full", "b"),
        ] {
            let error = from
                .move_to(name(moved), &to, name(over), false)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{moved} {over}");
        }
        assert_eq!(read("to/b"), "kept");
        from.move_to(name("b"), &to, name("b"), true).unwrap();
        from.move_to(name("full"), &to, name("new"), false).unwrap();
        assert_eq!(
            (read("to/b"), read("to/new/x")),
            ("from/b".into(), "from/full/x".into())
        );
        assert_eq!(from.kind_of(name("full")).unwrap(), None);
        assert_eq!(to.kind_of(name("new")).unwrap(), Some(Held::Folder));

        let inside = to.movable_folder(name("inside")).unwrap();
        std::fs::remove_dir(real.join("to/inside")).unwrap();
        link_directory(&outside, &real.join("to/inside")).unwrap();
        assert_eq!(to.kind_of(name("inside")).unwrap(), Some(Held::Other));
        assert!(to.movable_folder(name("inside")).is_err());
        let _ = from.move_to(name("a"), &inside, name("a"), true);
        assert!(is_empty(&outside));
        unlink_directory(&real.join("to/inside")).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_move_into_a_held_folder_turned_into_a_link_stays_out_of_its_target() {
        let (_dir, real) = real_folder();
        let (outside, inside) = (real.join("outside"), real.join("inside"));
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(real.join("a"), "planted").unwrap();
        let from = Folder::at(&real).unwrap();
        let to = Folder::to_write_in(&inside).unwrap().unwrap();
        crate::links::turn_into_a_link(&inside, &outside).unwrap();

        let moved = from.move_to(OsStr::new("a"), &to, OsStr::new("a"), false);

        assert!(is_empty(&outside), "{moved:?}");
        drop(to);
        let _ = unlink_directory(&inside);
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_without_an_exclusive_rename_still_replaces_nothing() {
        let (_dir, real) = real_folder();
        for (file, text) in [("a", "one"), ("b", "two")] {
            std::fs::write(real.join(file), text).unwrap();
        }
        std::fs::create_dir(real.join("full")).unwrap();
        std::fs::write(real.join("full/x"), "x").unwrap();
        std::fs::create_dir(real.join("empty")).unwrap();
        let root = Folder::at(&real).unwrap();
        let moved = |from: &str, to: &str| {
            root.rename_in_steps(OsStr::new(from), &root, OsStr::new(to))
                .map_err(|error| error.kind())
        };
        for (from, to) in [("a", "b"), ("a", "empty"), ("full", "empty"), ("full", "b")] {
            assert_eq!(
                moved(from, to),
                Err(io::ErrorKind::AlreadyExists),
                "{from} to {to}"
            );
        }
        moved("a", "c").unwrap();
        moved("full", "moved").unwrap();
        assert!(!real.join("a").exists() && !real.join("full").exists());
        assert_eq!(std::fs::read(real.join("c")).unwrap(), b"one");
        assert_eq!(std::fs::read(real.join("moved/x")).unwrap(), b"x");
        assert_eq!(std::fs::read(real.join("b")).unwrap(), b"two");
    }

    #[test]
    fn a_new_link_reads_back_as_it_was_asked() {
        let (_dir, real) = real_folder();
        std::fs::create_dir(real.join("folder")).unwrap();
        std::fs::write(real.join("folder/x"), "x").unwrap();
        let folder = Folder::at(&real).unwrap();
        let whole = real.join("folder").to_str().unwrap().to_string();
        let targets = ["folder", "../été 日本", "gone/deeper", "/rooted", &whole];
        for (at, target) in targets.into_iter().enumerate() {
            let name = format!("link {at}");
            match folder.new_link(OsStr::new(&name), target, at == 0 || at == 4) {
                Err(error) if cause(&error).raw_os_error() == Some(1314) => {
                    eprintln!("this account creates no symbolic link: links are not checked");
                    return;
                }
                made => made.unwrap(),
            }
            let told = std::fs::read_link(real.join(&name)).unwrap();
            let expected = if cfg!(windows) {
                target.replace('/', r"\")
            } else {
                target.into()
            };
            assert_eq!(told, PathBuf::from(expected));
        }
        for link in ["link 0", "link 4"] {
            assert_eq!(std::fs::read(real.join(link).join("x")).unwrap(), b"x");
        }
        let taken = folder
            .new_link(OsStr::new("folder"), "x", false)
            .unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn a_folder_swapped_for_a_link_during_a_deletion_never_leads_it_outside() {
        let swapped = [
            "top",
            "top/above",
            "top/above/folder",
            "top/above/folder/sub",
            "top/above/folder/sub/deep",
        ];
        let mut swaps = [0; 5];
        for (swapped, swaps) in swapped.into_iter().zip(&mut swaps) {
            for step in 0..8 {
                let (_dir, real) = real_folder();
                let outside = real.join("outside");
                plant_files_in(&outside);
                plant_files_in(&real);
                let folder = real.join(swapped);
                let aside = outside.join("top/above/folder/aside");
                let (target, moved) = (outside.join(swapped), aside.clone());
                let mut now = 0;
                let swap = move |_: &Path| {
                    if now == step && std::fs::rename(&folder, &moved).is_ok() {
                        link_directory(&target, &folder).unwrap();
                    }
                    now += 1;
                };

                let deleted = while_deleting(swap, || {
                    Folder::delete_whole_at(&real.join("top/above/folder"))
                });

                let case = format!("{swapped} at step {step}: {deleted:?}");
                for file in FILES {
                    assert!(outside.join(file).exists(), "{file} is gone, {case}");
                }
                if aside.exists() {
                    *swaps += 1;
                }
            }
        }
        if cfg!(unix) {
            assert!(swaps.iter().all(|swaps| *swaps > 0), "{swaps:?}");
        }
    }

    #[test]
    fn a_folder_that_took_the_name_of_the_known_one_is_not_renamed() {
        let (_dir, real) = real_folder();
        let holder = Folder::at(&real).unwrap();
        let folder = holder.new_folder("folder".as_ref()).unwrap();
        let known = folder.identity().unwrap();
        drop(folder);
        std::fs::rename(real.join("folder"), real.join("moved")).unwrap();
        std::fs::create_dir(real.join("folder")).unwrap();
        std::fs::write(real.join("folder/kept"), "").unwrap();

        let rename =
            |name: &str| holder.rename_known(name.as_ref(), &known, &holder, "aside".as_ref());

        rename("folder").unwrap_err();
        assert!(real.join("folder/kept").is_file());
        assert_eq!(rename("gone").unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::create_dir(real.join("aside")).unwrap();
        let taken = rename("moved").unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists, "{taken}");
        std::fs::remove_dir(real.join("aside")).unwrap();
        rename("moved").unwrap();
        assert!(real.join("aside").is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_in_use_keeps_its_name_and_tells_what_uses_it() {
        use std::os::windows::fs::OpenOptionsExt as _;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        for place in ["", "inside", "inside/open"] {
            for shared in [0, 3, 4, 7] {
                let (_dir, real) = real_folder();
                let holder = Folder::at(&real).unwrap();
                let folder = holder.new_folder("used".as_ref()).unwrap();
                let known = folder.identity().unwrap();
                drop(folder);
                let used = real.join("used");
                std::fs::create_dir(used.join("inside")).unwrap();
                std::fs::write(used.join("inside/open"), "").unwrap();
                let place = place.split('/').filter(|name| !name.is_empty());
                let place = place.fold(used.clone(), |path, name| path.join(name));
                let open = std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(shared)
                    .custom_flags(BACKUP_SEMANTICS)
                    .open(&place)
                    .unwrap();
                let rename =
                    || holder.rename_known("used".as_ref(), &known, &holder, "aside".as_ref());

                let refused = rename();

                if place == used && shared == 7 {
                    refused.unwrap();
                    continue;
                }
                let told = InUse::told_by(&refused.unwrap_err()).unwrap();
                assert_eq!(told.path, place, "{shared}");
                assert!(lasts(&told), "{shared}");
                assert!(used.join("inside/open").is_file());
                drop(open);
                assert!(!lasts(&told), "{shared}");
                rename().unwrap();
            }
        }
    }

    #[cfg(windows)]
    fn lasts(place: &InUse) -> bool {
        place
            .open_again()
            .is_err_and(|error| error.kind() == io::ErrorKind::ResourceBusy)
    }

    #[cfg(windows)]
    fn refused_deletion_of(folder: &Path) -> io::Error {
        Folder::delete_whole_at(folder).unwrap_err()
    }

    #[cfg(windows)]
    #[test]
    fn a_file_open_elsewhere_is_in_use_until_it_is_closed_whatever_it_shares() {
        use std::os::windows::fs::OpenOptionsExt as _;
        const READ: u32 = 1;
        const WRITE: u32 = 2;
        const DELETE: u32 = 4;
        for shared in [0, READ, WRITE, READ | WRITE, DELETE, WRITE | DELETE] {
            let (_dir, real) = real_folder();
            let folder = real.join("used");
            std::fs::create_dir(&folder).unwrap();
            let file = folder.join("open");
            std::fs::write(&file, "").unwrap();
            let open = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(shared)
                .open(&file)
                .unwrap();

            let place = InUse::told_by(&refused_deletion_of(&folder)).unwrap();

            assert_eq!(place.path, file, "{shared}");
            assert!(lasts(&place), "{shared}");
            drop(open);
            assert!(!lasts(&place), "{shared}");
            Folder::delete_whole_at(&folder).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_running_program_is_in_use_until_it_ends() {
        let (_dir, real) = real_folder();
        let folder = real.join("used");
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join("program.exe");
        let system = std::env::var("SystemRoot").unwrap();
        std::fs::copy(Path::new(&system).join("System32/cmd.exe"), &program).unwrap();
        let mut running = std::process::Command::new(&program)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .current_dir(&system)
            .spawn()
            .unwrap();

        let holder = Folder::at(&real).unwrap();
        let known = FolderIdentity::of(&folder).unwrap();
        let moved = holder.rename_known("used".as_ref(), &known, &holder, "aside".as_ref());
        let place = InUse::told_by(&refused_deletion_of(&folder));
        let lasted = place.as_ref().is_some_and(lasts);
        running.kill().unwrap();
        running.wait().unwrap();

        let place = place.expect("a running program is in use");
        assert_eq!(place.path, program);
        assert!(lasted);
        let moved = moved.expect_err("its folder keeps its name");
        assert_eq!(InUse::told_by(&moved).as_ref(), Some(&place));
        Folder::delete_whole_at(&folder).unwrap();
        assert!(!lasts(&place));
    }

    #[cfg(windows)]
    #[test]
    fn a_file_without_the_right_to_delete_it_is_not_in_use() {
        let (_dir, real) = real_folder();
        let folder = real.join("used");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("refused");
        std::fs::write(&file, "").unwrap();
        let rights = |args: &[&OsStr]| {
            let done = std::process::Command::new("icacls").args(args).output();
            assert!(done.unwrap().status.success());
        };
        let folder_shown = PathBuf::from(folder.to_str().unwrap().trim_start_matches(r"\\?\"));
        let file_shown = folder_shown.join("refused");
        rights(&[
            file_shown.as_os_str(),
            "/deny".as_ref(),
            "*S-1-1-0:(D)".as_ref(),
        ]);
        rights(&[
            folder_shown.as_os_str(),
            "/deny".as_ref(),
            "*S-1-1-0:(DC)".as_ref(),
        ]);

        let error = refused_deletion_of(&folder);

        rights(&[folder_shown.as_os_str(), "/reset".as_ref(), "/t".as_ref()]);
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert_eq!(InUse::told_by(&error), None);
    }

    fn wide_folder(real: &Path) -> PathBuf {
        let wide = real.join("wide");
        let inside = wide.join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        for folder in [&wide, &inside] {
            for at in 0..3000 {
                std::fs::write(folder.join(at.to_string()), "").unwrap();
            }
        }
        wide
    }

    #[test]
    fn what_comes_into_a_folder_during_its_deletion_stays_and_is_told() {
        for into in ["wide", "wide/inside"] {
            let (_dir, real) = real_folder();
            let wide = wide_folder(&real);
            let (aside, moved) = (real.join("aside"), real.join(into).join("moved"));
            std::fs::write(&aside, "kept").unwrap();
            let (folder, to) = (real.join(into), moved.clone());
            let act = move |path: &Path| {
                if path.parent() == Some(&folder) && aside.exists() {
                    std::fs::copy(&aside, &to).unwrap();
                    std::fs::remove_file(&aside).unwrap();
                }
            };

            let error = while_deleting(act, || Folder::delete_whole_at(&wide)).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::DirectoryNotEmpty, "{into}");
            assert_eq!(std::fs::read(&moved).unwrap(), b"kept", "{into}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_new_folder_held_open_lets_others_move_files_into_it_on_every_windows() {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
            SYNCHRONIZE,
        };

        let (_dir, real) = real_folder();
        let parent = Folder::at(&real).unwrap();
        for held in [
            parent.new_folder(OsStr::new("new")).unwrap(),
            parent.new_hidden_folder(OsStr::new("hidden")).unwrap(),
            parent.folder_or_new(OsStr::new("either")).unwrap().0,
        ] {
            std::fs::OpenOptions::new()
                .access_mode(FILE_ADD_FILE | SYNCHRONIZE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(held.path())
                .expect("the way a rename opens the folder it moves a file into before Windows 11");
        }
    }

    #[test]
    fn only_the_folder_that_was_made_is_deleted() {
        let (_dir, real) = real_folder();
        let parent = Folder::at(&real).unwrap();
        let name = OsStr::new("made");
        let made = parent.new_folder(name).unwrap();
        let known = made.identity().unwrap();
        drop(made);
        std::fs::write(real.join("made/file"), "kept").unwrap();
        let full = parent.delete_known_if_empty(name, &known).unwrap_err();
        assert_eq!(full.kind(), io::ErrorKind::DirectoryNotEmpty);

        std::fs::rename(real.join("made"), real.join("aside")).unwrap();
        plant_files_in(&real.join("made"));
        assert!(parent.delete_known_if_empty(name, &known).is_err());
        assert!(real.join("made").join(FILES[0]).exists());
        std::fs::remove_dir_all(real.join("made")).unwrap();
        std::fs::create_dir(real.join("made")).unwrap();
        assert!(parent.delete_known_if_empty(name, &known).is_err());
        assert!(real.join("made").exists());

        std::fs::remove_dir(real.join("made")).unwrap();
        parent.delete_known_if_empty(name, &known).unwrap();
        std::fs::rename(real.join("aside"), real.join("made")).unwrap();
        std::fs::remove_file(real.join("made/file")).unwrap();
        parent.delete_known_if_empty(name, &known).unwrap();
        assert!(is_empty(&real));
    }

    #[test]
    fn a_folder_that_others_keep_filling_is_deleted_in_a_bounded_number_of_steps() {
        const THERE: usize = 6001;

        let (_dir, real) = real_folder();
        let wide = wide_folder(&real);
        let steps = std::rc::Rc::new(std::cell::Cell::new(0));
        let (counted, filled) = (std::rc::Rc::clone(&steps), wide.clone());
        let act = move |_: &Path| {
            let step = counted.get();
            counted.set(step + 1);
            if step < 3 * THERE {
                std::fs::write(filled.join(format!("new {step}")), "").unwrap();
            }
        };

        let error = while_deleting(act, || Folder::delete_whole_at(&wide)).err();

        assert_eq!(steps.get(), THERE);
        assert_eq!(error.unwrap().kind(), io::ErrorKind::DirectoryNotEmpty);
        assert_eq!(std::fs::read_dir(&wide).unwrap().count(), THERE);
    }

    #[cfg(unix)]
    #[test]
    fn a_tree_deeper_than_the_files_a_program_may_open_is_deleted() {
        let (_dir, real) = real_folder();
        let name = OsStr::new("d");
        let mut deepest = Folder::at(&real).unwrap().new_folder(name).unwrap();
        for _ in 0..3000 {
            deepest = deepest.new_folder(name).unwrap();
        }
        drop(deepest);

        Folder::delete_whole_at(&real.join(name)).unwrap();

        assert!(is_empty(&real));
    }

    #[cfg(windows)]
    #[test]
    fn a_file_is_published_in_a_folder_that_refuses_to_be_opened_for_writing() {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ,
        };

        let (_dir, real) = real_folder();
        let folder = Folder::at(&real).unwrap();
        let file = folder.new_file(OsStr::new("lock"), b"new").unwrap();
        let _reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&real)
            .unwrap();

        folder.publish(&file, OsStr::new("name"), false).unwrap();
        drop(file);

        assert_eq!(std::fs::read(real.join("name")).unwrap(), b"new");
        assert!(!real.join("lock").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_folder_with_a_held_file_can_neither_move_nor_become_a_link() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir_all(real.join("a/b")).unwrap();
        let folder = Folder::at(&real.join("a/b")).unwrap();
        let file = folder.new_file(OsStr::new("lock"), b"").unwrap();

        assert!(std::fs::rename(real.join("a"), real.join("moved")).is_err());
        assert!(std::fs::rename(real.join("a/b"), real.join("moved")).is_err());
        assert!(std::fs::remove_file(real.join("a/b/lock")).is_err());
        assert!(std::fs::write(real.join("a/b/lock"), "planted").is_err());
        assert!(crate::links::turn_into_a_link(&real.join("a/b"), &outside).is_err());

        folder.publish(&file, OsStr::new("n"), false).unwrap();
        assert!(real.join("a/b/n").exists());
    }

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
        let target = crate::strip_verbatim_prefix(outside.clone());
        crate::links::link_directory(&target, &folder.join("0/link")).unwrap();

        Folder::delete_whole_at(&folder).unwrap();

        assert!(!folder.exists());
        assert!(outside.join("kept").exists());
        Folder::delete_whole_at(&folder).unwrap();
    }

    #[test]
    fn a_folder_reached_through_a_link_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let outside = real.join("outside");
        std::fs::create_dir_all(outside.join("named")).unwrap();
        let target = crate::strip_verbatim_prefix(outside.clone());
        crate::links::link_directory(&target, &real.join("link")).unwrap();

        for folder in [real.join("link"), real.join("link/named")] {
            let error = Folder::delete_whole_at(&folder).unwrap_err().to_string();
            assert!(error.contains("leads to another folder"), "{error}");
        }

        assert!(outside.join("named").exists());
    }

    fn names_the_mounted(folder: &Path, error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::PermissionDenied
            && error.to_string().replace('\\', "/")
                == format!("{} is a mount point", folder.display()).replace('\\', "/")
    }

    #[test]
    fn a_mounted_folder_is_named_and_keeps_its_files_and_rights_whatever_deletes() {
        type Deletion = fn(&Path, &FolderIdentity) -> io::Result<()>;
        const DELETIONS: [Deletion; 4] = [
            |real, _| Folder::delete_whole_at(&real.join("tree")),
            |real, _| Folder::at(real)?.delete_whole_named("tree".as_ref()),
            |real, _| Folder::at(real)?.delete_whole_named_in("tree".as_ref(), true, ANY_ROOM),
            |real, known| {
                let files = KnownFiles::default();
                Folder::at(real)?.delete_whole_among("tree".as_ref(), known, &files, "tree")
            },
        ];
        const TEST: &str = "held::tests::a_mounted_folder_is_named_and_keeps_its_files_and_rights_whatever_deletes";
        where_folders_can_be_mounted(TEST, || {
            let (_dir, real) = real_folder();
            let mut outside = Outside::in_folder(&real);
            let tree = real.join("tree");
            for (at, delete) in DELETIONS.into_iter().enumerate() {
                for (place, rights) in [
                    ("tree/above/mounted", 0o755),
                    ("tree/above/mounted", 0),
                    ("tree", 0o755),
                    ("tree", 0),
                ] {
                    let mounted = real.join(place);
                    std::fs::create_dir_all(&mounted).unwrap();
                    let known = FolderIdentity::of(&tree).unwrap();
                    outside.mount(&mounted, rights);

                    let deleted = delete(&real, &known);

                    outside.check_it_is_whole();
                    let error = deleted.unwrap_err();
                    let case = format!("deletion {at} of {place} with {rights:o}: {error}");
                    assert!(names_the_mounted(&mounted, &error), "{case}");
                    outside.unmount();
                    let _ = std::fs::create_dir_all(&mounted);
                    delete(&real, &FolderIdentity::of(&tree).unwrap()).unwrap();
                    assert!(!tree.exists(), "{case}");
                }
            }
        });
    }

    #[test]
    fn a_folder_mounted_during_a_deletion_is_named_and_keeps_its_files() {
        const TEST: &str =
            "held::tests::a_folder_mounted_during_a_deletion_is_named_and_keeps_its_files";
        const INSIDE: &str = "tree/above/mounted/inside";
        let every_moment = [
            ("tree/above/mounted", "tree/above/mounted"),
            ("tree/above/mounted", INSIDE),
            ("tree/above", INSIDE),
            ("tree", INSIDE),
        ];
        let moments = if cfg!(windows) {
            &every_moment[..1]
        } else {
            &every_moment[..]
        };
        where_folders_can_be_mounted(TEST, || {
            let (_dir, real) = real_folder();
            let outside = std::rc::Rc::new(RefCell::new(Outside::in_folder(&real)));
            for (place, moment) in moments {
                let (mounted, moment) = (real.join(place), real.join(moment));
                let inside = if cfg!(windows) { *place } else { INSIDE };
                std::fs::create_dir_all(real.join(inside)).unwrap();
                let act = {
                    let (outside, mounted) = (std::rc::Rc::clone(&outside), mounted.clone());
                    move |path: &Path| {
                        if path == moment {
                            outside.borrow_mut().mount(&mounted, 0o755);
                        }
                    }
                };

                let deleted = while_deleting(act, || Folder::delete_whole_at(&real.join("tree")));

                let mut outside = outside.borrow_mut();
                assert!(outside.is_mounted(), "{place}: {deleted:?}");
                outside.check_it_is_whole();
                let error = deleted.unwrap_err();
                assert!(names_the_mounted(&mounted, &error), "{place}: {error}");
                outside.unmount();
                Folder::delete_whole_at(&real.join("tree")).unwrap();
            }
        });
    }

    #[test]
    fn files_are_not_listed_for_a_deletion_across_a_mounted_folder() {
        const TEST: &str =
            "held::tests::files_are_not_listed_for_a_deletion_across_a_mounted_folder";
        where_folders_can_be_mounted(TEST, || {
            let (_dir, real) = real_folder();
            let mut outside = Outside::in_folder(&real);
            let mounted = real.join("tree/mounted");
            std::fs::create_dir_all(&mounted).unwrap();
            let tree = Folder::at(&real.join("tree")).unwrap();
            for rights in [0o755, 0] {
                outside.mount(&mounted, rights);

                let mut files = KnownFiles::default();
                let added = files.add_files_in(&tree, "tree").unwrap_err();
                let checked = files.first_unknown_in(&tree, "tree").unwrap_err();

                assert!(names_the_mounted(&mounted, &added), "{added}");
                assert!(names_the_mounted(&mounted, &checked), "{checked}");
                outside.check_it_is_whole();
                outside.unmount();
                let _ = std::fs::create_dir(&mounted);
            }
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_mounted_file_is_named_and_kept() {
        const TEST: &str = "held::tests::a_mounted_file_is_named_and_kept";
        where_folders_can_be_mounted(TEST, || {
            let (_dir, real) = real_folder();
            let (outside, mounted) = (real.join("outside"), real.join("tree/mounted"));
            std::fs::create_dir(real.join("tree")).unwrap();
            std::fs::write(&outside, "kept").unwrap();
            std::fs::write(&mounted, "").unwrap();
            let run = |program: &str, args: &[&OsStr]| {
                let done = std::process::Command::new(program).args(args).status();
                assert!(done.unwrap().success());
            };
            run(
                "mount",
                &["--bind".as_ref(), outside.as_ref(), mounted.as_ref()],
            );

            let deleted = Folder::delete_whole_at(&real.join("tree"));

            assert_eq!(std::fs::read(&outside).unwrap(), b"kept");
            let error = deleted.unwrap_err();
            assert!(names_the_mounted(&mounted, &error), "{error}");
            run("umount", &[mounted.as_ref()]);
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_kernel_that_tells_no_mount_gets_no_deletion_and_the_reason_is_told() {
        let (_dir, real) = real_folder();
        plant_files_in(&real);
        KERNEL_TELLS_MOUNTS.set(false);

        let error = Folder::delete_whole_at(&real.join("top")).unwrap_err();

        KERNEL_TELLS_MOUNTS.set(true);
        assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{error}");
        let told = error.to_string();
        assert!(told.contains(real.to_str().unwrap()), "{told}");
        assert!(told.contains("this kernel does not tell"), "{told}");
        for file in FILES {
            assert!(real.join(file).exists(), "{file}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn locked_folders_are_unlocked_and_deleted() {
        use std::os::unix::fs::PermissionsExt as _;
        for rights in [0, 0o100, 0o200, 0o300, 0o400, 0o500] {
            let (_dir, real) = real_folder();
            plant_files_in(&real);
            for folder in [
                "top/above/folder/sub/deep",
                "top/above/folder/sub",
                "top/above",
                "top",
            ] {
                let locked = std::fs::Permissions::from_mode(rights);
                std::fs::set_permissions(real.join(folder), locked).unwrap();
            }

            let deleted =
                Folder::at(&real)
                    .unwrap()
                    .delete_whole_named_in(OsStr::new("top"), true, ANY_ROOM);

            assert!(deleted.is_ok(), "{rights:o}: {deleted:?}");
            assert!(is_empty(&real), "{rights:o}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_a_link_to_the_top_of_a_volume_mounts_it() {
        const VOLUME: &str = "olume{11111111-2222-3333-4444-555555555555}";
        for mounts in [
            format!(r"\??\V{VOLUME}\"),
            format!(r"\??\v{VOLUME}"),
            format!(r"\\?\V{VOLUME}\"),
        ] {
            assert!(windows::is_a_volume(&mounts), "{mounts}");
        }
        for links in [
            format!(r"\??\V{VOLUME}\folder"),
            r"\??\C:\folder".into(),
            r"\??\C:\".into(),
            r"\??\Volume{1}\".into(),
            r"folder".into(),
        ] {
            assert!(!windows::is_a_volume(&links), "{links}");
        }
    }
}
