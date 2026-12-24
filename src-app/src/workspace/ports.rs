use paneflow_api::methods::ports::{ListeningProcess, TerminalPorts};

use crate::terminal::ServiceInfo;

const MAX_PROCESS_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortEntry {
    pub(crate) port: u16,
    pub(crate) frontend: Option<&'static str>,
    process: Option<String>,
}

impl PortEntry {
    pub(crate) fn listed(listed: &TerminalPorts) -> Vec<Self> {
        let mut entries: Vec<Self> = listed
            .ports
            .iter()
            .map(|port| {
                let holder = listed
                    .processes
                    .iter()
                    .find(|process| Some(process.pid) == port.pid);
                Self {
                    port: port.port,
                    frontend: holder.and_then(frontend_of),
                    process: holder.and_then(shown_name),
                }
            })
            .collect();
        one_per_port(&mut entries);
        entries
    }

    pub(crate) fn title(&self, announced: Option<&ServiceInfo>) -> String {
        let name = self
            .frontend
            .or_else(|| announced.and_then(|info| info.label.as_deref()))
            .or(self.process.as_deref())
            .unwrap_or("Local Service");
        format!("{name} :{}", self.port)
    }

    pub(crate) fn url_here(&self, announced: Option<&ServiceInfo>) -> Option<String> {
        self.frontend?;
        Some(
            announced
                .and_then(|info| info.url.clone())
                .unwrap_or_else(|| format!("http://localhost:{}", self.port)),
        )
    }
}

pub(crate) fn one_per_port(entries: &mut Vec<PortEntry>) {
    entries.sort_by_key(|entry| {
        (
            entry.port,
            entry.frontend.is_none(),
            entry.process.is_none(),
        )
    });
    entries.dedup_by_key(|entry| entry.port);
}

fn frontend_of(process: &ListeningProcess) -> Option<&'static str> {
    classify_frontend_argv(
        [
            process.argv0.as_deref(),
            process.script.as_deref(),
            Some(crate::agent_launcher::executable_stem(&process.name)),
        ]
        .into_iter()
        .flatten(),
    )
}

fn shown_name(process: &ListeningProcess) -> Option<String> {
    let name = crate::agent_launcher::executable_stem(&process.name)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PROCESS_NAME)
        .collect();
    let name = crate::markdown::strip_bidi_zero_width(name);
    (!name.trim().is_empty()).then_some(name)
}

const FRONTEND_ARGV: &[(&str, &str)] = &[
    ("vite", "Vite"),
    ("next", "Next.js"),
    ("nuxt", "Nuxt"),
    ("nuxi", "Nuxt"),
    ("astro", "Astro"),
    ("remix", "Remix"),
    ("webpack-dev-server", "Webpack"),
    ("ng", "Angular"),
    ("react-scripts", "React"),
];

fn classify_frontend_argv<'a>(args: impl Iterator<Item = &'a str>) -> Option<&'static str> {
    for arg in args {
        if arg
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case("next-server"))
        {
            return Some("Next.js");
        }
        let base = arg.rsplit(['/', '\\']).next().unwrap_or(arg);
        let base = base
            .strip_suffix(".js")
            .or_else(|| base.strip_suffix(".mjs"))
            .or_else(|| base.strip_suffix(".cjs"))
            .or_else(|| base.strip_suffix(".ts"))
            .unwrap_or(base);
        for &(key, label) in FRONTEND_ARGV {
            if base.eq_ignore_ascii_case(key) {
                return Some(label);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(ports: &[(u16, &str, Option<u32>)], processes: serde_json::Value) -> TerminalPorts {
        let ports: Vec<serde_json::Value> = ports
            .iter()
            .map(|(port, address, pid)| {
                serde_json::json!({
                    "port": port, "address": address, "protocol": "tcp",
                    "first_seen_at_ms": 1, "pid": pid,
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "status": "ok", "ports": ports, "processes": processes,
        }))
        .unwrap()
    }

    #[test]
    fn a_port_is_shown_once_and_named_after_its_framework_then_its_process() {
        let entries = PortEntry::listed(&listed(
            &[
                (3000, "0.0.0.0", None),
                (3000, "::", Some(8)),
                (5173, "127.0.0.1", Some(7)),
                (9000, "::1", None),
            ],
            serde_json::json!([
                {"pid": 7, "name": "node.exe", "script": "C:\\app\\node_modules\\vite\\bin\\vite.js"},
                {"pid": 8, "name": "evil\u{202e}\u{7}.exe"},
            ]),
        ));
        let titles: Vec<String> = entries.iter().map(|entry| entry.title(None)).collect();
        assert_eq!(titles, ["evil :3000", "Vite :5173", "Local Service :9000"]);
        let links: Vec<Option<String>> = entries.iter().map(|entry| entry.url_here(None)).collect();
        assert_eq!(links, [None, Some("http://localhost:5173".into()), None]);
    }

    #[test]
    fn what_a_program_announced_names_its_port_and_keeps_its_exact_link() {
        let entries = PortEntry::listed(&listed(
            &[(3000, "::", Some(8)), (5173, "::", Some(7))],
            serde_json::json!([{"pid": 7, "name": "vite"}, {"pid": 8, "name": "python3"}]),
        ));
        let announced = |port: u16, label: &str| ServiceInfo {
            port,
            url: Some(format!("http://localhost:{port}/app")),
            label: Some(label.into()),
            is_frontend: false,
        };
        let django = announced(3000, "Django");
        assert_eq!(entries[0].title(Some(&django)), "Django :3000");
        assert_eq!(entries[0].url_here(Some(&django)), None);
        let vite = announced(5173, "Something");
        assert_eq!(entries[1].title(Some(&vite)), "Vite :5173");
        assert_eq!(
            entries[1].url_here(Some(&vite)).as_deref(),
            Some("http://localhost:5173/app")
        );
    }

    #[test]
    fn classify_frontend_argv_matches_basenames_and_titles() {
        let argv = ["node", "/repo/node_modules/.bin/vite"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), Some("Vite"));
        let argv = ["bun", "/repo/node_modules/vite/bin/vite.js"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), Some("Vite"));
        let argv = ["next-server (v15.3.2)"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), Some("Next.js"));
        let argv = ["node", "/repo/node_modules/.bin/next", "dev"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), Some("Next.js"));
        let argv = ["node", "/usr/lib/node_modules/@angular/cli/bin/ng", "serve"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), Some("Angular"));
    }

    #[test]
    fn classify_frontend_argv_rejects_lookalikes() {
        let argv = ["node", "/srv/invite/server.js"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), None);
        let argv = ["node", "/srv/vitesse-app/index.js"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), None);
        let argv = ["python3", "-m", "http.server"];
        assert_eq!(classify_frontend_argv(argv.into_iter()), None);
        assert_eq!(classify_frontend_argv(std::iter::empty()), None);
    }
}
