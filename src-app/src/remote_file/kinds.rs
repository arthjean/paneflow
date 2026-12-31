const CHANGES_SETTINGS: &[&str] = &[
    "reg",
    "ins",
    "isp",
    "theme",
    "themepack",
    "deskthemepack",
    "ppkg",
    "mobileconfig",
    "crt",
    "cer",
    "der",
];

const POINTS_ELSEWHERE: &[&str] = &[
    "url",
    "lnk",
    "website",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "webloc",
    "fileloc",
    "inetloc",
];

const CONNECTS: &[&str] = &["rdp", "rdg", "ica", "vnc"];

const RUNS_CODE: &[&str] = &[
    "accda",
    "accdb",
    "accde",
    "accdr",
    "ade",
    "adp",
    "app",
    "appimage",
    "appinstaller",
    "application",
    "applescript",
    "appref-ms",
    "appx",
    "appxbundle",
    "bash",
    "bat",
    "cdxml",
    "chm",
    "cmd",
    "com",
    "command",
    "cpl",
    "csh",
    "csproj",
    "deb",
    "desktop",
    "diagcab",
    "dmg",
    "doc",
    "docm",
    "dot",
    "dotm",
    "dqy",
    "exe",
    "fish",
    "flatpakref",
    "flatpakrepo",
    "fsproj",
    "gadget",
    "grp",
    "hlp",
    "hta",
    "htm",
    "html",
    "img",
    "inf",
    "iqy",
    "iso",
    "its",
    "jar",
    "js",
    "jse",
    "ksh",
    "lua",
    "mda",
    "mdb",
    "mde",
    "mdw",
    "mht",
    "mhtml",
    "mof",
    "mpkg",
    "msc",
    "msh",
    "msh1",
    "msh2",
    "mshxml",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "odc",
    "one",
    "onepkg",
    "ops",
    "oqy",
    "php",
    "pif",
    "pkg",
    "pl",
    "pot",
    "potm",
    "ppa",
    "ppam",
    "pps",
    "ppsm",
    "ppt",
    "pptm",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "pssc",
    "pub",
    "py",
    "pyc",
    "pyo",
    "pyw",
    "pyz",
    "pyzw",
    "rb",
    "rbw",
    "rpm",
    "rqy",
    "run",
    "scf",
    "scpt",
    "scptd",
    "scr",
    "sct",
    "settingcontent-ms",
    "sh",
    "shb",
    "shs",
    "shtml",
    "sldm",
    "slk",
    "sln",
    "svg",
    "svgz",
    "swf",
    "tcl",
    "terminal",
    "tool",
    "vb",
    "vbe",
    "vbproj",
    "vbs",
    "vcxproj",
    "vhd",
    "vhdx",
    "vsmacros",
    "vsw",
    "workflow",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xht",
    "xhtml",
    "xla",
    "xlam",
    "xll",
    "xlm",
    "xls",
    "xlsb",
    "xlsm",
    "xlt",
    "xltm",
    "xlw",
    "xnk",
    "zsh",
];

const RUNS_IT: &str = "Opening it could run its code on this computer.";

pub(crate) fn danger_of(name: &str) -> Option<&'static str> {
    let name = name.trim_end_matches([' ', '.']).to_lowercase();
    let (_, extension) = name.rsplit_once('.')?;
    let is_in = |kinds: &[&str]| kinds.contains(&extension);
    if is_in(CHANGES_SETTINGS) {
        Some("Opening it could change the settings of this computer.")
    } else if is_in(POINTS_ELSEWHERE) {
        Some("Opening it could open any app or file it points to on this computer.")
    } else if is_in(CONNECTS) {
        Some("Opening it could connect this computer to another one.")
    } else if is_in(RUNS_CODE) || the_system_runs(extension) {
        Some(RUNS_IT)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn the_system_runs(_: &str) -> bool {
    false
}

#[cfg(windows)]
const INTERPRETERS: &[&str] = &[
    "%1",
    "bash.exe",
    "bun.exe",
    "cmd.exe",
    "conhost.exe",
    "cscript.exe",
    "deno.exe",
    "installutil.exe",
    "java.exe",
    "javaw.exe",
    "lua.exe",
    "msbuild.exe",
    "mshta.exe",
    "msiexec.exe",
    "node.exe",
    "perl.exe",
    "php.exe",
    "powershell.exe",
    "pwsh.exe",
    "py.exe",
    "python.exe",
    "pythonw.exe",
    "pyw.exe",
    "regedit.exe",
    "regsvr32.exe",
    "ruby.exe",
    "rubyw.exe",
    "rundll32.exe",
    "sh.exe",
    "wscript.exe",
    "wsl.exe",
];

#[cfg(windows)]
fn the_system_runs(extension: &str) -> bool {
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocIsDangerous, AssocQueryStringW,
    };

    let dotted: Vec<u16> = format!(".{extension}\0").encode_utf16().collect();
    if unsafe { AssocIsDangerous(dotted.as_ptr()) } != 0 {
        return true;
    }
    let mut program = [0_u16; 1024];
    let mut length = program.len() as u32;
    let found = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            dotted.as_ptr(),
            std::ptr::null(),
            program.as_mut_ptr(),
            &mut length,
        )
    };
    if found != 0 {
        return false;
    }
    let end = program
        .iter()
        .position(|letter| *letter == 0)
        .unwrap_or(program.len());
    let program = String::from_utf16_lossy(&program[..end]).to_lowercase();
    INTERPRETERS.contains(&super::last_part(&program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_could_act_on_this_computer_says_how() {
        for (name, told) in [
            ("setup.EXE", "run its code"),
            ("setup.exe. ", "run its code"),
            ("page.html", "run its code"),
            ("fix.reg", "change the settings"),
            ("docs.lnk", "points to"),
            ("prod.rdp", "to another one"),
        ] {
            assert!(danger_of(name).unwrap().contains(told), "{name}");
        }
        for name in [
            "plot.png",
            "notes.txt",
            "report.pdf",
            "Makefile",
            "a.exe.log",
        ] {
            assert_eq!(danger_of(name), None, "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_kind_the_system_calls_dangerous_is_one() {
        assert!(the_system_runs("exe"));
        assert!(!the_system_runs("txt"));
    }
}
