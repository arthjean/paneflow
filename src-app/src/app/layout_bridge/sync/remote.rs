use std::sync::{Arc, Mutex};

use paneflow_api::methods::hosts::{Host, HostList};
use paneflow_api::methods::workspace::WorkspaceRow;

use super::{DRAIN_MAX_PER_TICK, Incoming, LayoutLink, LayoutSync, Phase};
use crate::app::wake::AppWake;

#[derive(Default)]
pub(crate) struct RemoteHosts(Vec<RemoteHost>);

pub(crate) struct RemoteHost {
    pub(crate) host: Host,
    sync: LayoutSync,
    connection: Arc<Mutex<()>>,
    pub(crate) error: Option<String>,
}

impl RemoteHost {
    pub(crate) fn action(&self) -> &'static str {
        match self.sync.phase {
            Phase::Connecting => "Cancel",
            Phase::Live => "Disconnect",
            _ if self.error.is_some() => "Retry",
            _ => "Connect",
        }
    }

    pub(crate) fn rows(&self) -> &[WorkspaceRow] {
        &self.sync.rows
    }

    fn fail(&mut self, message: String) {
        self.sync = LayoutSync::default();
        self.error = Some(message);
    }

    fn receive(&mut self, incoming: Incoming) {
        let sync = &mut self.sync;
        match incoming {
            Incoming::Connected(connected) => {
                sync.phase = Phase::Live;
                sync.views = connected
                    .views
                    .into_iter()
                    .map(|view| (view.workspace_id, view))
                    .collect();
                sync.absorb_list(connected.rows);
                sync.list_wanted = true;
            }
            Incoming::RemoteError(error) => self.fail(error),
            Incoming::Disconnected => self.fail("Connection lost.".into()),
            Incoming::ListChanged => sync.list_wanted = true,
            Incoming::ViewChanged {
                workspace,
                revision,
            } => sync.note_changed(workspace, revision),
            Incoming::Listed(rows) => {
                sync.list_reading = false;
                sync.absorb_list(rows);
            }
            Incoming::Viewed(view) => {
                sync.absorb_view(*view);
            }
            Incoming::ViewGone { workspace } => {
                sync.forget_view(workspace);
                sync.list_wanted = true;
            }
            _ => {}
        }
    }
}

impl RemoteHosts {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &RemoteHost> {
        self.0.iter()
    }

    pub(super) fn replace(&mut self, list: HostList) {
        let mut previous: std::collections::HashMap<_, _> = self
            .0
            .drain(..)
            .map(|item| (item.host.id.clone(), item))
            .collect();
        self.0 = list
            .hosts
            .into_iter()
            .map(|host| {
                if let Some(mut item) = previous.remove(&host.id) {
                    if item.host.endpoints != host.endpoints {
                        item.sync = LayoutSync::default();
                        item.error = None;
                    }
                    item.host = host;
                    return item;
                }
                RemoteHost {
                    host,
                    sync: LayoutSync::default(),
                    connection: Arc::default(),
                    error: None,
                }
            })
            .collect();
    }

    pub(crate) fn toggle(&mut self, id: &str, wake: AppWake) {
        self.toggle_with(id, wake, crate::cli::remote);
    }

    fn toggle_with(
        &mut self,
        id: &str,
        wake: AppWake,
        resolve: impl Fn(&str) -> Result<paneflow_wire::Endpoint, String> + Send + 'static,
    ) {
        let Some(item) = self.0.iter_mut().find(|item| item.host.id == id) else {
            return;
        };
        if item.sync.link.is_some() {
            item.sync = LayoutSync::default();
            return;
        }
        item.error = None;
        match LayoutLink::remote(
            item.host.endpoints.clone(),
            Arc::clone(&item.connection),
            wake,
            resolve,
        ) {
            Ok(link) => item.sync.attach_link(link),
            Err(error) => item.fail(error),
        }
    }

    pub(super) fn process(&mut self, wake: &AppWake) -> bool {
        let mut changed = false;
        for item in &mut self.0 {
            for i in 0..DRAIN_MAX_PER_TICK {
                let Some(incoming) = item.sync.link.as_ref().and_then(LayoutLink::try_recv) else {
                    break;
                };
                item.receive(incoming);
                changed = true;
                if i + 1 == DRAIN_MAX_PER_TICK {
                    wake.notify();
                }
            }
            item.sync.converge();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{TestServer, call};
    use serde_json::json;
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(30);

    fn wait_for(hosts: &mut RemoteHosts, wake: &AppWake, ready: impl Fn(&[RemoteHost]) -> bool) {
        let until = Instant::now() + PATIENCE;
        loop {
            hosts.process(wake);
            if ready(&hosts.0) {
                return;
            }
            assert!(
                Instant::now() < until,
                "remote states: {:?}",
                hosts
                    .iter()
                    .map(|item| (item.action(), &item.error, item.rows()))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn sidebar_hosts_cancel_during_bootstrap_closes_before_reconnect() {
        use paneflow_wire::{
            Duplex, Endpoint, Peer,
            transport::{RecvHalf, RemoteStream, SendHalf},
        };
        use std::io;
        use std::sync::{Mutex, mpsc};

        struct Paused {
            peer: Peer,
            reader: Mutex<RecvHalf>,
            writer: Mutex<SendHalf>,
            events: mpsc::Sender<&'static str>,
            release: smol::channel::Receiver<()>,
        }

        impl RemoteStream for Paused {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
                let n = self
                    .reader
                    .lock()
                    .unwrap()
                    .recv(buffer, Instant::now() + timeout)?;
                if buffer[..n].windows(10).any(|s| s == b"workspaces") {
                    let _ = self.events.send("reading");
                    let _ = self.release.recv_blocking();
                }
                Ok(n)
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
                self.writer.lock().unwrap().send_all(payload, timeout)
            }

            fn break_off(&self) {
                self.peer.break_off();
                let _ = self.events.send("closed");
            }
        }

        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Original","cwd":home.path()}),
            PATIENCE,
        );
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
            }],
            hash: String::new(),
        });
        let (wake, _rx) = AppWake::channel();
        let (events, seen) = mpsc::channel();
        let (release, gate) = smol::channel::bounded(1);
        let path = server.endpoint.clone();
        let notices = events.clone();
        let paused = Endpoint::remote("lab", move |timeout| {
            let duplex = Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Paused {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                events: notices.clone(),
                release: gate.clone(),
            })
        })
        .unwrap();
        hosts.toggle_with("lab", wake.clone(), move |_| Ok(paused.clone()));
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), "reading");
        assert_eq!(hosts.0[0].action(), "Cancel");
        hosts.toggle("lab", wake.clone());
        assert_eq!(hosts.0[0].action(), "Connect");
        let path = server.endpoint.clone();
        hosts.toggle_with("lab", wake.clone(), move |_| {
            events.send("reopening").unwrap();
            Ok((&path).into())
        });
        let first = seen.recv_timeout(PATIENCE).unwrap();
        drop(release);
        assert_eq!(
            first, "closed",
            "the cancelled host still owns a control link when Connect dials again"
        );
        wait_for(&mut hosts, &wake, |items| items[0].action() == "Disconnect");
        assert_eq!(hosts.0[0].rows()[0].title, "Original");
    }

    #[test]
    fn sidebar_hosts_keep_equal_workspace_numbers_separate() {
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let servers = homes.each_ref().map(|dir| TestServer::start(dir.path()));
        let mut hosts = RemoteHosts::default();
        let (wake, _rx) = AppWake::channel();
        let mut saved = HostList {
            hosts: ["East", "West", "Offline"]
                .map(|label| Host {
                    id: label.into(),
                    label: label.into(),
                    endpoints: vec![format!("ssh://{label}")],
                })
                .to_vec(),
            hash: String::new(),
        };
        hosts.replace(saved.clone());
        for (index, server) in servers.iter().enumerate() {
            let id = hosts.0[index].host.id.clone();
            call(
                &server.endpoint,
                "workspace.create",
                json!({"name":format!("Project {index}"),"cwd":homes[index].path()}),
                PATIENCE,
            );
            let endpoint = server.endpoint.clone();
            hosts.toggle_with(&id, wake.clone(), move |_| Ok((&endpoint).into()));
        }
        hosts.0[2].host.endpoints = vec!["invalid".into()];
        hosts.toggle("Offline", wake.clone());
        wait_for(&mut hosts, &wake, |items| {
            items[..2]
                .iter()
                .all(|item| item.rows().len() == 1 && item.sync.views.len() == 1)
                && items[2].error.is_some()
        });
        assert!(
            hosts.0[2]
                .error
                .as_ref()
                .unwrap()
                .contains("invalid remote server address")
        );
        let id = hosts.0[0].rows()[0].workspace_id;
        for (index, item) in hosts.iter().take(2).enumerate() {
            assert_eq!(item.rows()[0].workspace_id, id);
            assert_eq!(item.sync.views[&id].title, format!("Project {index}"));
            assert_eq!(item.action(), "Disconnect");
        }
        saved.hosts[1].label = "Renamed".into();
        saved.hosts.swap(0, 1);
        hosts.replace(saved);
        hosts.toggle("East", wake.clone());
        assert_eq!(hosts.0[0].host.label, "Renamed");
        assert_eq!(hosts.0[0].rows()[0].title, "Project 1");
        assert!(hosts.0[1].rows().is_empty());
        assert!(hosts.0[1].sync.link.is_none());
        call(
            &servers[1].endpoint,
            "workspace.create",
            json!({"name":"Second","cwd":homes[1].path()}),
            PATIENCE,
        );
        wait_for(&mut hosts, &wake, |items| {
            items[0].rows().len() == 2 && items[0].sync.views.len() == 2
        });
        hosts.replace(HostList::default());
        assert!(hosts.iter().next().is_none());
    }
}
