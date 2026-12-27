use super::*;

fn tracked<'a>(root: &'a Path, paths: &[&str]) -> TrackedNames<'a> {
    let paths = paths.iter().map(|path| path.as_bytes().to_vec());
    TrackedNames::of(root, paths.collect())
}

fn root_with(folders: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for folder in folders {
        std::fs::create_dir_all(root.path().join(folder)).unwrap();
    }
    root
}

#[test]
fn a_folder_the_disk_opens_under_a_tracked_name_is_entered() {
    const LONG: &str = "a long folder";
    const COMPOSED: &str = "\u{e9}t\u{e9} \u{3c3}";
    let root = root_with(&[LONG, COMPOSED]);
    let mut opened = 0;
    for (folder, spelled) in [
        (LONG, "A Long Folder"),
        (LONG, "ALONGF~1"),
        (LONG, "alongf~1"),
        (LONG, "a long folder."),
        (LONG, "a long folder. ."),
        (LONG, "a long folder::$INDEX_ALLOCATION"),
        (LONG, "a long \u{17f}older"),
        (COMPOSED, "\u{c9}t\u{c9} \u{3a3}"),
        (COMPOSED, "\u{c9}T\u{c9} \u{3c2}"),
        (COMPOSED, "e\u{301}te\u{301} \u{3c3}"),
        (COMPOSED, "E\u{301}TE\u{301} \u{3a3}"),
    ] {
        let real = root.path().join(folder).canonicalize().unwrap();
        let through_it = root.path().join(spelled).canonicalize();
        if through_it.is_ok_and(|through_it| through_it == real) {
            opened += 1;
            let mut names = tracked(root.path(), &[&format!("{spelled}/in/a.txt")]);
            assert!(names.may_open(folder.as_bytes()), "{spelled}");
        }
    }
    if cfg!(windows) {
        assert!(opened >= 6, "{opened}");
    }
}

#[test]
fn letter_case_and_what_windows_drops_at_the_end_count_on_every_disk() {
    let root = root_with(&["vendor/lib"]);
    for entered in [
        "vendor/lib/a.txt",
        "vendor/lib",
        "vendor",
        "Vendor/LIB/a.txt",
        "VENDOR",
        "vendor./lib ./a.txt",
        r"vendor\lib/a.txt",
        "vendor/lib:stream/a.txt",
        ".../vendor/lib/a.txt",
    ] {
        let mut names = tracked(root.path(), &["a.txt", entered, "z.txt"]);
        assert!(names.may_open(b"vendor/lib"), "{entered}");
    }
}

#[test]
fn a_folder_beside_the_tracked_ones_is_not_entered() {
    let root = root_with(&["node_modules/lib", "vendor/lib", "donn\u{e9}es", "backup~1"]);
    let mut names = tracked(
        root.path(),
        &[
            ".gitignore",
            "backup~1/a.txt",
            "deleted~1/a.txt",
            "deleted/a.txt",
            "donn\u{e9}es/a.txt",
            "node_modules-more/lib/a.txt",
            "node_modules.txt",
            "node_modules/other/a.txt",
            "node_modules/lib.js",
            "vendor-lib/a.txt",
            "Vendor/a.txt",
        ],
    );
    assert!(!names.may_open(b"node_modules/lib"));
    assert!(!names.may_open(b"vendor/lib"));
    assert!(names.may_open(b"vendor"));
}

#[test]
fn rules_that_change_under_another_name_are_in_doubt() {
    let root = root_with(&["env/lib"]);
    for file in [".gitignore", "env/.gitignore"] {
        std::fs::write(root.path().join(file), "*\n").unwrap();
    }
    for (changed, spelled) in [
        ("a.txt", FileSpelled::Nowhere),
        ("other/.gitignore", FileSpelled::Nowhere),
        ("env/lib/.gitignore", FileSpelled::Nowhere),
        (".gitignore", FileSpelled::AsItIs),
        ("env/.gitignore", FileSpelled::AsItIs),
        (".GitIgnore", FileSpelled::OtherwiseOrInDoubt),
        ("Env/.gitignore", FileSpelled::OtherwiseOrInDoubt),
        ("env/.gitignore.", FileSpelled::OtherwiseOrInDoubt),
    ] {
        let mut names = tracked(root.path(), &[changed]);
        let found = names.how_a_file_above_is_spelled(".gitignore", b"env/lib");
        assert_eq!(found, spelled, "{changed}");
    }
}
