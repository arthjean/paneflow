use gpui::Context;
use paneflow_api::methods::config::{OpenUrlParams, OpenedUrl, ReturnPort};
use paneflow_host::pages::SHOWS_PAGES;
use paneflow_host::transfers::without_the_slash_of_a_url;
use paneflow_terminal_ghostty::osc7::path_of_a_file_url;
use serde_json::{Value, json};

use crate::PaneFlowApp;
use crate::app::diff_dock::code::spawn_blocking_then;
use crate::app::ipc_handler::{IpcReply, JsonRpcError};
use crate::app::layout_bridge::sync::SignIn;
use crate::app::remote_files::{FAILED_MS, FileSource, RemoteFile, opener};
use crate::app::workspace_links::names_a_workspace;
use crate::port_forward::Address;
use crate::remote_file::last_part;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AskedPage {
    url: String,
    forward: Option<ReturnPort>,
    surface: Option<u64>,
}

fn scheme_of(url: &str) -> String {
    url.split_once(':')
        .map_or("", |(scheme, _)| scheme)
        .to_ascii_lowercase()
}

fn is_web(url: &str) -> bool {
    matches!(scheme_of(url).as_str(), "http" | "https")
}

impl AskedPage {
    fn accepted(asked: OpenUrlParams, surface: Option<u64>) -> Result<Self, String> {
        let url = asked.url;
        let opens = is_web(&url)
            || scheme_of(&url) == "mailto"
            || names_a_workspace(&url)
            || path_of_a_file_url(&url).is_some();
        if !opens || url.contains(char::is_control) {
            return Err(format!(
                "Paneflow can't open \"{url}\". It opens http, https and mailto links, links to a workspace, and files."
            ));
        }
        Ok(Self {
            url,
            forward: asked.forward.filter(|forward| forward.port != 0),
            surface,
        })
    }

    pub(crate) fn asked_by(performed: &Value) -> Result<Self, String> {
        let action = performed["action"].as_str().unwrap_or_default();
        if action != SHOWS_PAGES {
            return Err(format!("this client runs no action named {action}"));
        }
        let asked = serde_json::from_value(performed["args"].clone())
            .map_err(|error| format!("invalid params: {error}"))?;
        Self::accepted(asked, performed["surface_id"].as_u64())
    }

    fn sign_in(&self) -> Option<(ReturnPort, SignIn)> {
        let back = self.forward.clone().filter(|back| {
            is_web(&self.url)
                && Address::of_a_local_page(&self.url).is_none()
                && back.address.as_deref().is_none_or(|address| {
                    address
                        .parse()
                        .is_ok_and(|address: std::net::IpAddr| address.is_loopback())
                })
        })?;
        let sign_in = SignIn::new(self.url.clone(), back.pid);
        Some((back, sign_in))
    }
}

impl PaneFlowApp {
    pub(crate) fn open_url_reply(
        &mut self,
        asked: OpenUrlParams,
        cx: &mut Context<Self>,
    ) -> IpcReply {
        IpcReply::Ready(match AskedPage::accepted(asked, None) {
            Ok(page) => {
                self.open_page_of_this_computer(page.url, cx);
                json!(OpenedUrl { opened: true })
            }
            Err(reason) => JsonRpcError::invalid_params(reason).into_value(),
        })
    }

    fn open_page_of_this_computer(&mut self, url: String, cx: &mut Context<Self>) {
        if names_a_workspace(&url) {
            return self.open_workspace_link(&url, cx);
        }
        let Some(path) = path_of_a_file_url(&url) else {
            return self.open_external_url(url, cx);
        };
        let path = without_the_slash_of_a_url(&path).to_owned();
        let open = opener(cx);
        let name = last_part(&path).to_owned();
        spawn_blocking_then(
            cx,
            move || open(std::path::Path::new(&path)),
            move |app, opened, cx| {
                if let Err(error) = opened {
                    let said = format!("Could not open “{name}”\n{error}");
                    app.push_toast(said, Vec::new(), FAILED_MS, cx);
                }
            },
        );
    }

    pub(crate) fn open_the_pages_asked_by_hosts(&mut self, cx: &mut Context<Self>) {
        for (host, page) in self.remote_hosts.take_asked_pages() {
            self.open_page_of_a_host(host, page, cx);
        }
    }

    fn open_page_of_a_host(&mut self, host: String, page: AskedPage, cx: &mut Context<Self>) {
        if let Some(path) = path_of_a_file_url(&page.url) {
            if let Some(surface) = page.surface {
                let source = FileSource::Surface(surface);
                self.open_remote_file(RemoteFile { host, source, path }, cx);
            }
            return;
        }
        if let Some(address) = Address::of_a_local_page(&page.url) {
            return self.forward_port_of(&host, address, true, cx);
        }
        match page.sign_in() {
            Some((back, sign_in)) => {
                self.forward_a_sign_in(&host, &back, page.surface, sign_in, cx);
            }
            None => self.open_page_of_this_computer(page.url, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(performed: Value) -> Result<AskedPage, String> {
        AskedPage::asked_by(&performed)
    }

    #[test]
    fn a_host_opens_only_pages_and_its_own_files() {
        for (url, opens) in [
            ("https://example.com", true),
            ("HTTP://example.com", true),
            ("mailto:me@example.com", true),
            ("file:///home/me/report.html", true),
            ("paneflow://workspace/3?host=a", true),
            ("paneflow://setup", false),
            ("ms-settings:display", false),
            ("C:\\Windows\\System32\\calc.exe", false),
            ("https://example.com/\u{7}", false),
        ] {
            let page = asked(json!({"action": "open_url", "args": {"url": url}}));
            assert_eq!(page.is_ok(), opens, "{url}");
        }
        let other = asked(json!({"action": "dispatch_action", "args": {"name": "quit"}}));
        assert_eq!(
            other,
            Err("this client runs no action named dispatch_action".into())
        );
    }

    #[test]
    fn a_port_is_forwarded_only_for_a_page_of_the_web_that_comes_back_to_the_host() {
        for (url, address, forwards) in [
            ("https://id.example", None, true),
            ("https://id.example", Some("::1"), true),
            ("https://id.example", Some("192.0.2.7"), false),
            ("http://localhost:3000", None, false),
            ("mailto:me@example.com", None, false),
        ] {
            let page = asked(json!({
                "action": "open_url",
                "args": {"url": url, "forward": {"port": 8976, "address": address}},
            }));
            assert_eq!(page.unwrap().sign_in().is_some(), forwards, "{url}");
        }
        let nowhere = json!({"url": "https://id.example", "forward": {"port": 0}});
        let page = asked(json!({"action": "open_url", "args": nowhere})).unwrap();
        assert!(page.sign_in().is_none());
    }
}
