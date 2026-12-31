use paneflow_host::pane_facts::{ForegroundProcess, ProcessRef, ProgramRecord};
use paneflow_program_resume::rules::{PathStyle, is_shell};

use crate::agent_launcher::TerminalAgent;
use crate::terminal::TerminalState;

pub(crate) const NO_PROGRAM_TEXT: &str = "Shell";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneText {
    pub(crate) text: String,
    pub(crate) directory_start: Option<usize>,
}

impl PaneText {
    pub(crate) fn plain(text: &str) -> Self {
        Self {
            text: text.to_string(),
            directory_start: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PaneTextFacts<'a> {
    pub(crate) name: Option<&'a str>,
    pub(crate) title: Option<&'a str>,
    pub(crate) title_owner: Option<&'a ProcessRef>,
    pub(crate) foreground: Option<&'a ForegroundProcess>,
    pub(crate) cwd: Option<&'a str>,
    pub(crate) program: Option<&'a str>,
    pub(crate) prefer_generated_titles: bool,
    pub(crate) home: Option<&'a str>,
}

impl<'a> PaneTextFacts<'a> {
    pub(crate) fn of(
        terminal: &'a TerminalState,
        prefer_generated_titles: bool,
        home: Option<&'a str>,
    ) -> Self {
        let facts = &terminal.pane_facts;
        Self {
            name: terminal.custom_name.as_deref(),
            title: terminal
                .program_title
                .as_deref()
                .filter(|title| !crate::terminal::is_executable_path_title(title)),
            title_owner: facts.title_owner.as_ref(),
            foreground: facts.foreground.as_ref(),
            cwd: terminal.reported_cwd.as_deref(),
            program: recognized_program(facts.foreground.as_ref(), &facts.program_records)
                .or(terminal.detected_agent)
                .map(TerminalAgent::display_name),
            prefer_generated_titles,
            home,
        }
    }
}

pub(crate) fn home_text() -> Option<&'static str> {
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| dirs::home_dir().map(|home| home.to_string_lossy().into_owned()))
        .as_deref()
}

pub(crate) fn prefer_generated_titles(cx: &gpui::App) -> bool {
    crate::config_snapshot::current(cx)
        .terminal
        .as_ref()
        .is_none_or(paneflow_config::schema::TerminalConfig::resolved_prefer_generated_titles)
}

pub(crate) fn of_terminal(terminal: &TerminalState, prefer_generated_titles: bool) -> PaneText {
    pane_text(PaneTextFacts::of(
        terminal,
        prefer_generated_titles,
        home_text(),
    ))
}

pub(crate) fn of_session(
    row: Option<&paneflow_agents::host_row::HostAgentRow>,
    name: Option<&str>,
    cwd: Option<&str>,
    prefer_generated_titles: bool,
) -> String {
    text_of_session(row, name, cwd, prefer_generated_titles).text
}

pub(crate) fn text_of_session(
    row: Option<&paneflow_agents::host_row::HostAgentRow>,
    name: Option<&str>,
    cwd: Option<&str>,
    prefer_generated_titles: bool,
) -> PaneText {
    let facts = row.map(|row| &row.pane_facts);
    let foreground = facts.and_then(|facts| facts.foreground.as_ref());
    let text = pane_text(PaneTextFacts {
        name,
        title: row
            .and_then(|row| row.program_title.as_deref())
            .filter(|title| !crate::terminal::is_executable_path_title(title)),
        title_owner: facts.and_then(|facts| facts.title_owner.as_ref()),
        foreground,
        cwd: None,
        program: row
            .and_then(program_of_row)
            .map(TerminalAgent::display_name),
        prefer_generated_titles,
        home: home_text(),
    });
    let directory = foreground
        .and_then(|foreground| foreground.cwd.as_deref())
        .or(cwd);
    if text.text == NO_PROGRAM_TEXT {
        return program_with_directory(NO_PROGRAM_TEXT, directory, home_text());
    }
    text
}

pub(crate) fn program_of_row(
    row: &paneflow_agents::host_row::HostAgentRow,
) -> Option<TerminalAgent> {
    recognized_program(
        row.pane_facts.foreground.as_ref(),
        &row.pane_facts.program_records,
    )
    .or(row.runtime)
}

pub(crate) fn pane_text(facts: PaneTextFacts<'_>) -> PaneText {
    if let Some(name) = meaningful(facts.name) {
        return PaneText::plain(name);
    }
    if let Some(title) = meaningful(facts.title)
        && title_names_the_pane(&facts)
    {
        return PaneText::plain(title);
    }
    let Some(program) =
        meaningful(facts.program).or_else(|| facts.foreground.and_then(process_label))
    else {
        return PaneText::plain(NO_PROGRAM_TEXT);
    };
    let cwd = meaningful(facts.cwd).or_else(|| {
        facts
            .foreground
            .and_then(|foreground| meaningful(foreground.cwd.as_deref()))
    });
    program_with_directory(program, cwd, facts.home)
}

fn meaningful(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.trim().is_empty())
}

fn title_names_the_pane(facts: &PaneTextFacts<'_>) -> bool {
    let Some(owner) = facts.title_owner else {
        return true;
    };
    if !is_shell_name(&owner.name) {
        return true;
    }
    !facts.prefer_generated_titles
        && meaningful(facts.program).is_none()
        && facts
            .foreground
            .is_some_and(|foreground| foreground.pid == owner.pid)
}

pub(crate) fn is_shell_name(name: &str) -> bool {
    is_shell(name, PathStyle::Windows)
}

fn process_label(foreground: &ForegroundProcess) -> Option<&str> {
    foreground
        .argv0
        .as_deref()
        .map(|argv0| argv0.strip_prefix('-').unwrap_or(argv0))
        .filter(|argv0| !argv0.is_empty())
        .or_else(|| meaningful(Some(foreground.name.as_str())))
}

fn recognized_program(
    foreground: Option<&ForegroundProcess>,
    records: &[ProgramRecord],
) -> Option<TerminalAgent> {
    records
        .iter()
        .filter(|record| !record.app.is_empty())
        .filter(|record| {
            record
                .owner_pid
                .is_none_or(|owner| foreground.is_some_and(|foreground| foreground.pid == owner))
        })
        .filter_map(|record| {
            TerminalAgent::from_status_app(&record.app).map(|agent| (record.updated_at_ms, agent))
        })
        .max_by_key(|(updated_at_ms, _)| *updated_at_ms)
        .map(|(_, agent)| agent)
}

pub(crate) fn program_of_terminal(terminal: &TerminalState) -> Option<TerminalAgent> {
    recognized_program(
        terminal.pane_facts.foreground.as_ref(),
        &terminal.pane_facts.program_records,
    )
    .or(terminal.detected_agent)
}

pub(crate) fn of_surface(
    surface: &paneflow_layout::Surface,
    row: Option<&paneflow_agents::host_row::HostAgentRow>,
    prefer_generated_titles: bool,
) -> PaneText {
    if surface.is_terminal() || surface.has_session() {
        return text_of_session(
            row,
            surface.display_name(),
            surface.definition.cwd.as_deref(),
            prefer_generated_titles,
        );
    }
    PaneText::plain(
        surface
            .display_name()
            .unwrap_or_else(|| surface.type_name()),
    )
}

pub(crate) fn directory_of_row(row: &paneflow_agents::host_row::HostAgentRow) -> Option<String> {
    let foreground = row.pane_facts.foreground.as_ref()?;
    meaningful(foreground.cwd.as_deref())
        .map(|directory| tilde_directory(directory, home_text().unwrap_or_default()))
}

pub(crate) fn directory_of_terminal(terminal: &TerminalState) -> Option<String> {
    let foreground = terminal.pane_facts.foreground.as_ref();
    meaningful(terminal.reported_cwd.as_deref())
        .or_else(|| foreground.and_then(|foreground| meaningful(foreground.cwd.as_deref())))
        .map(|directory| tilde_directory(directory, home_text().unwrap_or_default()))
}

pub(crate) fn program_with_directory(
    program: &str,
    directory: Option<&str>,
    home: Option<&str>,
) -> PaneText {
    let base = program_base_name(program);
    let Some(directory) = directory.filter(|directory| !directory.is_empty()) else {
        return PaneText::plain(base);
    };
    let directory = tilde_directory(directory, home.unwrap_or_default());
    PaneText {
        text: format!("{base} {directory}"),
        directory_start: Some(base.len() + 1),
    }
}

fn program_base_name(program: &str) -> &str {
    let base = program
        .rfind(['/', '\\'])
        .map_or(program, |separator| &program[separator + 1..]);
    match base.len().checked_sub(4) {
        Some(stem) if stem > 0 && ends_with_ignoring_case(base, ".exe") => &base[..stem],
        _ => base,
    }
}

fn ends_with_ignoring_case(text: &str, suffix: &str) -> bool {
    text.len() >= suffix.len()
        && text
            .get(text.len() - suffix.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

const WSL_PREFIXES: [&str; 2] = ["\\\\wsl.localhost\\", "\\\\wsl$\\"];

fn wsl_path(directory: &str) -> Option<String> {
    let rest = WSL_PREFIXES.iter().find_map(|prefix| {
        directory
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &directory[prefix.len()..])
    })?;
    Some(match rest.find('\\') {
        Some(distro_end) => rest[distro_end..].replace('\\', "/"),
        None => "/".to_string(),
    })
}

fn wsl_home(path: &str) -> Option<&str> {
    if let Some(user_and_rest) = path.strip_prefix("/home/") {
        let end = user_and_rest
            .find('/')
            .map_or(path.len(), |slash| "/home/".len() + slash);
        return Some(&path[..end]);
    }
    path.starts_with("/root").then_some("/root")
}

fn tilde_directory(directory: &str, home: &str) -> String {
    let path = wsl_path(directory).unwrap_or_else(|| directory.to_string());
    let home = if path.starts_with('/') && home.contains('\\') {
        wsl_home(&path).unwrap_or_default()
    } else {
        home
    };
    if home.is_empty() {
        return path;
    }
    if home.contains('\\') {
        let home = home.strip_suffix('\\').unwrap_or(home);
        let Some(rest) = path
            .get(..home.len())
            .filter(|head| head.eq_ignore_ascii_case(home))
            .map(|_| &path[home.len()..])
        else {
            return path;
        };
        if rest.is_empty() || rest == "\\" || rest == "/" {
            return "~".to_string();
        }
        if rest.starts_with(['\\', '/']) {
            return format!("~{rest}");
        }
        return path;
    }
    if path == home {
        return "~".to_string();
    }
    match path.strip_prefix(home).filter(|rest| rest.starts_with('/')) {
        Some(rest) => format!("~{rest}"),
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory_of(text: &PaneText) -> Option<&str> {
        text.directory_start
            .and_then(|start| text.text.get(start..))
    }

    fn foreground(pid: u32, name: &str, cwd: Option<&str>) -> ForegroundProcess {
        ForegroundProcess {
            pid,
            name: name.to_string(),
            argv0: None,
            cwd: cwd.map(str::to_string),
        }
    }

    fn owner(pid: u32, name: &str) -> ProcessRef {
        ProcessRef {
            pid,
            name: name.to_string(),
        }
    }

    #[test]
    fn a_user_name_wins_and_a_blank_one_does_not() {
        let named = pane_text(PaneTextFacts {
            name: Some("api"),
            title: Some("Exploration"),
            ..PaneTextFacts::default()
        });
        assert_eq!(named.text, "api");
        let blank = pane_text(PaneTextFacts {
            name: Some("   "),
            ..PaneTextFacts::default()
        });
        assert_eq!(blank.text, NO_PROGRAM_TEXT);
    }

    #[test]
    fn a_program_title_names_the_pane_and_a_shell_title_does_not() {
        let claude = owner(10, "claude.exe");
        let agent = pane_text(PaneTextFacts {
            title: Some("Exploration du résumé"),
            title_owner: Some(&claude),
            ..PaneTextFacts::default()
        });
        assert_eq!(agent.text, "Exploration du résumé");

        let pwsh = owner(11, "pwsh.exe");
        let shell = foreground(11, "pwsh.exe", Some("C:\\Users\\a\\dev"));
        let preferred = PaneTextFacts {
            title: Some("PS C:\\Users\\a\\dev>"),
            title_owner: Some(&pwsh),
            foreground: Some(&shell),
            prefer_generated_titles: true,
            home: Some("C:\\Users\\a"),
            ..PaneTextFacts::default()
        };
        assert_eq!(pane_text(preferred).text, "pwsh ~\\dev");
        let not_preferred = PaneTextFacts {
            prefer_generated_titles: false,
            ..preferred
        };
        assert_eq!(pane_text(not_preferred).text, "PS C:\\Users\\a\\dev>");
        let recognized = PaneTextFacts {
            program: Some("Claude Code"),
            ..not_preferred
        };
        assert_eq!(pane_text(recognized).text, "Claude Code ~\\dev");
    }

    #[test]
    fn the_shell_list_has_nineteen_names() {
        for shell in [
            "sh",
            "bash",
            "zsh",
            "fish",
            "dash",
            "ash",
            "ksh",
            "mksh",
            "csh",
            "tcsh",
            "nu",
            "nushell",
            "xonsh",
            "elvish",
            "yash",
            "pwsh",
            "powershell",
            "cmd",
            "wsl",
        ] {
            assert!(is_shell_name(shell), "{shell}");
            assert!(
                is_shell_name(&format!("{}.exe", shell.to_uppercase())),
                "{shell}"
            );
        }
        assert!(!is_shell_name("node"));
        assert!(!is_shell_name("claude.exe"));
    }

    #[test]
    fn the_program_label_falls_back_from_argv0_to_the_name_and_drops_exe() {
        let mut login = foreground(3, "bash", Some("/home/a/x"));
        login.argv0 = Some("-bash".to_string());
        assert_eq!(
            pane_text(PaneTextFacts {
                foreground: Some(&login),
                home: Some("/home/a"),
                ..PaneTextFacts::default()
            })
            .text,
            "bash ~/x"
        );
        let mut windows = foreground(4, "pwsh.exe", None);
        windows.argv0 = Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe".to_string());
        assert_eq!(
            pane_text(PaneTextFacts {
                foreground: Some(&windows),
                ..PaneTextFacts::default()
            }),
            PaneText::plain("pwsh")
        );
    }

    #[test]
    fn the_directory_starts_after_the_program_and_a_space() {
        let text = program_with_directory("htop", Some("/home/a/src"), Some("/home/a"));
        assert_eq!(text.text, "htop ~/src");
        assert_eq!(directory_of(&text), Some("~/src"));
    }

    #[test]
    fn directory_labels_shorten_only_the_home_prefix() {
        let windows = Some("C:\\Users\\a");
        let cases = [
            ("c:\\users\\A", windows, "~"),
            ("C:\\Users\\a\\", windows, "~"),
            ("C:\\Users\\a\\dev\\x", windows, "~\\dev\\x"),
            ("C:\\Users\\ab\\x", windows, "C:\\Users\\ab\\x"),
            ("\\\\wsl.localhost\\Ubuntu\\home\\a\\x", windows, "~/x"),
            ("\\\\wsl$\\Ubuntu\\etc", windows, "/etc"),
            ("\\\\wsl$\\Ubuntu\\root\\y", windows, "~/y"),
            ("\\\\wsl$\\Ubuntu", windows, "/"),
            ("D:\\work", windows, "D:\\work"),
            ("/home/a", Some("/home/a"), "~"),
            ("/home/a/x", Some("/home/a"), "~/x"),
            ("/home/ab", Some("/home/a"), "/home/ab"),
            ("/tmp", None, "/tmp"),
        ];
        for (directory, home, expected) in cases {
            assert_eq!(
                directory_of(&program_with_directory("sh", Some(directory), home)),
                Some(expected),
                "{directory}"
            );
        }
    }
}
