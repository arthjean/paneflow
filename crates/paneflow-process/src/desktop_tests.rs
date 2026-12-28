use super::*;
use std::path::PathBuf;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use crate::rights::{integrity_of_process, integrity_of_this_process, ORDINARY_INTEGRITY};

const WITNESS: &str = "started as the user would";
const HOME: &str = r"C:\Users\Zoé\l'été & co %TEMP%\日本";

#[used]
#[link_section = ".CRT$XCU"]
static TELL_BEFORE_MAIN: extern "C" fn() = tell_when_started_as_the_witness;

extern "C" fn tell_when_started_as_the_witness() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    if program.file_stem() != Some(WITNESS.as_ref()) {
        return;
    }
    let told = format!(
        "{}\n{}\n{}\n{:?}\n{}",
        std::env::var("PANEFLOW_HOME").unwrap_or_default(),
        std::env::current_dir().unwrap_or_default().display(),
        std::env::args_os().count(),
        kept_by_this_process().ok(),
        integrity_of_this_process().unwrap_or_default(),
    );
    let told = std::fs::write(program.with_extension("txt"), told);
    std::process::exit(i32::from(told.is_err()));
}

fn told_by(
    test: &str,
    start_it: impl FnOnce(&Path, &Path) -> io::Result<Started>,
) -> (Started, Vec<String>) {
    let folder = folder_of(test);
    let witness = folder.join(format!("{WITNESS}.exe"));
    std::fs::copy(std::env::current_exe().unwrap(), &witness).unwrap();
    let started = start_it(&witness, &folder).unwrap();
    assert_eq!(
        unsafe { WaitForSingleObject(started.process.as_raw_handle(), 60_000) },
        0
    );
    let told = std::fs::read_to_string(witness.with_extension("txt")).unwrap();
    let told: Vec<String> = told.lines().map(str::to_owned).collect();
    assert_eq!(told[0], HOME);
    assert_eq!(Path::new(&told[1]), folder);
    assert_eq!(told[2], "1");
    let _ = std::fs::remove_dir_all(&folder);
    (started, told)
}

fn folder_of(test: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("paneflow {test} é {}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn environment() -> Vec<(OsString, OsString)> {
    crate::sign_in_environment()
        .unwrap()
        .into_iter()
        .chain([("PANEFLOW_HOME".into(), HOME.into())])
        .collect()
}

#[test]
fn a_program_started_as_the_user_would_reads_its_environment_and_gains_no_rights() {
    let own = kept_by_this_process().unwrap();
    let (started, told) = told_by("user", |witness, folder| {
        start_as_the_user_would(witness, folder, environment())
    });
    if own.is_none() {
        assert_eq!(started.rights, RightsOf::ThisProgram);
    } else {
        assert_ne!(started.rights, RightsOf::ThisProgram);
    }
    if started.rights != RightsOf::TheDesktop {
        assert_eq!(told[3], "Some(None)");
    }
}

#[test]
fn a_program_started_with_reduced_rights_has_those_of_an_ordinary_sign_in() {
    let block = environment_block(environment()).unwrap();
    let ordinary = Starter::AnOrdinaryProgram(ordinary_token().unwrap());
    let (_, told) = told_by("reduced", |witness, folder| {
        start(&ordinary, witness, folder, &block)
    });
    assert_eq!(told[3], "Some(None)");
    assert_eq!(told[4], ORDINARY_INTEGRITY.to_string());
}

#[test]
fn a_program_started_by_the_desktop_has_the_rights_of_the_desktop() {
    let Ok(desktop) = desktop_of_this_user() else {
        eprintln!("this session has no desktop of this user");
        return;
    };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
    let block = environment_block(environment()).unwrap();
    let desktop = Starter::TheDesktop(desktop);
    let (_, told) = told_by("desktop", |witness, folder| {
        start(&desktop, witness, folder, &block)
    });
    assert_eq!(told[4], integrity_of_process(pid).unwrap().to_string());
}
