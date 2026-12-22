use crate::settings::{
    kit::{self, Ink, Size, Text, Tone},
    search,
};
use crate::ui_primitives::AccessibleControlExt;
use crate::{PaneFlowApp, SettingsSection, control_link};
use gpui::{AnyElement, ClipboardItem, Context, RenderImage, div, img, prelude::*, px};
use paneflow_api::methods::host::{
    PairedDevices, PairingOpenResult, PairingRequest, ServerStatusResult,
};
use paneflow_host::pairing::{Device, Pending};
use paneflow_wire::ErrorCode;
use paneflow_wire::link::LinkError;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const INVALID: &str = "This pairing link is no longer valid.";
const UNAVAILABLE: &str = "Could not reach the local server.";

struct Invitation {
    link: String,
    qr: Option<Arc<RenderImage>>,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Devices {
    paired: Option<PairedDevices>,
    invitation: Option<Invitation>,
    request: Option<PairingRequest>,
    owner_message: Option<String>,
    busy: bool,
    polling: bool,
    joining: bool,
    join_message: Option<String>,
}

fn qr_image(link: &str) -> Option<Arc<RenderImage>> {
    let code = qrcode::QrCode::new(link).ok()?;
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
        Duration::from_secs(30),
    )
}

enum Action {
    Load,
    Open,
    Decide(&'static str, String),
}

impl Action {
    fn run(self, home: &Path) -> Result<(PairedDevices, Option<Invitation>), String> {
        let mut invitation = None;
        match self {
            Self::Load => {}
            Self::Open => {
                let expires = Instant::now() + Duration::from_secs(300);
                let PairingOpenResult { link } = serde_json::from_value(call(
                    home,
                    "server.pairing.open",
                    json!({"name":machine_name()}),
                )?)
                .map_err(|_| UNAVAILABLE)?;
                invitation = Some(Invitation {
                    qr: qr_image(&link),
                    link,
                    expires,
                });
            }
            Self::Decide(method, id) => {
                call(home, method, json!({"device_id":id}))?;
            }
        }
        let paired = serde_json::from_value(call(home, "server.pairing.list", json!({}))?)
            .map_err(|_| UNAVAILABLE)?;
        Ok((paired, invitation))
    }
}

fn pending(home: &Path) -> Result<Option<PairingRequest>, String> {
    let status: ServerStatusResult =
        serde_json::from_value(call(home, "server.status", json!({}))?).map_err(|_| UNAVAILABLE)?;
    Ok(status.pairing)
}

fn join(link: &str) -> Result<Pending, &'static str> {
    Device::generate()
        .map_err(|_| "Could not create a device key.")?
        .begin(link.trim(), &machine_name())
        .map_err(|error| match error.kind() {
            ErrorKind::InvalidInput | ErrorKind::AlreadyExists | ErrorKind::PermissionDenied => {
                INVALID
            }
            _ => "Could not connect to the pairing server.",
        })
}

fn not_saved(error: &LinkError) -> &'static str {
    log::warn!("pairing: could not save the server: {error}");
    if error.is_transport() {
        "Paired, but could not save the server. Could not reach the local server."
    } else if error.code == ErrorCode::Conflict.as_str() {
        "Paired, but could not save the server. Check for a duplicate name."
    } else if error.code == ErrorCode::Internal.as_str() {
        "Paired, but could not save the server. Could not read or update the server list."
    } else {
        "Paired, but could not save the server. The local server refused it."
    }
}

fn finish(pending: Pending, home: &Path) -> Result<String, &'static str> {
    let entry = pending.wait(home).map_err(|error| match error.kind() {
        ErrorKind::PermissionDenied => "The server declined or closed this request.",
        _ => "Could not complete pairing.",
    })?;
    let local =
        control_link::link(&paneflow_home::host_endpoint_path(home)).map_err(|_| UNAVAILABLE)?;
    let label = entry.label();
    entry
        .register(&local, &label)
        .map_err(|error| not_saved(&error))?;
    Ok(format!("Paired with {label}."))
}

impl PaneFlowApp {
    pub(crate) fn open_devices(&mut self, cx: &mut Context<Self>) {
        self.device_action(Action::Load, cx);
        if self.devices.polling {
            return;
        }
        self.devices.polling = true;
        cx.spawn(async |this, cx| {
            loop {
                let response =
                    smol::unblock(|| pending(&paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?))
                        .await;
                if !this
                    .update(cx, |app, cx| {
                        let state = &mut app.devices;
                        if app.settings_section != Some(SettingsSection::Devices) {
                            state.polling = false;
                            return false;
                        }
                        if !state.busy {
                            let request = response.unwrap_or_default();
                            if state.request != request {
                                state.request = request;
                                state.invitation = None;
                                cx.notify();
                            }
                            if state
                                .invitation
                                .as_ref()
                                .is_some_and(|i| Instant::now() >= i.expires)
                            {
                                state.invitation = None;
                                state.owner_message = Some(INVALID.into());
                                cx.notify();
                            }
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
        self.devices.busy = true;
        self.devices.owner_message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reset = matches!(
                action,
                Action::Open
                    | Action::Decide("server.pairing.confirm" | "server.pairing.reject", _)
            );
            let result = smol::unblock(move || {
                action.run(&paneflow_home::paneflow_home().ok_or(UNAVAILABLE)?)
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                let state = &mut app.devices;
                state.busy = false;
                match result {
                    Ok((paired, invitation)) => {
                        state.paired = Some(paired);
                        if reset {
                            state.invitation = invitation;
                            state.request = None;
                        }
                    }
                    Err(message) => state.owner_message = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn paste_pairing_link(&mut self, cx: &mut Context<Self>) {
        if self.devices.joining {
            return;
        }
        let link = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        self.devices.joining = true;
        self.devices.join_message = Some("Connecting…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match smol::unblock(move || join(&link)).await {
                Err(message) => Err(message),
                Ok(pending) => {
                    let code = pending.request.code.clone();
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
                app.devices.join_message = Some(result.unwrap_or_else(String::from));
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
        let mut owner = kit::group(ink);
        if let Some(request) = &state.request {
            owner = owner.child(kit::wide_row(
                ink,
                None,
                Text::new(request.name.clone())
                    .line(kit::mono_line(ink, request.code.clone()))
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
                Text::new(copy.title).line(kit::line(ink, copy.description)),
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
                        !state.busy,
                        ink,
                    )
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
                        .child(kit::line(ink, link.clone()).w_full())
                        .child(
                            kit::button(
                                "copy-pairing",
                                "Copy link",
                                Tone::Primary,
                                Size::Small,
                                ink,
                            )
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
            Text::new(copy.title)
                .line(kit::line(ink, copy.description))
                .maybe_line(
                    state
                        .join_message
                        .clone()
                        .map(|m| kit::line_in(ink.primary, m).into_any_element()),
                ),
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
        if let Some(list) = &state.paired {
            for (id, name) in &list.devices {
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
        div()
            .flex()
            .flex_col()
            .gap(px(kit::SECTION_GAP))
            .child(
                owner
                    .children(
                        state
                            .owner_message
                            .clone()
                            .map(|m| kit::line(ink, m).p(px(16.))),
                    )
                    .child(kit::rule(ink))
                    .child(client),
            )
            .when(!rows.is_empty(), |page| {
                page.child(kit::section(
                    ink,
                    "Paired devices",
                    None,
                    kit::separated(ink, rows),
                ))
            })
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

    fn pair_with_server_named(
        name: &str,
        owner: &Path,
        joining: &Path,
    ) -> Result<String, &'static str> {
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
            let request = pending(home).unwrap().unwrap();
            assert_eq!(request, client.request);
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
            assert_eq!(join(&invitation.link).err(), Some(INVALID));
            assert!(pending(home).unwrap().is_none());
            let result = finish(client, other.path());
            if confirm {
                assert_eq!(
                    result.unwrap(),
                    format!("Paired with {}.", label_from_name(&machine_name()))
                );
                assert_eq!(devices[&id], machine_name());
                assert!(
                    Action::Decide("server.pairing.remove", id)
                        .run(home)
                        .unwrap()
                        .0
                        .devices
                        .is_empty()
                );
            } else {
                assert!(result.is_err());
                assert!(devices.is_empty());
            }
        }
    }
}
