use std::path::{Path, PathBuf};

use super::*;
use crate::fixture::link_directory;
use crate::hardening::{Moment, read_sandboxed_folders_from, while_a_live_pane};

struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        let bench = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["home", "project/src", "outside"] {
            std::fs::create_dir_all(bench.at(folder)).unwrap();
        }
        for file in ["project/src/a.txt", "outside/a.txt"] {
            std::fs::write(bench.at(file), "old\n").unwrap();
        }
        read_sandboxed_folders_from(&bench.at("home"));
        paneflow_home::record_sandboxed_folder(&bench.at("home"), &bench.at("project")).unwrap();
        bench
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.at(name)).unwrap()
    }

    fn assert_outside_is_untouched(&self) {
        assert_eq!(self.read("outside/a.txt"), "old\n");
        assert_eq!(files_of(&self.at("outside")), ["a.txt"]);
    }
}

fn files_of(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn link_file(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(target, link).unwrap();
}

fn swap_for_a_link_out(bench: &Bench, moment: Moment) -> impl Fn(Moment) + 'static {
    let (folder, aside) = (bench.at("project/src"), bench.at("project/aside"));
    let outside = bench.at("outside");
    move |now| {
        if now == moment {
            std::fs::rename(&folder, &aside).unwrap();
            link_directory(&outside, &folder);
        }
    }
}

#[test]
fn a_file_in_a_restricted_folder_is_replaced_and_nothing_is_left_beside_it() {
    let bench = Bench::new();

    write_file(&bench.at("project/src/a.txt"), b"new\n").unwrap();
    write_file(&bench.at("project/src/b.txt"), b"made\n").unwrap();

    assert_eq!(bench.read("project/src/a.txt"), "new\n");
    assert_eq!(bench.read("project/src/b.txt"), "made\n");
    assert_eq!(files_of(&bench.at("project/src")), ["a.txt", "b.txt"]);
}

#[test]
fn a_write_that_is_not_committed_leaves_the_file_alone() {
    let bench = Bench::new();

    drop(stage_write(&bench.at("project/src/a.txt"), b"new\n").unwrap());

    assert_eq!(bench.read("project/src/a.txt"), "old\n");
    assert_eq!(files_of(&bench.at("project/src")), ["a.txt"]);
}

#[test]
fn a_link_that_stays_in_the_restricted_folder_is_written_through_and_kept() {
    let bench = Bench::new();
    let (folder, file) = (bench.at("project/folder"), bench.at("project/file.txt"));
    link_directory(&bench.at("project/src"), &folder);
    link_file(&bench.at("project/src/a.txt"), &file);

    for (path, text) in [(folder.join("a.txt"), "one\n"), (file.clone(), "two\n")] {
        write_file(&path, text.as_bytes()).unwrap();
        assert_eq!(bench.read("project/src/a.txt"), text);
    }

    for link in [folder, file] {
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    }
}

#[test]
fn a_link_to_a_missing_file_is_refused_and_kept() {
    let bench = Bench::new();
    let link = bench.at("project/link.txt");
    link_file(&bench.at("project/missing.txt"), &link);

    let refused = write_file(&link, b"new\n").unwrap_err();

    assert!(matches!(refused, Refusal::Io(error) if error.kind() == io::ErrorKind::NotFound));
    assert!(!bench.at("project/missing.txt").exists());
}

#[test]
fn a_trusted_folder_follows_its_links_again() {
    let bench = Bench::new();
    let link = bench.at("project/out");
    link_directory(&bench.at("outside"), &link);
    let refused = write_file(&link.join("a.txt"), b"new\n").unwrap_err();
    assert!(
        refused.to_string().contains("trust the folder"),
        "{refused}"
    );
    bench.assert_outside_is_untouched();

    paneflow_home::trust_sandboxed_folder(&bench.at("home"), &bench.at("project")).unwrap();

    write_file(&link.join("a.txt"), b"new\n").unwrap();
    assert_eq!(bench.read("outside/a.txt"), "new\n");
}

#[test]
fn a_list_paneflow_cannot_read_stops_only_the_paths_that_cross_a_link() {
    let bench = Bench::new();
    let link = bench.at("project/out");
    link_directory(&bench.at("outside"), &link);
    let list = paneflow_home::sandboxed_folders_path_in(&bench.at("home"));
    std::fs::write(list, [0xff]).unwrap();

    let refused = write_file(&link.join("a.txt"), b"new\n").unwrap_err();

    assert!(
        refused.to_string().contains("Restore that file"),
        "{refused}"
    );
    bench.assert_outside_is_untouched();
    let plain = bench.at("project/src/a.txt").canonicalize().unwrap();
    write_file(&plain, b"new\n").unwrap();
    assert_eq!(bench.read("project/src/a.txt"), "new\n");
}

#[test]
fn a_folder_swapped_for_a_link_after_the_check_is_not_written_through() {
    let bench = Bench::new();
    let swap = swap_for_a_link_out(&bench, Moment::BeforeTheFolderIsOpened);

    let written = while_a_live_pane(swap, || {
        write_file(&bench.at("project/src/a.txt"), b"new\n")
    });

    let refused = written.unwrap_err().to_string();
    assert!(
        refused.contains("changed while Paneflow checked"),
        "{refused}"
    );
    bench.assert_outside_is_untouched();
    assert_eq!(bench.read("project/aside/a.txt"), "old\n");
}

#[test]
fn a_folder_swapped_for_a_link_during_the_write_keeps_the_write_with_the_folder() {
    let bench = Bench::new();
    let swap = swap_for_a_link_out(&bench, Moment::BeforeTheFileIsWritten);

    let written = while_a_live_pane(swap, || {
        write_file(&bench.at("project/src/a.txt"), b"new\n")
    });

    bench.assert_outside_is_untouched();
    let kept = bench.read("project/aside/a.txt");
    assert_eq!(kept, if written.is_ok() { "new\n" } else { "old\n" });
}

#[test]
fn a_file_swapped_for_a_link_during_the_write_is_not_written_through() {
    let bench = Bench::new();
    let (file, outside) = (bench.at("project/src/a.txt"), bench.at("outside/a.txt"));
    let swapped = file.clone();
    let swap = move |now| {
        if now == Moment::BeforeTheFileIsWritten {
            std::fs::remove_file(&swapped).unwrap();
            link_file(&outside, &swapped);
        }
    };

    let written = while_a_live_pane(swap, || write_file(&file, b"new\n"));

    assert!(written.is_err());
    bench.assert_outside_is_untouched();
}

#[test]
fn a_canceled_clone_is_deleted_only_where_it_was_made() {
    let bench = Bench::new();
    let clone = bench.at("project/clone");
    std::fs::create_dir_all(clone.join(".git")).unwrap();
    delete_canceled_clone(&clone).unwrap();
    delete_canceled_clone(&clone).unwrap();
    assert!(!clone.exists());

    std::fs::create_dir_all(bench.at("outside/clone/kept")).unwrap();
    link_directory(&bench.at("outside"), &bench.at("project/out"));
    let refused = delete_canceled_clone(&bench.at("project/out/clone")).unwrap_err();

    assert!(refused.contains("leads out of"), "{refused}");
    assert!(bench.at("outside/clone/kept").exists());
}

#[cfg(unix)]
#[test]
fn a_file_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt as _;
    let bench = Bench::new();
    let file = bench.at("project/src/a.txt");
    for mode in [0o755, 0o444] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        write_file(&file, b"new\n").unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, mode);
    }
}

#[cfg(windows)]
#[test]
fn a_read_only_file_is_refused_and_untouched() {
    let bench = Bench::new();
    let file = bench.at("project/src/a.txt");
    let read_only = |read_only| {
        let mut permissions = file.metadata().unwrap().permissions();
        permissions.set_readonly(read_only);
        std::fs::set_permissions(&file, permissions).unwrap();
    };
    read_only(true);

    let refused = write_file(&file, b"new\n").unwrap_err();

    assert!(
        matches!(refused, Refusal::Io(error) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(bench.read("project/src/a.txt"), "old\n");
    read_only(false);
}
