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
pub(crate) fn delete_folder(folder: &Path, last: Option<&OsStr>) -> io::Result<()> {
    match paneflow_home::held::Folder::to_delete_at(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        opened => opened?.delete_with_what_it_holds(last),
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

    #[cfg(windows)]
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
