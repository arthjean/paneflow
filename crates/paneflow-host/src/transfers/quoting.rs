use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Quoting {
    Backslash,
    Nu,
    PowerShell,
    Cmd,
    CmdWithDelayedExpansion,
    ReadByAnything,
    Wsl,
}

const POSIX_SHELLS: [&str; 18] = [
    "sh", "bash", "dash", "ash", "zsh", "fish", "ksh", "ksh93", "mksh", "oksh", "pdksh", "csh",
    "tcsh", "yash", "busybox", "rbash", "rzsh", "posh",
];
const SPECIAL_FOR_A_POSIX_SHELL: &str = "\\\"'$`*?| ()&;<>#!~[]{}^";
const EMPTY_VARIABLE_OF_CMD: &str = "%%cd:~,%";

const INERT_IN_DOUBLE_QUOTES_OF_EVERY_SHELL: &str = " #&'()*+,-./:;<=>?@[]^_{|}~";
const DOUBLE_QUOTES_OF_POWERSHELL: [char; 3] = ['\u{201c}', '\u{201d}', '\u{201e}'];

pub(super) fn program_key(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.strip_prefix('-').unwrap_or(name).to_ascii_lowercase();
    name.strip_suffix(".exe")
        .map_or(name.clone(), str::to_owned)
}

impl Quoting {
    pub(super) fn of_shell(program: &str) -> Option<Self> {
        match program_key(program).as_str() {
            "nu" => Some(Self::Nu),
            "pwsh" | "powershell" => Some(Self::PowerShell),
            "cmd" if cfg!(windows) => Some(Self::Cmd),
            "wsl" if cfg!(windows) => Some(Self::Wsl),
            key => POSIX_SHELLS.contains(&key).then_some(Self::Backslash),
        }
    }

    pub(super) fn with_arguments(self, arguments: &[String]) -> Self {
        if self == Self::Cmd && expands_exclamation_marks(arguments) {
            Self::CmdWithDelayedExpansion
        } else {
            self
        }
    }

    pub(super) fn word(self, path: &str) -> Result<String, String> {
        self.quoted(without_a_last_separator(path))
    }

    fn quoted(self, path: &str) -> Result<String, String> {
        Ok(match self {
            Self::Backslash => backslashed(path),
            Self::Wsl => backslashed(&path_in_wsl(path)),
            Self::Nu if is_plain(path) => path.to_owned(),
            Self::Nu if !path.contains('\'') => format!("'{path}'"),
            Self::Nu => format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\"")),
            Self::PowerShell if is_plain(path) => path.to_owned(),
            Self::PowerShell => format!("'{}'", doubled_quotes(path)),
            Self::CmdWithDelayedExpansion => {
                let path = path.replace('^', "^^").replace('!', "^!");
                in_double_quotes(&path.replace('%', EMPTY_VARIABLE_OF_CMD))
            }
            Self::Cmd => in_double_quotes(&path.replace('%', EMPTY_VARIABLE_OF_CMD)),
            Self::ReadByAnything => {
                if let Some(active) = path.chars().find(|c| !is_inert(*c)) {
                    return Err(refused(path, active));
                }
                if path.ends_with('\\') {
                    in_double_quotes(&path.replace('\\', "/"))
                } else {
                    in_double_quotes(path)
                }
            }
        })
    }

    pub(super) fn beside_the_shell(self, name: &str) -> String {
        match self {
            Self::PowerShell | Self::Cmd | Self::CmdWithDelayedExpansion if cfg!(windows) => {
                format!(".\\{name}")
            }
            _ => format!("./{name}"),
        }
    }

    pub(super) fn paste(self, paths: &[String]) -> Result<String, String> {
        if self == Self::CmdWithDelayedExpansion && !paths.iter().any(|path| path.contains('!')) {
            return Self::Cmd.paste(paths);
        }
        paths
            .iter()
            .map(|path| Ok(self.word(path)? + " "))
            .collect()
    }
}

fn expands_exclamation_marks(arguments: &[String]) -> bool {
    arguments
        .iter()
        .map(|argument| argument.to_ascii_lowercase())
        .take_while(|argument| !matches!(argument.get(..2), Some("/c" | "/k" | "/r")))
        .any(|argument| argument.contains("/v") && !argument.contains("/v:off"))
}

fn without_a_last_separator(path: &str) -> &str {
    let cut = if cfg!(windows) {
        path.trim_end_matches(['/', '\\'])
    } else {
        path.trim_end_matches('/')
    };
    if cut.is_empty() || (cfg!(windows) && cut.len() == 2 && cut.ends_with(':')) {
        path
    } else {
        cut
    }
}

fn is_inert(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || INERT_IN_DOUBLE_QUOTES_OF_EVERY_SHELL.contains(character)
        || (cfg!(windows) && character == '\\')
        || (!character.is_ascii() && !DOUBLE_QUOTES_OF_POWERSHELL.contains(&character))
}

fn refused(path: &str, active: char) -> String {
    format!(
        "{path:?} has a {active:?}, which a shell behind the program in this terminal could act on; rename it first"
    )
}

fn is_plain(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | ':'))
}

fn backslashed(path: &str) -> String {
    let mut word = String::with_capacity(path.len());
    for character in path.chars() {
        if SPECIAL_FOR_A_POSIX_SHELL.contains(character) || character.is_whitespace() {
            word.push('\\');
        }
        word.push(character);
    }
    word
}

fn doubled_quotes(path: &str) -> String {
    let mut word = String::with_capacity(path.len());
    for character in path.chars() {
        if matches!(character, '\'' | '\u{2018}'..='\u{201b}') {
            word.push(character);
        }
        word.push(character);
    }
    word
}

fn in_double_quotes(path: &str) -> String {
    if is_plain(path) {
        path.to_owned()
    } else {
        format!("\"{path}\"")
    }
}

fn path_in_wsl(path: &str) -> String {
    let forward = path.replace('\\', "/");
    let mut start = forward.chars();
    if let (Some(drive), Some(':')) = (start.next(), start.next())
        && drive.is_ascii_alphabetic()
        && Path::new(path).is_absolute()
    {
        return format!("/mnt/{}{}", drive.to_ascii_lowercase(), start.as_str());
    }
    for share in ["//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = forward.strip_prefix(share) {
            return rest
                .split_once('/')
                .map_or_else(|| "/".to_owned(), |(_, inside)| format!("/{inside}"));
        }
    }
    forward
}

pub(super) fn runs_a_script(program: &str, arguments: &[String]) -> bool {
    match program_key(program).as_str() {
        "cmd" => cmd_runs_a_script(arguments),
        "pwsh" | "powershell" => powershell_runs_a_script(arguments),
        _ => posix_runs_a_script(arguments),
    }
}

fn cmd_runs_a_script(arguments: &[String]) -> bool {
    arguments
        .iter()
        .map(|argument| argument.to_ascii_lowercase())
        .find_map(|argument| match argument.get(..2) {
            Some("/k") => Some(false),
            Some("/c" | "/r") => Some(true),
            _ => None,
        })
        .unwrap_or(false)
}

fn powershell_runs_a_script(arguments: &[String]) -> bool {
    let options: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_ascii_lowercase())
        .collect();
    if options
        .iter()
        .any(|option| option.len() >= 4 && "-noexit".starts_with(option.as_str()))
    {
        return false;
    }
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let Some(name) = option.strip_prefix(['-', '/']) else {
            return true;
        };
        match name {
            "" | "e" | "ec" | "f" | "cwa" => return true,
            _ if name.starts_with("enc") || "file".starts_with(name) => return true,
            _ if "commandwithargs".starts_with(name) => return true,
            "ep" | "wd" | "w" | "v" | "o" | "of" | "if" => {
                options.next();
            }
            _ if name.starts_with("ex")
                || name.starts_with("wi")
                || name.starts_with("wo")
                || name.starts_with("ver")
                || name.starts_with("conf")
                || name.starts_with("cus")
                || name.starts_with("inp")
                || name.starts_with("out")
                || name.starts_with("set") =>
            {
                options.next();
            }
            _ => {}
        }
    }
    false
}

fn posix_runs_a_script(arguments: &[String]) -> bool {
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--rcfile" | "--init-file" | "--init-command" | "--config" | "--env-config"
            | "--plugin-config" | "--execute" | "-e" | "-C" | "-o" | "+o" | "-O" | "+O" => {
                arguments.next();
            }
            "--command" | "--commands" | "--no-execute" => return true,
            long if long.starts_with("--") => {
                if long.starts_with("--command") {
                    return true;
                }
            }
            short if short.starts_with('-') => {
                if short.contains('c') {
                    return true;
                }
            }
            plus if plus.starts_with('+') => {}
            _ => return true,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_shell_is_named_whatever_its_path_and_case() {
        for (program, expected) in [
            ("-zsh", Some(Quoting::Backslash)),
            ("/usr/bin/fish", Some(Quoting::Backslash)),
            (
                r"C:\Program Files\Git\bin\BASH.EXE",
                Some(Quoting::Backslash),
            ),
            ("nu.exe", Some(Quoting::Nu)),
            ("PowerShell.exe", Some(Quoting::PowerShell)),
            ("pwsh", Some(Quoting::PowerShell)),
            ("cmd.exe", cfg!(windows).then_some(Quoting::Cmd)),
            ("wsl.exe", cfg!(windows).then_some(Quoting::Wsl)),
            ("vim", None),
            ("claude.exe", None),
            ("", None),
        ] {
            assert_eq!(Quoting::of_shell(program), expected, "{program}");
        }
    }

    #[test]
    fn each_shell_gets_a_word_it_reads_back_whole() {
        let odd = "/a b/it's \"é\" $x%y%";
        for (quoting, expected) in [
            (Quoting::Backslash, "/a\\ b/it\\'s\\ \\\"é\\\"\\ \\$x%y% "),
            (Quoting::Nu, "\"/a b/it's \\\"é\\\" $x%y%\" "),
            (Quoting::PowerShell, "'/a b/it''s \"é\" $x%y%' "),
        ] {
            assert_eq!(quoting.paste(&[odd.into()]).unwrap(), expected);
        }
        assert_eq!(
            Quoting::Cmd
                .paste(&[r"C:\a b\100%".into(), r"C:\plain".into()])
                .unwrap(),
            "\"C:\\a b\\100%%cd:~,%\" C:\\plain "
        );
        assert_eq!(Quoting::Nu.paste(&["a b".into()]).unwrap(), "'a b' ");
        assert_eq!(
            Quoting::PowerShell.paste(&["a\u{2019}b".into()]).unwrap(),
            "'a\u{2019}\u{2019}b' "
        );
    }

    #[test]
    fn a_word_for_an_unknown_reader_is_inert_in_every_shell_or_refused() {
        for (path, expected) in [
            ("/plain/a-b_c.txt", Some("/plain/a-b_c.txt")),
            ("/a b/it's & (1)", Some("\"/a b/it's & (1)\"")),
            ("/a b/", Some("\"/a b\"")),
            ("/", Some("/")),
            ("/100% (1)", None),
            ("/a%b%", None),
            ("/a%b:~0,1", None),
            ("/$(x)", None),
            ("/`x`", None),
            ("/a!b", None),
            ("/a\"b", None),
            ("/\u{201c}a", None),
            (r"/a b\", cfg!(windows).then_some("\"/a b\"")),
            (r"/a\b c", cfg!(windows).then_some("\"/a\\b c\"")),
            (r"C:\", cfg!(windows).then_some("C:/")),
            (r"/a :\", cfg!(windows).then_some("\"/a :\"")),
        ] {
            let word = Quoting::ReadByAnything.word(path).ok();
            assert_eq!(word.as_deref(), expected, "{path}");
        }
    }

    #[test]
    fn a_cmd_is_known_to_expand_exclamation_marks_by_its_arguments() {
        for (line, expected) in [
            ("/v:on", true),
            ("/V", true),
            ("/d/v:on /k x", true),
            ("/v:off", false),
            ("/k /v:on", false),
            ("", false),
        ] {
            let arguments: Vec<String> = line.split(' ').map(str::to_owned).collect();
            let quoting = Quoting::Cmd.with_arguments(&arguments);
            assert_eq!(
                quoting == Quoting::CmdWithDelayedExpansion,
                expected,
                "{line}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_named_as_wsl_sees_it() {
        for (path, expected) in [
            (r"C:\Users\me\a b.txt", r"/mnt/c/Users/me/a\ b.txt "),
            (r"\\wsl.localhost\Ubuntu\home\me", "/home/me "),
            (r"\\wsl$\Ubuntu\home\me", "/home/me "),
        ] {
            assert_eq!(Quoting::Wsl.paste(&[path.into()]).unwrap(), expected);
        }
    }

    #[test]
    fn a_shell_that_runs_a_script_is_not_at_its_prompt() {
        let runs = |line: &str| {
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            runs_a_script(&words[0], &words[1..])
        };
        for interactive in [
            "bash",
            "-bash",
            "bash -l -i",
            "bash --rcfile /x/rc -i",
            "bash -o vi",
            "zsh -il",
            "fish -C init",
            "nu --config c --env-config e",
            "cmd.exe",
            "cmd.exe /d /k setup.cmd",
            "pwsh -NoLogo -NoProfile",
            "pwsh -NoExit -Command init",
            "powershell -ExecutionPolicy Bypass -NoLogo",
        ] {
            assert!(!runs(interactive), "{interactive}");
        }
        for script in [
            "bash build.sh",
            "bash -c make",
            "sh -ec make",
            "bash -l build.sh",
            "fish --command=make",
            "nu build.nu",
            "cmd.exe /d /s /c build.cmd",
            "pwsh -File build.ps1",
            "pwsh -NoProfile -c build",
            "powershell build.ps1",
            "powershell -enc AAAA",
        ] {
            assert!(runs(script), "{script}");
        }
    }
}
