use super::*;
use crate::fixture;

#[test]
fn only_a_missing_pointer_is_taken_for_none() {
    let dir = tempfile::tempdir().unwrap();
    let pointer = dir.path().join("pointer");
    assert_eq!(read(&pointer).unwrap(), None);

    std::fs::write(&pointer, "../kept\n").unwrap();
    assert_eq!(read(&pointer).unwrap().as_deref(), Some("../kept\n"));
    std::fs::write(&pointer, b"\xff").unwrap();
    read(&pointer).unwrap_err();
    std::fs::write(&pointer, vec![b'a'; 64 * 1024 + 1]).unwrap();
    read(&pointer).unwrap_err();
    std::fs::remove_file(&pointer).unwrap();
    std::fs::create_dir(&pointer).unwrap();
    read(&pointer).unwrap_err();
}

#[test]
fn only_a_plain_local_drive_is_not_a_share() {
    for share in [
        "//host/share",
        r"\\host\share",
        "//?/UNC/host/share",
        "//./UNC/host/share",
        "//./C:/../UNC/host/share",
        "//?/C:/../UNC/host/share",
        "//?/C:/x/.. /../UNC/host/share",
        "//./C:x",
        "//./pipe/name",
        "//?/GLOBALROOT/Device/Mup/host/share",
        r"\??\UNC\host\share",
    ] {
        assert!(names_a_share(share), "{share}");
    }
    for local in ["C:/x", "../x", "/x", r"\\?\C:\x\.git", "//./C:/x", "//?/C:"] {
        assert!(!names_a_share(local), "{local}");
    }
}

#[cfg(unix)]
#[test]
fn a_named_pipe_planted_as_a_pointer_never_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join(".git");
    let mut make = std::process::Command::new("mkfifo");
    assert!(make.arg(&pipe).status().unwrap().success());

    read(&pipe).unwrap_err();
    assert_eq!(crate::worktree::worktree_git_dir(dir.path()), None);
    let mut make = std::process::Command::new("mkfifo");
    let include = dir.path().join(crate::worktree::INCLUDE_FILE);
    assert!(make.arg(&include).status().unwrap().success());
    crate::worktree::copy_include_files(dir.path(), &dir.path().join("copy"));
}

#[test]
fn alternates_that_name_each_other_are_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    crate::hardening::read_sandboxed_folders_from(&home);
    let repo = dir.path().join("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    paneflow_home::record_sandboxed_folder(&home, &repo).unwrap();
    let alternates = "\n../objects\n./.\n\n# note\n".repeat(200);
    std::fs::write(repo.join(".git/objects/info/alternates"), alternates).unwrap();

    crate::hardening::accepted_in(&repo).unwrap().unwrap();
}

#[cfg(windows)]
#[test]
fn a_link_to_a_share_is_never_followed_to_decide_where_it_leads() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    crate::hardening::read_sandboxed_folders_from(&home);
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let link = folder.join("link");
    std::os::windows::fs::symlink_dir(r"\\127.0.0.1\none", &link).unwrap();
    let inside = link.join("inside");
    refuse_a_way_to_a_share(&inside).unwrap();

    paneflow_home::record_sandboxed_folder(&home, &folder).unwrap();

    let refused = refuse_a_way_to_a_share(&inside).unwrap_err();
    assert!(refused.contains("another computer"), "{refused}");
    let mut held = crate::saved_files::Inside::of(&folder, &[], true).unwrap();
    assert!(!held.holds(b"link/inside/a.txt").unwrap());
    assert!(crate::submodules::leads_out_of(&folder, &inside));
    let way = crate::work_tree::Way::to(&inside);
    assert_eq!(way.real, Path::new(r"\\127.0.0.1\none\inside"));
}

#[cfg(windows)]
#[test]
fn a_file_of_a_share_named_as_the_null_device_is_on_that_share() {
    for (path, is_shared) in [
        ("//server/share/nul", true),
        (r"\\?\UNC\server\share\NUL", true),
        ("nul", false),
        ("/dev/null", false),
        (r"\\.\NUL", false),
        (r"C:\folder\nul", false),
    ] {
        assert_eq!(is_on_a_share(Path::new(path)), is_shared, "{path}");
    }
}
