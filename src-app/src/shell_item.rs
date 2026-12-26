use std::ffi::OsString;
use std::io::{Error, Result};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILFree, SHGetNameFromIDList, SHOpenFolderAndSelectItems, SHParseDisplayName, SIGDN_FILESYSPATH,
};
use windows::core::HSTRING;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

const SHOWN: i32 = if cfg!(test) { SW_HIDE } else { SW_SHOWNORMAL };

pub(crate) fn open_with_its_program(path: &Path) -> Result<()> {
    refuse_a_script_that_would_run_another(path)?;
    on_a_shell_thread(|| ShellItem::of(path)?.launch())
}

pub(crate) fn select_in_explorer(path: &Path) -> Result<()> {
    on_a_shell_thread(|| {
        let item = ShellItem::of(path)?;
        unsafe { SHOpenFolderAndSelectItems(item.0, None, 0) }.map_err(explained)
    })
}

fn on_a_shell_thread(run: impl FnOnce() -> Result<()> + Send) -> Result<()> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("paneflow-shell".to_owned())
            .spawn_scoped(scope, || {
                let single = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
                unsafe { CoInitializeEx(None, single) }
                    .ok()
                    .map_err(explained)?;
                let outcome = run();
                unsafe { CoUninitialize() };
                outcome
            })?
            .join()
            .unwrap_or_else(|_| Err(Error::other("the Windows shell call stopped")))
    })
}

fn refuse_a_script_that_would_run_another(path: &Path) -> Result<()> {
    let is_a_script = path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    let may_hold_a_variable = path.to_string_lossy().matches('%').count() > 1;
    if is_a_script && may_hold_a_variable {
        return Err(Error::other(
            "Windows could replace the text between % signs in its path and run a different script",
        ));
    }
    Ok(())
}

fn explained(error: windows::core::Error) -> Error {
    Error::other(error.message())
}

struct ShellItem(*mut ITEMIDLIST);

impl ShellItem {
    fn of(path: &Path) -> Result<Self> {
        let path = paneflow_git::user_open::in_its_usual_form(std::path::absolute(path)?);
        let _shares = paneflow_git::shares::refuse_indirect_shares(&path).map_err(Error::other)?;
        let name = HSTRING::from(path.as_path());
        let mut item = Self(std::ptr::null_mut());
        unsafe { SHParseDisplayName(&name, None, &mut item.0, 0, None) }.map_err(explained)?;
        if is_the_same_place(&item.path()?, &path) {
            Ok(item)
        } else {
            Err(Error::other(
                "Windows would open a different item in its place",
            ))
        }
    }

    fn path(&self) -> Result<PathBuf> {
        let name = unsafe { SHGetNameFromIDList(self.0, SIGDN_FILESYSPATH) }.map_err(explained)?;
        let path = OsString::from_wide(unsafe { name.as_wide() });
        unsafe { CoTaskMemFree(Some(name.as_ptr().cast())) };
        Ok(path.into())
    }

    fn launch(&self) -> Result<()> {
        let mut request: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        request.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        request.fMask = SEE_MASK_IDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        request.lpIDList = self.0.cast();
        request.nShow = SHOWN;
        if unsafe { ShellExecuteExW(&mut request) } == 0 {
            Err(Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for ShellItem {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) };
    }
}

fn is_the_same_place(one: &Path, other: &Path) -> bool {
    let written = |path: &Path| {
        let path = path.to_string_lossy().to_lowercase();
        path.trim_end_matches('\\').to_owned()
    };
    written(one) == written(other)
        || matches!(
            (one.canonicalize(), other.canonicalize()),
            (Ok(one), Ok(other)) if one == other
        )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(60);

    fn says(what: &str) -> String {
        format!("@echo {what}> \"%~dp0ran.tmp\"\r\n@ren \"%~dp0ran.tmp\" ran.txt\r\n")
    }

    fn what_ran_in(folder: &Path) -> String {
        let told = folder.join("ran.txt");
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(what) = std::fs::read_to_string(&told) {
                std::fs::remove_file(&told).unwrap();
                return what.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "no script ran");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn real_folder(folder: &tempfile::TempDir) -> PathBuf {
        crate::runtime_paths::strip_verbatim_prefix(folder.path().canonicalize().unwrap())
    }

    #[test]
    fn the_default_app_opens_the_checked_file_and_not_its_lookalike() {
        let temporary = tempfile::tempdir().unwrap();
        let folder = real_folder(&temporary);
        for (checked, lookalike) in [
            ("n[ab].cmd", "na.cmd"),
            ("[slug].cmd", "s.cmd"),
            ("back`[tick`].cmd", "back[tick].cmd"),
            ("one&two.cmd", "one.cmd"),
            ("one^two.cmd", "onetwo.cmd"),
            ("one two.cmd", "one.cmd"),
            ("one,two;x=(1).cmd", "one.cmd"),
            ("one!OS!.cmd", "oneWindows_NT.cmd"),
            ("100%.cmd", "100.cmd"),
            ("it's.cmd", "its.cmd"),
            ("twice.cmd", "twice.cmd.cmd"),
        ] {
            std::fs::write(folder.join(lookalike), says("lookalike")).unwrap();
            std::fs::write(folder.join(checked), says("checked")).unwrap();
            crate::external_open::open_path(&folder.join(checked)).unwrap();
            assert_eq!(what_ran_in(&folder), "checked", "{checked}");
        }
    }

    #[test]
    fn a_link_beside_a_bracketed_name_leads_nobody_to_a_share() {
        let planted = paneflow_git::fixture::LinkToAShare::planted();
        let folder = planted.folder();
        planted.at("na.cmd");
        let checked = folder.join("n[ab].cmd");
        std::fs::write(&checked, says("checked")).unwrap();
        let already = planted.share.visits();
        let mut opened = None;
        let visits = planted.share.visits_during(|| {
            opened = Some(smol::block_on(
                crate::app::files_sidebar::open_with::open_with_default_app(checked),
            ));
        });
        assert_eq!((visits, opened), (0, Some(Ok(()))));
        assert_eq!(what_ran_in(folder), "checked");
        assert_eq!(planted.share.visits(), already);
    }

    #[test]
    fn a_script_whose_name_holds_a_variable_is_refused() {
        let temporary = tempfile::tempdir().unwrap();
        let script = real_folder(&temporary).join("n%OS%.cmd");
        std::fs::write(&script, says("checked")).unwrap();
        let error = crate::external_open::open_path(&script).unwrap_err();
        assert!(error.to_string().contains("different script"), "{error}");
    }

    #[test]
    fn an_item_names_the_file_even_when_a_program_shares_its_name() {
        let temporary = tempfile::tempdir().unwrap();
        let folder = real_folder(&temporary);
        let long = folder
            .join("long folder ".repeat(15) + "x")
            .join("y".repeat(120));
        std::fs::create_dir_all(&long).unwrap();
        std::fs::create_dir(folder.join("tool")).unwrap();
        for name in [
            "tool.cmd",
            "n[ab].tsx",
            "bare",
            "bare.exe",
            "caf\u{e9} %OS% & 1.txt",
        ] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        std::fs::write(long.join("notes.txt"), "").unwrap();
        for path in [
            folder.join("tool"),
            folder.join("bare"),
            folder.join("n[ab].tsx"),
            folder.join("caf\u{e9} %OS% & 1.txt"),
            long.join("notes.txt"),
            folder.clone(),
        ] {
            on_a_shell_thread(|| {
                let named = ShellItem::of(&path)?.path()?;
                assert_eq!(named.canonicalize()?, path.canonicalize()?);
                Ok(())
            })
            .unwrap();
        }
    }
}
