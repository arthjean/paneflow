use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const PREFIX: &str = "installed-";

pub fn as_paneflow(built: &Path) -> PathBuf {
    let server = built.with_file_name(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = root.join(format!("{PREFIX}{}-{}", stamp(built), stamp(&server)));
    let installed = dir.join(paneflow_host::genuine::WINDOW_EXECUTABLE_FILE_NAME);
    if installed.is_file() {
        return installed;
    }
    remove_other_installations(root, &dir);
    let staging = tempfile::tempdir_in(root).expect("a staging directory");
    std::fs::copy(built, staging.path().join(installed.file_name().unwrap()))
        .expect("the executable under its installed name");
    std::fs::copy(&server, staging.path().join(server.file_name().unwrap()))
        .expect("the server beside it");
    let staging = staging.keep();
    if let Err(error) = std::fs::rename(&staging, &dir) {
        let _ = std::fs::remove_dir_all(&staging);
        assert!(
            installed.is_file(),
            "cannot install {}: {error}",
            dir.display()
        );
    }
    installed
}

fn stamp(executable: &Path) -> String {
    let metadata = std::fs::metadata(executable)
        .unwrap_or_else(|error| panic!("{} is not built: {error}", executable.display()));
    let modified = metadata
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap();
    format!("{:x}-{:x}", metadata.len(), modified.as_nanos())
}

fn remove_other_installations(root: &Path, current: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.path() != current && entry.file_name().to_string_lossy().starts_with(PREFIX) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
