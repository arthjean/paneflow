use crate::settings::{
    components::{ModalKey, modal_key},
    kit::{self, Ink, Size, Text, Tone},
    search,
    tabs::agents::input_box_sized,
};
use crate::ui_primitives::AccessibleControlExt;
use crate::widgets::text_input::TextInput;
use crate::{PaneFlowApp, SettingsSection, control_link};
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, KeyDownEvent, RenderImage, div, img, prelude::*, px,
};
use paneflow_api::methods::host::{
    PairingClosed, PairingOpenResult, PairingStatus, RelayState, RelayStatus, ServerStatusResult,
};
use paneflow_api::methods::hosts::{HostList, labels_match};
use paneflow_config::schema::{SshAgent, SshConfig};
use paneflow_host::pairing::{self, Pending};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const UNAVAILABLE: &str = "Could not reach the local server.";
const NO_RELAY: &str = "No relay is set. Devices on other networks need one, and Paneflow doesn't provide it. Enter the address of a relay you host.";
const ADDRESS_HEIGHT: f32 = 32.;
const AGENT_SOCKET_EXAMPLE: &str = if cfg!(windows) {
    r"\\.\pipe\openssh-ssh-agent"
} else {
    "~/.1password/agent.sock"
};

struct Invitation {
    link: String,
    qr: Option<Arc<RenderImage>>,
    is_direct_only: bool,
}

pub(crate) struct Devices {
    address: Entity<TextInput>,
    agent_socket: Entity<TextInput>,
    shown_address: String,
    pairing: Option<PairingStatus>,
    is_unreachable: bool,
    relay_message: Option<String>,
    invitation: Option<Invitation>,
    owner_message: Option<String>,
    busy: bool,
    checking: bool,
    round: u64,
    polling: bool,
    joining: bool,
    join_message: Option<String>,
}

impl Devices {
    pub(crate) fn new(cx: &mut Context<PaneFlowApp>) -> Self {
        let address = cx.new(|cx| {
            TextInput::new("", "https://relay.example.com/", cx)
                .with_accessible_name("Relay address")
        });
        cx.observe(&address, |_, _, cx| cx.notify()).detach();
        let agent_socket = cx.new(|cx| {
            TextInput::new("", AGENT_SOCKET_EXAMPLE, cx)
                .with_accessible_name(search::SSH_AGENT_SOCKET.title)
        });
        Self {
            address,
            agent_socket,
            shown_address: String::new(),
            pairing: None,
            is_unreachable: false,
            relay_message: None,
            invitation: None,
            owner_message: None,
            busy: false,
            checking: false,
            round: 0,
            polling: false,
            joining: false,
            join_message: None,
        }
    }

    fn see(&mut self, pairing: PairingStatus, cx: &mut Context<PaneFlowApp>) {
        let address = pairing
            .relay
            .as_ref()
            .map(|relay| relay.address.clone())
            .unwrap_or_default();
        if address != self.shown_address {
            if self.address.read(cx).value() == self.shown_address {
                self.address
                    .update(cx, |input, cx| input.set_value(address.clone(), cx));
            }
            self.shown_address = address;
        }
        if pairing.open_until.is_none() {
            self.invitation = None;
        }
        self.pairing = Some(pairing);
        self.is_unreachable = false;
    }
}

fn ended(before: &PairingStatus, now: &PairingStatus, at: &str) -> Option<String> {
    let until = before.open_until.as_deref()?;
    if now.open_until.is_some() {
        return None;
    }
    let is_new = |id: &str| !before.devices.iter().any(|device| device.id == id);
    Some(match now.devices.iter().find(|device| is_new(&device.id)) {
        Some(device) => format!("Paired {}.", device.name),
        None if at >= until => "This pairing link has expired. Create a new one.".into(),
        None => "This pairing link was closed. Create a new one to pair a device.".into(),
    })
}

fn ssh_value(ssh: &SshConfig) -> Value {
    if *ssh == SshConfig::default() {
        return Value::Null;
    }
    serde_json::to_value(ssh).unwrap_or(Value::Null)
}

fn qr_image(link: &str) -> Option<Arc<RenderImage>> {
    let code = qrcode::QrCode::with_error_correction_level(link, qrcode::EcLevel::L).ok()?;
    let width = code.width();
    let side = (width as u32 + 8) * 6;
    let image = image::RgbaImage::from_fn(side, side, |x, y| {
        let x = (x / 6) as usize;
        let y = (y / 6) as usize;
        if (4..width + 4).contains(&x)
            && (4..width + 4).contains(&y)
            && code[(x - 4, y - 4)] == qrcode::Color::Dark
        {
            image::Rgba([0, 0, 0, 255])
        } else {
            image::Rgba([255; 4])
        }
    });
    Some(Arc::new(RenderImage::new([image::Frame::new(image)])))
}

fn machine_name() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

fn call(home: &Path, method: &str, params: Value) -> Result<Value, String> {
    control_link::request(
        &paneflow_home::host_endpoint_path(home),
        method,
        params,
        Duration::from_secs(40),
    )
}

enum Action {
    Load,
    Open,
    Relay(Option<String>),
    Decide(&'static str, String),
}

fn status(home: &Path) -> Result<PairingStatus, String> {
    let status: ServerStatusResult =
        serde_json::from_value(call(home, "server.status", json!({}))?).map_err(|_| UNAVAILABLE)?;
    Ok(status.pairing.ok_or(UNAVAILABLE)?)
}

impl Action {
    fn run(self, home: &Path) -> Result<(PairingStatus, Option<Invitation>), String> {
        let (method, params) = match self {
            Self::Load => return Ok((status(home)?, None)),
            Self::Open => {
                let opened = call(home, "server.pairing.open", json!({"name":machine_name()}))?;
                let PairingOpenResult { link, pairing } =
                    serde_json::from_value(opened).map_err(|_| UNAVAILABLE)?;
                let invitation = Invitation {
                    qr: qr_image(&link),
                    link,
                    is_direct_only: pairing.relay.is_some() && pairing.error.is_some(),
                };
                return Ok((pairing, Some(invitation)));
            }
            Self::Relay(address) => ("server.pairing.set_relay", json!({"address":address})),
            Self::Decide(method, id) => (method, json!({"device_id":id})),
        };
        let PairingClosed { pairing } =
            serde_json::from_value(call(home, method, params)?).map_err(|_| UNAVAILABLE)?;
        Ok((pairing, None))
    }
}

fn join(link: &str) -> Result<Pending, String> {
    pairing::ask(link, &machine_name())
}

fn name_taken(link: &str, home: &Path) -> Result<(), String> {
    let Some((id, label)) = pairing::invited_by(link) else {
        return Ok(());
    };
    let saved: HostList =
        serde_json::from_value(call(home, "hosts.list", json!({}))?).map_err(|_| UNAVAILABLE)?;
    let is_taken = saved
        .hosts
        .iter()
        .any(|host| host.id != id && labels_match(&host.label, &label));
    if is_taken {
        return Err(format!(
            "A saved server is already named {label}. Rename it, then paste the link again."
        ));
    }
    Ok(())
}

fn finish(pending: Pending, home: &Path) -> Result<String, String> {
    let local =
        control_link::link(&paneflow_home::host_endpoint_path(home)).map_err(|_| UNAVAILABLE)?;
    let joined = pending.join(home, &local, None)?;
    Ok(format!("Paired with {}.", joined.label))
}

fn relay_line(relay: Option<&RelayStatus>) -> &'static str {
    let Some(relay) = relay else {
        return NO_RELAY;
    };
    match relay.state {
        RelayState::Idle => "Not contacted yet. Paneflow contacts it when you pair a device.",
        RelayState::Connecting => "Connecting…",
        RelayState::Ready => "Ready. You can pair a device.",
        RelayState::Connected => "Connected",
        RelayState::Retrying => "Trying again…",
        RelayState::NotAllowed | RelayState::Failed => "Not connected",
    }
}

fn allow_command(relay: &RelayStatus) -> Option<String> {
    let id = relay
        .server_id
        .as_ref()
        .filter(|_| relay.state == RelayState::NotAllowed)?;
    Some(format!(
        "paneflow-relay allow {id} {}",
        pairing::name_for_the_relay()
    ))
}

impl PaneFlowApp {
    pub(crate) fn open_devices(&mut self, cx: &mut Context<Self>) {
        let socket = self.cached_config.ssh.agent_socket.clone();
        self.devices.agent_socket.update(cx, |input, cx| {
            input.set_value(socket.unwrap_or_default(), cx)
        });
        self.device_action(Action::Load, cx);
        if self.devices.polling {
            return;
        }
        self.devices.polling = true;
        cx.spawn(async |this, cx| {
            loop {
                let Ok(round) = this.update(cx, |app, _| app.devices.round) else {
                    break;
                };
                let response =
                    smol::unblock(|| status(&paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?))
                        .await;
                if !this
                    .update(cx, |app, cx| {
                        let state = &mut app.devices;
                        if app.settings_section != Some(SettingsSection::Devices) {
                            state.polling = false;
                            return false;
                        }
                        if state.busy || state.round != round {
                            return true;
                        }
                        match response {
                            Ok(now)
                                if state.is_unreachable || state.pairing.as_ref() != Some(&now) =>
                            {
                                let at = paneflow_api::time::now();
                                if let Some(message) = state
                                    .pairing
                                    .as_ref()
                                    .and_then(|before| ended(before, &now, &at))
                                {
                                    state.owner_message = Some(message);
                                }
                                state.see(now, cx);
                                cx.notify();
                            }
                            Err(_) if !state.is_unreachable => {
                                state.is_unreachable = true;
                                cx.notify();
                            }
                            Ok(_) | Err(_) => {}
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                smol::Timer::after(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    fn device_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.devices.busy {
            return;
        }
        let is_relay = matches!(action, Action::Relay(_));
        self.devices.busy = true;
        self.devices.checking = is_relay;
        self.devices.round += 1;
        self.devices.owner_message = None;
        if is_relay {
            self.devices.relay_message = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                action.run(&paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?)
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                let state = &mut app.devices;
                state.busy = false;
                state.checking = false;
                state.round += 1;
                match result {
                    Ok((pairing, invitation)) => {
                        if is_relay {
                            state.shown_address = state.address.read(cx).value();
                        }
                        if invitation.is_some() {
                            state.invitation = invitation;
                        }
                        state.see(pairing, cx);
                    }
                    Err(message) if is_relay => state.relay_message = Some(message),
                    Err(message) => state.owner_message = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_relay(&mut self, cx: &mut Context<Self>) {
        let address = self.devices.address.read(cx).value();
        if address.trim().is_empty() && self.devices.shown_address.is_empty() {
            self.devices.relay_message = Some("Enter the address of a relay first.".into());
            cx.notify();
            return;
        }
        let address = Some(address).filter(|address| !address.trim().is_empty());
        self.device_action(Action::Relay(address), cx);
    }

    fn render_relay(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.devices;
        let relay = state
            .pairing
            .as_ref()
            .and_then(|pairing| pairing.relay.as_ref());
        let is_saved = relay.is_some() && state.address.read(cx).value() == state.shown_address;
        let reason = state
            .relay_message
            .clone()
            .or_else(|| relay.and_then(|relay| relay.error.clone()))
            .filter(|_| !state.checking);
        let said = if state.checking {
            "Contacting the relay…"
        } else if state.pairing.is_none() {
            ""
        } else {
            relay_line(relay)
        };
        let control = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
                if matches!(modal_key(event), Some(ModalKey::Confirm)) {
                    cx.stop_propagation();
                    app.save_relay(cx);
                }
            }))
            .child(div().flex_1().min_w_0().child(input_box_sized(
                state.address.clone(),
                true,
                ADDRESS_HEIGHT,
                crate::theme::active_palette(),
            )))
            .child(
                kit::button_with(
                    "relay-save",
                    if is_saved { "Check again" } else { "Save" },
                    Tone::Secondary,
                    Size::Medium,
                    state.checking,
                    !state.busy,
                    ink,
                )
                .on_activate(cx.listener(|app, _, _, cx| app.save_relay(cx))),
            )
            .when(relay.is_some(), |control| {
                control.child(
                    kit::button_with(
                        "relay-remove",
                        "Remove",
                        Tone::Danger,
                        Size::Medium,
                        false,
                        !state.busy,
                        ink,
                    )
                    .aria_label("Remove relay")
                    .on_activate(cx.listener(|app, _, _, cx| {
                        app.device_action(Action::Relay(None), cx);
                    })),
                )
            });
        let has_devices = state
            .pairing
            .as_ref()
            .is_some_and(|pairing| !pairing.devices.is_empty());
        let text = Text::new(search::RELAY.title)
            .line(kit::line(ink, said))
            .maybe_line(reason.map(|reason| kit::line_in(ink.danger, reason).into_any_element()))
            .maybe_line((relay.is_some() && has_devices).then(|| {
                kit::line(
                    ink,
                    "If you change or remove it, the devices that use it must pair again.",
                )
                .into_any_element()
            }));
        let command = relay.and_then(allow_command).filter(|_| !state.checking);
        kit::group(ink)
            .child(kit::stacked_row(ink, text, control))
            .when_some(command, |group, command| {
                let copied = command.clone();
                group.child(kit::rule(ink)).child(kit::wide_row(
                    ink,
                    None,
                    Text::new("Allow this server")
                        .line(kit::line(
                            ink,
                            "Run this on the computer that hosts the relay, then check again.",
                        ))
                        .line(kit::line(ink, command).font_family(kit::mono_family())),
                    Some(
                        kit::button(
                            "copy-relay-command",
                            "Copy command",
                            Tone::Secondary,
                            Size::Small,
                            ink,
                        )
                        .on_activate(move |_, _, cx| {
                            crate::user_clipboard::copy(
                                cx,
                                ClipboardItem::new_string(copied.clone()),
                            )
                        })
                        .into_any_element(),
                    ),
                ))
            })
            .into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn type_the_agent_socket(&mut self, socket: &str, cx: &mut Context<Self>) {
        self.devices
            .agent_socket
            .update(cx, |input, cx| input.set_value(socket.to_owned(), cx));
    }

    fn save_agent_socket(&mut self, cx: &mut Context<Self>) {
        let socket = self.devices.agent_socket.read(cx).value();
        let socket = Some(socket.trim().to_owned()).filter(|socket| !socket.is_empty());
        let ssh = SshConfig {
            agent_socket: socket,
            ..self.cached_config.ssh.clone()
        };
        self.persist_setting(false, "ssh", ssh_value(&ssh), cx);
    }

    fn render_ssh(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let held = &self.cached_config.ssh;
        let options = SshAgent::ALL
            .into_iter()
            .map(|agent| {
                let ssh = SshConfig {
                    agent,
                    ..held.clone()
                };
                (
                    agent.label().to_owned(),
                    None,
                    ssh_value(&ssh),
                    agent == held.agent,
                )
            })
            .collect();
        let agent = self.general_select_row(
            crate::GeneralDropdown::SshAgent,
            &search::SSH_AGENT,
            held.agent.label().to_owned(),
            None,
            options,
            "ssh",
            ink,
            ui,
            cx,
        );
        let control = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
                if matches!(modal_key(event), Some(ModalKey::Confirm)) {
                    cx.stop_propagation();
                    app.save_agent_socket(cx);
                }
            }))
            .child(div().flex_1().min_w_0().child(input_box_sized(
                self.devices.agent_socket.clone(),
                true,
                ADDRESS_HEIGHT,
                ui,
            )))
            .child(
                kit::button(
                    "ssh-agent-socket-save",
                    "Save",
                    Tone::Secondary,
                    Size::Medium,
                    ink,
                )
                .debug_selector(|| "ssh-agent-socket-save".into())
                .on_activate(cx.listener(|app, _, _, cx| app.save_agent_socket(cx))),
            );
        let copy = search::SSH_AGENT_SOCKET;
        let text = Text::new(copy.title).line(kit::line(ink, copy.description));
        kit::group(ink)
            .child(agent)
            .child(kit::rule(ink))
            .child(kit::stacked_row(ink, text, control))
            .into_any_element()
    }

    fn paste_pairing_link(&mut self, cx: &mut Context<Self>) {
        if self.devices.joining {
            return;
        }
        let link = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
            .unwrap_or_default();
        self.devices.joining = true;
        self.devices.join_message = Some("Connecting…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let asked = smol::unblock(move || {
                name_taken(&link, &paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?)?;
                join(&link)
            })
            .await;
            let result = match asked {
                Err(message) => Err(message),
                Ok(pending) => {
                    let code = pairing::spaced(&pending.request.code);
                    let waiting = format!("{code} · Waiting for confirmation. Compare both codes.");
                    if this
                        .update(cx, |app, cx| {
                            app.devices.join_message = Some(waiting);
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    smol::unblock(move || {
                        finish(pending, &paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?)
                    })
                    .await
                }
            };
            let _ = this.update(cx, |app, cx| {
                app.devices.joining = false;
                app.devices.join_message = Some(result.unwrap_or_else(|reason| reason));
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_devices(&self, cx: &mut Context<Self>) -> AnyElement {
        let ink = Ink::of(crate::theme::active_palette());
        let state = &self.devices;
        let action =
            |id: &'static str, label: &'static str, tone, method: &'static str, key: String| {
                kit::button_with(
                    format!("{id}-{key}"),
                    label,
                    tone,
                    Size::Small,
                    false,
                    !state.busy,
                    ink,
                )
                .on_activate(cx.listener(move |app, _, _, cx| {
                    app.device_action(Action::Decide(method, key.clone()), cx)
                }))
            };
        let known = state.pairing.as_ref();
        let can_pair = known.is_some_and(|known| known.relay.is_some() || known.accepts_direct);
        let mut owner = kit::group(ink);
        if let Some(request) = known.and_then(|known| known.request.as_ref()) {
            owner = owner.child(kit::wide_row(
                ink,
                None,
                Text::new(format!("{} wants to pair", request.name))
                    .line(
                        kit::headline(ink, pairing::spaced(&request.code))
                            .font_family(kit::mono_family()),
                    )
                    .line(kit::line(ink, "Confirm only if both codes match.")),
                Some(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(action(
                            "reject",
                            "Reject",
                            Tone::Secondary,
                            "server.pairing.reject",
                            request.device_id.clone(),
                        ))
                        .child(action(
                            "confirm",
                            "Confirm",
                            Tone::Primary,
                            "server.pairing.confirm",
                            request.device_id.clone(),
                        ))
                        .into_any_element(),
                ),
            ));
        } else {
            let copy = search::PAIR_DEVICE;
            owner = owner.child(kit::row(
                ink,
                None,
                Text::new(copy.title).line(kit::line(
                    ink,
                    if known.is_some() && !can_pair {
                        "Set a relay first."
                    } else {
                        copy.description
                    },
                )),
                Some(
                    kit::button_with(
                        "open-pairing",
                        if state.invitation.is_some() {
                            "Replace link"
                        } else {
                            "Create link"
                        },
                        Tone::Secondary,
                        Size::Small,
                        false,
                        !state.busy && can_pair,
                        ink,
                    )
                    .debug_selector(|| "open-pairing".into())
                    .on_activate(cx.listener(|app, _, _, cx| app.device_action(Action::Open, cx)))
                    .into_any_element(),
                ),
            ));
            if let Some(invite) = &state.invitation {
                let link = invite.link.clone();
                owner = owner.child(kit::rule(ink)).child(
                    div()
                        .p(px(16.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.))
                        .children(invite.qr.clone().map(|qr| img(qr).size(px(228.))))
                        .when(invite.is_direct_only, |body| {
                            body.child(kit::line_in(
                                ink.warning,
                                "The relay can't be used. Only devices that reach this computer directly can use this link.",
                            ))
                        })
                        .child(kit::line(ink, link.clone()).w_full())
                        .child(
                            kit::button(
                                "copy-pairing",
                                "Copy link",
                                Tone::Primary,
                                Size::Small,
                                ink,
                            )
                            .debug_selector(|| "copy-pairing".into())
                            .on_activate(move |_, _, cx| {
                                crate::user_clipboard::copy(
                                    cx,
                                    ClipboardItem::new_string(link.clone()),
                                )
                            }),
                        ),
                );
            }
        }
        let copy = search::PAIR_SERVER;
        let client = kit::row(
            ink,
            None,
            Text::new(copy.title).line(match &state.join_message {
                Some(message) => kit::line_in(ink.primary, message.clone()),
                None => kit::line(ink, copy.description),
            }),
            Some(
                kit::button_with(
                    "paste-pairing",
                    "Paste link",
                    Tone::Secondary,
                    Size::Small,
                    state.joining,
                    !state.joining,
                    ink,
                )
                .on_activate(cx.listener(|app, _, _, cx| app.paste_pairing_link(cx)))
                .into_any_element(),
            ),
        );
        let mut rows = Vec::new();
        if let Some(known) = known {
            for device in &known.devices {
                let (id, name) = (&device.id, &device.name);
                rows.push(
                    kit::row(
                        ink,
                        None,
                        Text::new(name.clone()).line(kit::mono_line(ink, id.clone())),
                        Some(
                            action(
                                "remove",
                                "Remove",
                                Tone::Danger,
                                "server.pairing.remove",
                                id.clone(),
                            )
                            .aria_label(format!("Remove {name}"))
                            .into_any_element(),
                        ),
                    )
                    .into_any_element(),
                );
            }
            if rows.is_empty() {
                rows.push(
                    kit::line(ink, "No paired devices.")
                        .p(px(16.))
                        .into_any_element(),
                );
            }
        }
        let trouble = if state.is_unreachable {
            Some(UNAVAILABLE.to_owned())
        } else {
            state.owner_message.clone().or_else(|| {
                known.and_then(|known| {
                    known
                        .error
                        .clone()
                        .filter(|_| known.relay.as_ref().is_none_or(|it| it.error.is_none()))
                })
            })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(kit::SECTION_GAP))
            .child(kit::section(ink, "Relay", None, self.render_relay(ink, cx)))
            .child(kit::section(
                ink,
                "Pairing",
                None,
                owner
                    .children(trouble.map(|m| kit::line_in(ink.primary, m).px(px(16.)).pb(px(16.))))
                    .child(kit::rule(ink))
                    .child(client),
            ))
            .when(!rows.is_empty(), |page| {
                page.child(kit::section(
                    ink,
                    "Paired devices",
                    Some("These devices can reach this server."),
                    kit::separated(ink, rows),
                ))
            })
            .child(kit::section(
                ink,
                "SSH",
                Some(search::SSH_AGENT.description),
                self.render_ssh(ink, cx),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::TestServer;
    use paneflow_api::methods::hosts::label_from_name;

    fn pairing_homes() -> (tempfile::TempDir, tempfile::TempDir) {
        let owner = tempfile::tempdir().unwrap();
        std::fs::write(
            paneflow_home::config_path_in(owner.path()),
            r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
        )
        .unwrap();
        (owner, tempfile::tempdir().unwrap())
    }

    fn pair_with_server_named(name: &str, owner: &Path, joining: &Path) -> Result<String, String> {
        let opened = call(owner, "server.pairing.open", json!({"name":name})).unwrap();
        let client = join(opened["link"].as_str().unwrap()).unwrap();
        let id = client.request.device_id.clone();
        Action::Decide("server.pairing.confirm", id)
            .run(owner)
            .unwrap();
        finish(client, joining)
    }

    #[test]
    fn settings_save_a_paired_server_whose_name_breaks_the_label_rules() {
        let (owner, joining) = pairing_homes();
        let _owner = TestServer::start(owner.path());
        let _joining = TestServer::start(joining.path());
        let hosted_mac = "sat12-dp147-f08e825b-839c-46bb-b073-d9286cdbeaa4-A2D8741DA3A6.local";
        assert_eq!(hosted_mac.len(), 67);
        for (name, label) in [
            (hosted_mac, &hosted_mac[..64]),
            (" Studio ", "Studio"),
            ("wss://studio", "wss-studio"),
        ] {
            assert_eq!(
                pair_with_server_named(name, owner.path(), joining.path()),
                Ok(format!("Paired with {label}."))
            );
            let saved = call(joining.path(), "hosts.list", json!({})).unwrap();
            assert_eq!(saved["hosts"].as_array().unwrap().len(), 1);
            assert_eq!(saved["hosts"][0]["label"], label);
        }
    }

    #[test]
    fn settings_tell_why_a_paired_server_was_not_saved() {
        let (owner, joining) = pairing_homes();
        let _owner = TestServer::start(owner.path());
        let _joining = TestServer::start(joining.path());
        call(
            joining.path(),
            "hosts.put",
            json!({"host":{"label":"studio","endpoints":["ssh://lab"]}}),
        )
        .unwrap();
        assert_eq!(
            pair_with_server_named("Studio", owner.path(), joining.path()).unwrap_err(),
            "Paired, but could not save the server. Check for a duplicate name."
        );
        std::fs::write(paneflow_home::hosts_path_in(joining.path()), "not a list").unwrap();
        assert_eq!(
            pair_with_server_named("Studio", owner.path(), joining.path()).unwrap_err(),
            "Paired, but could not save the server. Could not read or update the server list."
        );
    }

    #[test]
    fn settings_pair_two_servers_and_revoke_the_device() {
        let owner = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let home = owner.path();
        std::fs::write(
            paneflow_home::config_path_in(home),
            r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
        )
        .unwrap();
        let _owner = TestServer::start(home);
        let _other = TestServer::start(other.path());
        assert!(Action::Load.run(home).unwrap().0.devices.is_empty());
        for confirm in [false, true] {
            let invitation = Action::Open.run(home).unwrap().1.unwrap();
            assert!(invitation.qr.is_some());
            let client = join(&invitation.link).unwrap();
            let request = status(home).unwrap().request.unwrap();
            assert_eq!(request.device_id, client.request.device_id);
            assert_eq!(request.code, client.request.code);
            assert_eq!(request.code.len(), 6);
            let id = request.device_id;
            let method = if confirm {
                "server.pairing.confirm"
            } else {
                "server.pairing.reject"
            };
            let devices = Action::Decide(method, id.clone())
                .run(home)
                .unwrap()
                .0
                .devices;
            let now = status(home).unwrap();
            assert!(now.request.is_none());
            assert_eq!(now.open_until.is_some(), !confirm);
            let result = finish(client, other.path());
            if confirm {
                let used = join(&invitation.link).err().unwrap();
                assert!(used.contains("expired or was already used"), "{used}");
                assert_eq!(
                    result.unwrap(),
                    format!("Paired with {}.", label_from_name(&machine_name()))
                );
                assert_eq!(devices.len(), 1);
                assert_eq!((&devices[0].id, &devices[0].name), (&id, &machine_name()));
                assert!(
                    Action::Decide("server.pairing.remove", id)
                        .run(home)
                        .unwrap()
                        .0
                        .devices
                        .is_empty()
                );
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    "The other computer declined this request."
                );
                assert!(devices.is_empty());
            }
        }
    }

    #[test]
    fn settings_say_how_a_link_ended() {
        let device = |id: &str| paneflow_api::methods::host::PairedDevice {
            id: id.into(),
            name: "Laptop".into(),
            paired_at: None,
            connected: false,
        };
        let open = PairingStatus {
            open_until: Some("2026-01-01T10:05:00Z".into()),
            devices: vec![device("a")],
            ..PairingStatus::default()
        };
        let over = |devices: &[&str]| PairingStatus {
            devices: devices.iter().map(|id| device(id)).collect(),
            ..PairingStatus::default()
        };
        let (early, late) = ("2026-01-01T10:04:00Z", "2026-01-01T10:05:00Z");
        assert_eq!(ended(&open, &open, late), None);
        assert_eq!(ended(&over(&["a"]), &over(&[]), late), None);
        let said = |now: &PairingStatus, at| ended(&open, now, at).unwrap();
        assert!(said(&over(&["a"]), late).contains("has expired"));
        assert!(said(&over(&["a"]), early).contains("was closed"));
        assert_eq!(said(&over(&["a", "b"]), late), "Paired Laptop.");
    }

    #[test]
    fn settings_read_why_a_relay_cannot_be_used_and_keep_the_last_one() {
        let owner = tempfile::tempdir().unwrap();
        let home = owner.path();
        let _owner = TestServer::start(home);
        let known = Action::Load.run(home).unwrap().0;
        assert!(known.relay.is_none() && !known.accepts_direct);
        assert!(relay_line(None).contains("Paneflow doesn't provide it"));
        assert!(
            Action::Open
                .run(home)
                .err()
                .unwrap()
                .starts_with("Set a relay first")
        );
        for plain in ["http://relay.example.com/", "http://192.168.1.20:8080/"] {
            let refusal = Action::Relay(Some(plain.into())).run(home).err().unwrap();
            assert!(refusal.starts_with("A relay address must start with https://"));
        }
        assert!(status(home).unwrap().relay.is_none());

        let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let off = format!("http://{}/", unused.local_addr().unwrap());
        drop(unused);
        let relay = Action::Relay(Some(off.clone()))
            .run(home)
            .unwrap()
            .0
            .relay
            .unwrap();
        assert_eq!((relay.address, relay.state), (off, RelayState::Failed));
        assert!(
            relay
                .error
                .unwrap()
                .starts_with("Could not reach the relay")
        );
        assert!(Action::Relay(None).run(home).unwrap().0.relay.is_none());
    }

    #[test]
    fn removing_the_relay_and_saving_a_setting_together_keeps_both_changes() {
        use crate::config_writer::{SettingWrite, save_setting_ordered_at};
        use std::sync::Barrier;

        let owner = tempfile::tempdir().unwrap();
        let home = owner.path();
        let config_path = paneflow_home::config_path_in(home);
        let _owner = TestServer::start(home);
        let before = json!({
            "server": {"pairing": {"relay": "http://127.0.0.1:1/"}},
            "font_size": 13.0,
            "editor": "a".repeat(65536),
        });
        for sequence in 1..=8 {
            std::fs::write(&config_path, before.to_string()).unwrap();
            let begin = Barrier::new(2);
            std::thread::scope(|scope| {
                let remove = scope.spawn(|| {
                    begin.wait();
                    Action::Relay(None).run(home).unwrap()
                });
                begin.wait();
                assert_eq!(
                    save_setting_ordered_at(
                        &config_path,
                        false,
                        "font_size",
                        json!(15.0),
                        sequence
                    ),
                    SettingWrite::Written
                );
                assert!(remove.join().unwrap().0.relay.is_none());
            });
            let (pairing, _) = Action::Load.run(home).unwrap();
            assert!(
                pairing.relay.is_none(),
                "the relay reappeared after removal"
            );
            let persisted = paneflow_config::loader::load_config_from_path(&config_path);
            assert_eq!(persisted.font_size, Some(15.0));
        }
    }
}
