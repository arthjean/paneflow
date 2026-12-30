use std::io;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ksni::blocking::TrayMethods as _;
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, OfflineReason, ToolTip};
use zbus::zvariant::OwnedValue;

use crate::{Bar, Entry, Shared, Tray, Updates, View, Work, choose_aside, start_work};

const SIDES: [u32; 5] = [16, 22, 24, 32, 48];
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME: &str = "color-scheme";
const PREFERS_LIGHT: u32 = 2;
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

enum Turn {
    Refresh,
    Bar(Bar),
}

struct Item {
    tray: Tray,
    view: View,
    bar: Bar,
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        self.tray.id.clone()
    }

    fn title(&self) -> String {
        self.view.tooltip.clone()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        SIDES
            .iter()
            .filter_map(|side| (self.tray.paint)(self.view.glyph, self.bar, *side))
            .map(|pixels| {
                let mut data = pixels.rgba;
                for pixel in data.as_chunks_mut::<4>().0 {
                    pixel.rotate_right(1);
                }
                Icon {
                    width: pixels.side as i32,
                    height: pixels.side as i32,
                    data,
                }
            })
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.view.tooltip.clone(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        choose_aside(&self.tray.choose, self.tray.primary);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.view.entries.iter().map(menu_item).collect()
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        true
    }
}

fn menu_item(entry: &Entry) -> MenuItem<Item> {
    let labeled = |label: &str| label.replace('_', "__");
    match entry {
        Entry::Separator => MenuItem::Separator,
        Entry::Text(label) => StandardItem {
            label: labeled(label),
            enabled: false,
            ..StandardItem::default()
        }
        .into(),
        Entry::Choice { label, id } => {
            let id = *id;
            StandardItem {
                label: labeled(label),
                activate: Box::new(move |item: &mut Item| choose_aside(&item.tray.choose, id)),
                ..StandardItem::default()
            }
            .into()
        }
    }
}

fn bar_of(scheme: &OwnedValue) -> Bar {
    if u32::try_from(scheme) == Ok(PREFERS_LIGHT) {
        Bar::Light
    } else {
        Bar::Dark
    }
}

fn follow_the_desktop_theme(turns: &Sender<Turn>) -> zbus::Result<()> {
    let connection = zbus::blocking::Connection::session()?;
    let settings = zbus::blocking::Proxy::new(&connection, PORTAL, PORTAL_PATH, SETTINGS)?;
    let changes = settings.receive_signal("SettingChanged")?;
    let scheme: OwnedValue = settings.call("ReadOne", &(APPEARANCE, COLOR_SCHEME))?;
    if turns.send(Turn::Bar(bar_of(&scheme))).is_err() {
        return Ok(());
    }
    for change in changes {
        let (group, name, value): (String, String, OwnedValue) = change.body().deserialize()?;
        if group == APPEARANCE
            && name == COLOR_SCHEME
            && turns.send(Turn::Bar(bar_of(&value))).is_err()
        {
            return Ok(());
        }
    }
    Ok(())
}

pub(crate) fn run(tray: Tray, work: Work) -> io::Result<()> {
    let view = tray.view.clone();
    let shared = Shared::new(view.clone());
    let handle = Item {
        tray,
        view,
        bar: Bar::Dark,
    }
    .assume_sni_available(true)
    .spawn()
    .map_err(io::Error::other)?;
    let (turns, next) = channel();
    let theme = turns.clone();
    std::thread::Builder::new()
        .name("paneflow-tray-theme".into())
        .spawn(move || {
            if let Err(error) = follow_the_desktop_theme(&theme) {
                log::info!("paneflow-tray: the desktop theme is not followed: {error}");
            }
        })?;
    start_work(
        work,
        Updates {
            shared: std::sync::Arc::clone(&shared),
            wake: Box::new(move || {
                let _ = turns.send(Turn::Refresh);
            }),
        },
    )?;
    while !shared.is_leaving()
        && let Ok(turn) = next.recv()
    {
        let view = shared.view();
        let updated = handle.update(|item| {
            item.view = view;
            if let Turn::Bar(bar) = turn {
                item.bar = bar;
            }
        });
        if updated.is_none() {
            return Err(io::Error::other("the desktop closed the tray icon"));
        }
    }
    let (closed, wait) = channel();
    let closing = handle.shutdown();
    std::thread::spawn(move || {
        closing.wait();
        let _ = closed.send(());
    });
    let _ = wait.recv_timeout(SHUTDOWN_WAIT);
    Ok(())
}

pub fn copy_text(text: &str) -> io::Result<()> {
    static CLIPBOARD: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    let mut held = CLIPBOARD
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if held.is_none() {
        *held = Some(arboard::Clipboard::new().map_err(io::Error::other)?);
    }
    held.as_mut().map_or(Ok(()), |clipboard| {
        clipboard.set_text(text).map_err(io::Error::other)
    })
}
