use std::path::{Path, PathBuf};

use paneflow_api::methods::facts::ProcessRef;
use paneflow_api::methods::terminal::{MAX_ANCESTORS, ProcessInfo};
use paneflow_peer::{LeaderStamp, Lineage, LineageReader as _, LiveLineage};
use paneflow_program_resume::rules::{PathStyle, is_shell};

use crate::process::ProcessIdentity;

const MAX_NAME_BYTES: usize = 256;
const SCRIPT_RUNNERS: [&str; 12] = [
    "python", "pythonw", "pypy", "node", "nodejs", "bun", "ruby", "perl", "php", "lua", "luajit",
    "rscript",
];
const RUNS_NO_SCRIPT: [&str; 12] = [
    "-c", "-m", "-e", "-p", "-pe", "-ne", "-r", "-s", "-i", "--eval", "--print", "--test",
];
const POWERSHELL: [&str; 2] = ["pwsh", "powershell"];

pub fn describe(pid: u32, listed_name: Option<&str>) -> Option<ProcessInfo> {
    let started_at = paneflow_peer::process_start_time(pid)?;
    let path = crate::owner_facts::executable(pid);
    let cwd = crate::owner_facts::cwd(pid);
    let argv = crate::process::process_argv(pid).unwrap_or_default();
    let (user_id, user) = os::user(pid);
    let base = Path::new(cwd.as_deref().unwrap_or_default());
    let info = ProcessInfo {
        pid,
        name: path
            .as_deref()
            .map(|path| PathStyle::host().file_name(path).to_owned())
            .or_else(|| listed_name.map(str::to_owned))?,
        user_id,
        user,
        invoked_path: argv
            .first()
            .zip(path.as_deref())
            .and_then(|(argv0, path)| invoked_path(argv0, path, base, pid)),
        argv0: argv.first().and_then(|argv0| name_without_arguments(argv0)),
        script: script_of(&argv, base),
        path,
        cwd,
    };
    (paneflow_peer::process_start_time(pid) == Some(started_at)).then_some(info)
}

pub fn ancestors_of(foreground: u32, child: ProcessIdentity) -> Vec<ProcessRef> {
    if foreground == child.pid {
        return Vec::new();
    }
    let Some((started_at, leader)) =
        paneflow_peer::process_start_time(foreground).zip(child.started_at)
    else {
        return Vec::new();
    };
    let stamp = LeaderStamp {
        pid: child.pid,
        started_at: leader,
    };
    let Lineage::ToLeader(chain) = LiveLineage.lineage(foreground, started_at, stamp) else {
        return Vec::new();
    };
    let above = chain.into_iter().skip(1);
    if above.len() > MAX_ANCESTORS {
        return Vec::new();
    }
    above
        .map(|ancestor| {
            ancestor.name.map(|name| ProcessRef {
                pid: ancestor.pid,
                name,
            })
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

pub fn describe_all(processes: &[ProcessRef]) -> Vec<ProcessInfo> {
    processes
        .iter()
        .map(|process| describe(process.pid, Some(&process.name)))
        .collect::<Option<_>>()
        .unwrap_or_default()
}

pub fn name_without_arguments(argv0: &str) -> Option<String> {
    let names_a_file = || {
        let path = Path::new(argv0);
        path.is_absolute() && path.is_file()
    };
    let name = if argv0.contains(char::is_whitespace) && !names_a_file() {
        argv0.split_whitespace().next()?
    } else {
        argv0
    };
    let mut kept = String::new();
    for character in name.chars().filter(|character| !character.is_control()) {
        if kept.len() + character.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        kept.push(character);
    }
    (!kept.is_empty()).then_some(kept)
}

fn invoked_path(argv0: &str, executable: &str, cwd: &Path, pid: u32) -> Option<String> {
    let runs_it = |path: &Path| {
        path.is_absolute()
            && path.is_file()
            && crate::resume_rules::same_path(path, Path::new(executable))
    };
    let named = |path: PathBuf| path.to_str().map(str::to_owned);
    if argv0.contains(['/', std::path::MAIN_SEPARATOR]) {
        return Some(normalized(&cwd.join(argv0)))
            .filter(|path| runs_it(path))
            .and_then(named);
    }
    let variables = crate::owner_facts::environment_variables(pid)?;
    let search =
        crate::owner_facts::search_paths(variables.iter().map(String::as_str), PathStyle::host())
            .path?;
    let name = argv0.trim_start_matches('-');
    if name.is_empty() {
        return None;
    }
    std::env::split_paths(&search)
        .map(|folder| normalized(&folder.join(name)))
        .flat_map(|path| {
            let suffixed = cfg!(windows).then(|| {
                PathBuf::from(format!(
                    "{}{}",
                    path.display(),
                    std::env::consts::EXE_SUFFIX
                ))
            });
            std::iter::once(path).chain(suffixed)
        })
        .find(|path| runs_it(path))
        .and_then(named)
}

fn script_of(argv: &[String], cwd: &Path) -> Option<String> {
    let style = PathStyle::host();
    let runner = style
        .program_name(style.file_name(argv.first()?), None)
        .trim_start_matches('-')
        .to_ascii_lowercase();
    let unversioned = runner.trim_end_matches(|character: char| {
        character.is_ascii_digit() || character == '.' || character == '-'
    });
    let powershell = POWERSHELL.contains(&unversioned);
    if !powershell && !SCRIPT_RUNNERS.contains(&unversioned) && !is_shell(&runner, style) {
        return None;
    }
    let mut arguments = argv.iter().skip(1);
    let script = loop {
        let argument = arguments.next()?;
        let option = argument.to_ascii_lowercase();
        if powershell && matches!(option.as_str(), "-file" | "-f") {
            break arguments.next()?;
        }
        if RUNS_NO_SCRIPT.contains(&option.as_str()) || (powershell && option.starts_with("-c")) {
            return None;
        }
        if !argument.starts_with('-') {
            break argument;
        }
    };
    let path = normalized(&cwd.join(script));
    (path.is_absolute() && path.is_file())
        .then(|| path.to_str().map(str::to_owned))
        .flatten()
}

fn normalized(path: &Path) -> PathBuf {
    path.components()
        .filter(|part| *part != std::path::Component::CurDir)
        .collect()
}

#[cfg(unix)]
mod os {
    pub fn user(pid: u32) -> (Option<u32>, Option<String>) {
        let id = crate::owner_facts::user(pid)
            .known()
            .and_then(|id| id.parse().ok());
        (id, id.and_then(name_of))
    }

    fn name_of(id: u32) -> Option<String> {
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        let result = unsafe {
            libc::getpwuid_r(
                id,
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if result != 0 || found.is_null() || entry.pw_name.is_null() {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) };
        name.to_str().ok().map(str::to_owned)
    }
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;
    use std::sync::{Mutex, PoisonError};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};

    const NAME_UNITS: u32 = 512;

    pub fn user(pid: u32) -> (Option<u32>, Option<String>) {
        static NAMES: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
        let user = crate::owner_facts::user(pid);
        let Some(sid) = user.known() else {
            return (None, None);
        };
        let held = NAMES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|names| names.get(sid).cloned());
        let name = held.unwrap_or_else(|| {
            let name = name_of(sid);
            NAMES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_default()
                .insert(sid.clone(), name.clone());
            name
        });
        (None, name)
    }

    fn name_of(sid: &str) -> Option<String> {
        let wide: Vec<u16> = sid.encode_utf16().chain([0]).collect();
        let mut parsed: PSID = std::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut parsed) } == 0 {
            return None;
        }
        let (mut name, mut domain) = ([0u16; NAME_UNITS as usize], [0u16; NAME_UNITS as usize]);
        let (mut name_length, mut domain_length) = (NAME_UNITS, NAME_UNITS);
        let mut kind: SID_NAME_USE = 0;
        let found = unsafe {
            LookupAccountSidW(
                std::ptr::null(),
                parsed,
                name.as_mut_ptr(),
                &mut name_length,
                domain.as_mut_ptr(),
                &mut domain_length,
                &mut kind,
            )
        };
        unsafe { LocalFree(parsed) };
        if found == 0 {
            return None;
        }
        let name = String::from_utf16_lossy(&name[..name_length as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_length as usize]);
        Some(match domain.is_empty() {
            true => name,
            false => format!("{domain}\\{name}"),
        })
    }
}

#[cfg(not(any(unix, windows)))]
mod os {
    pub fn user(_pid: u32) -> (Option<u32>, Option<String>) {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect()
    }

    #[test]
    fn a_name_rewritten_with_its_arguments_loses_them() {
        for (argv0, kept) in [
            ("python3", Some("python3")),
            ("-zsh", Some("-zsh")),
            ("server: worker --password=hunter2", Some("server:")),
            ("mysql -phunter2", Some("mysql")),
            ("na\u{7}me", Some("name")),
            ("", None),
            ("   ", None),
        ] {
            assert_eq!(name_without_arguments(argv0).as_deref(), kept, "{argv0:?}");
        }
        let long = "é".repeat(400);
        assert_eq!(name_without_arguments(&long), Some("é".repeat(128)));
        let folder = tempfile::tempdir().expect("folder");
        let spaced = folder.path().join("two words");
        std::fs::write(&spaced, "").expect("file");
        let spaced = spaced.to_str().expect("a text path");
        assert_eq!(name_without_arguments(spaced).as_deref(), Some(spaced));
    }

    #[test]
    fn only_a_script_file_is_named_among_the_arguments() {
        let folder = tempfile::tempdir().expect("folder");
        for name in ["serve.py", "secret"] {
            std::fs::write(folder.path().join(name), "").expect("file");
        }
        let script = folder.path().join("serve.py");
        let script = script.to_str().expect("a text path");
        let named = |arguments: &[&str]| script_of(&argv(arguments), folder.path());
        for arguments in [
            &["python3", "serve.py", "secret"][..],
            &["/usr/bin/python3.14", "-u", "./serve.py"],
            &["node", script],
            &["bash", "serve.py"],
            &["pwsh", "-NoProfile", "-File", "serve.py"],
        ] {
            assert_eq!(named(arguments).as_deref(), Some(script), "{arguments:?}");
        }
        for arguments in [
            &["python3", "-c", "secret"][..],
            &["python3", "-m", "secret"],
            &["node", "-e", "secret"],
            &["pwsh", "-Command", "secret"],
            &["cat", "secret"],
            &["python3", "missing.py"],
            &["python3"],
            &[],
        ] {
            assert_eq!(named(arguments), None, "{arguments:?}");
        }
    }

    #[test]
    fn this_process_is_described_with_its_file_folder_and_user() {
        let info = describe(std::process::id(), None).expect("this process runs");
        let executable = std::env::current_exe().expect("a path");
        assert!(crate::resume_rules::same_path(
            Path::new(info.path.as_deref().expect("a path")),
            &executable
        ));
        assert_eq!(
            info.name,
            executable.file_name().expect("a name").to_string_lossy()
        );
        assert!(info.user.is_some_and(|user| !user.is_empty()));
        assert_eq!(info.user_id.is_some(), cfg!(unix));
        let cwd = std::env::current_dir().expect("a folder");
        assert_eq!(info.cwd.as_deref(), cwd.to_str());
    }
}
