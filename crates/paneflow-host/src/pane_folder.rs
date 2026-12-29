use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderThere(String);

impl FolderThere {
    pub(crate) fn named(name: String) -> Self {
        Self(name)
    }

    pub fn existing_here(&self) -> Option<std::path::PathBuf> {
        crate::local_folder::existing(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneFolder {
    cwd: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    on_another_host: bool,
}

impl PaneFolder {
    pub(crate) fn of_this_host(cwd: String) -> Self {
        Self {
            cwd,
            on_another_host: false,
        }
    }

    pub(crate) fn of_another_host(folder: Option<&FolderThere>) -> Self {
        Self {
            cwd: folder.map_or_else(String::new, |folder| folder.0.clone()),
            on_another_host: true,
        }
    }

    pub fn here(&self) -> Option<&str> {
        (!self.on_another_host).then_some(self.cwd.as_str())
    }

    pub fn shown(&self) -> &str {
        &self.cwd
    }

    pub fn into_shown(self) -> String {
        self.cwd
    }
}
