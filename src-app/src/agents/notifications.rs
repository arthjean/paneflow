use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use gpui::{App, WindowId};
use paneflow_config::schema::{AgentPanelConfig, NotifyWhenAgentWaiting, PaneFlowConfig};

use crate::agent_launcher::TerminalAgent;
#[cfg(target_os = "windows")]
use crate::windows_app_identity::PANEFLOW_WINDOWS_AUMID;

const NOTIFICATION_DETAIL_CAP_CHARS: usize = 512;

#[cfg(target_os = "windows")]
const PANEFLOW_WINDOWS_NOTIFICATION_ICON_ASSET: &str = "icons/paneflow.png";
#[cfg(target_os = "windows")]
const PANEFLOW_WINDOWS_NOTIFICATION_ICON_FILE: &str = "paneflow-notification.png";

static ACTIVE_WINDOWS: LazyLock<Mutex<HashSet<WindowId>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn set_window_active(window_id: WindowId, active: bool) {
    let mut windows = ACTIVE_WINDOWS.lock().unwrap_or_else(|err| err.into_inner());
    update_active_windows(&mut windows, window_id, active);
}

fn update_active_windows(windows: &mut HashSet<WindowId>, window_id: WindowId, active: bool) {
    if active {
        windows.insert(window_id);
    } else {
        windows.remove(&window_id);
    }
}

pub fn remove_window(window_id: WindowId) {
    set_window_active(window_id, false);
}

pub fn window_active() -> bool {
    !ACTIVE_WINDOWS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .is_empty()
}

pub(crate) fn is_window_active(window_id: WindowId) -> bool {
    ACTIVE_WINDOWS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains(&window_id)
}

#[cfg(test)]
thread_local! {
    static OFFERED: std::cell::RefCell<Vec<(String, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn take_offered_notifications() -> Vec<(String, bool)> {
    OFFERED.with(|offered| std::mem::take(&mut *offered.borrow_mut()))
}

#[cfg(test)]
pub(crate) fn forget_active_windows() {
    ACTIVE_WINDOWS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DesktopNotificationUrgency {
    Normal,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesktopNotification {
    summary: String,
    body: String,
    urgency: DesktopNotificationUrgency,
}

impl DesktopNotification {
    pub(crate) fn turn_finished(
        agent: TerminalAgent,
        workspace_title: &str,
        session_summary: Option<&str>,
        space: Option<&str>,
    ) -> Self {
        Self::turn_finished_for(
            agent.display_name(),
            workspace_title,
            session_summary,
            space,
        )
    }

    pub(crate) fn turn_finished_for(
        runtime_label: &str,
        workspace_title: &str,
        session_summary: Option<&str>,
        space: Option<&str>,
    ) -> Self {
        Self {
            summary: format!("{runtime_label} finished"),
            body: notification_context_body(workspace_title, session_summary, space),
            urgency: DesktopNotificationUrgency::Normal,
        }
    }

    pub(crate) fn needs_input_for(
        runtime_label: &str,
        workspace_title: &str,
        pane_title: Option<&str>,
        message: Option<&str>,
        space: Option<&str>,
    ) -> Self {
        Self::attention_for(
            &format!("{runtime_label} needs input"),
            workspace_title,
            pane_title,
            message,
            space,
        )
    }

    pub(crate) fn failed_for(
        runtime_label: &str,
        workspace_title: &str,
        pane_title: Option<&str>,
        message: Option<&str>,
        space: Option<&str>,
    ) -> Self {
        Self::attention_for(
            &format!("{runtime_label} failed"),
            workspace_title,
            pane_title,
            message,
            space,
        )
    }

    fn attention_for(
        headline: &str,
        workspace_title: &str,
        pane_title: Option<&str>,
        message: Option<&str>,
        space: Option<&str>,
    ) -> Self {
        let workspace = notification_detail(workspace_title);
        let pane = pane_title
            .and_then(notification_detail)
            .filter(|pane| Some(pane) != workspace.as_ref());
        Self {
            summary: match (pane, workspace) {
                (Some(pane), Some(workspace)) => format!("{headline} in {pane} ({workspace})"),
                (Some(origin), None) | (None, Some(origin)) => format!("{headline} in {origin}"),
                (None, None) => headline.to_string(),
            },
            body: attention_notification_body(workspace_title, message, space),
            urgency: DesktopNotificationUrgency::Critical,
        }
    }

    pub(crate) fn agent_exited(
        agent: TerminalAgent,
        workspace_title: &str,
        exit_code: i32,
        space: Option<&str>,
    ) -> Self {
        Self {
            summary: format!("{} exited unexpectedly", agent.display_name()),
            body: agent_exit_notification_body(workspace_title, exit_code, space),
            urgency: DesktopNotificationUrgency::Critical,
        }
    }
}

pub(crate) fn program_notification(
    title: String,
    body: String,
    pane_title: &str,
) -> DesktopNotification {
    let summary = if title.trim().is_empty() {
        sanitize_notification_message(pane_title)
    } else {
        title
    };
    DesktopNotification {
        summary: if summary.trim().is_empty() {
            "Terminal".to_owned()
        } else {
            summary
        },
        body,
        urgency: DesktopNotificationUrgency::Normal,
    }
}

pub(crate) fn fire_desktop_notification(
    notification: DesktopNotification,
    config: &PaneFlowConfig,
    seen: bool,
    cx: &App,
) {
    fire_desktop_notification_for_session(notification, config, seen, None, cx);
}

pub(crate) fn fire_desktop_notification_for_session(
    notification: DesktopNotification,
    config: &PaneFlowConfig,
    seen: bool,
    session_key: Option<u64>,
    cx: &App,
) {
    #[cfg(test)]
    OFFERED.with(|offered| {
        offered
            .borrow_mut()
            .push((notification.summary.clone(), seen))
    });
    let gate = config.agent_panel.as_ref().map_or(
        NotifyWhenAgentWaiting::Never,
        AgentPanelConfig::resolved_notify_when_agent_waiting,
    );
    if !should_fire_desktop_notification(gate, seen) {
        return;
    }
    deliver_desktop_notification(notification, session_key, cx);
}

#[cfg(target_os = "macos")]
fn deliver_desktop_notification(
    notification: DesktopNotification,
    _session_key: Option<u64>,
    cx: &App,
) {
    match *MACOS_NOTIFICATION_ROUTE {
        MacNotificationRoute::UserNotifications => {
            cx.show_system_notification(user_notification(notification));
        }
        MacNotificationRoute::NoAppBundle => {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| {
                log::warn!(
                    "paneflow: desktop notifications are off because this process does not run from an app bundle; macOS only delivers them to a bundled app"
                );
            });
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn deliver_desktop_notification(
    notification: DesktopNotification,
    session_key: Option<u64>,
    cx: &App,
) {
    cx.background_executor()
        .spawn(async move {
            if let Err(error) = smol::unblock(move || show_desktop_notification(notification)).await
            {
                report_delivery_failure(session_key, &error);
            }
        })
        .detach();
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacNotificationRoute {
    UserNotifications,
    NoAppBundle,
}

#[cfg(any(target_os = "macos", test))]
fn mac_notification_route(
    bundle_identifier: Option<&str>,
    bundle_path: Option<&std::path::Path>,
) -> MacNotificationRoute {
    let in_app_bundle = bundle_path
        .and_then(std::path::Path::extension)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));
    let identified = bundle_identifier.is_some_and(|identifier| !identifier.trim().is_empty());
    if identified && in_app_bundle {
        MacNotificationRoute::UserNotifications
    } else {
        MacNotificationRoute::NoAppBundle
    }
}

#[cfg(target_os = "macos")]
static MACOS_NOTIFICATION_ROUTE: LazyLock<MacNotificationRoute> = LazyLock::new(|| {
    let (identifier, path) = main_bundle_identity();
    let route = mac_notification_route(identifier.as_deref(), path.as_deref());
    log::info!(
        "paneflow: desktop notifications route {route:?} for bundle {} at {}",
        identifier.as_deref().unwrap_or("<none>"),
        path.as_deref()
            .map_or_else(|| "<none>".into(), |path| path.display().to_string())
    );
    route
});

#[cfg(target_os = "macos")]
fn main_bundle_identity() -> (Option<String>, Option<std::path::PathBuf>) {
    use core_foundation::base::TCFType;
    use core_foundation::bundle::{CFBundle, CFBundleGetIdentifier};
    use core_foundation::string::CFString;

    let bundle = CFBundle::main_bundle();
    let identifier_ref = unsafe { CFBundleGetIdentifier(bundle.as_concrete_TypeRef()) };
    let identifier = (!identifier_ref.is_null())
        .then(|| unsafe { CFString::wrap_under_get_rule(identifier_ref) }.to_string());
    (identifier, bundle.path())
}

#[cfg(any(target_os = "macos", test))]
fn user_notification(notification: DesktopNotification) -> gpui::SystemNotification {
    static NEXT_TAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT_TAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    gpui::SystemNotification {
        tag: format!("paneflow-{}-{serial}", std::process::id()).into(),
        title: notification.summary.into(),
        body: notification.body.into(),
        actions: Vec::new(),
    }
}

#[cfg(not(target_os = "macos"))]
static NOTIFIER_FAILURES_REPORTED: LazyLock<Mutex<HashSet<u64>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[cfg(not(target_os = "macos"))]
fn report_delivery_failure(session_key: Option<u64>, error: &str) {
    if let Some(key) = session_key {
        let mut reported = NOTIFIER_FAILURES_REPORTED
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if !reported.insert(key) {
            return;
        }
    }
    log::warn!("paneflow: the desktop notifier refused a notification: {error}");
}

pub(crate) fn should_fire_desktop_notification(gate: NotifyWhenAgentWaiting, seen: bool) -> bool {
    match gate {
        NotifyWhenAgentWaiting::Never => false,
        NotifyWhenAgentWaiting::PrimaryScreen => !seen,
    }
}

pub(crate) fn sanitize_notification_message(raw: &str) -> String {
    crate::markdown::strip_bidi_zero_width(raw.chars().take(512).collect())
}

fn notification_detail(raw: &str) -> Option<String> {
    let clean: String = crate::markdown::strip_bidi_zero_width(
        raw.chars().take(NOTIFICATION_DETAIL_CAP_CHARS).collect(),
    )
    .trim()
    .to_string();
    (!clean.is_empty()).then_some(clean)
}

fn notification_context_body(
    workspace_title: &str,
    session_summary: Option<&str>,
    space: Option<&str>,
) -> String {
    let context = session_summary
        .and_then(notification_detail)
        .or_else(|| notification_detail(workspace_title));
    match (space.and_then(notification_detail), context) {
        (Some(space), Some(context)) => format!("{space} · {context}"),
        (Some(origin), None) | (None, Some(origin)) => origin,
        (None, None) => "Paneflow".to_string(),
    }
}

pub(crate) fn attention_notification_body(
    workspace_title: &str,
    message: Option<&str>,
    space: Option<&str>,
) -> String {
    notification_context_body(workspace_title, message, space)
}

pub(crate) fn agent_exit_notification_body(
    workspace_title: &str,
    exit_code: i32,
    space: Option<&str>,
) -> String {
    format!(
        "{}: exited with code {exit_code}",
        notification_context_body(workspace_title, None, space)
    )
}

#[cfg(not(target_os = "macos"))]
fn show_desktop_notification(notification: DesktopNotification) -> Result<(), String> {
    let mut builder = notify_rust::Notification::new();
    builder
        .summary(&notification.summary)
        .body(&notification.body)
        .appname("Paneflow")
        .icon("paneflow")
        .timeout(std::time::Duration::from_secs(8));

    #[cfg(any(all(unix, not(target_os = "macos")), target_os = "windows"))]
    builder.urgency(notification_urgency_for_platform(notification.urgency));

    #[cfg(all(unix, not(target_os = "macos")))]
    builder.hint(notify_rust::Hint::DesktopEntry("paneflow".to_string()));

    #[cfg(target_os = "windows")]
    {
        let _ = crate::windows_app_identity::ensure_process_app_user_model_id();
        let _ = ensure_windows_app_user_model_id_registered();
        builder.app_id(PANEFLOW_WINDOWS_AUMID);
    }

    builder.show().map(|_| ()).map_err(|err| err.to_string())
}

#[cfg(any(all(unix, not(target_os = "macos")), target_os = "windows"))]
fn notification_urgency_for_platform(urgency: DesktopNotificationUrgency) -> notify_rust::Urgency {
    match urgency {
        DesktopNotificationUrgency::Normal => notify_rust::Urgency::Normal,
        DesktopNotificationUrgency::Critical => notify_rust::Urgency::Critical,
    }
}

#[cfg(target_os = "windows")]
fn ensure_windows_app_user_model_id_registered() -> Result<(), String> {
    let key_path = format!(r"SOFTWARE\Classes\AppUserModelId\{PANEFLOW_WINDOWS_AUMID}");
    let key = windows_registry::CURRENT_USER
        .create(&key_path)
        .map_err(|err| format!("create HKCU\\{key_path}: {err}"))?;
    key.set_string("DisplayName", "Paneflow")
        .map_err(|err| format!("set DisplayName: {err}"))?;
    key.set_string("IconBackgroundColor", "0")
        .map_err(|err| format!("set IconBackgroundColor: {err}"))?;
    let icon_path = ensure_windows_notification_icon()?;
    key.set_hstring("IconUri", &icon_path.as_path().into())
        .map_err(|err| format!("set IconUri: {err}"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn ensure_windows_notification_icon() -> Result<std::path::PathBuf, String> {
    let data = crate::assets::Assets::get(PANEFLOW_WINDOWS_NOTIFICATION_ICON_ASSET)
        .ok_or_else(|| {
            format!(
                "embedded notification icon {PANEFLOW_WINDOWS_NOTIFICATION_ICON_ASSET} not found"
            )
        })?
        .data;
    let icon_dir = crate::runtime_paths::data_dir()
        .ok_or_else(|| "Paneflow data dir is unavailable for notification icon".to_string())?
        .join("icons");
    std::fs::create_dir_all(&icon_dir)
        .map_err(|err| format!("create notification icon dir {}: {err}", icon_dir.display()))?;

    let icon_path = icon_dir.join(PANEFLOW_WINDOWS_NOTIFICATION_ICON_FILE);
    let needs_write = match std::fs::read(&icon_path) {
        Ok(existing) => existing != data.as_ref(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => {
            return Err(format!(
                "read notification icon {}: {err}",
                icon_path.display()
            ));
        }
    };
    if needs_write {
        std::fs::write(&icon_path, data.as_ref())
            .map_err(|err| format!("write notification icon {}: {err}", icon_path.display()))?;
    }
    Ok(icon_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_process_inside_an_identified_app_bundle_posts_through_user_notifications() {
        use std::path::Path;

        let shipped = Path::new("/Applications/PaneFlow.app");
        assert_eq!(
            mac_notification_route(Some("io.github.arthurdev44.paneflow"), Some(shipped)),
            MacNotificationRoute::UserNotifications
        );
        assert_eq!(
            mac_notification_route(
                Some("io.github.arthurdev44.paneflow.scratch"),
                Some(Path::new("/tmp/build/PaneFlow.APP"))
            ),
            MacNotificationRoute::UserNotifications
        );
        assert_eq!(
            mac_notification_route(None, Some(Path::new("/repo/target/debug"))),
            MacNotificationRoute::NoAppBundle,
            "a bare debug binary has no bundle identifier"
        );
        assert_eq!(
            mac_notification_route(
                Some("io.github.arthurdev44.paneflow"),
                Some(Path::new("/repo/target/debug"))
            ),
            MacNotificationRoute::NoAppBundle,
            "an identifier embedded in a bare binary is not an app bundle"
        );
        assert_eq!(
            mac_notification_route(Some("  "), Some(shipped)),
            MacNotificationRoute::NoAppBundle
        );
        assert_eq!(
            mac_notification_route(None, None),
            MacNotificationRoute::NoAppBundle
        );
    }

    #[test]
    fn a_user_notification_keeps_its_text_and_never_reuses_a_tag() {
        let first = user_notification(program_notification(
            "Build".to_owned(),
            "blocked".to_owned(),
            "pane",
        ));
        let second = user_notification(program_notification(
            "Build".to_owned(),
            "blocked".to_owned(),
            "pane",
        ));
        assert_eq!(first.title.as_ref(), "Build");
        assert_eq!(first.body.as_ref(), "blocked");
        assert!(first.actions.is_empty());
        assert_ne!(first.tag, second.tag);
    }

    #[test]
    fn the_macos_build_cannot_reach_the_applescript_application_lookup() {
        let manifest: toml::Table = include_str!("../../Cargo.toml").parse().unwrap();
        let applescript_crates = ["notify-rust", "mac-notification-sys"];
        let declares = |table: Option<&toml::Value>, name: &str| {
            table
                .and_then(toml::Value::as_table)
                .is_some_and(|deps| deps.contains_key(name))
        };
        for name in applescript_crates {
            assert!(
                !declares(manifest.get("dependencies"), name),
                "{name} in [dependencies] links the AppleScript lookup into the macOS build"
            );
        }
        let targets = manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default();
        for (cfg, table) in &targets {
            let excludes_macos = cfg == r#"cfg(not(target_os = "macos"))"#;
            for name in applescript_crates {
                if declares(table.get("dependencies"), name) {
                    assert!(
                        excludes_macos,
                        "{name} is declared for {cfg}, which can include macOS"
                    );
                }
            }
        }
        let sources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![sources];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    assert!(
                        !text.contains(concat!("mac_notification", "_sys")),
                        "{} reaches mac-notification-sys directly",
                        path.display()
                    );
                }
            }
        }
    }

    #[test]
    fn another_active_window_survives_deactivation_and_removal() {
        let first = WindowId::from(1);
        let second = WindowId::from(2);
        let mut active = HashSet::new();
        update_active_windows(&mut active, first, true);
        update_active_windows(&mut active, second, true);
        update_active_windows(&mut active, first, false);
        assert_eq!(active, HashSet::from([second]));
        update_active_windows(&mut active, first, false);
        assert_eq!(active, HashSet::from([second]));
        update_active_windows(&mut active, second, false);
        assert!(active.is_empty());
    }

    #[test]
    fn notification_gate_honors_never_and_the_pane_under_the_users_eye() {
        assert!(!should_fire_desktop_notification(
            NotifyWhenAgentWaiting::Never,
            false
        ));
        assert!(
            !should_fire_desktop_notification(NotifyWhenAgentWaiting::PrimaryScreen, true),
            "the pane on screen never notifies"
        );
        assert!(
            should_fire_desktop_notification(NotifyWhenAgentWaiting::PrimaryScreen, false),
            "a pane in another workspace, tab or an inactive window notifies"
        );
    }

    #[test]
    fn notification_message_is_bounded_and_bidi_stripped() {
        let spoofed = "Allow \u{202E}?fr- mr\u{202C} ?";
        let clean = sanitize_notification_message(spoofed);
        assert!(!clean.contains('\u{202E}'), "RLO stripped");
        assert!(!clean.contains('\u{202C}'), "PDF stripped");
        assert!(clean.contains("Allow"), "visible text kept: {clean}");

        let long = "é".repeat(600);
        assert_eq!(
            sanitize_notification_message(&long).chars().count(),
            512,
            "char-bounded, multibyte-safe"
        );
    }

    #[test]
    fn notification_bodies_are_specific_and_non_empty() {
        assert_eq!(
            attention_notification_body("backend", Some("Allow `cargo test`?"), None),
            "Allow `cargo test`?"
        );
        assert_eq!(
            attention_notification_body("backend", None, None),
            "backend"
        );
        assert_eq!(
            attention_notification_body("backend", Some("   "), None),
            "backend"
        );
        assert_eq!(
            agent_exit_notification_body("api", 1, None),
            "api: exited with code 1"
        );
        assert_eq!(
            notification_context_body("workspace", Some("Finished the release draft"), None),
            "Finished the release draft"
        );
    }

    #[test]
    fn a_notification_names_the_space_of_its_agent() {
        assert_eq!(
            attention_notification_body("backend", Some("Approve edit?"), Some("Work")),
            "Work · Approve edit?"
        );
        assert_eq!(
            DesktopNotification::turn_finished_for("Codex", "backend", None, Some("Work")).body,
            "Work · backend"
        );
        assert_eq!(
            agent_exit_notification_body("api", 1, Some("Perso")),
            "Perso · api: exited with code 1"
        );
        assert_eq!(notification_context_body("", None, Some("Work")), "Work");
        assert_eq!(
            notification_context_body("backend", None, Some("Wo\u{202E}rk")),
            "Work · backend"
        );
    }

    #[test]
    fn desktop_notification_constructors_set_title_body_and_urgency() {
        let finished = DesktopNotification::turn_finished(
            TerminalAgent::Codex,
            "backend",
            Some("Tests pass"),
            None,
        );
        assert_eq!(finished.summary, "Codex finished");
        assert_eq!(finished.body, "Tests pass");
        assert_eq!(finished.urgency, DesktopNotificationUrgency::Normal);

        let finished_without_summary =
            DesktopNotification::turn_finished(TerminalAgent::Codex, "backend", None, None);
        assert_eq!(finished_without_summary.summary, "Codex finished");
        assert_eq!(finished_without_summary.body, "backend");

        let attention = DesktopNotification::needs_input_for(
            TerminalAgent::ClaudeCode.display_name(),
            "backend",
            None,
            Some("Approve edit?"),
            None,
        );
        assert_eq!(attention.summary, "Claude Code needs input in backend");
        assert_eq!(attention.body, "Approve edit?");
        assert_eq!(attention.urgency, DesktopNotificationUrgency::Critical);

        let attention_without_message = DesktopNotification::needs_input_for(
            TerminalAgent::ClaudeCode.display_name(),
            "",
            None,
            None,
            None,
        );
        assert_eq!(attention_without_message.summary, "Claude Code needs input");
        assert_eq!(attention_without_message.body, "Paneflow");
    }

    #[test]
    fn a_blocked_agent_notification_names_its_pane_and_its_workspace() {
        let attention = DesktopNotification::needs_input_for(
            "Claude Code",
            "backend",
            Some("api-tests"),
            None,
            None,
        );
        assert_eq!(
            attention.summary,
            "Claude Code needs input in api-tests (backend)"
        );
        assert_eq!(attention.body, "backend");

        let same_name =
            DesktopNotification::needs_input_for("Codex", "backend", Some("backend"), None, None);
        assert_eq!(same_name.summary, "Codex needs input in backend");

        let pane_only = DesktopNotification::needs_input_for("Codex", " ", Some("api"), None, None);
        assert_eq!(pane_only.summary, "Codex needs input in api");
    }

    #[test]
    fn a_program_declared_blocker_is_stripped_of_bidi_controls_and_names_its_pane() {
        let attention = DesktopNotification::needs_input_for(
            "Codex",
            "back\u{2066}end",
            Some("ap\u{202E}i"),
            Some("Apply \u{202E}nalp\u{2069} the plan?"),
            None,
        );

        assert_eq!(attention.summary, "Codex needs input in api (backend)");
        assert_eq!(attention.body, "Apply nalp the plan?");
        for text in [&attention.summary, &attention.body] {
            assert!(!text.contains('\u{202E}') && !text.contains('\u{2066}'));
        }
    }
}
