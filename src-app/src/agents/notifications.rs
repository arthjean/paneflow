use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use gpui::{App, WindowId};

#[cfg(target_os = "windows")]
use crate::windows_app_identity::PANEFLOW_WINDOWS_AUMID;

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod linux;

const TAG_PREFIX: &str = "paneflow";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Toast {
    pub(crate) tag: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) urgent: bool,
}

pub(crate) fn surface_tag(surface_id: u64) -> String {
    format!("{TAG_PREFIX}-{}-{surface_id}", std::process::id())
}

pub(crate) fn remote_surface_tag(host: &str, surface_id: u64) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut place = DefaultHasher::new();
    (host, surface_id).hash(&mut place);
    format!(
        "{TAG_PREFIX}-remote-{}-{:016x}",
        std::process::id(),
        place.finish()
    )
}

fn surface_of_tag(tag: &str) -> Option<u64> {
    let (process, surface) = tag
        .strip_prefix(TAG_PREFIX)?
        .strip_prefix('-')?
        .split_once('-')?;
    (process.parse() == Ok(std::process::id()))
        .then(|| surface.parse().ok())
        .flatten()
}

#[cfg(test)]
thread_local! {
    static OFFERED: std::cell::RefCell<Vec<Toast>> = const { std::cell::RefCell::new(Vec::new()) };
    static ON_SCREEN: std::cell::RefCell<Vec<Toast>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn take_offered_toasts() -> Vec<Toast> {
    OFFERED.with(|offered| std::mem::take(&mut *offered.borrow_mut()))
}

#[cfg(test)]
pub(crate) fn toasts_on_screen() -> Vec<Toast> {
    ON_SCREEN.with(|shown| shown.borrow().clone())
}

#[cfg(test)]
pub(crate) fn show(toast: Toast, _cx: &App) {
    OFFERED.with(|offered| offered.borrow_mut().push(toast.clone()));
    ON_SCREEN.with(|shown| {
        let mut shown = shown.borrow_mut();
        shown.retain(|held| held.tag != toast.tag);
        shown.push(toast);
    });
}

#[cfg(test)]
pub(crate) fn withdraw(tag: &str, _cx: &App) {
    ON_SCREEN.with(|shown| shown.borrow_mut().retain(|held| held.tag != tag));
}

#[cfg(all(not(test), target_os = "linux"))]
pub(crate) fn show(toast: Toast, _cx: &App) {
    linux::show(toast);
}

#[cfg(all(not(test), target_os = "linux"))]
pub(crate) fn withdraw(tag: &str, _cx: &App) {
    linux::withdraw(tag.to_string());
}

#[cfg(all(not(test), not(target_os = "linux")))]
pub(crate) fn show(toast: Toast, cx: &App) {
    if can_reach_the_system() {
        cx.show_system_notification(gpui::SystemNotification {
            tag: toast.tag.into(),
            title: toast.title.into(),
            body: toast.body.into(),
            actions: Vec::new(),
        });
    }
}

#[cfg(all(not(test), not(target_os = "linux")))]
pub(crate) fn withdraw(tag: &str, cx: &App) {
    if can_reach_the_system() {
        cx.dismiss_system_notification(tag).detach();
    }
}

#[cfg(target_os = "windows")]
fn can_reach_the_system() -> bool {
    true
}

#[cfg(target_os = "macos")]
fn can_reach_the_system() -> bool {
    match *MACOS_NOTIFICATION_ROUTE {
        MacNotificationRoute::UserNotifications => true,
        MacNotificationRoute::NoAppBundle => {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| {
                log::warn!(
                    "paneflow: desktop notifications are off because this process does not run from an app bundle; macOS only delivers them to a bundled app"
                );
            });
            false
        }
    }
}

pub(crate) fn install(mut open_surface: impl FnMut(u64, &mut App) + 'static, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        cx.set_app_identity(PANEFLOW_WINDOWS_AUMID, "Paneflow");
        cx.background_executor()
            .spawn(async {
                if let Err(error) = smol::unblock(ensure_windows_app_user_model_id_registered).await
                {
                    log::warn!("paneflow: Windows notification identity setup failed: {error}");
                }
            })
            .detach();
    }
    #[cfg(target_os = "linux")]
    cx.spawn(async move |cx| {
        let clicked = linux::clicked_tags();
        while let Ok(tag) = clicked.recv().await {
            if let Some(surface_id) = surface_of_tag(&tag) {
                cx.update(|cx| open_surface(surface_id, cx));
            }
        }
    })
    .detach();
    #[cfg(not(target_os = "linux"))]
    if can_reach_the_system() {
        cx.on_system_notification_response(move |response, cx| {
            if let Some(surface_id) = surface_of_tag(&response.tag) {
                open_surface(surface_id, cx);
            }
        });
    }
}

#[cfg(test)]
pub(crate) fn forget_active_windows() {
    ACTIVE_WINDOWS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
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

pub(crate) fn sanitize_notification_message(raw: &str) -> String {
    crate::markdown::strip_bidi_zero_width(raw.chars().take(512).collect())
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
    fn a_tag_names_one_surface_of_this_process_only() {
        assert_eq!(surface_of_tag(&surface_tag(7)), Some(7));
        let another_process = format!("{TAG_PREFIX}-{}-7", std::process::id().wrapping_add(1));
        for foreign in [another_process.as_str(), "paneflow-7", "other-1-7", ""] {
            assert_eq!(surface_of_tag(foreign), None, "{foreign:?}");
        }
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
            let excludes_macos = cfg == r#"cfg(target_os = "linux")"#;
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
}
