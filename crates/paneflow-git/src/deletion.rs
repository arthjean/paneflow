use std::{ffi::OsStr, io, path::Path};

use paneflow_home::{
    FolderIdentity,
    held::{Folder, InUse},
};

pub(crate) fn delete_folder(folder: &Path, last: Option<&OsStr>) -> io::Result<()> {
    Folder::delete_whole_at(folder, last)
}

pub(crate) fn delete_known_folder(
    folder: &Path,
    last: Option<&OsStr>,
    known: &FolderIdentity,
) -> io::Result<()> {
    Folder::delete_whole_known(folder, last, known)
}

#[derive(Debug)]
pub(crate) struct NotRemoved {
    pub(crate) why: String,
    pub(crate) in_use: Option<InUse>,
}

impl From<String> for NotRemoved {
    fn from(why: String) -> Self {
        Self { why, in_use: None }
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
        paneflow_home::links::link_directory(&target, &folder.join("0/link")).unwrap();

        delete_folder(&folder, None).unwrap();

        assert!(!folder.exists());
        assert!(outside.join("kept").exists());
        delete_folder(&folder, None).unwrap();
    }

    #[test]
    fn a_folder_reached_through_a_link_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let outside = real.join("outside");
        std::fs::create_dir_all(outside.join("named")).unwrap();
        let target = crate::repo::strip_verbatim_prefix(outside.clone());
        paneflow_home::links::link_directory(&target, &real.join("link")).unwrap();

        for folder in [real.join("link"), real.join("link/named")] {
            let error = delete_folder(&folder, None).unwrap_err().to_string();
            assert!(error.contains("leads to another folder"), "{error}");
        }

        assert!(outside.join("named").exists());
    }
}
