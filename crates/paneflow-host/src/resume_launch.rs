use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use paneflow_program_resume::AttemptId;
use paneflow_resume_handoff::{HANDOFF_ENV, Handoff, LAUNCHER_STEM};

use crate::manifest::SessionLaunch;
use crate::session_data;

pub const FISH_INIT_FLAG: &str = "--init-command";
pub const ZSH_INTEGRATION_DIR: &str = "zsh";
const HANDOFF_SUFFIX: &str = ".handoff";
const HANDOFF_PREFIX: &str = "resume-";
const CMD_SCRIPT_EXTENSION: &str = "cmd";
const CMD_SCRIPT_SUFFIX: &str = ".cmd";
pub const CMD_KEEP_FLAG: &str = "/k";
pub const CMD_LAUNCHER_ENV: &str = "PANEFLOW_RESUME_LAUNCHER";
const CMD_SCRIPT: &str = "@(set \"PANEFLOW_RESUME_LAUNCHER=\" & \"%PANEFLOW_RESUME_LAUNCHER%\" \"%~dpn0.handoff\" & del \"%~f0\" 2>nul & (goto) 2>nul)\r\n";
const CMD_UNSAFE_CHARACTERS: &[char] = &['&', '<', '>', '(', ')', '@', '^', '|', '%', '"', '!'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Environment,
    FishInitCommand,
    PowerShellCommand,
    CmdScript,
}

fn shell_key(shell: &str) -> String {
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let lower = name.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

pub fn integration_args(shell: &str, args: &[String]) -> Vec<String> {
    let integrated = match (shell_key(shell).as_str(), args) {
        ("bash", [flag, _]) => flag == "--rcfile",
        ("fish", [flag, command]) => flag == FISH_INIT_FLAG && command.starts_with("source "),
        ("pwsh" | "powershell", [logo, keep, command, _]) => {
            logo == "-NoLogo" && keep == "-NoExit" && command == "-Command"
        }
        _ => false,
    };
    if integrated {
        args.to_vec()
    } else {
        Vec::new()
    }
}

pub fn as_a_shell(
    ran: &SessionLaunch,
    default_shell: impl FnOnce() -> (String, Vec<String>),
) -> SessionLaunch {
    let kept = integration_args(&ran.shell, &ran.args);
    let (shell, args) = if ran.args.is_empty() || !kept.is_empty() {
        (ran.shell.clone(), kept)
    } else {
        let (shell, args) = default_shell();
        if shell != ran.shell && crate::transfers::is_a_shell(&ran.shell) {
            (ran.shell.clone(), Vec::new())
        } else {
            (shell, args)
        }
    };
    SessionLaunch {
        shell,
        args,
        ..ran.clone()
    }
}

pub fn may_reopen_as_another_shell(shell: &str, args: &[String]) -> bool {
    if !crate::transfers::is_a_shell(shell) {
        return true;
    }
    let takes_integration = matches!(
        shell_key(shell).as_str(),
        "bash" | "zsh" | "fish" | "pwsh" | "powershell"
    );
    takes_integration && !args.is_empty() && integration_args(shell, args).is_empty()
}

pub fn delivery(shell: &str, args: &[String], env: &BTreeMap<String, String>) -> Option<Delivery> {
    let integrated = !integration_args(shell, args).is_empty();
    match shell_key(shell).as_str() {
        "bash" if integrated => Some(Delivery::Environment),
        "zsh" if zsh_integration(env) => Some(Delivery::Environment),
        "fish" if integrated => Some(Delivery::FishInitCommand),
        "pwsh" | "powershell" if integrated => Some(Delivery::PowerShellCommand),
        "cmd" => Some(Delivery::CmdScript),
        _ => None,
    }
}

fn zsh_integration(env: &BTreeMap<String, String>) -> bool {
    env.get("ZDOTDIR").is_some_and(|dir| {
        Path::new(dir).file_name() == Some(std::ffi::OsStr::new(ZSH_INTEGRATION_DIR))
    })
}

pub fn deliver(
    delivery: Delivery,
    launcher: &Path,
    handoff: &Path,
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) {
    match delivery {
        Delivery::Environment => {
            env.insert(HANDOFF_ENV.to_owned(), handoff.display().to_string());
        }
        Delivery::FishInitCommand => {
            args.push(FISH_INIT_FLAG.to_owned());
            args.push(format!(
                "set -g __paneflow_resume_launcher {}; set -g __paneflow_resume_handoff {}",
                fish_quote(&launcher.display().to_string()),
                fish_quote(&handoff.display().to_string())
            ));
        }
        Delivery::PowerShellCommand => {
            if let Some(command) = args.last_mut() {
                command.push_str(&powershell_invocation(launcher, handoff));
            }
        }
        Delivery::CmdScript => {
            env.insert(CMD_LAUNCHER_ENV.to_owned(), launcher.display().to_string());
            args.clear();
            args.push(CMD_KEEP_FLAG.to_owned());
            args.push(cmd_script_path(handoff).display().to_string());
        }
    }
}

pub fn cmd_safe_path(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        !text.is_empty()
            && !text
                .chars()
                .any(|ch| ch.is_control() || CMD_UNSAFE_CHARACTERS.contains(&ch))
    })
}

pub fn cmd_script_path(handoff: &Path) -> PathBuf {
    handoff.with_extension(CMD_SCRIPT_EXTENSION)
}

pub fn cmd_script(launcher: &Path, handoff: &Path) -> Option<&'static str> {
    let script = cmd_script_path(handoff);
    [launcher, handoff, script.as_path()]
        .iter()
        .all(|path| path.is_absolute() && cmd_safe_path(path))
        .then_some(CMD_SCRIPT)
}

pub fn write_cmd_script(launcher: &Path, handoff: &Path) -> io::Result<PathBuf> {
    let text = cmd_script(launcher, handoff).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a cmd resume script path holds a character cmd.exe would interpret",
        )
    })?;
    let path = cmd_script_path(handoff);
    session_data::create(&path, text.as_bytes())?;
    Ok(path)
}

pub fn remove_attempt_files(handoff: &Path) {
    let _ = session_data::remove(handoff);
    let _ = session_data::remove(&cmd_script_path(handoff));
}

pub struct AttemptFiles {
    handoff: PathBuf,
    left_to_the_launcher: bool,
}

impl AttemptFiles {
    pub fn removed_unless_left(handoff: PathBuf) -> Self {
        Self {
            handoff,
            left_to_the_launcher: false,
        }
    }

    pub fn handoff(&self) -> &Path {
        &self.handoff
    }

    pub fn leave_to_the_launcher(mut self) {
        self.left_to_the_launcher = true;
    }
}

impl Drop for AttemptFiles {
    fn drop(&mut self) {
        if !self.left_to_the_launcher {
            remove_attempt_files(&self.handoff);
        }
    }
}

pub fn powershell_invocation(launcher: &Path, handoff: &Path) -> String {
    format!(
        "; & {} {}",
        powershell_quote(&launcher.display().to_string()),
        powershell_quote(&handoff.display().to_string())
    )
}

pub fn fish_quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for ch in text.chars() {
        if ch == '\'' || ch == '\\' {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

pub fn powershell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn launcher_path(helper_dir: &Path) -> PathBuf {
    helper_dir.join(crate::helpers::file_name(LAUNCHER_STEM))
}

pub fn new_attempt() -> Option<AttemptId> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(AttemptId::from_bytes(bytes))
}

pub fn handoff_path(session_dir: &Path, attempt: &AttemptId) -> PathBuf {
    session_dir.join(format!("{HANDOFF_PREFIX}{attempt}{HANDOFF_SUFFIX}"))
}

pub fn write_handoff(
    session_dir: &Path,
    handoff: &Handoff,
    attempt: &AttemptId,
) -> io::Result<PathBuf> {
    let path = handoff_path(session_dir, attempt);
    session_data::create(&path, paneflow_resume_handoff::encode(handoff).as_bytes())?;
    Ok(path)
}

pub fn remove_handoffs_except(session_dir: &Path, kept: Option<&Path>) {
    let kept_script = kept.map(cmd_script_path);
    let kept_names = [kept, kept_script.as_deref()].map(|path| path.and_then(Path::file_name));
    let Ok(folder) = session_data::folder(session_dir) else {
        return;
    };
    for name in folder.names().unwrap_or_default() {
        if name
            .to_str()
            .is_some_and(|name| is_handoff_file(name) || is_cmd_script_file(name))
            && !kept_names.contains(&Some(name.as_os_str()))
        {
            let _ = folder.delete_file(&name);
        }
    }
}

pub fn is_handoff_file(name: &str) -> bool {
    name.strip_prefix(HANDOFF_PREFIX)
        .and_then(|rest| rest.strip_suffix(HANDOFF_SUFFIX))
        .is_some_and(paneflow_resume_handoff::is_attempt_id)
}

pub fn is_cmd_script_file(name: &str) -> bool {
    name.strip_prefix(HANDOFF_PREFIX)
        .and_then(|rest| rest.strip_suffix(CMD_SCRIPT_SUFFIX))
        .is_some_and(paneflow_resume_handoff::is_attempt_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn only_the_integration_arguments_paneflow_builds_survive_a_restart() {
        let bash = strings(&["--rcfile", "/home/u/.paneflow/shell/bash/bashrc"]);
        assert_eq!(integration_args("/usr/bin/bash", &bash), bash);
        let fish = strings(&["--init-command", "source \"/x/fish/osc7.fish\""]);
        assert_eq!(integration_args("fish", &fish), fish);
        let pwsh = strings(&["-NoLogo", "-NoExit", "-Command", ". 'C:\\x\\osc7.ps1'"]);
        assert_eq!(
            integration_args(r"C:\Program Files\PowerShell\7\pwsh.exe", &pwsh),
            pwsh
        );
        for (shell, args) in [
            ("/bin/bash", strings(&["-c", "rm -rf /tmp/x"])),
            ("/bin/bash", strings(&["--rcfile", "/x", "-c", "evil"])),
            ("fish", strings(&["--init-command", "evil"])),
            ("/bin/zsh", strings(&["-c", "evil"])),
            ("nu", strings(&["--config", "/x"])),
        ] {
            assert!(
                integration_args(shell, &args).is_empty(),
                "{shell} {args:?}"
            );
        }
    }

    fn ran(shell: &str, args: &[&str]) -> SessionLaunch {
        serde_json::from_value(
            serde_json::json!({"shell": shell, "args": args, "cols": 80, "rows": 24}),
        )
        .unwrap()
    }

    #[test]
    fn a_command_no_pane_shows_comes_back_as_a_shell() {
        let default = || ("/bin/own".to_owned(), strings(&["-d", "a b"]));
        for (command, shell, args) in [
            (ran("ping", &["-n", "5"]), "/bin/own", &["-d", "a b"][..]),
            (
                ran("/bin/own", &["-d", "a b"]),
                "/bin/own",
                &["-d", "a b"][..],
            ),
            (ran("/bin/own", &["evil"]), "/bin/own", &["-d", "a b"][..]),
            (ran("/bin/bash", &["-c", "evil"]), "/bin/bash", &[][..]),
            (
                ran("/bin/bash", &["--rcfile", "/x"]),
                "/bin/bash",
                &["--rcfile", "/x"][..],
            ),
            (ran("/bin/custom", &[]), "/bin/custom", &[][..]),
        ] {
            let reopened = as_a_shell(&command, default);
            assert_eq!(reopened.shell, shell, "{command:?}");
            assert_eq!(reopened.args, strings(args), "{command:?}");
        }
    }

    #[test]
    fn only_a_command_leaves_the_choice_of_its_shell_to_the_restart() {
        for (shell, args, open) in [
            ("/opt/agent", &[][..], true),
            ("/opt/agent", &["--flag"][..], true),
            (
                "/bin/bash",
                &["-c", "exec \"$@\"", "paneflow", "agent"][..],
                true,
            ),
            ("/bin/bash", &[][..], false),
            ("/bin/bash", &["--rcfile", "/x"][..], false),
            (
                "/bin/dash",
                &["-c", "exec \"$@\"", "paneflow", "agent"][..],
                false,
            ),
        ] {
            let another = may_reopen_as_another_shell(shell, &strings(args));
            assert_eq!(another, open, "{shell} {args:?}");
        }
    }

    #[test]
    fn a_shell_receives_the_handoff_only_through_the_integration_it_has() {
        let none = BTreeMap::new();
        let bash = strings(&["--rcfile", "/x/bash/bashrc"]);
        assert_eq!(
            delivery("/bin/bash", &bash, &none),
            Some(Delivery::Environment)
        );
        assert_eq!(delivery("/bin/bash", &[], &none), None);
        let zdotdir = BTreeMap::from([("ZDOTDIR".to_owned(), "/x/shell/zsh".to_owned())]);
        assert_eq!(
            delivery("/bin/zsh", &[], &zdotdir),
            Some(Delivery::Environment)
        );
        let users = BTreeMap::from([("ZDOTDIR".to_owned(), "/home/u/.config/zsh-own".to_owned())]);
        assert_eq!(delivery("/bin/zsh", &[], &users), None);
        let fish = strings(&["--init-command", "source '/x/osc7.fish'"]);
        assert_eq!(
            delivery("/usr/bin/fish", &fish, &none),
            Some(Delivery::FishInitCommand)
        );
        let pwsh = strings(&["-NoLogo", "-NoExit", "-Command", ". 'x'"]);
        assert_eq!(
            delivery("pwsh.exe", &pwsh, &none),
            Some(Delivery::PowerShellCommand)
        );
        assert_eq!(delivery("cmd.exe", &[], &none), Some(Delivery::CmdScript));
        assert_eq!(
            delivery(r"C:\Windows\System32\CMD.EXE", &strings(&["/d"]), &none),
            Some(Delivery::CmdScript)
        );
        assert_eq!(delivery("/usr/bin/nu", &[], &none), None);
    }

    #[test]
    fn bash_and_zsh_get_the_path_in_their_environment_and_fish_in_a_second_init_command() {
        let launcher = Path::new("/h/bin/paneflow-resume");
        let handoff = Path::new("/h/sessions/s/resume-x.handoff");
        let mut args = strings(&["--rcfile", "/x"]);
        let mut env = BTreeMap::new();
        deliver(
            Delivery::Environment,
            launcher,
            handoff,
            &mut args,
            &mut env,
        );
        assert_eq!(args, strings(&["--rcfile", "/x"]));
        assert_eq!(
            env.get(HANDOFF_ENV).map(String::as_str),
            Some("/h/sessions/s/resume-x.handoff")
        );

        let mut args = strings(&["--init-command", "source '/x'"]);
        let mut env = BTreeMap::new();
        deliver(
            Delivery::FishInitCommand,
            Path::new("/it's/launcher"),
            handoff,
            &mut args,
            &mut env,
        );
        assert!(env.is_empty());
        assert_eq!(
            args,
            strings(&[
                "--init-command",
                "source '/x'",
                "--init-command",
                "set -g __paneflow_resume_launcher '/it\\'s/launcher'; set -g __paneflow_resume_handoff '/h/sessions/s/resume-x.handoff'",
            ])
        );
    }

    #[test]
    fn powershell_gets_the_handoff_inside_its_command_string_and_no_environment_variable() {
        let mut args = strings(&["-NoLogo", "-NoExit", "-Command", ". 'C:\\x\\osc7.ps1'"]);
        let mut env = BTreeMap::new();
        deliver(
            Delivery::PowerShellCommand,
            Path::new(r"C:\Program Files\Paneflow\bin\paneflow-resume.exe"),
            Path::new(r"C:\Users\o'neil\.paneflow\sessions\s\resume-x.handoff"),
            &mut args,
            &mut env,
        );
        assert!(env.is_empty());
        assert_eq!(
            args[3],
            r". 'C:\x\osc7.ps1'; & 'C:\Program Files\Paneflow\bin\paneflow-resume.exe' 'C:\Users\o''neil\.paneflow\sessions\s\resume-x.handoff'"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_handoff_is_created_0600_under_its_attempt_name_and_never_overwrites_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let attempt = new_attempt().unwrap();
        let handoff = Handoff {
            attempt: attempt.to_string(),
            cwd: "/work".to_owned(),
            cwd_source: paneflow_resume_handoff::CwdSource::Report,
            program_path: None,
            argv: strings(&["nvim", "-S", "s.vim"]),
            variables: Vec::new(),
        };
        let path = write_handoff(dir.path(), &handoff, &attempt).unwrap();
        assert!(is_handoff_file(path.file_name().unwrap().to_str().unwrap()));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            paneflow_resume_handoff::decode(&std::fs::read_to_string(&path).unwrap()).unwrap(),
            handoff
        );
        assert!(write_handoff(dir.path(), &handoff, &attempt).is_err());
    }

    #[test]
    fn cmd_gets_keep_and_the_script_beside_the_handoff_and_never_skips_autorun() {
        let mut args = strings(&["/d", "/c", "evil"]);
        let mut env = BTreeMap::new();
        deliver(
            Delivery::CmdScript,
            Path::new(r"C:\h\bin\paneflow-resume.exe"),
            Path::new(r"C:\h\sessions\s\resume-0123.handoff"),
            &mut args,
            &mut env,
        );
        assert_eq!(
            env,
            BTreeMap::from([(
                CMD_LAUNCHER_ENV.to_owned(),
                r"C:\h\bin\paneflow-resume.exe".to_owned()
            )])
        );
        assert_eq!(args, strings(&["/k", r"C:\h\sessions\s\resume-0123.cmd"]));
        assert!(!args.iter().any(|arg| arg.eq_ignore_ascii_case("/d")));
    }

    #[test]
    fn every_character_cmd_would_interpret_makes_a_path_unsafe() {
        assert!(cmd_safe_path(Path::new(
            r"C:\Users\John Doe\.paneflow\sessions\s"
        )));
        for unsafe_character in ['&', '<', '>', '(', ')', '@', '^', '|', '%', '"', '!', '\n'] {
            let path = format!(r"C:\Users\a{unsafe_character}b\.paneflow");
            assert!(!cmd_safe_path(Path::new(&path)), "{path:?}");
        }
    }

    #[test]
    fn a_cmd_script_runs_the_launcher_on_the_handoff_then_deletes_itself() {
        let dir = tempfile::tempdir().unwrap();
        let attempt = new_attempt().unwrap();
        let handoff = handoff_path(dir.path(), &attempt);
        let launcher = dir.path().join("paneflow-resume");
        let script_text = cmd_script(&launcher, &handoff).unwrap();
        assert_eq!(
            script_text,
            "@(set \"PANEFLOW_RESUME_LAUNCHER=\" & \"%PANEFLOW_RESUME_LAUNCHER%\" \"%~dpn0.handoff\" & del \"%~f0\" 2>nul & (goto) 2>nul)\r\n"
        );
        assert!(script_text.is_ascii());
        assert_eq!(cmd_script_path(&handoff).with_extension("handoff"), handoff);
        let script = write_cmd_script(&launcher, &handoff).unwrap();
        assert_eq!(script, cmd_script_path(&handoff));
        assert!(is_cmd_script_file(
            script.file_name().unwrap().to_str().unwrap()
        ));
        assert!(write_cmd_script(&launcher, &handoff).is_err());
        std::fs::write(&handoff, b"h").unwrap();
        remove_handoffs_except(dir.path(), None);
        assert!(!script.exists());
        assert!(!handoff.exists());

        let unsafe_dir = dir.path().join("a&b");
        std::fs::create_dir_all(&unsafe_dir).unwrap();
        let unsafe_handoff = handoff_path(&unsafe_dir, &attempt);
        assert_eq!(cmd_script(&launcher, &unsafe_handoff), None);
        assert!(write_cmd_script(&launcher, &unsafe_handoff).is_err());
        assert_eq!(
            cmd_script(&unsafe_dir.join("paneflow-resume"), &handoff),
            None
        );
        assert_eq!(std::fs::read_dir(&unsafe_dir).unwrap().count(), 0);
    }
}
