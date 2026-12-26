use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use super::Toast;

const APP_NAME: &str = "Paneflow";
const ICON: &str = "paneflow";
const DESKTOP_ENTRY: &str = "paneflow";
const DEFAULT_ACTION: &str = "default";
const DEFAULT_ACTION_LABEL: &str = "Open";
const SHOWN_FOR: std::time::Duration = std::time::Duration::from_secs(8);

static SHOWN: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static CLICKED: LazyLock<(
    smol::channel::Sender<String>,
    smol::channel::Receiver<String>,
)> = LazyLock::new(smol::channel::unbounded);

fn shown() -> std::sync::MutexGuard<'static, HashMap<String, u32>> {
    SHOWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn clicked_tags() -> smol::channel::Receiver<String> {
    CLICKED.1.clone()
}

pub(super) fn show(toast: Toast) {
    let spawned = std::thread::Builder::new()
        .name("paneflow-notification".to_string())
        .spawn(move || show_until_closed(&toast));
    if let Err(error) = spawned {
        log::warn!("cannot start the notification thread: {error}");
    }
}

fn show_until_closed(toast: &Toast) {
    let mut builder = notify_rust::Notification::new();
    builder
        .summary(&toast.title)
        .body(&toast.body)
        .appname(APP_NAME)
        .icon(ICON)
        .timeout(SHOWN_FOR)
        .urgency(if toast.urgent {
            notify_rust::Urgency::Critical
        } else {
            notify_rust::Urgency::Normal
        })
        .hint(notify_rust::Hint::DesktopEntry(DESKTOP_ENTRY.to_string()))
        .hint(notify_rust::Hint::SuppressSound(true))
        .action(DEFAULT_ACTION, DEFAULT_ACTION_LABEL);
    let handle = {
        let mut shown = shown();
        if let Some(id) = shown.get(&toast.tag) {
            builder.id(*id);
        }
        match builder.show() {
            Ok(handle) => {
                shown.insert(toast.tag.clone(), handle.id());
                handle
            }
            Err(error) => {
                log::warn!("the desktop refused a notification: {error}");
                return;
            }
        }
    };
    handle.wait_for_action(|action| {
        if action == DEFAULT_ACTION && CLICKED.0.try_send(toast.tag.clone()).is_err() {
            log::warn!("a notification click found no window to open");
        }
    });
}

pub(super) fn withdraw(tag: String) {
    let spawned = std::thread::Builder::new()
        .name("paneflow-notification".to_string())
        .spawn(move || {
            let Some(id) = shown().remove(&tag) else {
                return;
            };
            if let Err(error) = smol::block_on(close(id)) {
                log::warn!("cannot close a notification: {error}");
            }
        });
    if let Err(error) = spawned {
        log::warn!("cannot start the notification thread: {error}");
    }
}

async fn close(id: u32) -> zbus::Result<()> {
    zbus::Connection::session()
        .await?
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "CloseNotification",
            &(id,),
        )
        .await?;
    Ok(())
}
