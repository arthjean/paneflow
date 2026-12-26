use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};

use zbus::zvariant::Value;

const LAUNCHER: &str = "application://paneflow.desktop";
const PATH: &str = "/com/canonical/unity/launcherentry/paneflow";
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";

static COUNTS: OnceLock<Option<Sender<usize>>> = OnceLock::new();

pub(super) fn publish(count: usize) {
    let counts = COUNTS.get_or_init(|| {
        let (sender, receiver) = channel();
        std::thread::Builder::new()
            .name("paneflow-badge".to_string())
            .spawn(move || announce(&receiver))
            .map_err(|error| log::warn!("cannot start the badge thread: {error}"))
            .ok()
            .map(|_| sender)
    });
    if let Some(counts) = counts {
        let _ = counts.send(count);
    }
}

fn announce(counts: &Receiver<usize>) {
    let connection = match smol::block_on(zbus::Connection::session()) {
        Ok(connection) => connection,
        Err(error) => {
            log::warn!("cannot reach the desktop to show the badge: {error}");
            return;
        }
    };
    while let Ok(mut count) = counts.recv() {
        while let Ok(newer) = counts.try_recv() {
            count = newer;
        }
        let shown = i64::try_from(count).unwrap_or(i64::MAX);
        let properties = HashMap::from([
            ("count", Value::from(shown)),
            ("count-visible", Value::from(count > 0)),
        ]);
        let sent = smol::block_on(connection.emit_signal(
            None::<&str>,
            PATH,
            INTERFACE,
            "Update",
            &(LAUNCHER, properties),
        ));
        if let Err(error) = sent {
            log::warn!("cannot update the badge: {error}");
        }
    }
}
