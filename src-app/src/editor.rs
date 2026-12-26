use std::path::{Path, PathBuf};
use std::process::Command;

use paneflow_process::spawn_detached;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditorKind {
    VsCodeLike,
    Zed,
    Sublime,
    VimFamily,
    GVim,
    Helix,
    Emacs,
    VisualStudio,
    JetBrains,
    Unknown,
}

impl EditorKind {
    fn from_binary_name(name: &str) -> Self {
        let base = Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(name)
            .to_ascii_lowercase();
        match base.as_str() {
            "code" | "code-insiders" | "codium" | "cursor" => Self::VsCodeLike,
            "zed" | "zed-preview" | "zed-nightly" => Self::Zed,
            "subl" | "sublime_text" => Self::Sublime,
            "nvim" | "vim" | "vi" | "nvim-qt" | "mvim" => Self::VimFamily,
            "gvim" => Self::GVim,
            "hx" | "helix" => Self::Helix,
            "emacs" | "emacsclient" => Self::Emacs,
            "devenv" => Self::VisualStudio,
            "webstorm" | "webstorm64" => Self::JetBrains,
            _ => Self::Unknown,
        }
    }

    fn argv_for(self, path: &Path, line: Option<u32>, col: Option<u32>) -> Vec<String> {
        let path_str = path.to_string_lossy().into_owned();
        match self {
            Self::VsCodeLike => {
                let mut args = vec!["-g".to_string()];
                args.push(format_path_line_col(&path_str, line, col));
                args
            }
            Self::Zed | Self::Sublime | Self::Helix => {
                vec![format_path_line_col(&path_str, line, col)]
            }
            Self::VimFamily => {
                let mut args = Vec::new();
                if let Some(l) = line {
                    args.push(format!("+{l}"));
                }
                args.push(path_str);
                args
            }
            Self::GVim => {
                let mut args = Self::VimFamily.argv_for(path, line, col);
                if cfg!(windows) {
                    args.insert(0, "--literal".to_string());
                }
                args
            }
            Self::Emacs => {
                let mut args = Vec::new();
                if let Some(l) = line {
                    let token = match col {
                        Some(c) => format!("+{l}:{c}"),
                        None => format!("+{l}"),
                    };
                    args.push(token);
                }
                args.push(path_str);
                args
            }
            Self::VisualStudio => vec!["/Edit".to_string(), path_str],
            Self::JetBrains => {
                let mut args = Vec::new();
                if let Some(l) = line {
                    args.push("--line".to_string());
                    args.push(l.to_string());
                    if let Some(c) = col {
                        args.push("--column".to_string());
                        args.push(c.saturating_sub(1).to_string());
                    }
                }
                args.push(path_str);
                args
            }
            Self::Unknown => vec![path_str],
        }
    }
}

fn format_path_line_col(path: &str, line: Option<u32>, col: Option<u32>) -> String {
    match (line, col) {
        (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
        (Some(l), None) => format!("{path}:{l}"),
        (None, _) => path.to_string(),
    }
}

fn parse_env_editor(value: &str) -> Option<(String, Vec<String>)> {
    let mut parts = split_editor_command_line(value).into_iter();
    let bin = parts.next()?;
    if bin.is_empty() {
        return None;
    }
    Some((bin, parts.collect()))
}

fn split_editor_command_line(value: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars().peekable();
    let mut quote: Option<char> = None;
    let mut token_started = false;

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => match ch {
                '"' => quote = None,
                '\\' if matches!(chars.peek(), Some('"') | Some('\\')) => {
                    current.push(chars.next().expect("peeked char exists"));
                }
                _ => current.push(ch),
            },
            Some(_) => unreachable!("only single and double quotes are set"),
            None if ch.is_whitespace() => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            None if matches!(ch, '\'' | '"') => {
                quote = Some(ch);
                token_started = true;
            }
            None => {
                current.push(ch);
                token_started = true;
            }
        }
    }

    if token_started {
        args.push(current);
    }
    args
}

fn resolve_editor_command(command: &str) -> PathBuf {
    let path = Path::new(command);
    if path.is_absolute() || path.components().count() > 1 {
        PathBuf::from(command)
    } else {
        crate::app::workspace_ops::resolve_editor_binary(command)
    }
}

const FALLBACK_PROBES: &[&str] = &["code", "cursor", "zed", "subl", "code-insiders", "webstorm"];

const TERMINAL_EDITORS: &[&str] = &[
    "vi", "vim", "nvim", "hx", "helix", "emacs", "nano", "micro", "kak",
];

fn is_terminal_editor(binary: &str) -> bool {
    let name = Path::new(binary)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(binary)
        .to_ascii_lowercase();
    TERMINAL_EDITORS.contains(&name.as_str())
}

fn gui_env_editor(value: &str) -> Option<(String, Vec<String>)> {
    let (bin, args) = parse_env_editor(value)?;
    (!is_terminal_editor(&bin)).then_some((bin, args))
}

#[derive(Debug, PartialEq, Eq)]
enum PreferredEditor {
    Unset,
    System,
    Command { binary: PathBuf, kind: EditorKind },
    Missing { binary: &'static str },
    Unrecognized,
}

fn preset_binary(preset: &str) -> Option<&'static str> {
    match preset {
        "zed" => Some("zed"),
        "cursor" => Some("cursor"),
        "webstorm" => Some("webstorm"),
        "code" => Some("code"),
        "visual_studio" => Some("devenv"),
        _ => None,
    }
}

fn preferred_editor(
    preference: Option<&str>,
    resolve: impl Fn(&str) -> Option<PathBuf>,
) -> PreferredEditor {
    let Some(preset) = preference.map(str::trim).filter(|value| !value.is_empty()) else {
        return PreferredEditor::Unset;
    };
    match preset {
        "auto" => PreferredEditor::Unset,
        "system" => PreferredEditor::System,
        preset => match preset_binary(preset) {
            Some(binary) => match resolve(binary) {
                Some(resolved) => PreferredEditor::Command {
                    binary: resolved,
                    kind: EditorKind::from_binary_name(binary),
                },
                None => PreferredEditor::Missing { binary },
            },
            None => PreferredEditor::Unrecognized,
        },
    }
}

fn resolve_on_path(binary: &str) -> Option<PathBuf> {
    let resolved = resolve_editor_command(binary);
    (resolved != Path::new(binary)).then_some(resolved)
}

pub fn open_at_location(
    path: &Path,
    line: Option<u32>,
    col: Option<u32>,
    preference: Option<&str>,
) -> bool {
    match preferred_editor(preference, resolve_on_path) {
        PreferredEditor::Unset => {}
        PreferredEditor::System => return crate::external_open::open_path(path).is_ok(),
        PreferredEditor::Command { binary, kind } => {
            if try_spawn(&binary.to_string_lossy(), &kind.argv_for(path, line, col)) {
                return true;
            }
        }
        PreferredEditor::Missing { binary } => log::warn!(
            "editor: external_editor needs {binary:?}, which is not on PATH - using $VISUAL, $EDITOR, then the known editors"
        ),
        PreferredEditor::Unrecognized => log::warn!(
            "editor: external_editor {preference:?} is not a known editor - using $VISUAL, $EDITOR, then the known editors"
        ),
    }

    for var in &["VISUAL", "EDITOR"] {
        let Ok(value) = std::env::var(var) else {
            continue;
        };
        if let Some((bin, extra_args)) = gui_env_editor(&value) {
            let kind = EditorKind::from_binary_name(&bin);
            let mut args = extra_args;
            args.extend(kind.argv_for(path, line, col));
            let resolved = resolve_editor_command(&bin);
            if try_spawn(&resolved.to_string_lossy(), &args) {
                return true;
            }
            log::warn!("editor: ${var}={value:?} failed to spawn - falling through");
        } else {
            log::info!("editor: ${var}={value:?} needs a terminal - skipping it");
        }
    }

    for probe in FALLBACK_PROBES {
        let found = resolve_editor_command(probe);
        if found == PathBuf::from(probe) {
            continue;
        }
        let kind = EditorKind::from_binary_name(probe);
        let args = kind.argv_for(path, line, col);
        if try_spawn(&found.to_string_lossy(), &args) {
            return true;
        }
    }

    log::warn!(
        "editor: no graphical $VISUAL/$EDITOR and none of {:?} on PATH - falling back to OS handler",
        FALLBACK_PROBES
    );
    crate::external_open::open_path(path).is_ok()
}

fn try_spawn(bin: &str, args: &[String]) -> bool {
    match spawn_detached(Command::new(bin).args(args)) {
        Ok(()) => {
            log::info!("editor: spawned {bin} {args:?}");
            true
        }
        Err(e) => {
            log::warn!("editor: spawn {bin} {args:?} failed: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_editor_is_never_launched_without_a_terminal() {
        for value in ["vim", "/usr/bin/nvim -p", "hx", "emacs -nw", "NVIM.exe"] {
            assert_eq!(gui_env_editor(value), None, "{value}");
        }
        assert!(
            FALLBACK_PROBES
                .iter()
                .all(|probe| !is_terminal_editor(probe))
        );
        assert_eq!(
            gui_env_editor("code --wait"),
            Some(("code".to_string(), vec!["--wait".to_string()]))
        );
    }

    fn p(s: &str) -> &Path {
        Path::new(s)
    }

    #[test]
    fn editor_kind_recognises_vscode_family() {
        assert_eq!(EditorKind::from_binary_name("code"), EditorKind::VsCodeLike);
        assert_eq!(
            EditorKind::from_binary_name("cursor"),
            EditorKind::VsCodeLike
        );
        assert_eq!(
            EditorKind::from_binary_name("/usr/bin/code"),
            EditorKind::VsCodeLike
        );
        assert_eq!(
            EditorKind::from_binary_name("code.cmd"),
            EditorKind::VsCodeLike
        );
    }

    #[test]
    fn editor_kind_recognises_zed_vim_helix_emacs() {
        assert_eq!(EditorKind::from_binary_name("zed"), EditorKind::Zed);
        assert_eq!(EditorKind::from_binary_name("nvim"), EditorKind::VimFamily);
        assert_eq!(EditorKind::from_binary_name("vim"), EditorKind::VimFamily);
        assert_eq!(EditorKind::from_binary_name("hx"), EditorKind::Helix);
        assert_eq!(EditorKind::from_binary_name("emacs"), EditorKind::Emacs);
        assert_eq!(
            EditorKind::from_binary_name("emacsclient"),
            EditorKind::Emacs
        );
    }

    #[test]
    fn editor_kind_unknown_falls_back() {
        assert_eq!(
            EditorKind::from_binary_name("my-weird-editor"),
            EditorKind::Unknown
        );
        assert_eq!(EditorKind::from_binary_name(""), EditorKind::Unknown);
    }

    #[test]
    fn argv_vscode_uses_g_flag() {
        let args = EditorKind::VsCodeLike.argv_for(p("/tmp/x.rs"), Some(42), Some(7));
        assert_eq!(args, vec!["-g".to_string(), "/tmp/x.rs:42:7".to_string()]);
    }

    #[test]
    fn argv_vim_uses_plus_line_no_col() {
        let args = EditorKind::VimFamily.argv_for(p("/tmp/x.rs"), Some(42), Some(7));
        assert_eq!(args, vec!["+42".to_string(), "/tmp/x.rs".to_string()]);
    }

    #[test]
    fn gvim_reads_brackets_in_a_windows_path_as_they_are_written() {
        let args = EditorKind::from_binary_name("gvim.exe").argv_for(p("n[ab].rs"), Some(4), None);
        let expected: &[&str] = if cfg!(windows) {
            &["--literal", "+4", "n[ab].rs"]
        } else {
            &["+4", "n[ab].rs"]
        };
        assert_eq!(args, expected);
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_wrapper_passes_the_exact_path_on() {
        let folder = tempfile::tempdir().unwrap();
        let wrapper = folder.path().join("wrapper.cmd");
        std::fs::write(
            &wrapper,
            "@\"%SystemRoot%\\System32\\sort.exe\" %* > \"%~dp0got.tmp\"\r\n\
             @ren \"%~dp0got.tmp\" got.txt\r\n",
        )
        .unwrap();
        let got = folder.path().join("got.txt");
        for (checked, lookalike) in [
            ("n[ab].txt", "na.txt"),
            ("n%OS%.txt", "nWindows_NT.txt"),
            ("one&two.txt", "one"),
            ("one^two.txt", "onetwo.txt"),
            ("one!OS!.txt", "oneWindows_NT.txt"),
            ("one two,three;four=(1).txt", "one"),
        ] {
            std::fs::write(folder.path().join(lookalike), "lookalike").unwrap();
            std::fs::write(folder.path().join(checked), "checked").unwrap();
            let args = EditorKind::Unknown.argv_for(&folder.path().join(checked), None, None);
            assert!(try_spawn(&wrapper.to_string_lossy(), &args));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !got.exists() {
                assert!(std::time::Instant::now() < deadline, "{checked}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                std::fs::read_to_string(&got).unwrap().trim(),
                "checked",
                "{checked}"
            );
            std::fs::remove_file(&got).unwrap();
        }
    }

    #[test]
    fn argv_emacs_uses_plus_line_col() {
        let args = EditorKind::Emacs.argv_for(p("/tmp/x.rs"), Some(42), Some(7));
        assert_eq!(args, vec!["+42:7".to_string(), "/tmp/x.rs".to_string()]);
    }

    #[test]
    fn argv_zed_bare_path_colon_line() {
        let args = EditorKind::Zed.argv_for(p("/tmp/x.rs"), Some(42), None);
        assert_eq!(args, vec!["/tmp/x.rs:42".to_string()]);
    }

    #[test]
    fn argv_unknown_drops_location() {
        let args = EditorKind::Unknown.argv_for(p("/tmp/x.rs"), Some(42), Some(7));
        assert_eq!(args, vec!["/tmp/x.rs".to_string()]);
    }

    #[test]
    fn argv_no_line_no_col_just_path() {
        let args = EditorKind::VsCodeLike.argv_for(p("/tmp/x.rs"), None, None);
        assert_eq!(args, vec!["-g".to_string(), "/tmp/x.rs".to_string()]);
    }

    #[test]
    fn parse_env_editor_splits_binary_and_flags() {
        let (bin, args) = parse_env_editor("code --wait").unwrap();
        assert_eq!(bin, "code");
        assert_eq!(args, vec!["--wait".to_string()]);
    }

    #[test]
    fn parse_env_editor_preserves_quoted_windows_binary() {
        let (bin, args) =
            parse_env_editor(r#""C:\Program Files\Microsoft VS Code\bin\code.cmd" --wait"#)
                .unwrap();
        assert_eq!(bin, r"C:\Program Files\Microsoft VS Code\bin\code.cmd");
        assert_eq!(args, vec!["--wait".to_string()]);
    }

    #[test]
    fn parse_env_editor_preserves_quoted_flag_value() {
        let (bin, args) = parse_env_editor(r#"code --profile "Arthur Dev""#).unwrap();
        assert_eq!(bin, "code");
        assert_eq!(
            args,
            vec!["--profile".to_string(), "Arthur Dev".to_string()]
        );
    }

    #[test]
    fn parse_env_editor_empty_is_none() {
        assert!(parse_env_editor("").is_none());
        assert!(parse_env_editor("   ").is_none());
    }

    #[test]
    fn parse_env_editor_only_binary() {
        let (bin, args) = parse_env_editor("nvim").unwrap();
        assert_eq!(bin, "nvim");
        assert!(args.is_empty());
    }

    fn resolve_all(binary: &str) -> Option<PathBuf> {
        Some(PathBuf::from(format!("/opt/editors/{binary}")))
    }

    #[test]
    fn preferred_editor_unset_or_auto_keeps_the_env_lookup() {
        assert_eq!(preferred_editor(None, resolve_all), PreferredEditor::Unset);
        assert_eq!(
            preferred_editor(Some("auto"), resolve_all),
            PreferredEditor::Unset
        );
        assert_eq!(
            preferred_editor(Some("  "), resolve_all),
            PreferredEditor::Unset
        );
    }

    #[test]
    fn preferred_editor_resolves_a_preset_to_its_binary() {
        assert_eq!(
            preferred_editor(Some("zed"), resolve_all),
            PreferredEditor::Command {
                binary: PathBuf::from("/opt/editors/zed"),
                kind: EditorKind::Zed,
            }
        );
        assert_eq!(
            preferred_editor(Some("cursor"), resolve_all),
            PreferredEditor::Command {
                binary: PathBuf::from("/opt/editors/cursor"),
                kind: EditorKind::VsCodeLike,
            }
        );
        assert_eq!(
            preferred_editor(Some("visual_studio"), resolve_all),
            PreferredEditor::Command {
                binary: PathBuf::from("/opt/editors/devenv"),
                kind: EditorKind::VisualStudio,
            }
        );
        assert_eq!(
            preferred_editor(Some("system"), resolve_all),
            PreferredEditor::System
        );
    }

    #[test]
    fn preferred_editor_reports_a_missing_binary() {
        assert_eq!(
            preferred_editor(Some("webstorm"), |_| None),
            PreferredEditor::Missing { binary: "webstorm" }
        );
        assert_eq!(
            preferred_editor(Some("notepad++"), resolve_all),
            PreferredEditor::Unrecognized
        );
    }

    #[test]
    fn every_settings_preset_is_understood_and_accepted_by_the_schema() {
        let schema_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../schemas/paneflow.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(schema_path).expect("schema"))
                .expect("schema JSON");
        let mut schema_values: Vec<&str> = schema["properties"]["external_editor"]["enum"]
            .as_array()
            .expect("external_editor enum")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let mut preset_values: Vec<&str> = crate::settings::tabs::general::EDITOR_PRESETS
            .iter()
            .map(|(_, value)| *value)
            .collect();
        schema_values.sort_unstable();
        preset_values.sort_unstable();
        assert_eq!(schema_values, preset_values);
        for value in preset_values {
            assert_ne!(
                preferred_editor(Some(value), resolve_all),
                PreferredEditor::Unrecognized,
                "{value}"
            );
        }
    }

    #[test]
    fn argv_jetbrains_takes_line_and_a_zero_based_column() {
        let args = EditorKind::JetBrains.argv_for(p("/x.ts"), Some(4), Some(2));
        assert_eq!(args, vec!["--line", "4", "--column", "1", "/x.ts"]);
        let bare = EditorKind::JetBrains.argv_for(p("/x.ts"), None, Some(2));
        assert_eq!(bare, vec!["/x.ts"]);
        assert_eq!(
            EditorKind::from_binary_name("webstorm64.exe"),
            EditorKind::JetBrains
        );
    }

    #[test]
    fn argv_visual_studio_opens_the_file_for_editing() {
        let args = EditorKind::VisualStudio.argv_for(p("C:/x.rs"), Some(4), Some(2));
        assert_eq!(args, vec!["/Edit".to_string(), "C:/x.rs".to_string()]);
    }

    #[test]
    fn format_path_line_col_combinations() {
        assert_eq!(format_path_line_col("x.rs", None, None), "x.rs");
        assert_eq!(format_path_line_col("x.rs", Some(1), None), "x.rs:1");
        assert_eq!(format_path_line_col("x.rs", Some(1), Some(2)), "x.rs:1:2");
        assert_eq!(format_path_line_col("x.rs", None, Some(7)), "x.rs");
    }
}
