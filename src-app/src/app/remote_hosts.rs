use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext as _, ClickEvent, Context, CursorStyle, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px, svg,
};
use paneflow_api::methods::hosts::{
    ADDRESS_MARK, Host, HostInput, HostList, PAIRED_PREFIX, PatchParams, PutParams, RemoveParams,
    Stored, label_fault, label_from_name, labels_match, paired_endpoint, remote_address,
    tailnet_dns,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::PaneFlowApp;
use crate::app::layout_bridge::sync::THIS_COMPUTER;
use crate::app::sidebar::context_menu::render_context_menu;
use crate::app::window::FocusReturn;
use crate::settings::components::{
    ModalKey, deferred_select_menu_at, modal_key, select_chevron, select_menu, select_option,
    select_trigger,
};
use crate::settings::kit::{self, Ink, Size, Tone};
use crate::settings::tabs::agents::input_box_sized;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::action_menu::{ActionMenu, MenuItem};
use crate::widgets::text_input::TextInput;

const EDITOR_WIDTH: Pixels = px(440.);
const FIELD_HEIGHT: f32 = 32.;
const ICON_SIZE: Pixels = px(14.);
const DEADLINE: Duration = Duration::from_secs(40);
pub(crate) const ENTER_AN_ADDRESS: &str = "Enter a host name or URL.";
const NO_SPACES: &str = "The address can't contain spaces.";
const ENTER_A_NAME: &str = "Enter a host name.";
const ALREADY_SAVED: &str = "That remote host is already saved.";
const NOT_SAVED_ANYMORE: &str = "That host isn't saved anymore.";
const NO_SERVER: &str = "Could not reach this computer's Paneflow server.";
const NOT_SAVED: &str = "Could not save the host";
const NOT_REMOVED: &str = "Could not remove the host";
pub(crate) const THIS_COMPUTER_LABEL: &str = "This Computer";

pub(crate) fn this_computer_glyph() -> &'static str {
    if crate::battery::is_present() {
        "icons/hosts/laptop.svg"
    } else {
        "icons/hosts/monitor.svg"
    }
}

struct HostIcon {
    name: &'static str,
    label: &'static str,
    glyph: &'static str,
}

const HOST_ICONS: [HostIcon; 7] = [
    HostIcon {
        name: "globe",
        label: "Globe",
        glyph: "icons/menu/globe.svg",
    },
    HostIcon {
        name: "server.rack",
        label: "Server",
        glyph: "icons/menu/server.svg",
    },
    HostIcon {
        name: "cloud",
        label: "Cloud",
        glyph: "icons/hosts/cloud.svg",
    },
    HostIcon {
        name: "macbook",
        label: "MacBook",
        glyph: "icons/hosts/laptop.svg",
    },
    HostIcon {
        name: "macmini",
        label: "Mac mini",
        glyph: "icons/hosts/hard-drive.svg",
    },
    HostIcon {
        name: "macstudio",
        label: "Mac Studio",
        glyph: "icons/hosts/pc-case.svg",
    },
    HostIcon {
        name: "desktopcomputer",
        label: "Desktop",
        glyph: "icons/hosts/computer.svg",
    },
];

fn host_icon(name: Option<&str>) -> &'static HostIcon {
    let name = match name {
        Some("server") => "server.rack",
        Some(name) => name,
        None => "",
    };
    HOST_ICONS
        .iter()
        .find(|icon| icon.name == name)
        .unwrap_or(&HOST_ICONS[0])
}

pub(crate) fn host_glyph(name: Option<&str>) -> &'static str {
    host_icon(name).glyph
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostMenuAction {
    NewSession,
    MoveUp,
    MoveDown,
    Toggle,
    Edit,
    Remove,
}

struct HostMenu {
    id: String,
    position: Point<Pixels>,
}

struct HostEditor {
    host: Host,
    address: Entity<TextInput>,
    name: Entity<TextInput>,
    automatic_name: String,
    icon: Option<&'static str>,
    choosing_an_icon: bool,
    error: Option<String>,
    saving: bool,
}

struct HostRemoval {
    id: String,
    label: String,
    removing: bool,
}

pub(crate) struct HostDialogs {
    menu: Option<HostMenu>,
    editor: Option<HostEditor>,
    removal: Option<HostRemoval>,
    focus: FocusHandle,
    return_focus: FocusReturn,
}

impl HostDialogs {
    pub(crate) fn new(focus: FocusHandle) -> Self {
        Self {
            menu: None,
            editor: None,
            removal: None,
            focus,
            return_focus: FocusReturn::default(),
        }
    }

    pub(crate) fn close_menu(&mut self) {
        self.menu = None;
    }
}

pub(crate) fn host_address(typed: &str) -> Result<String, &'static str> {
    let typed = typed.trim();
    if typed.chars().any(char::is_whitespace) {
        return Err(NO_SPACES);
    }
    remote_address(typed).ok_or(ENTER_AN_ADDRESS)
}

fn typed_address(host: &Host, typed: &str) -> Result<String, &'static str> {
    let typed = typed.trim();
    if !host.id.starts_with(PAIRED_PREFIX) || typed.chars().any(char::is_whitespace) {
        return host_address(typed);
    }
    if host.endpoints.iter().any(|saved| saved == typed) || is_paired_address(typed) {
        return Ok(typed.to_owned());
    }
    if typed.contains(ADDRESS_MARK) {
        return host_address(typed);
    }
    let port = host
        .endpoints
        .iter()
        .find(|saved| is_paired_address(saved))
        .and_then(|saved| saved.rsplit_once(':'))
        .map(|(_, port)| format!("wss://{typed}:{port}"));
    [Some(format!("wss://{typed}")), port]
        .into_iter()
        .flatten()
        .find(|address| is_paired_address(address))
        .ok_or(ENTER_AN_ADDRESS)
}

fn is_paired_address(address: &str) -> bool {
    address.starts_with("wss://") && paired_endpoint(address)
}

fn capitalized(word: &str) -> String {
    match word {
        "ipad" => return "iPad".into(),
        "imac" => return "iMac".into(),
        "iphone" => return "iPhone".into(),
        "macbook" => return "MacBook".into(),
        _ => {}
    }
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn tailnet_name(host: &str) -> String {
    let first = host.split('.').next().unwrap_or(host).to_lowercase();
    let mut words: Vec<&str> = first.split('-').collect();
    if words.len() > 1
        && words
            .last()
            .is_some_and(|last| last.chars().all(|c| c.is_ascii_digit()))
    {
        words.pop();
    }
    let mut named: Vec<String> = Vec::new();
    for word in words.into_iter().filter(|word| !word.is_empty()) {
        if word == "mini" && named.last().is_some_and(|last| last == "Mac") {
            named.push(word.into());
        } else {
            named.push(capitalized(word));
        }
    }
    named.join(" ")
}

pub(crate) fn name_of_address(address: &str) -> String {
    let rest = address
        .split_once(ADDRESS_MARK)
        .map_or(address, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let (user, target) = match authority.rsplit_once('@') {
        Some((user, target)) => (Some(user).filter(|user| !user.is_empty()), target),
        None => (None, authority),
    };
    let host = match target.strip_prefix('[').and_then(|v6| v6.split_once(']')) {
        Some((v6, _)) => v6,
        None => target.split(':').next().unwrap_or(target),
    };
    let host = host.strip_prefix("www.").unwrap_or(host);
    let name = if tailnet_dns(host) {
        let name = tailnet_name(host);
        user.map_or(name.clone(), |user| format!("{name} ({user})"))
    } else {
        let short = if host.parse::<std::net::IpAddr>().is_ok() {
            host
        } else {
            host.split('.')
                .next()
                .filter(|first| !first.is_empty())
                .unwrap_or(host)
        };
        user.map_or(short.into(), |user| format!("{user}@{short}"))
    };
    label_from_name(&name)
}

fn call<T: DeserializeOwned>(home: &Path, method: &str, params: Value) -> Result<T, String> {
    let answer = crate::control_link::request(
        &paneflow_home::host_endpoint_path(home),
        method,
        params,
        DEADLINE,
    )?;
    serde_json::from_value(answer).map_err(|error| error.to_string())
}

fn saved_hosts(home: &Path) -> Result<Vec<Host>, String> {
    call::<HostList>(home, "hosts.list", json!({}))
        .map(|list| list.hosts)
        .map_err(|error| {
            log::warn!("remote hosts: the list could not be read: {error}");
            NO_SERVER.into()
        })
}

fn already_saved(hosts: &[Host], address: &str, but: Option<&str>) -> bool {
    hosts.iter().any(|host| {
        Some(host.id.as_str()) != but && host.endpoints.iter().any(|saved| saved == address)
    })
}

fn add(home: &Path, address: String) -> Result<Host, String> {
    let hosts = saved_hosts(home)?;
    if already_saved(&hosts, &address, None) {
        return Err(ALREADY_SAVED.into());
    }
    let labeled = |label: String| HostInput {
        label,
        endpoints: vec![address.clone()],
        ..Default::default()
    };
    put(home, labeled(name_of_address(&address)))
        .or_else(|_| put(home, labeled(label_from_name(&address))))
}

fn put(home: &Path, host: HostInput) -> Result<Host, String> {
    call::<Stored>(home, "hosts.put", json!(PutParams { host }))
        .map(|stored| stored.host)
        .map_err(|error| format!("{NOT_SAVED}: {error}"))
}

struct Edited {
    id: String,
    address: Option<String>,
    label: String,
    icon: Option<&'static str>,
    replaced_by: Option<String>,
}

fn replace_a_paired_host(
    home: &Path,
    paired: &Host,
    replacement: HostInput,
) -> Result<Host, String> {
    let params = RemoveParams {
        id: paired.id.clone(),
    };
    call::<Value>(home, "hosts.remove", json!(params))
        .map_err(|error| format!("{NOT_SAVED}: {error}"))?;
    put(home, replacement).inspect_err(|_| {
        let kept = HostInput {
            id: Some(paired.id.clone()),
            label: paired.label.clone(),
            endpoints: paired.endpoints.clone(),
            icon: paired.icon.clone(),
            added_from: paired.added_from.clone(),
        };
        if let Err(error) = put(home, kept) {
            log::warn!("remote hosts: a paired host could not be put back: {error}");
        }
    })
}

fn save(home: &Path, edited: Edited) -> Result<Host, String> {
    let hosts = saved_hosts(home)?;
    let current = hosts
        .iter()
        .find(|host| host.id == edited.id)
        .ok_or(NOT_SAVED_ANYMORE)?;
    if let Some(address) = &edited.address
        && already_saved(&hosts, address, Some(&edited.id))
    {
        return Err(ALREADY_SAVED.into());
    }
    if let Some(other) = hosts
        .iter()
        .find(|host| host.id != edited.id && labels_match(&host.label, &edited.label))
    {
        return Err(format!("Another host is already named {}.", other.label));
    }
    if let (Some(id), Some(address)) = (&edited.replaced_by, &edited.address) {
        let icon = edited.icon.map(str::to_owned);
        let replacement = HostInput {
            id: Some(id.clone()),
            label: edited.label,
            endpoints: vec![address.clone()],
            icon: icon.or_else(|| current.icon.clone()),
            added_from: None,
        };
        return replace_a_paired_host(home, current, replacement);
    }
    let endpoints = edited.address.map(|address| {
        std::iter::once(address)
            .chain(current.endpoints.iter().skip(1).cloned())
            .collect()
    });
    let params = PatchParams {
        id: edited.id,
        label: Some(edited.label),
        endpoints,
        icon: edited.icon.map(str::to_owned),
    };
    call::<Stored>(home, "hosts.patch", json!(params))
        .map(|stored| stored.host)
        .map_err(|error| format!("{NOT_SAVED}: {error}"))
}

impl PaneFlowApp {
    pub(crate) fn open_host_menu(
        &mut self,
        id: &str,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        self.dismiss_transient_surfaces();
        self.host_dialogs.menu = Some(HostMenu {
            id: id.to_owned(),
            position,
        });
        cx.notify();
    }

    pub(crate) fn host_menu(&self, id: &str) -> Option<ActionMenu<HostMenuAction>> {
        let (first, last) = self.remote_hosts.at_the_ends(id);
        let entry = |label: &'static str, action, enabled: bool| {
            if enabled {
                MenuItem::new(label, action)
            } else {
                MenuItem::disabled(label)
            }
        };
        let menu = |session: &'static str, enabled: bool| {
            ActionMenu::new()
                .item(
                    entry(session, HostMenuAction::NewSession, enabled)
                        .id("host-menu-new-session")
                        .mnemonic('n'),
                )
                .separator()
                .item(
                    entry("Move Host Up", HostMenuAction::MoveUp, !first)
                        .id("host-menu-up")
                        .mnemonic('u'),
                )
                .item(
                    entry("Move Host Down", HostMenuAction::MoveDown, !last)
                        .id("host-menu-down")
                        .mnemonic('d'),
                )
        };
        if id == THIS_COMPUTER {
            return Some(menu("New Local Session", true));
        }
        let item = self.remote_hosts.host(id)?;
        let toggle = if item.is_dialed() {
            "Disconnect"
        } else {
            "Connect"
        };
        Some(
            menu("New Session on Host", item.is_live())
                .separator()
                .item(
                    MenuItem::new(toggle, HostMenuAction::Toggle)
                        .id("host-menu-toggle")
                        .mnemonic('c'),
                )
                .item(
                    MenuItem::new("Edit Host", HostMenuAction::Edit)
                        .id("host-menu-edit")
                        .mnemonic('e'),
                )
                .item(
                    MenuItem::new("Remove Host…", HostMenuAction::Remove)
                        .id("host-menu-remove")
                        .mnemonic('r'),
                ),
        )
    }

    pub(crate) fn run_host_menu_action(
        &mut self,
        id: &str,
        action: HostMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.host_dialogs.menu = None;
        match action {
            HostMenuAction::NewSession => self.new_session_on(id, window, cx),
            HostMenuAction::MoveUp => self.move_host(id, true, cx),
            HostMenuAction::MoveDown => self.move_host(id, false, cx),
            HostMenuAction::Toggle => self.toggle_host(id, cx),
            HostMenuAction::Edit => self.open_host_editor(id, window, cx),
            HostMenuAction::Remove => self.ask_to_remove_host(id, window, cx),
        }
        cx.notify();
    }

    pub(crate) fn new_session_on(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == THIS_COMPUTER {
            self.start_session(window, cx);
            return;
        }
        self.remote_hosts.new_session(id);
        self.app_wake.notify();
    }

    pub(crate) fn toggle_host(&mut self, id: &str, cx: &mut Context<Self>) {
        self.remote_hosts.toggle(id, self.app_wake.clone());
        self.keep_what_the_window_knows_of_the_hosts(cx);
        cx.notify();
    }

    pub(crate) fn retry_host(&mut self, id: &str, cx: &mut Context<Self>) {
        self.remote_hosts.retry(id, self.app_wake.clone());
        self.keep_what_the_window_knows_of_the_hosts(cx);
        cx.notify();
    }

    pub(crate) fn toggle_the_fold_of(&mut self, id: &str, cx: &mut Context<Self>) {
        let folded = crate::window_state::host_is_collapsed(id);
        crate::window_state::record_collapsed_host(id, !folded);
        self.keep_what_the_window_knows_of_the_hosts(cx);
        cx.notify();
    }

    pub(crate) fn look_for_a_battery(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            smol::unblock(crate::battery::look_for_it).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn move_host(&mut self, id: &str, up: bool, cx: &mut Context<Self>) {
        if self.remote_hosts.move_host(id, up) {
            self.keep_what_the_window_knows_of_the_hosts(cx);
        }
    }

    pub(crate) fn keep_what_the_window_knows_of_the_hosts(&self, cx: &mut Context<Self>) {
        cx.background_spawn(async { crate::window_state::save() })
            .detach();
    }

    pub(crate) fn add_remote_host(&mut self, address: String, cx: &mut Context<Self>) {
        let Some(home) = paneflow_home::paneflow_home() else {
            self.show_toast(NO_SERVER, cx);
            return;
        };
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let added = smol::unblock(move || add(&home, address)).await;
            let _ = this.update(cx, |app, cx| match added {
                Ok(host) => {
                    app.show_toast(format!("Connecting to {}…", host.label), cx);
                    let id = host.id.clone();
                    app.remote_hosts.adopt(host);
                    app.remote_hosts.connect(&id, app.app_wake.clone());
                    app.keep_what_the_window_knows_of_the_hosts(cx);
                    cx.notify();
                }
                Err(message) => app.show_toast(message, cx),
            });
        })
        .detach();
    }

    pub(crate) fn open_host_editor(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.remote_hosts.host(id).map(|item| item.host.clone()) else {
            self.show_toast(NOT_SAVED_ANYMORE, cx);
            return;
        };
        self.dismiss_transient_surfaces();
        let saved_address = host.endpoints.first().cloned().unwrap_or_default();
        let address = cx.new(|cx| {
            TextInput::new(saved_address.clone(), "Host name or URL", cx)
                .with_accessible_name("Host URL")
        });
        let name = cx
            .new(|cx| TextInput::new(host.label.clone(), "Name", cx).with_accessible_name("Name"));
        cx.observe(&address, |app: &mut Self, _, cx| {
            app.let_the_name_follow_the_address(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&name, |_, _, cx| cx.notify()).detach();
        let focus = address.read(cx).focus_handle.clone();
        self.host_dialogs.return_focus = FocusReturn::capture(window, cx);
        self.host_dialogs.editor = Some(HostEditor {
            host,
            address,
            name,
            automatic_name: name_of_address(&saved_address),
            icon: None,
            choosing_an_icon: false,
            error: None,
            saving: false,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn let_the_name_follow_the_address(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.host_dialogs.editor.as_mut() else {
            return;
        };
        let Ok(address) = typed_address(&editor.host, &editor.address.read(cx).value()) else {
            return;
        };
        let automatic = name_of_address(&address);
        if automatic == editor.automatic_name {
            return;
        }
        let previous = std::mem::replace(&mut editor.automatic_name, automatic.clone());
        if editor.name.read(cx).value() == previous {
            editor
                .name
                .update(cx, |input, cx| input.set_value(automatic, cx));
        }
    }

    fn save_host_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .host_dialogs
            .editor
            .as_mut()
            .filter(|editor| !editor.saving)
        else {
            return;
        };
        let typed = editor.address.read(cx).value();
        let typed = typed.trim();
        let label = editor.name.read(cx).value().trim().to_owned();
        let kept = editor
            .host
            .endpoints
            .first()
            .is_some_and(|saved| saved == typed);
        let address = if kept {
            Ok(None)
        } else {
            typed_address(&editor.host, typed).map(Some)
        };
        let fault = match &address {
            Err(reason) => Some((*reason).to_owned()),
            Ok(_) if label.is_empty() => Some(ENTER_A_NAME.into()),
            Ok(_) => label_fault(&label).map(|fault| format!("Name: {fault}.")),
        };
        let home = paneflow_home::paneflow_home();
        let (Ok(address), Some(home), None) = (address, home, &fault) else {
            editor.error = Some(fault.unwrap_or_else(|| NO_SERVER.into()));
            cx.notify();
            return;
        };
        editor.saving = true;
        editor.error = None;
        let edited = Edited {
            id: editor.host.id.clone(),
            replaced_by: address
                .as_deref()
                .filter(|address| {
                    editor.host.id.starts_with(PAIRED_PREFIX)
                        && !is_paired_address(address)
                        && !editor.host.endpoints.iter().any(|saved| saved == address)
                })
                .map(|_| format!("host:{}", uuid::Uuid::new_v4())),
            address,
            label,
            icon: editor.icon,
        };
        cx.notify();
        let replaced = edited.replaced_by.clone().map(|id| (id, edited.id.clone()));
        if let Some((id, paired)) = &replaced {
            self.remote_hosts.take_the_place_of(id, paired);
        }
        cx.spawn_in(window, async move |this, cx| {
            let saved = smol::unblock(move || save(&home, edited)).await;
            let _ = this.update_in(cx, |app, window, cx| {
                if let Some((id, paired)) = replaced.filter(|_| saved.is_err()) {
                    app.remote_hosts.take_the_place_of(&paired, &id);
                }
                app.host_editor_answered(saved, window, cx);
            });
        })
        .detach();
    }

    fn host_editor_answered(
        &mut self,
        saved: Result<Host, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match saved {
            Ok(host) => {
                self.remote_hosts.adopt(host);
                self.remote_hosts.connect_the_saved(&self.app_wake);
                self.keep_what_the_window_knows_of_the_hosts(cx);
                if let Some(editor) = self.host_dialogs.editor.as_mut() {
                    editor.saving = false;
                }
                self.close_host_dialogs(window, cx);
            }
            Err(message) => {
                if let Some(editor) = self.host_dialogs.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(message);
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn ask_to_remove_host(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(label) = self
            .remote_hosts
            .host(id)
            .map(|item| item.host.label.clone())
        else {
            self.show_toast(NOT_SAVED_ANYMORE, cx);
            return;
        };
        self.dismiss_transient_surfaces();
        self.host_dialogs.return_focus = FocusReturn::capture(window, cx);
        self.host_dialogs.removal = Some(HostRemoval {
            id: id.to_owned(),
            label,
            removing: false,
        });
        let focus = self.host_dialogs.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn remove_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removal) = self
            .host_dialogs
            .removal
            .as_mut()
            .filter(|removal| !removal.removing)
        else {
            return;
        };
        let Some(home) = paneflow_home::paneflow_home() else {
            self.show_toast(NOT_REMOVED, cx);
            return;
        };
        removal.removing = true;
        let label = removal.label.clone();
        let params = RemoveParams {
            id: removal.id.clone(),
        };
        cx.spawn_in(window, async move |this, cx| {
            let removed =
                smol::unblock(move || call::<Value>(&home, "hosts.remove", json!(params))).await;
            let _ = this.update_in(cx, |app, window, cx| {
                if let Some(removal) = app.host_dialogs.removal.as_mut() {
                    removal.removing = false;
                }
                app.close_host_dialogs(window, cx);
                let message = match removed {
                    Ok(_) => format!("Removed {label}"),
                    Err(error) => format!("{NOT_REMOVED}: {error}"),
                };
                app.show_toast(message, cx);
            });
        })
        .detach();
    }

    fn close_host_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialogs = &mut self.host_dialogs;
        if dialogs.editor.as_ref().is_some_and(|editor| editor.saving)
            || dialogs
                .removal
                .as_ref()
                .is_some_and(|removal| removal.removing)
        {
            return;
        }
        dialogs.editor = None;
        dialogs.removal = None;
        std::mem::take(&mut dialogs.return_focus).restore(window, cx);
        cx.notify();
    }

    fn handle_host_dialog_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.host_dialogs.editor.as_mut()
            && editor.choosing_an_icon
        {
            if modal_key(event).is_some() {
                editor.choosing_an_icon = false;
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        match modal_key(event) {
            Some(ModalKey::Dismiss) => self.close_host_dialogs(window, cx),
            Some(ModalKey::Confirm) if self.host_dialogs.editor.is_some() => {
                self.save_host_editor(window, cx);
            }
            Some(ModalKey::Confirm) => self.remove_host(window, cx),
            None => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn render_host_dialogs(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let dialogs = &self.host_dialogs;
        let mut shown = Vec::new();
        if let Some(menu) = &dialogs.menu {
            shown.extend(self.render_host_menu(menu, window, cx));
        }
        shown.extend(self.render_remote_row_menu(window, cx));
        if let Some(editor) = &dialogs.editor {
            shown.push(self.render_host_editor(editor, cx));
        }
        if let Some(removal) = &dialogs.removal {
            shown.push(self.render_host_removal(removal, cx));
        }
        shown
    }

    fn render_host_menu(
        &self,
        menu: &HostMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let actions = self.host_menu(&menu.id)?;
        let id = menu.id.clone();
        let handlers = self.menu_handlers(
            cx,
            move |this, action: &HostMenuAction, window, cx| {
                this.run_host_menu_action(&id, *action, window, cx);
            },
            |this| this.host_dialogs.menu = None,
        );
        Some(render_context_menu(
            SharedString::from(format!("host-context-menu-{}", menu.id)),
            actions,
            menu.position,
            handlers,
            window,
            cx,
        ))
    }

    fn render_host_editor(&self, editor: &HostEditor, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let chosen = host_icon(editor.icon.or(editor.host.icon.as_deref()));
        let glyph = |icon: &HostIcon| {
            svg()
                .flex_none()
                .size(ICON_SIZE)
                .path(icon.glyph)
                .text_color(ui.text_color)
        };
        let mut trigger = select_trigger("host-editor-icon", "Icon", editor.choosing_an_icon, ui)
            .debug_selector(|| "host-editor-icon".into())
            .on_press(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                if let Some(editor) = this.host_dialogs.editor.as_mut() {
                    editor.choosing_an_icon = !editor.choosing_an_icon;
                }
                cx.notify();
            }))
            .child(glyph(chosen))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::ui_primitives::BODY)
                    .text_color(ui.text_color)
                    .child(chosen.label),
            )
            .child(select_chevron(ui));
        if editor.choosing_an_icon {
            let mut menu = select_menu("host-editor-icons", ui).on_mouse_down_out(cx.listener(
                |this, _, _, cx| {
                    if let Some(editor) = this.host_dialogs.editor.as_mut() {
                        editor.choosing_an_icon = false;
                        cx.notify();
                    }
                },
            ));
            for (index, icon) in HOST_ICONS.iter().enumerate() {
                menu = menu.option(
                    select_option(
                        ("host-editor-icon", index),
                        icon.label,
                        icon.name == chosen.name,
                        ui,
                    )
                    .debug_selector(|| format!("host-editor-icon-{}", icon.name))
                    .child(glyph(icon))
                    .child(div().text_color(ui.text_color).child(icon.label)),
                    cx.listener(move |this, _: &(), _, cx| {
                        if let Some(editor) = this.host_dialogs.editor.as_mut() {
                            editor.icon = Some(icon.name);
                            editor.choosing_an_icon = false;
                        }
                        cx.notify();
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu_at(menu, kit::DIALOG_MENU_PRIORITY));
        }
        let form = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(kit::field(
                ink,
                "Host URL",
                input_box_sized(editor.address.clone(), true, FIELD_HEIGHT, ui),
                None,
            ))
            .child(kit::field(
                ink,
                "Name",
                input_box_sized(editor.name.clone(), false, FIELD_HEIGHT, ui),
                None,
            ))
            .child(kit::field(ink, "Icon", div().flex().child(trigger), None))
            .children(editor.error.clone().map(|error| {
                kit::line_in(ink.danger, error)
                    .id("host-editor-error")
                    .debug_selector(|| "host-editor-error".into())
                    .role(gpui::Role::Status)
            }));
        let save = if editor.saving { "Saving…" } else { "Save" };
        let card = kit::dialog("host-editor", ink, "Edit Host", "")
            .debug_selector(|| "host-editor".into())
            .w(EDITOR_WIDTH)
            .on_key_down(cx.listener(Self::handle_host_dialog_key_down))
            .child(form)
            .child(kit::dialog_footer(
                None,
                vec![
                    kit::button(
                        "host-editor-cancel",
                        "Cancel",
                        Tone::Secondary,
                        Size::Medium,
                        ink,
                    )
                    .cursor(CursorStyle::Arrow)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_host_dialogs(window, cx);
                    }))
                    .into_any_element(),
                    kit::button("host-editor-save", save, Tone::Primary, Size::Medium, ink)
                        .debug_selector(|| "host-editor-save".into())
                        .cursor(CursorStyle::Arrow)
                        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.save_host_editor(window, cx);
                        }))
                        .into_any_element(),
                ],
            ));
        kit::backdrop(
            "host-editor-backdrop",
            ink,
            card,
            cx.listener(|this, _, window, cx| this.close_host_dialogs(window, cx)),
        )
    }

    fn render_host_removal(&self, removal: &HostRemoval, cx: &mut Context<Self>) -> AnyElement {
        let ink = Ink::of(crate::theme::active_palette());
        let body = if removal.id.starts_with(PAIRED_PREFIX) {
            "Its sessions keep running. Pair it again to reach them."
        } else {
            "Its sessions keep running. Add it again to reach them."
        };
        let card = kit::dialog(
            "host-removal",
            ink,
            format!("Remove {}?", removal.label),
            body,
        )
        .debug_selector(|| "host-removal".into())
        .track_focus(&self.host_dialogs.focus)
        .on_key_down(cx.listener(Self::handle_host_dialog_key_down))
        .child(kit::dialog_footer(
            None,
            vec![
                kit::button(
                    "host-removal-cancel",
                    "Cancel",
                    Tone::Secondary,
                    Size::Medium,
                    ink,
                )
                .cursor(CursorStyle::Arrow)
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_host_dialogs(window, cx);
                }))
                .into_any_element(),
                kit::button(
                    "host-removal-confirm",
                    "Remove",
                    Tone::Danger,
                    Size::Medium,
                    ink,
                )
                .debug_selector(|| "host-removal-confirm".into())
                .cursor(CursorStyle::Arrow)
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.remove_host(window, cx);
                }))
                .into_any_element(),
            ],
        ));
        kit::backdrop(
            "host-removal-backdrop",
            ink,
            card,
            cx.listener(|this, _, window, cx| this.close_host_dialogs(window, cx)),
        )
    }
}

#[cfg(test)]
impl HostDialogs {
    pub(crate) fn editor_fields(&self) -> Option<(Entity<TextInput>, Entity<TextInput>)> {
        self.editor
            .as_ref()
            .map(|editor| (editor.address.clone(), editor.name.clone()))
    }

    pub(crate) fn editor_error(&self) -> Option<&str> {
        self.editor.as_ref()?.error.as_deref()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.menu.is_none() && self.editor.is_none() && self.removal.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_named_after_its_address() {
        for (address, name) in [
            ("ws://studio.local:7297", "studio"),
            ("ws://192.168.1.20:7297", "192.168.1.20"),
            ("ws://[::1]:9000", "::1"),
            ("wss://www.example.com", "example"),
            ("ssh://you@studio.local:22", "you@studio"),
            ("https://mac-mini-2.tail1234.ts.net", "Mac mini"),
            (
                "ssh://dev@build-macbook.tail1234.ts.net",
                "Build MacBook (dev)",
            ),
        ] {
            assert_eq!(name_of_address(address), name, "{address}");
        }
    }

    #[test]
    fn an_address_that_is_not_one_says_what_to_enter() {
        assert_eq!(host_address("  "), Err(ENTER_AN_ADDRESS));
        assert_eq!(host_address("ssh://"), Err(ENTER_AN_ADDRESS));
        assert_eq!(host_address("my studio"), Err(NO_SPACES));
        assert_eq!(host_address(" lab "), Ok("ws://lab:80".into()));
        assert_eq!(host_address("ssh://dev@lab"), Ok("ssh://dev@lab".into()));
    }

    #[test]
    fn a_paired_host_moves_to_another_address_and_keeps_its_port() {
        let host = Host {
            id: format!("{PAIRED_PREFIX}pin"),
            endpoints: vec!["wss://192.168.1.20:7297".into()],
            ..Default::default()
        };
        for (typed, address) in [
            ("192.168.1.30", "wss://192.168.1.30:7297"),
            ("studio.local:9000", "wss://studio.local:9000"),
            ("wss://studio.local:9000", "wss://studio.local:9000"),
            ("ssh://dev@studio", "ssh://dev@studio"),
        ] {
            assert_eq!(typed_address(&host, typed), Ok(address.into()), "{typed}");
        }
        assert_eq!(typed_address(&host, ""), Err(ENTER_AN_ADDRESS));
        assert_eq!(typed_address(&host, "my studio"), Err(NO_SPACES));
    }
}
