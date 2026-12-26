use std::path::{Path, PathBuf};

use super::WatchedShare;

pub struct LinkToAShare {
    pub share: WatchedShare,
    folder: tempfile::TempDir,
}

impl LinkToAShare {
    pub fn planted() -> Self {
        let share = WatchedShare::open();
        assert!(
            share.this_computer_serves_it(),
            "this computer does not serve its own shares"
        );
        let away_from_file_indexers = std::env::var_os("ProgramData").unwrap();
        let folder = tempfile::Builder::new()
            .prefix("paneflow-share-")
            .tempdir_in(away_from_file_indexers)
            .unwrap();
        Self { share, folder }
    }

    pub fn folder(&self) -> &Path {
        self.folder.path()
    }

    pub fn at(&self, name: &str) -> PathBuf {
        let link = self.folder.path().join(name);
        let _ = std::fs::remove_file(&link);
        std::os::windows::fs::symlink_file(self.share.path().replace('/', r"\"), &link)
            .unwrap_or_else(|error| panic!("turn on Developer Mode to make links: {error}"));
        link
    }
}
