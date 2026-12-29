use std::path::{Path, PathBuf};
pub(crate) const MOST_LINKS: usize = 64;

#[cfg(windows)]
const NETWORK_DEVICES: &[&str] = &[
    r"\Device\Mup",
    r"\Device\LanmanRedirector",
    r"\Device\WebDavRedirector",
];

pub(crate) fn where_it_leads(path: &Path) -> PathBuf {
    let mut way = without_substituted_drives(absolute(path));
    for _ in 0..MOST_LINKS {
        let Some((link, target, below)) = first_readable_link_in(&way) else {
            break;
        };
        let target = link.parent().unwrap_or(&link).join(target);
        way = without_substituted_drives(target.join(below));
    }
    way
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(not(windows))]
pub(crate) fn without_substituted_drives(path: PathBuf) -> PathBuf {
    path
}

#[cfg(not(windows))]
pub(crate) fn is_on_a_network_drive(_: &Path) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn is_on_a_network_drive(path: &Path) -> bool {
    let path = without_substituted_drives(path.to_path_buf());
    let starts_on_a_share =
        path.to_string_lossy().starts_with(r"\\") && drive_letter_of(&path).is_none();
    starts_on_a_share
        || device_behind_the_drive_of(&path).is_some_and(|device| {
            NETWORK_DEVICES
                .iter()
                .any(|network| device.starts_with(network))
        })
}

#[cfg(windows)]
pub(crate) fn without_substituted_drives(mut path: PathBuf) -> PathBuf {
    for _ in 0..MOST_LINKS {
        match behind_its_substituted_drive(&path) {
            Some(behind) => path = behind,
            None => break,
        }
    }
    path
}

#[cfg(windows)]
fn behind_its_substituted_drive(path: &Path) -> Option<PathBuf> {
    let target = device_behind_the_drive_of(path)?;
    let folder = target.strip_prefix(r"\??\")?;
    let folder = match folder.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}\"),
        None => format!(r"{folder}\"),
    };
    let mut components = path.components();
    components.next();
    let below = components.as_path();
    Some(PathBuf::from(folder).join(below.strip_prefix(r"\").unwrap_or(below)))
}

#[cfg(windows)]
fn drive_letter_of(path: &Path) -> Option<u8> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(windows)]
fn device_behind_the_drive_of(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

    const LONGEST_TARGET: u32 = 32 * 1024;
    let drive = [drive_letter_of(path)?.into(), b':'.into(), 0];
    let mut target = vec![0_u16; LONGEST_TARGET as usize];
    let length = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), LONGEST_TARGET) };
    let target = target[..length as usize].split(|unit| *unit == 0).next()?;
    String::from_utf16(target).ok()
}

pub(crate) fn first_readable_link_in(path: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let mut components = path.components();
    let mut at = PathBuf::new();
    while let Some(component) = components.next() {
        if component == std::path::Component::ParentDir {
            at.pop();
            continue;
        }
        at.push(component);
        if matches!(component, std::path::Component::Prefix(_)) {
            continue;
        }
        let is_a_link = at.symlink_metadata().is_ok_and(|found| found.is_symlink());
        if is_a_link && let Ok(target) = std::fs::read_link(&at) {
            return Some((at, target, components.as_path().to_path_buf()));
        }
    }
    None
}

pub(crate) fn shown(path: &Path) -> String {
    crate::repo::strip_verbatim_prefix(path.to_path_buf())
        .display()
        .to_string()
}

pub(crate) fn readable(name: &str) -> String {
    name.replace(char::is_control, "\u{fffd}")
}

pub(crate) fn is_a_plain_name(name: &str) -> bool {
    name.split('/').all(is_a_plain_component)
}

#[cfg(not(windows))]
fn is_a_plain_component(component: &str) -> bool {
    !matches!(component, "" | "." | "..")
}

#[cfg(windows)]
fn is_a_plain_component(component: &str) -> bool {
    !component.is_empty()
        && !component.ends_with(['.', ' '])
        && !component.contains(|c: char| {
            c.is_ascii_control() || r#"<>:"|?*\"#.contains(c) || c == '\u{fffd}'
        })
}
