use std::path::{Path, PathBuf};

use serde_json::Value;

pub const LEGACY_GROK_HOOK_EVENTS: [&str; 5] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
];
const HOOK_PROGRAMS: [&str; 2] = ["paneflow-ai-hook", "paneflow-ai-hook.exe"];
const LEASES_DIR: &str = ".paneflow-hook-leases";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyGrokHookReport {
    pub removed: Vec<PathBuf>,
    pub kept: Vec<String>,
}

impl LegacyGrokHookReport {
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.removed
            .iter()
            .map(|path| {
                format!(
                    "removed {}, which Paneflow 0.16 and earlier wrote for Grok",
                    path.display()
                )
            })
            .chain(self.kept.iter().cloned())
            .collect()
    }
}

#[must_use]
pub fn legacy_grok_hooks_dir(home: &Path) -> PathBuf {
    home.join(".grok").join("hooks")
}

#[must_use]
pub fn remove_legacy_grok_hooks(home: &Path) -> LegacyGrokHookReport {
    let mut report = LegacyGrokHookReport::default();
    let hooks = legacy_grok_hooks_dir(home);
    if !is_real_dir(&hooks) {
        return report;
    }
    remove_hook_file(&hooks.join("paneflow.json"), &mut report);
    remove_leases(&hooks.join(LEASES_DIR), &mut report);
    report
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn remove_hook_file(path: &Path, report: &mut LegacyGrokHookReport) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.file_type().is_file() {
        report
            .kept
            .push(format!("kept {}: it is not a regular file", path.display()));
        return;
    }
    let verdict = std::fs::read(path)
        .map_err(|error| format!("it could not be read: {error}"))
        .and_then(|bytes| written_by_paneflow(&bytes));
    match verdict.and_then(|()| {
        std::fs::remove_file(path).map_err(|error| format!("it could not be removed: {error}"))
    }) {
        Ok(()) => report.removed.push(path.to_path_buf()),
        Err(reason) => report
            .kept
            .push(format!("kept {}: {reason}", path.display())),
    }
}

fn written_by_paneflow(bytes: &[u8]) -> Result<(), String> {
    let root: Value =
        serde_json::from_slice(bytes).map_err(|_| "it is not valid JSON".to_string())?;
    let root = root
        .as_object()
        .ok_or_else(|| "it is not a JSON object".to_string())?;
    if root.len() != 1 {
        return Err("it holds keys other than hooks".to_string());
    }
    let events = root
        .get("hooks")
        .and_then(Value::as_object)
        .ok_or_else(|| "it holds no hooks object".to_string())?;
    if events.is_empty() {
        return Err("it declares no hook".to_string());
    }
    for (event, groups) in events {
        if !LEGACY_GROK_HOOK_EVENTS.contains(&event.as_str()) {
            return Err(format!("it hooks {event}, which Paneflow never hooked"));
        }
        let groups = groups
            .as_array()
            .filter(|groups| !groups.is_empty())
            .ok_or_else(|| format!("its {event} hooks are not a list"))?;
        for group in groups {
            check_group(event, group)?;
        }
    }
    Ok(())
}

fn check_group(event: &str, group: &Value) -> Result<(), String> {
    let group = group
        .as_object()
        .ok_or_else(|| format!("a {event} entry is not an object"))?;
    if group.keys().any(|key| key != "hooks" && key != "matcher") {
        return Err(format!("a {event} entry holds keys Paneflow never wrote"));
    }
    let handlers = group
        .get("hooks")
        .and_then(Value::as_array)
        .filter(|handlers| !handlers.is_empty())
        .ok_or_else(|| format!("a {event} entry holds no handler"))?;
    for handler in handlers {
        let handler = handler
            .as_object()
            .ok_or_else(|| format!("a {event} handler is not an object"))?;
        if handler.get("type").and_then(Value::as_str) != Some("command")
            || handler
                .keys()
                .any(|key| !matches!(key.as_str(), "type" | "command" | "timeout"))
        {
            return Err(format!("a {event} handler is not a Paneflow command"));
        }
        let command = handler
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !runs_the_hook_helper(command, event) {
            return Err(format!("a {event} handler runs another program"));
        }
    }
    Ok(())
}

fn runs_the_hook_helper(command: &str, event: &str) -> bool {
    let tokens: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .filter(|token| !token.is_empty())
        .collect();
    tokens.windows(2).any(|pair| {
        let program = pair[0].rsplit(['/', '\\']).next().unwrap_or_default();
        HOOK_PROGRAMS.contains(&program) && pair[1] == event
    })
}

fn remove_leases(leases: &Path, report: &mut LegacyGrokHookReport) {
    if !is_real_dir(leases) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(leases) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let named_by_hash = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.len() == 16 && name.bytes().all(is_lower_hex));
        if !named_by_hash || !is_real_dir(&path) || !holds_only_leases(&path) {
            report.kept.push(format!(
                "kept {}: it is not a Paneflow hook lease folder",
                path.display()
            ));
            continue;
        }
        if std::fs::remove_dir_all(&path).is_err() {
            report
                .kept
                .push(format!("kept {}: it could not be removed", path.display()));
        }
    }
    if std::fs::remove_dir(leases).is_ok() {
        report.removed.push(leases.to_path_buf());
    }
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn holds_only_leases(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).all(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".lease"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler(command: &str) -> Value {
        serde_json::json!([{ "hooks": [{ "command": command, "timeout": 5, "type": "command" }] }])
    }

    fn hook_file(command_for: impl Fn(&str) -> String) -> String {
        let hooks: serde_json::Map<String, Value> = LEGACY_GROK_HOOK_EVENTS
            .iter()
            .map(|event| ((*event).to_string(), handler(&command_for(event))))
            .collect();
        serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).unwrap()
    }

    fn unix_file(dir: &Path) -> String {
        let helper = dir.join("paneflow-ai-hook");
        hook_file(|event| format!("{} {event}", helper.display()))
    }

    fn windows_file() -> String {
        hook_file(|event| {
            format!(
                "powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"& 'C:/Program Files/PaneFlow/bin/paneflow-ai-hook.exe' {event}\""
            )
        })
    }

    struct Home {
        root: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Self {
            Self {
                root: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self) -> &Path {
            self.root.path()
        }

        fn hooks(&self) -> PathBuf {
            legacy_grok_hooks_dir(self.path())
        }

        fn file(&self) -> PathBuf {
            self.hooks().join("paneflow.json")
        }

        fn write(&self, text: &str) {
            std::fs::create_dir_all(self.hooks()).unwrap();
            std::fs::write(self.file(), text).unwrap();
        }

        fn lease_dir(&self) -> PathBuf {
            self.hooks().join(LEASES_DIR).join("e27cac298e0af373")
        }

        fn write_lease(&self) {
            std::fs::create_dir_all(self.lease_dir()).unwrap();
            std::fs::write(self.lease_dir().join("31812-ThreadId(1)-1.lease"), b"").unwrap();
        }
    }

    #[test]
    fn the_unix_hook_file_of_paneflow_0_16_is_removed() {
        let home = Home::new();
        home.write(&unix_file(&home.path().join(".paneflow").join("bin")));
        let report = remove_legacy_grok_hooks(home.path());
        assert!(!home.file().exists());
        assert_eq!(report.removed, [home.file()]);
        assert!(report.kept.is_empty(), "{:?}", report.kept);
    }

    #[test]
    fn the_windows_hook_file_of_paneflow_0_16_is_removed() {
        let home = Home::new();
        home.write(&windows_file());
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(!home.file().exists());
    }

    #[test]
    fn a_lease_folder_holding_only_leases_is_removed_with_its_empty_parent() {
        let home = Home::new();
        home.write(&windows_file());
        home.write_lease();
        let report = remove_legacy_grok_hooks(home.path());
        assert!(!home.lease_dir().exists());
        assert!(!home.hooks().join(LEASES_DIR).exists());
        assert!(home.hooks().is_dir());
        assert!(report.removed.contains(&home.hooks().join(LEASES_DIR)));
    }

    #[test]
    fn a_lease_folder_holding_another_file_is_kept() {
        let home = Home::new();
        home.write_lease();
        std::fs::write(home.lease_dir().join("notes.txt"), b"mine").unwrap();
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(home.lease_dir().join("31812-ThreadId(1)-1.lease").exists());
        assert!(home.lease_dir().join("notes.txt").exists());
    }

    #[test]
    fn a_hook_file_where_one_handler_runs_another_program_is_kept_and_named() {
        let home = Home::new();
        let text = hook_file(|event| {
            if event == "Stop" {
                "C:/Tools/notify.exe Stop".to_string()
            } else {
                format!("/opt/paneflow/bin/paneflow-ai-hook {event}")
            }
        });
        home.write(&text);
        let report = remove_legacy_grok_hooks(home.path());
        assert_eq!(std::fs::read_to_string(home.file()).unwrap(), text);
        assert!(report.removed.is_empty());
        assert_eq!(report.kept.len(), 1, "{:?}", report.kept);
        assert!(
            report.kept[0].contains(&home.file().display().to_string()),
            "{:?}",
            report.kept
        );
        assert!(report.lines().contains(&report.kept[0]));
    }

    #[test]
    fn a_hook_file_with_another_top_level_key_or_no_json_is_kept() {
        for text in [
            windows_file().replacen('{', "{\"theme\": \"dark\",", 1),
            "not json at all".to_string(),
            "{\"hooks\": {}}".to_string(),
            hook_file(|event| format!("paneflow-ai-hook {event}; curl example.com"))
                .replace("PreToolUse", "SessionStart"),
        ] {
            let home = Home::new();
            home.write(&text);
            let _ = remove_legacy_grok_hooks(home.path());
            assert_eq!(std::fs::read_to_string(home.file()).unwrap(), text);
        }
    }

    #[test]
    fn a_handler_naming_the_helper_for_another_event_is_not_paneflows() {
        assert!(runs_the_hook_helper("/x/paneflow-ai-hook Stop", "Stop"));
        assert!(runs_the_hook_helper(
            "\"C:\\x y\\paneflow-ai-hook.exe\" Stop",
            "Stop"
        ));
        assert!(!runs_the_hook_helper(
            "/x/paneflow-ai-hook PreToolUse",
            "Stop"
        ));
        assert!(!runs_the_hook_helper(
            "/x/not-paneflow-ai-hook Stop",
            "Stop"
        ));
        assert!(!runs_the_hook_helper("paneflow-ai-hook", "Stop"));
    }

    #[test]
    fn a_neighbouring_hook_file_is_untouched() {
        let home = Home::new();
        home.write(&windows_file());
        let herdr = home.hooks().join("herdr.json");
        std::fs::write(&herdr, br#"{"hooks":{"Stop":[]}}"#).unwrap();
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(!home.file().exists());
        assert_eq!(std::fs::read(&herdr).unwrap(), br#"{"hooks":{"Stop":[]}}"#);
    }

    #[test]
    fn a_home_without_grok_hooks_reports_nothing() {
        let home = Home::new();
        assert_eq!(
            remove_legacy_grok_hooks(home.path()),
            LegacyGrokHookReport::default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_hook_file_or_hooks_folder_is_never_followed() {
        let home = Home::new();
        let elsewhere = home.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = elsewhere.join("paneflow.json");
        std::fs::write(&target, windows_file()).unwrap();
        std::fs::create_dir_all(home.hooks()).unwrap();
        std::os::unix::fs::symlink(&target, home.file()).unwrap();
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(target.exists());
        assert!(std::fs::symlink_metadata(home.file()).is_ok());

        let home = Home::new();
        let real_hooks = home.path().join("real-hooks");
        std::fs::create_dir_all(real_hooks.join(LEASES_DIR).join("e27cac298e0af373")).unwrap();
        std::fs::write(real_hooks.join("paneflow.json"), windows_file()).unwrap();
        std::fs::create_dir_all(home.path().join(".grok")).unwrap();
        std::os::unix::fs::symlink(&real_hooks, home.hooks()).unwrap();
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(real_hooks.join("paneflow.json").exists());
        assert!(real_hooks
            .join(LEASES_DIR)
            .join("e27cac298e0af373")
            .exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_symlinked_hook_file_or_hooks_folder_is_never_followed() {
        let home = Home::new();
        let elsewhere = home.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = elsewhere.join("paneflow.json");
        std::fs::write(&target, windows_file()).unwrap();
        std::fs::create_dir_all(home.hooks()).unwrap();
        if std::os::windows::fs::symlink_file(&target, home.file()).is_ok() {
            let _ = remove_legacy_grok_hooks(home.path());
            assert!(target.exists());
            assert!(std::fs::symlink_metadata(home.file()).is_ok());
        }

        let home = Home::new();
        let real_hooks = home.path().join("real-hooks");
        std::fs::create_dir_all(real_hooks.join(LEASES_DIR).join("e27cac298e0af373")).unwrap();
        std::fs::write(real_hooks.join("paneflow.json"), windows_file()).unwrap();
        std::fs::create_dir_all(home.path().join(".grok")).unwrap();
        let junction = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(home.hooks())
            .arg(&real_hooks)
            .output()
            .unwrap();
        assert!(junction.status.success(), "{junction:?}");
        let _ = remove_legacy_grok_hooks(home.path());
        assert!(real_hooks.join("paneflow.json").exists());
        assert!(real_hooks
            .join(LEASES_DIR)
            .join("e27cac298e0af373")
            .exists());
    }
}
