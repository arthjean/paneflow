use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

const MAX_SYMLINKS: usize = 32;

pub(crate) fn launch_path(procargs2: &[u8]) -> Option<PathBuf> {
    let path = procargs2.get(4..)?.split(|byte| *byte == 0).next()?;
    (!path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

pub(crate) fn launched_link(
    image: PathBuf,
    launch_path: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    let Some(metadata) = image
        .symlink_metadata()
        .ok()
        .filter(|metadata| metadata.nlink() > 1)
    else {
        return image;
    };
    let is_image = |candidate: &PathBuf| {
        candidate
            .symlink_metadata()
            .is_ok_and(|other| (other.dev(), other.ino()) == (metadata.dev(), metadata.ino()))
    };
    let Some(launched) = launch_path() else {
        return image;
    };
    let beside_image = launched.file_name().map(|name| image.with_file_name(name));
    [follow_symlinks(&launched), beside_image]
        .into_iter()
        .flatten()
        .find(is_image)
        .unwrap_or(image)
}

fn follow_symlinks(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut path = path.to_path_buf();
    for _ in 0..MAX_SYMLINKS {
        let dir = path.parent()?.canonicalize().ok()?;
        let entry = dir.join(path.file_name()?);
        match entry.read_link() {
            Ok(target) => path = dir.join(target),
            Err(_) => return Some(entry),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Links {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        image: PathBuf,
        shim: PathBuf,
    }

    fn links() -> Links {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let shim = bin.join("paneflow-shim");
        let image = bin.join("agy");
        std::fs::write(&shim, b"program").unwrap();
        std::fs::hard_link(&shim, &image).unwrap();
        Links {
            _scratch: scratch,
            root,
            image,
            shim,
        }
    }

    fn named(image: &Path, launched: impl Into<PathBuf>) -> PathBuf {
        launched_link(image.to_path_buf(), || Some(launched.into()))
    }

    #[test]
    fn the_launch_path_opens_a_procargs2_buffer() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(b"/opt/bin/paneflow-shim\0\0\0paneflow-shim\0argv-dump\0");
        assert_eq!(
            launch_path(&buffer),
            Some(PathBuf::from("/opt/bin/paneflow-shim"))
        );
        assert_eq!(launch_path(&[1, 0, 0, 0, 0]), None);
        assert_eq!(launch_path(&[1, 0]), None);
    }

    #[test]
    fn a_program_with_several_links_is_named_by_the_one_that_was_launched() {
        let links = links();
        assert_eq!(named(&links.image, &links.shim), links.shim);
        assert_eq!(named(&links.image, &links.image), links.image);
        assert_eq!(named(&links.image, "./paneflow-shim"), links.shim);

        let elsewhere = links.root.join("claude");
        std::fs::hard_link(&links.shim, &elsewhere).unwrap();
        assert_eq!(named(&links.image, &elsewhere), elsewhere);
    }

    #[test]
    fn a_launch_through_symlinks_names_the_link_they_lead_to() {
        let links = links();
        let directory = links.root.join("current");
        std::os::unix::fs::symlink("bin", &directory).unwrap();
        assert_eq!(
            named(&links.image, directory.join("paneflow-shim")),
            links.shim
        );
        let alias = links.root.join("alias");
        std::os::unix::fs::symlink("current/paneflow-shim", &alias).unwrap();
        assert_eq!(named(&links.image, &alias), links.shim);
        let cycle = links.root.join("cycle");
        std::os::unix::fs::symlink("cycle", &cycle).unwrap();
        assert_eq!(named(&links.image, &cycle), links.image);
    }

    #[test]
    fn a_launch_path_that_leads_to_another_file_never_replaces_the_image() {
        let links = links();
        let other = links.root.join("bin/claude");
        std::fs::write(&other, b"program").unwrap();
        for launched in [other, links.root.join("missing"), PathBuf::from("/")] {
            assert_eq!(named(&links.image, launched), links.image);
        }
        assert_eq!(launched_link(links.image.clone(), || None), links.image);
    }

    #[test]
    fn a_program_with_a_single_link_needs_no_launch_path() {
        let links = links();
        std::fs::remove_file(&links.shim).unwrap();
        let kept = launched_link(links.image.clone(), || unreachable!());
        assert_eq!(kept, links.image);
    }
}
