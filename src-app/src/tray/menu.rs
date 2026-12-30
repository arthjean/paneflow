use std::time::SystemTime;

use paneflow_api::methods::tailscale;
use paneflow_tray::{Entry, Glyph, View};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILD_DATE: &str = env!("PANEFLOW_BUILD_DATE");
const MAX_ERROR_CHARS: usize = 60;
const APPROVE_URL: &str = "https://login.tailscale.com/admin/machines";
pub(super) const DNS_URL: &str = "https://login.tailscale.com/admin/dns";

pub(super) const OPEN: u32 = 1;
pub(super) const CHECK_FOR_UPDATES: u32 = 2;
pub(super) const SETTINGS: u32 = 3;
pub(super) const QUIT: u32 = 4;
pub(super) const COPY_VERSION: u32 = 5;
pub(super) const TAILSCALE_LINK: u32 = 6;
pub(super) const TAILSCALE_DNS: u32 = 7;
pub(super) const COPY_TAILSCALE_ERROR: u32 = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Server {
    pub(super) version: String,
    pub(super) tailscale: Option<tailscale::Status>,
}

impl Server {
    fn needs_attention(&self) -> bool {
        self.tailscale.as_ref().is_some_and(|tailscale| {
            tailscale.error.is_some() || tailscale.state == "needs_machine_approval"
        })
    }

    pub(super) fn tailscale_link(&self) -> Option<String> {
        let tailscale = self.tailscale.as_ref()?;
        let given = tailscale
            .auth_url
            .clone()
            .filter(|url| url.starts_with("https://"));
        match tailscale.state.as_str() {
            "needs_login" => given,
            "needs_machine_approval" => given.or_else(|| Some(APPROVE_URL.to_string())),
            _ => None,
        }
    }

    pub(super) fn tailscale_error(&self) -> Option<&str> {
        self.tailscale.as_ref()?.error.as_deref()
    }
}

fn shortened(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() <= MAX_ERROR_CHARS {
        return line.to_string();
    }
    let kept: String = line.chars().take(MAX_ERROR_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

fn tailscale_entries(server: &Server, entries: &mut Vec<Entry>) {
    let Some(tailscale) = &server.tailscale else {
        return;
    };
    if server.tailscale_link().is_some() {
        entries.push(Entry::choice(
            if tailscale.state == "needs_login" {
                "Sign in to Tailscale…"
            } else {
                "Approve this device in Tailscale…"
            },
            TAILSCALE_LINK,
        ));
    }
    let Some(error) = server.tailscale_error() else {
        return;
    };
    if tailscale.state == "running" {
        entries.push(Entry::choice("Open Tailscale DNS settings", TAILSCALE_DNS));
    }
    entries.push(Entry::text("Tailscale Failed"));
    entries.push(Entry::text(shortened(error)));
    entries.push(Entry::choice("Copy Tailscale Error", COPY_TAILSCALE_ERROR));
}

pub(super) fn view(server: Option<&Server>, checked: Option<SystemTime>, now: SystemTime) -> View {
    let (glyph, state) = match server {
        None => (Glyph::Stopped, "Stopped"),
        Some(server) if server.needs_attention() => (Glyph::Attention, "Running with Issues"),
        Some(_) => (Glyph::Running, "Running"),
    };
    let title = format!("Paneflow Server · {state}");
    let mut entries = vec![Entry::text(title.clone())];
    if let Some(server) = server {
        tailscale_entries(server, &mut entries);
    }
    entries.extend([
        Entry::Separator,
        Entry::text(format!("Paneflow {VERSION}")),
        Entry::text(server.map_or_else(
            || "Paneflow Server Not Running".to_string(),
            |server| format!("Paneflow Server {}", server.version),
        )),
        Entry::choice("Copy Version Info", COPY_VERSION),
        Entry::Separator,
        Entry::choice("Open Paneflow", OPEN),
        Entry::Separator,
        Entry::choice("Check for Updates…", CHECK_FOR_UPDATES),
        Entry::text(crate::update::last_check::label(checked, now)),
        Entry::choice("Settings…", SETTINGS),
        Entry::Separator,
        Entry::choice("Quit Paneflow", QUIT),
    ]);
    View {
        glyph,
        tooltip: title,
        entries,
    }
}

pub(super) fn version_info(server: Option<&Server>) -> String {
    let mut lines = vec![format!("Paneflow Version {VERSION}")];
    if let Some((date, _)) = crate::app::about_dialog::build_date_label(BUILD_DATE) {
        lines.push(format!("Built on {date}"));
    }
    if let Some(server) = server {
        lines.push(format!("Paneflow Server {}", server.version));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(view: &View) -> Vec<&str> {
        view.entries
            .iter()
            .map(|entry| match entry {
                Entry::Separator => "-",
                Entry::Text(label) | Entry::Choice { label, .. } => label,
            })
            .collect()
    }

    fn server(state: &str, error: Option<&str>) -> Server {
        Server {
            version: "9.9.9".into(),
            tailscale: Some(tailscale::Status {
                state: state.into(),
                error: error.map(str::to_owned),
                ..tailscale::Status::starting()
            }),
        }
    }

    #[test]
    fn a_running_server_shows_the_whole_menu_in_order() {
        let shown = view(Some(&server("disabled", None)), None, SystemTime::now());
        assert_eq!(shown.glyph, Glyph::Running);
        assert_eq!(shown.tooltip, "Paneflow Server · Running");
        assert_eq!(
            labels(&shown),
            [
                "Paneflow Server · Running",
                "-",
                &format!("Paneflow {VERSION}"),
                "Paneflow Server 9.9.9",
                "Copy Version Info",
                "-",
                "Open Paneflow",
                "-",
                "Check for Updates…",
                "Last Checked: Never",
                "Settings…",
                "-",
                "Quit Paneflow",
            ]
        );
    }

    #[test]
    fn a_stopped_server_says_so() {
        let shown = view(None, None, SystemTime::now());
        assert_eq!(shown.glyph, Glyph::Stopped);
        assert_eq!(shown.tooltip, "Paneflow Server · Stopped");
        assert!(labels(&shown).contains(&"Paneflow Server Not Running"));
        assert!(!version_info(None).contains("Paneflow Server"));
    }

    #[test]
    fn tailscale_adds_what_it_waits_for_right_under_the_state() {
        let approval = server("needs_machine_approval", None);
        let shown = view(Some(&approval), None, SystemTime::now());
        assert_eq!(shown.glyph, Glyph::Attention);
        assert_eq!(
            labels(&shown)[..3],
            [
                "Paneflow Server · Running with Issues",
                "Approve this device in Tailscale…",
                "-",
            ]
        );
        assert_eq!(approval.tailscale_link().as_deref(), Some(APPROVE_URL));

        let failed = server("running", Some(&"certificate ".repeat(12)));
        let shown = view(Some(&failed), None, SystemTime::now());
        let labels = labels(&shown);
        assert_eq!(labels[1], "Open Tailscale DNS settings");
        assert_eq!(labels[2], "Tailscale Failed");
        assert!(labels[3].chars().count() <= MAX_ERROR_CHARS);
        assert_eq!(labels[4], "Copy Tailscale Error");
    }

    #[test]
    fn a_sign_in_link_that_is_not_https_is_never_offered() {
        let mut waiting = server("needs_login", None);
        let status = waiting.tailscale.as_mut().unwrap();
        status.auth_url = Some("file:///C:/Windows/System32/calc.exe".into());
        assert_eq!(waiting.tailscale_link(), None);
        let status = waiting.tailscale.as_mut().unwrap();
        status.auth_url = Some("https://login.tailscale.com/a/1".into());
        assert!(waiting.tailscale_link().is_some());
        let shown = view(Some(&waiting), None, SystemTime::now());
        assert_eq!(labels(&shown)[1], "Sign in to Tailscale…");
    }
}
