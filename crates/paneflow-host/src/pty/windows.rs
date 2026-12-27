use std::borrow::Cow;
use std::fs::File;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

const VERSION: &str = env!("PANEFLOW_CONPTY_VERSION");
const TARGET: &str = env!("PANEFLOW_CONPTY_TARGET");
const DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/conpty.dll"));
const HOST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/OpenConsole.exe"));
const LICENSE: &[u8] = include_bytes!("../../../../native/conpty/LICENSE");

static INITIALIZED: OnceLock<Result<(), String>> = OnceLock::new();

pub(super) fn initialize() -> Result<(), String> {
    INITIALIZED.get_or_init(load).clone()
}

pub(super) fn deliver_ctrl_c_to_children() -> Result<(), String> {
    if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
        return Err(format!(
            "cannot restore Ctrl+C for terminal sessions: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

pub(super) fn application_commands_as_keys(bytes: &[u8]) -> Cow<'_, [u8]> {
    const START: &[u8] = b"\x1b_";
    const END: &[u8] = b"\x1b\\";
    let find = |from: usize, sequence: &[u8]| {
        bytes[from..]
            .windows(sequence.len())
            .position(|window| window == sequence)
            .map(|at| from + at)
    };
    let mut kept = Vec::new();
    let mut done = 0;
    while let Some(start) = find(done, START)
        && let Some(end) = find(start + START.len(), END).map(|at| at + END.len())
    {
        kept.extend_from_slice(&bytes[done..start]);
        for unit in String::from_utf8_lossy(&bytes[start..end]).encode_utf16() {
            kept.extend_from_slice(format!("\x1b[0;0;{unit};1;0;1_").as_bytes());
        }
        done = end;
    }
    if done == 0 {
        return Cow::Borrowed(bytes);
    }
    kept.extend_from_slice(&bytes[done..]);
    Cow::Owned(kept)
}

fn load() -> Result<(), String> {
    let root = paneflow_home::cache_dir()
        .ok_or("cannot locate Paneflow's cache for ConPTY")?
        .join("conpty")
        .join(VERSION)
        .join(TARGET);
    install(&root).map_err(|error| format!("cannot install ConPTY: {error}"))?;
    let dll_path = root.join("conpty.dll");
    let wide: Vec<u16> = dll_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return Err(format!(
            "cannot load {}: {}",
            dll_path.display(),
            std::io::Error::last_os_error()
        ));
    }
    let basename: Vec<u16> = "conpty.dll\0".encode_utf16().collect();
    if unsafe { GetModuleHandleW(basename.as_ptr()) } != module {
        return Err("a different ConPTY runtime is already loaded".into());
    }
    for name in [
        c"CreatePseudoConsole",
        c"ResizePseudoConsole",
        c"ClosePseudoConsole",
    ] {
        if unsafe { GetProcAddress(module, name.as_ptr().cast()) }.is_none() {
            return Err(format!("ConPTY is missing {}", name.to_string_lossy()));
        }
    }
    log::info!("loaded ConPTY {VERSION} from {}", dll_path.display());
    Ok(())
}

fn install(root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let path = root.join("install.lock");
    let lock = paneflow_home::open_lock_file(&path).map_err(|error| at(&path, error))?;
    lock.lock().map_err(|error| at(&path, error))?;
    for (name, bytes) in [
        ("conpty.dll", DLL),
        ("OpenConsole.exe", HOST),
        ("LICENSE", LICENSE),
    ] {
        install_file(root, name, bytes)?;
    }
    Ok(())
}

fn install_file(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = root.join(name);
    if File::open(&path).is_ok_and(|file| {
        file.metadata()
            .is_ok_and(|meta| meta.len() == bytes.len() as u64)
            && std::fs::read(&path).is_ok_and(|existing| existing == bytes)
    }) {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(root)?;
    temporary.write_all(bytes)?;
    temporary.flush()?;
    temporary
        .persist(&path)
        .map(drop)
        .map_err(|error| at(&path, paneflow_home::explained(&path, error.error)))
}

fn at(path: &Path, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod program_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_application_command_becomes_keys() {
        let keys = |text: &str| -> String {
            text.encode_utf16()
                .map(|unit| format!("\x1b[0;0;{unit};1;0;1_"))
                .collect()
        };
        let reply = "\x1b_Gi=1;OK\x1b\\";
        for (input, expected) in [
            (
                format!("\x1b[0n{reply}\x1b[?62;22c{reply}x"),
                format!("\x1b[0n{}\x1b[?62;22c{}x", keys(reply), keys(reply)),
            ),
            ("\x1b_é😀\x1b\\".to_owned(), keys("\x1b_é😀\x1b\\")),
        ] {
            assert_eq!(
                application_commands_as_keys(input.as_bytes()),
                expected.as_bytes()
            );
        }
        for untouched in [
            "",
            "ls\r",
            "\x1b_",
            "\x1b_Gi=1;OK",
            "\x1bP>|x\x1b\\",
            "\x1b\\",
        ] {
            assert!(matches!(
                application_commands_as_keys(untouched.as_bytes()),
                Cow::Borrowed(kept) if kept == untouched.as_bytes()
            ));
        }
    }

    #[test]
    fn installation_restores_incomplete_files_and_reuses_complete_files() {
        let root = tempfile::tempdir().unwrap();
        install(root.path()).unwrap();
        let dll = root.path().join("conpty.dll");
        let modified = dll.metadata().unwrap().modified().unwrap();
        install(root.path()).unwrap();
        assert_eq!(dll.metadata().unwrap().modified().unwrap(), modified);
        std::fs::write(&dll, b"incomplete").unwrap();
        install(root.path()).unwrap();
        assert_eq!(std::fs::read(dll).unwrap(), DLL);
        assert_eq!(
            std::fs::read(root.path().join("OpenConsole.exe")).unwrap(),
            HOST
        );
    }
}
