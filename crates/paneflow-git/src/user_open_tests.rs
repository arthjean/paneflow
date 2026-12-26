use std::path::{Path, PathBuf};

use super::*;
use crate::fixture::LinkToAShare;

fn local_folder() -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let real = crate::repo::strip_verbatim_prefix(folder.path().canonicalize().unwrap());
    (folder, real)
}

fn refusal<T>(outcome: Result<T>) -> Option<OpenRefused> {
    OpenRefused::behind(&outcome.err()?).cloned()
}

#[test]
fn every_way_from_a_local_path_to_a_share_is_refused_without_a_visit() {
    let planted = LinkToAShare::planted();
    let direct = planted.at("notes.txt");
    let chained = planted.folder().join("chained.txt");
    std::os::windows::fs::symlink_file(&direct, &chained).unwrap();
    let relative = planted.folder().join("relative.txt");
    std::os::windows::fs::symlink_file("notes.txt", &relative).unwrap();
    let junction = planted.folder().join("junction");
    let holder = planted.folder().join("holder");
    std::fs::create_dir(&holder).unwrap();
    std::fs::rename(planted.at("inside.txt"), holder.join("inside.txt")).unwrap();
    crate::fixture::link_directory(&holder, &junction);
    let ways = [
        direct.clone(),
        chained,
        relative,
        direct.join("below.txt"),
        junction.join("inside.txt"),
    ];
    for way in ways {
        let mut outcomes = (None, None);
        let visits = planted.share.visits_during(|| {
            outcomes = (
                refusal(refuse_a_hidden_share(&way)),
                refusal(path_for_another_program(&way)),
            );
        });
        let refused = Some(OpenRefused::LeadsToAShare);
        assert_eq!(
            (visits, outcomes),
            (0, (refused.clone(), refused)),
            "{}",
            way.display()
        );
    }
}

fn literally(folder: &Path, below: &str) -> PathBuf {
    PathBuf::from(format!(r"\\?\{}\{below}", folder.display()))
}

fn opened_by_another_program(path: &Path) -> Vec<String> {
    let as_a_program_that_drops_the_prefix = crate::repo::strip_verbatim_prefix(path.to_path_buf());
    [path, &as_a_program_that_drops_the_prefix]
        .into_iter()
        .map(|path| std::fs::read_to_string(path).unwrap_or_else(|error| error.to_string()))
        .collect()
}

struct Lookalikes {
    planted: LinkToAShare,
    ways: Vec<PathBuf>,
}

fn names_windows_reads_as_a_link_to_a_share() -> Lookalikes {
    let planted = LinkToAShare::planted();
    let folder = planted.folder().to_path_buf();
    let mut ways = Vec::new();
    for (at, ending) in [".", " ", "..", ". ", " ."].into_iter().enumerate() {
        let plain = format!("plain{at}");
        std::fs::create_dir(folder.join(&plain)).unwrap();
        std::fs::rename(planted.at("moved"), folder.join(&plain).join("file.txt")).unwrap();
        let lookalike = literally(&folder, &format!("{plain}{ending}"));
        std::fs::create_dir(&lookalike).unwrap();
        std::fs::write(lookalike.join("file.txt"), "checked").unwrap();
        let to_file = folder.join(format!("to-file{at}.txt"));
        std::os::windows::fs::symlink_file(lookalike.join("file.txt"), &to_file).unwrap();
        let to_folder = folder.join(format!("to-folder{at}"));
        std::os::windows::fs::symlink_dir(&lookalike, &to_folder).unwrap();

        planted.at(&format!("name{at}"));
        let name = literally(&folder, &format!("name{at}{ending}"));
        std::fs::write(&name, "checked").unwrap();
        ways.extend([
            to_file,
            to_folder.join("file.txt"),
            lookalike.join("file.txt"),
            name,
        ]);
    }
    let climbing = folder.join("real");
    std::fs::create_dir(&climbing).unwrap();
    std::os::windows::fs::symlink_dir(literally(&folder, "plain0."), literally(&folder, "real "))
        .unwrap();
    let through_both = folder.join("notes.txt");
    std::os::windows::fs::symlink_file(folder.join("real ").join("file.txt"), &through_both)
        .unwrap();
    ways.push(through_both);
    Lookalikes { planted, ways }
}

#[test]
fn another_program_never_gets_a_name_it_would_read_as_a_link_to_a_share() {
    let Lookalikes { planted, ways } = names_windows_reads_as_a_link_to_a_share();
    let mut led_to_the_share = Vec::new();
    for way in &ways {
        for hand_over in [path_for_another_program, place_for_another_program] {
            let mut answer = None;
            let visits = planted.share.visits_during(|| {
                let handed = hand_over(way);
                if let Ok(path) = &handed {
                    opened_by_another_program(path);
                }
                answer = Some(handed);
            });
            let is_explained = matches!(
                refusal(answer.unwrap()),
                Some(OpenRefused::CannotBeChecked(_))
            );
            if visits > 0 || !is_explained {
                led_to_the_share.push((way, visits, is_explained));
            }
        }
    }
    std::fs::remove_dir_all(literally(planted.folder(), "")).unwrap();
    std::fs::create_dir(planted.folder()).unwrap();
    assert!(led_to_the_share.is_empty(), "{led_to_the_share:#?}");
}

#[test]
fn a_literal_path_that_is_a_link_to_a_share_is_refused_without_a_visit() {
    let planted = LinkToAShare::planted();
    let link = planted.at("notes.txt");
    let evil = literally(planted.folder(), "evil.");
    std::fs::rename(planted.at("moved"), &evil).unwrap();
    for way in [literally(planted.folder(), "notes.txt"), evil.clone()] {
        let mut outcome = None;
        let visits = planted.share.visits_during(|| {
            outcome = refusal(path_for_another_program(&way).map(|path| {
                opened_by_another_program(&path);
            }));
        });
        assert_eq!(
            (visits, outcome),
            (0, Some(OpenRefused::LeadsToAShare)),
            "{}",
            way.display()
        );
    }
    std::fs::remove_file(evil).unwrap();
    std::fs::remove_file(link).unwrap();
}

#[test]
fn a_device_name_or_a_stream_is_never_handed_over_as_another_file() {
    let (_folder, folder) = local_folder();
    for name in [
        "NUL",
        "con",
        "aux.txt",
        "COM1",
        "lpt1.log",
        "notes.txt:hidden",
    ] {
        let file = literally(&folder, name);
        std::fs::write(&file, "checked").unwrap();
        if let Ok(handed) = path_for_another_program(&file) {
            assert_eq!(
                opened_by_another_program(&handed),
                ["checked", "checked"],
                "{name}"
            );
        }
    }
    std::fs::remove_dir_all(literally(&folder, "")).unwrap();
    std::fs::create_dir(&folder).unwrap();
}

#[test]
fn ordinary_and_long_paths_still_open() {
    let (_folder, folder) = local_folder();
    let long = (0..6).fold(folder.clone(), |at, _| {
        at.join("a long folder name ".repeat(3) + "x")
    });
    std::fs::create_dir_all(&long).unwrap();
    assert!(long.as_os_str().len() > 300);
    let odd = "\u{e9}t\u{e9} & (1) [a] 100% .name..txt";
    for (at, file) in [folder.join(odd), long.join("notes.txt")]
        .iter()
        .enumerate()
    {
        std::fs::write(file, "notes").unwrap();
        let link = folder.join(format!("link{at}.txt"));
        let literal = PathBuf::from(format!(r"\\?\{}", file.display()));
        std::os::windows::fs::symlink_file(&literal, &link).unwrap();
        for (way, expected) in [(file, file), (&link, file), (&literal, &literal)] {
            let handed = path_for_another_program(way).unwrap();
            assert_eq!(&handed, expected);
            assert_eq!(opened_by_another_program(&handed), ["notes", "notes"]);
        }
        assert_eq!(&place_for_another_program(file).unwrap(), file);
        assert_eq!(place_for_another_program(&link).unwrap(), link);
    }
}

#[test]
fn a_link_planted_after_the_check_is_not_followed_while_the_answer_is_held() {
    let planted = LinkToAShare::planted();
    let file = planted.folder().join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let held = refuse_a_hidden_share(&file).unwrap();
    let link = planted.at("notes.txt");
    let read = || drop(std::fs::read(&link));
    assert_eq!(planted.share.visits_during(read), 0);
    drop(held);
    assert!(planted.share.visits_during(read) > 0);
}

#[test]
fn a_share_the_user_names_is_opened_with_the_access_it_needs() {
    for named in [
        r"\\files.example.test\documents\notes.txt",
        "//files.example.test/documents/notes.txt",
    ] {
        let named = Path::new(named);
        assert!(refuse_a_hidden_share(named).unwrap().is_none());
        assert_eq!(path_for_another_program(named).unwrap(), named);
    }
}

#[test]
fn another_program_gets_the_place_a_local_link_leads_to() {
    let (_folder, folder) = local_folder();
    let inside = folder.join("inside");
    std::fs::create_dir(&inside).unwrap();
    let file = inside.join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let to_file = folder.join("file-link.txt");
    std::os::windows::fs::symlink_file(&file, &to_file).unwrap();
    let to_folder = folder.join("folder-link");
    crate::fixture::link_directory(&inside, &to_folder);

    for (path, real) in [
        (file.clone(), file.clone()),
        (inside.clone(), inside.clone()),
        (to_file, file.clone()),
        (to_folder.clone(), inside),
        (to_folder.join("notes.txt"), file),
    ] {
        assert!(refuse_a_hidden_share(&path).unwrap().is_some());
        assert_eq!(path_for_another_program(&path).unwrap(), real);
    }
}

#[test]
fn a_local_disk_reached_without_its_letter_is_not_a_share() {
    let (_folder, folder) = local_folder();
    std::fs::write(folder.join("notes.txt"), "notes").unwrap();
    let mounted = folder.join("mounted");
    let volume = volume_of(&folder);
    let below: PathBuf = folder.components().skip(2).collect();
    let made = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&mounted)
        .arg(Path::new(&volume).join(below))
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let named = std::fs::read_link(&mounted).unwrap();
    assert!(named.to_string_lossy().contains("Volume{"), "{named:?}");

    let file = mounted.join("notes.txt");
    assert!(refuse_a_hidden_share(&file).unwrap().is_some());
    assert_eq!(
        path_for_another_program(&file).unwrap(),
        folder.join("notes.txt")
    );
    std::fs::remove_dir(&mounted).unwrap();
}

#[test]
fn a_missing_file_is_reported_as_missing() {
    let (_folder, folder) = local_folder();
    let missing = folder.join("missing.txt");
    let link = folder.join("link.txt");
    std::os::windows::fs::symlink_file(&missing, &link).unwrap();
    for path in [missing, link] {
        let error = path_for_another_program(&path).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }
}

#[test]
fn a_loop_of_links_is_refused() {
    let (_folder, folder) = local_folder();
    let (one, other) = (folder.join("one"), folder.join("other"));
    std::os::windows::fs::symlink_file(&other, &one).unwrap();
    std::os::windows::fs::symlink_file(&one, &other).unwrap();
    assert!(matches!(
        refusal(path_for_another_program(&one)),
        Some(OpenRefused::CannotBeChecked(_))
    ));
}

fn volume_of(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;

    let root = path.ancestors().last().unwrap();
    let root: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut name = [0_u16; 64];
    let found = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    assert_ne!(found, 0, "{}", std::io::Error::last_os_error());
    let end = name.iter().position(|unit| *unit == 0).unwrap();
    String::from_utf16(&name[..end]).unwrap()
}
