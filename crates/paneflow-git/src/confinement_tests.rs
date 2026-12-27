use std::path::{Path, PathBuf};

use super::*;
use crate::access_rights::Hidden;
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
fn a_link_hidden_by_its_access_rights_is_neither_followed_nor_taken_for_a_folder() {
    let bench = Bench::new();
    let link = bench.at("project/hidden/link");
    std::fs::create_dir(bench.at("project/hidden")).unwrap();
    std::fs::create_dir(bench.at("outside/clone")).unwrap();
    link_directory(&bench.at("outside"), &link);
    let hidden = Hidden::link(&link);

    let written = [
        write_file(&link.join("a.txt"), b"new\n"),
        write_file(&link.join("made/a.txt"), b"new\n"),
        copy_file(&bench.at("project/src/a.txt"), &link.join("b.txt")),
    ];
    let deleted = delete_canceled_clone(&link.join("clone"));
    let checked = refuse_a_way_out(&link.join("a.txt"));

    assert_eq!(files_of(&bench.at("outside")), ["a.txt", "clone"]);
    assert_eq!(bench.read("outside/a.txt"), "old\n");
    let refusals = written
        .map(|written| written.unwrap_err().to_string())
        .into_iter()
        .chain([deleted.unwrap_err(), checked.unwrap_err()]);
    for refused in refusals {
        assert!(refused.contains("cannot check"), "{refused}");
    }
    drop(hidden);
    let refused = refuse_a_way_out(&link).unwrap_err();
    assert!(refused.contains("leads out"), "{refused}");
}

#[test]
fn a_folder_swapped_for_a_link_after_the_check_receives_no_new_folder() {
    let bench = Bench::new();
    let swap = swap_for_a_link_out(&bench, Moment::BeforeTheFolderIsOpened);
    let swapped = std::cell::Cell::new(false);
    let swap_once = move |now| {
        if now == Moment::BeforeTheFolderIsOpened && !swapped.replace(true) {
            swap(now);
        }
    };

    let written = while_a_live_pane(swap_once, || {
        write_file(&bench.at("project/src/made/deep/a.txt"), b"new\n")
    });

    bench.assert_outside_is_untouched();
    assert!(written.is_err());
}

#[test]
fn a_missing_folder_is_made_in_a_restricted_folder() {
    let bench = Bench::new();

    write_file(&bench.at("project/made/deep/a.txt"), b"new\n").unwrap();

    assert_eq!(bench.read("project/made/deep/a.txt"), "new\n");
}

#[test]
fn a_missing_folder_wanted_by_several_writers_at_once_is_made_for_all() {
    const AT_ONCE: usize = 8;
    let bench = Bench::new();
    let project = bench.at("project").canonicalize().unwrap();
    let together = std::sync::Barrier::new(AT_ONCE);

    let refused: Vec<String> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..AT_ONCE)
            .map(|_| {
                scope.spawn(|| {
                    (0..50)
                        .filter_map(|round| {
                            together.wait();
                            make_folder(&project.join(format!("{round}/deep/deeper"))).err()
                        })
                        .map(|refusal| refusal.to_string())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        writers
            .into_iter()
            .flat_map(|writer| writer.join().unwrap())
            .collect()
    });
    assert_eq!(refused, Vec::<String>::new());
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

const KEEP_WRITING: &str = "PANEFLOW_TEST_KEEP_WRITING_IN";

const VERSION_LENGTH: usize = 4 * 1024 * 1024;

#[test]
fn a_save_another_test_kills() {
    let Some(dir) = std::env::var_os(KEEP_WRITING).map(PathBuf::from) else {
        return;
    };
    read_sandboxed_folders_from(&dir.join("home"));
    for version in b"ab".iter().copied().cycle() {
        for folder in ["project/src", "outside"] {
            let file = dir.join(folder).join("a.txt");
            write_file(&file, &vec![version; VERSION_LENGTH]).unwrap();
        }
    }
}

fn temporaries_in(folder: &Path) -> Vec<String> {
    let is_temporary = |name: &String| paneflow_home::writer_of_a_temporary(name).is_some();
    files_of(folder).into_iter().filter(is_temporary).collect()
}

fn kill_a_save_in(bench: &Bench, folder: &str) -> Vec<String> {
    let mut writer = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "confinement::tests::a_save_another_test_kills"])
        .env(KEEP_WRITING, bench.dir.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let is_saved = |name: &str| {
        let length = bench.at(name).metadata().map_or(0, |found| found.len());
        length == VERSION_LENGTH as u64
    };
    while !(is_saved("project/src/a.txt")
        && is_saved("outside/a.txt")
        && !temporaries_in(&bench.at(folder)).is_empty())
    {
        assert!(writer.try_wait().unwrap().is_none());
        assert!(std::time::Instant::now() < deadline);
    }
    writer.kill().unwrap();
    writer.wait().unwrap();
    let left = temporaries_in(&bench.at(folder));
    for name in &left {
        let written_by = paneflow_home::writer_of_a_temporary(name);
        assert_eq!(written_by, Some(writer.id()), "{name}");
        assert!(name.starts_with(".a.txt."), "{name}");
    }
    left
}

#[test]
fn a_save_killed_on_the_way_leaves_a_whole_file_and_a_temporary_named_after_it() {
    for folder in ["project/src", "outside"] {
        let mut kills_during_a_save = 0;
        for _ in 0..100 {
            let bench = Bench::new();
            let left = kill_a_save_in(&bench, folder);
            for file in ["project/src/a.txt", "outside/a.txt"] {
                let saved = std::fs::read(bench.at(file)).unwrap();
                assert_eq!(saved.len(), VERSION_LENGTH, "{file}");
                assert!(saved.iter().all(|byte| *byte == saved[0]), "{file}");
            }
            write_file(&bench.at(folder).join("a.txt"), b"after\n").unwrap();
            assert_eq!(bench.read(&format!("{folder}/a.txt")), "after\n");
            kills_during_a_save += left.len();
            if kills_during_a_save >= 3 {
                break;
            }
        }
        assert!(kills_during_a_save >= 3, "{folder}");
    }
}

#[cfg(windows)]
#[test]
fn a_replaced_file_gets_the_access_rights_it_gets_in_an_ordinary_folder() {
    use crate::access_rights::{give, rights_of};
    let bench = Bench::new();
    let mut rights = Vec::new();
    for folder in ["project/src", "outside"] {
        let file = bench.at(folder).join("a.txt");
        give(&bench.at(folder), "D:P(A;OICI;FA;;;WD)(A;OICI;GR;;;BG)").unwrap();
        give(&file, "D:P(A;;FA;;;WD)(A;;GR;;;AN)").unwrap();
        let before = rights_of(&file).unwrap();

        write_file(&file, b"new\n").unwrap();

        let after = rights_of(&file).unwrap();
        assert_ne!(after, before);
        rights.push(after);
    }
    assert_eq!(rights[0], rights[1]);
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
