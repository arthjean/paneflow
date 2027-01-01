use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ICON_FILE: &str = "paneflow.png";
const PICTURE_PREFIX: &str = "paneflow-";
const PICTURE_FOLDER: &str = "icons";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const ICON_THEME_KEY: &str = "icon-theme";
const SAME_THEME_PREFIX: &str = "./";
const SHELL_READS_THE_THEME: Duration = Duration::from_millis(250);

pub(super) fn is_gnome(desktops: Option<&OsStr>) -> bool {
    desktops
        .and_then(OsStr::to_str)
        .is_some_and(|names| names.split(':').any(|name| name == "GNOME"))
}

pub(super) struct Picture {
    pub(super) size: u32,
    pub(super) path: PathBuf,
}

pub(super) struct UserTheme {
    pub(super) directory: PathBuf,
    pub(super) installer_copies: Option<PathBuf>,
}

impl UserTheme {
    pub(super) fn show(&self, pictures: &[Picture]) -> io::Result<bool> {
        if self.installer_copies.is_none() {
            for picture in pictures {
                let shown = icon_path(&self.directory, picture.size);
                if exists(&shown)? && !is_chosen_icon(&shown) {
                    return Ok(false);
                }
            }
        }
        let mut changed = false;
        for picture in pictures {
            let shown = icon_path(&self.directory, picture.size);
            if std::fs::read_link(&shown).is_ok_and(|target| target == picture.path) {
                continue;
            }
            replace(&shown, |staging| {
                std::os::unix::fs::symlink(&picture.path, staging)
            })?;
            changed = true;
        }
        self.mark_changed(changed)
    }

    pub(super) fn show_installed(&self, sizes: &[u32]) -> io::Result<bool> {
        let mut changed = false;
        for &size in sizes {
            let shown = icon_path(&self.directory, size);
            if !is_chosen_icon(&shown) {
                continue;
            }
            let installed = self
                .installer_copies
                .as_ref()
                .map(|copies| icon_path(copies, size))
                .filter(|copy| copy.is_file());
            match installed {
                Some(copy) => {
                    replace(&shown, |staging| std::fs::copy(&copy, staging).map(|_| ()))?;
                }
                None => std::fs::remove_file(&shown)?,
            }
            changed = true;
        }
        self.mark_changed(changed)
    }

    fn mark_changed(&self, changed: bool) -> io::Result<bool> {
        if changed {
            let marker = self
                .directory
                .join(format!(".{ICON_FILE}.{}", std::process::id()));
            std::fs::write(&marker, b"")?;
            std::fs::remove_file(&marker)?;
        }
        Ok(changed)
    }
}

fn icon_path(theme: &Path, size: u32) -> PathBuf {
    theme
        .join(format!("{size}x{size}"))
        .join("apps")
        .join(ICON_FILE)
}

fn exists(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn is_chosen_icon(path: &Path) -> bool {
    std::fs::read_link(path).is_ok_and(|target| {
        target
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with(PICTURE_PREFIX))
            && target.parent().and_then(Path::file_name) == Some(OsStr::new(PICTURE_FOLDER))
    })
}

fn replace(path: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("the icon has no folder"))?;
    std::fs::create_dir_all(directory)?;
    let staging = directory.join(format!(".{ICON_FILE}.{}", std::process::id()));
    let _ = std::fs::remove_file(&staging);
    let written = write(&staging).and_then(|()| std::fs::rename(&staging, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    written
}

pub(super) trait DesktopSettings {
    fn icon_theme(&self) -> io::Result<String>;
    fn installed_icon_theme(&self) -> io::Result<String>;
    fn set_icon_theme(&self, value: &str) -> io::Result<()>;
    fn reset_icon_theme(&self) -> io::Result<()>;
}

pub(super) struct GSettings;

impl GSettings {
    fn run(arguments: &[&str], installed: bool) -> io::Result<String> {
        let mut command = std::process::Command::new("gsettings");
        command.args(arguments);
        if installed {
            command.env("GSETTINGS_BACKEND", "memory");
        }
        let output = command.stdin(std::process::Stdio::null()).output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
}

impl DesktopSettings for GSettings {
    fn icon_theme(&self) -> io::Result<String> {
        Self::run(&["get", INTERFACE_SCHEMA, ICON_THEME_KEY], false)
    }

    fn installed_icon_theme(&self) -> io::Result<String> {
        Self::run(&["get", INTERFACE_SCHEMA, ICON_THEME_KEY], true)
    }

    fn set_icon_theme(&self, value: &str) -> io::Result<()> {
        Self::run(&["set", INTERFACE_SCHEMA, ICON_THEME_KEY, value], false).map(|_| ())
    }

    fn reset_icon_theme(&self) -> io::Result<()> {
        Self::run(&["reset", INTERFACE_SCHEMA, ICON_THEME_KEY], false).map(|_| ())
    }
}

pub(super) fn reload_desktop_icons(settings: &impl DesktopSettings) -> io::Result<()> {
    reload_after(settings, || std::thread::sleep(SHELL_READS_THE_THEME))
}

fn reload_after(settings: &impl DesktopSettings, wait: impl FnOnce()) -> io::Result<()> {
    let Some((theme, respelled)) = spellings(&settings.icon_theme()?) else {
        return Ok(());
    };
    let is_installed_theme = settings.installed_icon_theme()? == theme;
    settings.set_icon_theme(&respelled)?;
    wait();
    if settings.icon_theme()? != respelled {
        return Ok(());
    }
    if is_installed_theme {
        settings.reset_icon_theme()
    } else {
        settings.set_icon_theme(&theme)
    }
}

fn spellings(value: &str) -> Option<(String, String)> {
    let quote = value
        .chars()
        .next()
        .filter(|quote| matches!(quote, '\'' | '"'))?;
    let quoted = value.strip_prefix(quote)?;
    let name = quoted.strip_prefix(SAME_THEME_PREFIX).unwrap_or(quoted);
    if name.len() <= quote.len_utf8() || name.starts_with('/') {
        return None;
    }
    Some((
        format!("{quote}{name}"),
        format!("{quote}{SAME_THEME_PREFIX}{name}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SIZES: [u32; 2] = [48, 256];

    struct Desktop {
        root: tempfile::TempDir,
        theme: UserTheme,
    }

    impl Desktop {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let theme = UserTheme {
                directory: root.path().join("share/icons/hicolor"),
                installer_copies: None,
            };
            Self { root, theme }
        }

        fn from_an_archive() -> Self {
            let mut desktop = Self::new();
            let copies = desktop.root.path().join("paneflow.app/share/icons/hicolor");
            for theme in [&copies, &desktop.theme.directory] {
                write_installed(theme);
            }
            desktop.theme.installer_copies = Some(copies);
            desktop
        }

        fn pictures(&self, name: &str) -> Vec<Picture> {
            let folder = self.root.path().join("home").join(PICTURE_FOLDER);
            std::fs::create_dir_all(&folder).unwrap();
            SIZES
                .into_iter()
                .map(|size| {
                    let path = folder.join(format!("paneflow-{name}-{size}-0a1b2c3d.png"));
                    std::fs::write(&path, format!("{name} {size}")).unwrap();
                    Picture { size, path }
                })
                .collect()
        }

        fn shown(&self) -> Vec<Option<String>> {
            SIZES
                .into_iter()
                .map(|size| std::fs::read_to_string(icon_path(&self.theme.directory, size)).ok())
                .collect()
        }
    }

    fn write_installed(theme: &Path) {
        for size in SIZES {
            let path = icon_path(theme, size);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("installed {size}")).unwrap();
        }
    }

    fn drawn(name: &str) -> Vec<Option<String>> {
        SIZES
            .into_iter()
            .map(|size| Some(format!("{name} {size}")))
            .collect()
    }

    #[test]
    fn a_chosen_icon_covers_every_size_and_leaves_with_the_installed_one() {
        let desktop = Desktop::new();
        assert!(desktop.theme.show(&desktop.pictures("aurora")).unwrap());
        assert_eq!(desktop.shown(), drawn("aurora"));
        assert!(!desktop.theme.show(&desktop.pictures("aurora")).unwrap());

        assert!(desktop.theme.show(&desktop.pictures("nova")).unwrap());
        assert_eq!(desktop.shown(), drawn("nova"));

        assert!(desktop.theme.show_installed(&SIZES).unwrap());
        assert_eq!(desktop.shown(), [None, None]);
        assert!(!desktop.theme.show_installed(&SIZES).unwrap());
    }

    #[test]
    fn an_archive_install_gets_its_own_icons_back() {
        let desktop = Desktop::from_an_archive();
        assert!(desktop.theme.show(&desktop.pictures("aurora")).unwrap());
        assert_eq!(desktop.shown(), drawn("aurora"));

        assert!(desktop.theme.show_installed(&SIZES).unwrap());
        assert_eq!(desktop.shown(), drawn("installed"));
        assert_eq!(
            std::fs::read_to_string(&desktop.pictures("aurora")[0].path).unwrap(),
            "aurora 48"
        );
    }

    #[test]
    fn an_icon_the_user_placed_is_never_replaced() {
        let desktop = Desktop::new();
        let own = icon_path(&desktop.theme.directory, 256);
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, "mine").unwrap();

        assert!(!desktop.theme.show(&desktop.pictures("aurora")).unwrap());
        assert!(!desktop.theme.show_installed(&SIZES).unwrap());
        assert_eq!(desktop.shown(), [None, Some("mine".to_string())]);
    }

    struct Recorded {
        installed: &'static str,
        value: RefCell<String>,
        written: RefCell<Vec<String>>,
    }

    impl Recorded {
        fn new(installed: &'static str, value: &str) -> Self {
            Self {
                installed,
                value: RefCell::new(value.to_string()),
                written: RefCell::default(),
            }
        }
    }

    impl DesktopSettings for Recorded {
        fn icon_theme(&self) -> io::Result<String> {
            Ok(self.value.borrow().clone())
        }

        fn installed_icon_theme(&self) -> io::Result<String> {
            Ok(self.installed.to_string())
        }

        fn set_icon_theme(&self, value: &str) -> io::Result<()> {
            *self.value.borrow_mut() = value.to_string();
            self.written.borrow_mut().push(value.to_string());
            Ok(())
        }

        fn reset_icon_theme(&self) -> io::Result<()> {
            *self.value.borrow_mut() = self.installed.to_string();
            self.written.borrow_mut().push("reset".to_string());
            Ok(())
        }
    }

    #[test]
    fn a_reload_respells_the_icon_theme_then_puts_the_setting_back() {
        for (before, written) in [
            ("'Adwaita'", ["'./Adwaita'", "reset"]),
            ("'MacTahoe-dark'", ["'./MacTahoe-dark'", "'MacTahoe-dark'"]),
            (
                "'./MacTahoe-dark'",
                ["'./MacTahoe-dark'", "'MacTahoe-dark'"],
            ),
            ("\"It's\"", ["\"./It's\"", "\"It's\""]),
        ] {
            let settings = Recorded::new("'Adwaita'", before);
            reload_after(&settings, || {}).unwrap();
            assert_eq!(*settings.written.borrow(), written);
            assert_eq!(*settings.value.borrow(), before.replace("./", ""));
        }
    }

    #[test]
    fn a_reload_keeps_a_theme_picked_meanwhile_and_skips_an_empty_one() {
        let settings = Recorded::new("'Adwaita'", "'Papirus'");
        reload_after(&settings, || {
            *settings.value.borrow_mut() = "'Yaru'".to_string();
        })
        .unwrap();
        assert_eq!(*settings.value.borrow(), "'Yaru'");

        for unusable in ["''", "", "'/opt/icons'"] {
            let settings = Recorded::new("'Adwaita'", unusable);
            reload_after(&settings, || {}).unwrap();
            assert!(settings.written.borrow().is_empty(), "{unusable}");
        }
    }

    #[test]
    fn gnome_is_recognized_among_the_listed_desktops() {
        for (listed, gnome) in [
            ("GNOME", true),
            ("ubuntu:GNOME", true),
            ("KDE", false),
            ("", false),
        ] {
            assert_eq!(is_gnome(Some(OsStr::new(listed))), gnome, "{listed}");
        }
        assert!(!is_gnome(None));
    }
}
