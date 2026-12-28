use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::command::{GitProfile, git};
use crate::pointers;
use crate::snapshot::private_scratch_folder;
use crate::worktree::ADD_DEADLINE;

const TABLES: &str = "reftable";

const LISTING_CAP: u64 = 512 * 1024 * 1024;

const BRANCHES: &str = "refs/heads/";

pub(crate) struct ReferenceTables<'a> {
    folder: PathBuf,
    objects: &'a Path,
}

impl Drop for ReferenceTables<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl<'a> ReferenceTables<'a> {
    pub(crate) fn are_in(git_dir: &Path) -> Result<bool, String> {
        pointers::is_there(&git_dir.join(TABLES))
    }

    pub(crate) fn copied_from(
        git_dir: &Path,
        objects: &'a Path,
        object_format: &str,
    ) -> Result<Self, String> {
        let cannot_copy = |error: std::io::Error| {
            format!("Paneflow cannot copy the reflogs of this worktree: {error}")
        };
        let folder = private_scratch_folder("reflogs").map_err(cannot_copy)?;
        let copy = Self { folder, objects };
        let tables = copy.folder.join(TABLES);
        for made in [
            &tables,
            &copy.folder.join("refs"),
            &copy.folder.join("objects"),
        ] {
            std::fs::create_dir(made).map_err(cannot_copy)?;
        }
        let settings = format!(
            "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\trefstorage = \
             reftable\n\tobjectformat = {object_format}\n"
        );
        let write = |name: &str, content: &str| {
            std::fs::write(copy.folder.join(name), content).map_err(cannot_copy)
        };
        write("config", &settings)?;
        write("HEAD", "ref: refs/heads/.invalid\n")?;
        for table in pointers::folder_entries(&git_dir.join(TABLES))? {
            let Some(name) = table.file_name() else {
                continue;
            };
            if table.extension().is_some_and(|kind| kind == "lock") {
                continue;
            }
            let content = pointers::read_bytes_up_to(LISTING_CAP, &table)?
                .ok_or("the reflogs changed while Paneflow read them")?;
            std::fs::write(tables.join(name), content).map_err(cannot_copy)?;
        }
        Ok(copy)
    }

    pub(crate) fn commits_in_reflogs(&self) -> Result<BTreeSet<String>, String> {
        self.reflogs()?;
        let list = ["rev-list", "--no-walk", "--reflog", "--stdin"];
        let listed = self.answer(&list, String::new())?;
        Ok(listed.lines().map(str::to_string).collect())
    }

    pub(crate) fn commits_in_reflogs_of_branches(&self) -> Result<BTreeSet<String>, String> {
        let everything = self.commits_in_reflogs()?;
        let Some(any) = everything.first() else {
            return Ok(everything);
        };
        let reflogs = self.reflogs()?;
        let others = || reflogs.lines().filter(|name| !name.starts_with(BRANCHES));
        let no_longer_symbolic = others().map(|name| format!("update {name} {any}\n"));
        let forgotten = others().map(|name| format!("delete {name}\n"));
        let change = ["update-ref", "--no-deref", "--stdin"];
        self.answer(&change, no_longer_symbolic.collect())?;
        self.answer(&change, forgotten.collect())?;
        if let Some(left) = self
            .reflogs()?
            .lines()
            .find(|name| !name.starts_with(BRANCHES))
        {
            return Err(format!("Paneflow cannot set the reflog of {left} apart"));
        }
        self.commits_in_reflogs()
    }

    fn reflogs(&self) -> Result<String, String> {
        self.answer(&["reflog", "list"], String::new())
    }

    fn answer(&self, args: &[&str], stdin: String) -> Result<String, String> {
        let what = format!("git {} of a copy of the reflogs", args[0]);
        let mut command = git(GitProfile::UserAction, args);
        command
            .current_dir(&self.folder)
            .env("GIT_DIR", &self.folder)
            .env("GIT_OBJECT_DIRECTORY", self.objects);
        let (out, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
            command,
            stdin.into_bytes(),
            ADD_DEADLINE,
            LISTING_CAP,
        )
        .map_err(|error| error.of(&what))?;
        if !out.status.success() {
            return Err(format!(
                "{what} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        if truncated {
            return Err(format!("{what} listed too much"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}
