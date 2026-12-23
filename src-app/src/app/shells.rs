use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, SharedString, Styled, Window, img, px,
    svg,
};
use paneflow_config::schema::{PaneFlowConfig, Shell, ShellConfig, TerminalSurfaceProfile};
use serde_json::Value;

use crate::PaneFlowApp;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::terminal::shell::available_shells;
use crate::widgets::text_input::TextInput;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellIcon {
    CommandPrompt,
    PowerShell,
    Wsl,
    Bash,
    Terminal,
}

fn program_stem(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_string()
}

impl ShellIcon {
    pub(crate) fn of(shell: &Shell) -> Self {
        match program_stem(&shell.program_label()).as_str() {
            "cmd" => Self::CommandPrompt,
            "powershell" | "pwsh" => Self::PowerShell,
            "wsl" => Self::Wsl,
            "bash" => Self::Bash,
            _ => Self::Terminal,
        }
    }

    pub(crate) fn render(self, size: f32) -> AnyElement {
        let ui = crate::theme::active_palette();
        let light = ui.background.l > 0.5;
        let path = match (self, light) {
            (Self::CommandPrompt, _) => "icons/shells/cmd.svg",
            (Self::Wsl, _) => "icons/shells/wsl.svg",
            (Self::PowerShell, true) => "icons/files/light/powershell.svg",
            (Self::PowerShell, false) => "icons/files/dark/powershell.svg",
            (Self::Bash, true) => "icons/files/light/bash.svg",
            (Self::Bash, false) => "icons/files/dark/bash.svg",
            (Self::Terminal, _) => {
                return svg()
                    .path("icons/terminal.svg")
                    .size(px(size))
                    .flex_none()
                    .text_color(ui.text_muted_color)
                    .into_any_element();
            }
        };
        img(path).size(px(size)).flex_none().into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StartupChoice {
    pub(crate) label: String,
    pub(crate) icon: Option<ShellIcon>,
    pub(crate) value: Value,
    pub(crate) selected: bool,
}

pub(crate) fn startup_choices(config: &PaneFlowConfig) -> Vec<StartupChoice> {
    let stored = crate::app::settings::normalized_shell_setting(config.default_shell.as_deref());
    let shells: Vec<Shell> = available_shells(config)
        .into_iter()
        .filter(|shell| !shell.admin)
        .collect();
    let current = shells
        .iter()
        .find(|shell| shell.id == stored)
        .or_else(|| shells.iter().find(|shell| names_builtin(stored, shell)))
        .map(|shell| shell.id.clone());
    std::iter::once(StartupChoice {
        label: "Default".to_string(),
        icon: None,
        value: Value::Null,
        selected: stored.is_empty(),
    })
    .chain(shells.into_iter().map(|shell| StartupChoice {
        icon: Some(ShellIcon::of(&shell)),
        selected: current.as_deref() == Some(shell.id.as_str()),
        value: Value::String(shell.id),
        label: shell.name,
    }))
    .collect()
}

fn names_builtin(stored: &str, shell: &Shell) -> bool {
    if stored.is_empty() || !shell.builtin {
        return false;
    }
    let command = program_stem(&shell.command);
    if !stored.contains(['/', '\\']) {
        return match program_stem(stored).as_str() {
            "pwsh" => command == "powershell",
            "powershell" => false,
            bare => bare == command,
        };
    }
    #[cfg(windows)]
    {
        command == "bash"
            && crate::terminal::shell::find_windows_git_bash()
                .is_some_and(|git_bash| git_bash.eq_ignore_ascii_case(&stored.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        ["/bin/", "/usr/bin/"]
            .iter()
            .any(|dir| stored.strip_prefix(dir) == Some(command.as_str()))
    }
}

pub(crate) enum ShellDialog {
    Edit {
        shell: Option<Shell>,
        admin: bool,
        error: Option<SharedString>,
    },
    Remove(Shell),
    Reset,
}

pub(crate) struct ShellsPage {
    pub(crate) dialog: Option<ShellDialog>,
    pub(crate) custom_startup: bool,
    pub(crate) startup_command: Entity<TextInput>,
    pub(crate) name: Entity<TextInput>,
    pub(crate) command: Entity<TextInput>,
}

impl ShellsPage {
    pub(crate) fn new(cx: &mut Context<PaneFlowApp>) -> Self {
        let mut input = |placeholder: &'static str, name: &'static str| {
            let input = cx.new(|cx| TextInput::new("", placeholder, cx).with_accessible_name(name));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        };
        #[cfg(windows)]
        let (name, command) = (
            "Git Bash",
            r#""C:\Program Files\Git\bin\bash.exe" --login -i"#,
        );
        #[cfg(not(windows))]
        let (name, command) = ("Login bash", "/bin/bash --login -i");
        Self {
            dialog: None,
            custom_startup: false,
            startup_command: input(command, "Startup command"),
            name: input(name, "Shell name"),
            command: input(command, "Shell command"),
        }
    }

    pub(crate) fn close(&mut self) {
        self.dialog = None;
        self.custom_startup = false;
    }
}

impl PaneFlowApp {
    pub(crate) fn save_shell_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.shells_page.name.read(cx).value().trim().to_string();
        let command = self.shells_page.command.read(cx).value().trim().to_string();
        match self.shells_page.dialog.as_mut() {
            Some(ShellDialog::Edit {
                shell,
                admin,
                error,
            }) => {
                if name.is_empty() || command.is_empty() {
                    *error = Some("Add a name and a command first".into());
                    cx.notify();
                    return;
                }
                let saved = Shell {
                    id: match shell {
                        Some(shell) => shell.id.clone(),
                        None => self.cached_config.new_shell_id(&name),
                    },
                    name,
                    command,
                    admin: *admin,
                    builtin: shell.as_ref().is_some_and(|shell| shell.builtin),
                };
                let shells = self.cached_config.shells_with(&saved);
                self.persist_shells(shells, cx);
            }
            Some(ShellDialog::Remove(shell)) => {
                let shells = self.cached_config.shells_without(&shell.id);
                self.persist_shells(shells, cx);
            }
            Some(ShellDialog::Reset) => {
                self.persist_shells(Default::default(), cx);
                self.show_toast("Shells are back to their defaults", cx);
            }
            None => return,
        }
        self.close_shell_dialog(window, cx);
    }

    fn persist_shells(
        &mut self,
        shells: std::collections::BTreeMap<String, ShellConfig>,
        cx: &mut Context<Self>,
    ) {
        let listed = |config: &PaneFlowConfig| {
            config
                .default_shell
                .as_deref()
                .and_then(|id| config.listed_shell(id.trim()))
                .is_some_and(|shell| !shell.admin)
        };
        let was_listed = listed(&self.cached_config);
        let value = if shells.is_empty() {
            Value::Null
        } else {
            serde_json::to_value(shells).unwrap_or_default()
        };
        self.persist_setting(false, "shells", value, cx);
        if was_listed && !listed(&self.cached_config) {
            self.persist_setting(false, "default_shell", Value::Null, cx);
        }
    }

    pub(crate) fn close_shell_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shells_page.dialog = None;
        self.settings_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn open_listed_shell(
        &mut self,
        shell: Shell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if shell.admin {
            let cwd = self
                .focused_or_first_pane(window, cx)
                .and_then(|pane| self.new_surface_cwd(&pane, pane.read(cx).workspace_id, cx));
            self.open_admin_shell(shell, cwd, cx);
            return;
        }
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return;
        };
        self.open_tab_with_surface(
            ws_idx,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch {
                command: None,
                env: None,
                cwd: None,
                shell: Some(shell.id),
            },
            window,
            cx,
        );
    }

    pub(crate) fn open_admin_shell(
        &mut self,
        shell: Shell,
        cwd: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let name = shell.name.clone();
            let outcome = smol::unblock(move || start_elevated(&shell, cwd.as_deref())).await;
            if let Err(error) = outcome {
                let _ = this.update(cx, |this, cx| {
                    this.show_toast(format!("Could not open {name}: {error}"), cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(windows)]
fn start_elevated(shell: &Shell, cwd: Option<&std::path::Path>) -> Result<(), String> {
    use crate::update::windows::msi::{shell_execute_parameters, wide_null};
    use std::ffi::{OsStr, OsString};
    use windows_sys::Win32::Foundation::ERROR_CANCELLED;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let (program, args) = crate::terminal::shell::find_shell(shell)
        .ok_or_else(|| format!("{} was not found", shell.command))?;
    let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let verb = wide_null(OsStr::new("runas"));
    let file = wide_null(OsStr::new(&program));
    let parameters = wide_null(OsStr::new(&shell_execute_parameters(&args)));
    let directory = cwd
        .filter(|cwd| cwd.is_dir())
        .map(|cwd| wide_null(cwd.as_os_str()));

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.lpDirectory = directory
        .as_ref()
        .map_or(std::ptr::null(), |directory| directory.as_ptr());
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
        return Ok(());
    }
    Err(error.to_string())
}

#[cfg(not(windows))]
fn start_elevated(shell: &Shell, _cwd: Option<&std::path::Path>) -> Result<(), String> {
    Err(format!("{} cannot run as administrator here", shell.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(stored: Option<&str>) -> Option<Value> {
        let config = PaneFlowConfig {
            default_shell: stored.map(str::to_string),
            ..Default::default()
        };
        startup_choices(&config)
            .into_iter()
            .find(|choice| choice.selected)
            .map(|choice| choice.value)
    }

    #[test]
    fn the_startup_choice_follows_the_stored_shell() {
        assert_eq!(selected(None), Some(Value::Null));
        assert_eq!(selected(Some("/opt/tools/my-shell -i")), None);
        let bundled = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let id = if cfg!(windows) { "cmd" } else { "sh" };
        assert_eq!(selected(Some(bundled)), Some(Value::from(id)));
        assert_eq!(selected(Some(id)), Some(Value::from(id)));
    }

    #[test]
    fn an_admin_shell_is_never_offered_at_startup() {
        let config: PaneFlowConfig = serde_json::from_value(serde_json::json!({
            "shells": { "root": { "name": "Root", "command": "cmd.exe", "admin": true } }
        }))
        .expect("a config");
        let offered = startup_choices(&config)
            .iter()
            .any(|choice| choice.value == "root");
        assert_eq!(offered, !cfg!(windows));
    }

    #[cfg(windows)]
    #[test]
    fn a_wsl_bash_path_is_not_taken_for_git_bash() {
        assert_eq!(selected(Some(r"C:\Windows\System32\bash.exe")), None);
        assert_eq!(selected(Some("powershell.exe")), None);
    }
}
