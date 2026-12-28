use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_api::methods::clients::{ConnectionState, WorkspaceClient, read_label};
use paneflow_api::methods::config::ClientDeclaredAction;
use paneflow_api::methods::events;
use paneflow_api::methods::host::{ClientDescription, ListedClient};
use paneflow_api::methods::server::CallerIdentity;
use paneflow_api::time::rfc3339;
use paneflow_wire::ClientCard;
use serde_json::{Value, json};

use super::ControlShared;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Reader {
    pub reads_details: bool,
    pub sandboxed: bool,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    order: u64,
    since: u64,
}

#[derive(Debug, Clone)]
pub(super) struct Known {
    client_id: String,
    pub description: Option<ClientDescription>,
    pid: Option<u32>,
    identity: Option<CallerIdentity>,
    connected_at: u64,
    lost_at: Option<u64>,
    actions: Option<Vec<ClientDeclaredAction>>,
    attached: BTreeMap<Option<u64>, Place>,
    left: BTreeSet<u64>,
    reader: Reader,
}

fn describe(card: &ClientCard) -> Option<ClientDescription> {
    card.info.as_ref().map(|info| ClientDescription {
        kind: info.kind.clone(),
        platform: info.platform.clone(),
        name: info.name.clone(),
        version: info.version.clone(),
        label: info
            .label
            .as_deref()
            .and_then(|label| read_label(label).ok().flatten()),
        actions: info.actions.clone(),
    })
}

fn identity_of(card: &ClientCard) -> Option<CallerIdentity> {
    serde_json::from_value(card.identity.clone()?).ok()
}

impl Known {
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn is_lost(&self) -> bool {
        self.lost_at.is_some()
    }

    pub fn performs(&self, action: &str) -> bool {
        self.description
            .as_ref()
            .and_then(|info| info.actions.as_ref())
            .is_some_and(|actions| actions.iter().any(|known| known == action))
    }

    pub fn is_app(&self) -> bool {
        self.description
            .as_ref()
            .is_some_and(|info| info.kind.as_deref() == Some(super::APP_KIND))
    }

    pub fn is_attached_to(&self, workspace: u64) -> bool {
        self.attached.contains_key(&Some(workspace))
            || (self.attached.contains_key(&None) && !self.left.contains(&workspace))
    }

    pub fn declared(&self) -> Option<Vec<ClientDeclaredAction>> {
        self.actions.clone()
    }

    fn state(&self) -> ConnectionState {
        if self.is_lost() {
            ConnectionState::Lost
        } else {
            ConnectionState::Connected
        }
    }

    pub fn told_description(&self, named: bool) -> Option<ClientDescription> {
        self.description.clone().map(|mut info| {
            if !named {
                info.name = None;
                info.label = None;
            }
            info
        })
    }

    fn told_identity(&self, detailed: bool) -> Option<CallerIdentity> {
        self.identity.clone().map(|known| {
            if detailed {
                known
            } else {
                known.without_details()
            }
        })
    }

    pub fn listed(&self, detailed: bool, named: bool) -> ListedClient {
        ListedClient {
            client_id: self.client_id.clone(),
            info: self.told_description(named),
            pid: self.pid.filter(|_| detailed),
            identity: self.told_identity(detailed),
            connected_at: rfc3339(self.connected_at),
            connection_state: self.state(),
            connection_lost_at: self.lost_at.map(rfc3339),
            workspace_ids: (!self.attached.contains_key(&None))
                .then(|| self.attached.keys().copied().flatten().collect()),
        }
    }

    pub fn in_workspace(
        &self,
        workspace: u64,
        detailed: bool,
        named: bool,
    ) -> Option<(u64, WorkspaceClient)> {
        if !self.is_attached_to(workspace) {
            return None;
        }
        let place = [None, Some(workspace)]
            .iter()
            .filter_map(|key| self.attached.get(key))
            .min_by_key(|place| place.order)?;
        Some((
            place.order,
            WorkspaceClient {
                client_id: self.client_id.clone(),
                info: self.told_description(named),
                identity: self.told_identity(detailed),
                connected_at: rfc3339(place.since),
                connection_state: self.state(),
                connection_lost_at: self.lost_at.map(rfc3339),
            },
        ))
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Default)]
struct Book {
    order: u64,
    known: Vec<Known>,
}

impl Book {
    fn find(&mut self, client_id: &str) -> Option<&mut Known> {
        self.known
            .iter_mut()
            .find(|known| known.client_id == client_id)
    }
}

#[derive(Default)]
pub(super) struct Roster {
    book: Mutex<Book>,
}

impl Roster {
    fn lock(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn all(&self) -> Vec<Known> {
        self.lock().known.clone()
    }

    pub fn get(&self, client_id: &str) -> Option<Known> {
        self.lock().find(client_id).cloned()
    }

    pub fn has_left(&self, client_id: &str, own_process: Option<u32>) -> bool {
        self.get(client_id).is_none_or(|known| {
            known.is_lost()
                && own_process
                    .is_some_and(|pid| crate::process::process_is_running(pid) != Some(true))
        })
    }

    pub fn declare(&self, client_id: &str, actions: Vec<ClientDeclaredAction>) {
        if let Some(known) = self.lock().find(client_id) {
            known.actions = Some(actions);
        }
    }

    pub fn latest_app_in(&self, workspace: u64) -> Option<String> {
        self.all()
            .into_iter()
            .filter(|known| !known.is_lost() && known.is_attached_to(workspace))
            .filter(Known::is_app)
            .filter_map(|known| {
                let (order, _) = known.in_workspace(workspace, false, false)?;
                Some((order, known.client_id))
            })
            .max()
            .map(|(_, client_id)| client_id)
    }
}

#[derive(Clone, Copy)]
enum Audience<'a> {
    WholeScope,
    Attached(Option<u64>),
    Scripted(&'a str, Option<u64>),
    OthersThan(&'a str),
}

impl ControlShared {
    fn announce(
        &self,
        audience: Audience<'_>,
        kind: &str,
        payload: impl Fn(&str, Reader) -> Value,
    ) {
        let attached: Vec<_> = self
            .attachments()
            .iter()
            .map(|(client, attachment)| (client.clone(), std::sync::Arc::clone(attachment)))
            .collect();
        for (client, attachment) in attached {
            let told = {
                let attachment = attachment.lock().unwrap_or_else(PoisonError::into_inner);
                match audience {
                    Audience::WholeScope => attachment.hears_everything(),
                    Audience::OthersThan(owner) => client != owner && attachment.hears_everything(),
                    Audience::Attached(workspace) => attachment.shares(workspace),
                    Audience::Scripted(owner, workspace) => {
                        attachment.hears_everything()
                            || (client == owner && attachment.shares(workspace))
                    }
                }
            };
            if !told {
                continue;
            }
            let reader = self
                .roster
                .get(&client)
                .map(|known| known.reader)
                .unwrap_or(Reader {
                    reads_details: false,
                    sandboxed: true,
                });
            self.hub.publish(&client, kind, payload(&client, reader));
        }
    }

    fn announce_client(&self, kind: &str, known: &Known) {
        self.announce(Audience::WholeScope, kind, |to, reader| {
            let own = to == known.client_id;
            json!(events::ClientJoined {
                client: known.listed(own || reader.reads_details, own || !reader.sandboxed),
            })
        });
    }

    pub(super) fn client_joined(&self, client_id: &str, card: &ClientCard, reader: Reader) {
        let (known, returned) = {
            let mut book = self.roster.lock();
            if let Some(known) = book.find(client_id) {
                let label = known
                    .description
                    .take()
                    .and_then(|description| description.label);
                known.description = describe(card).map(|mut description| {
                    description.label = description.label.or(label);
                    description
                });
                known.pid = card.pid;
                known.identity = identity_of(card);
                known.reader = reader;
                (known.clone(), true)
            } else {
                let known = Known {
                    client_id: client_id.to_string(),
                    description: describe(card),
                    pid: card.pid,
                    identity: identity_of(card),
                    connected_at: now(),
                    lost_at: None,
                    actions: None,
                    attached: BTreeMap::new(),
                    left: BTreeSet::new(),
                    reader,
                };
                book.known.push(known.clone());
                (known, false)
            }
        };
        if returned {
            self.connection_changed(client_id, None);
        } else {
            self.announce_client(events::CLIENT_JOINED, &known);
        }
    }

    pub(super) fn client_lost(&self, client_id: &str) {
        self.connection_changed(client_id, Some(now()));
    }

    fn connection_changed(&self, client_id: &str, lost_at: Option<u64>) {
        let known = {
            let mut book = self.roster.lock();
            let Some(known) = book.find(client_id) else {
                return;
            };
            if known.lost_at.is_some() == lost_at.is_some() {
                return;
            }
            known.lost_at = lost_at;
            known.clone()
        };
        for workspace_id in known.attached.keys().copied() {
            self.plugin_notice(crate::worker_lane::PluginNotice::ClientConnectionChanged {
                workspace: workspace_id,
                client_id: known.client_id.clone(),
                state: known.state(),
            });
            self.announce(
                Audience::Attached(workspace_id),
                events::CLIENT_CONNECTION_CHANGED,
                |to, reader| {
                    json!(events::ClientConnectionChanged {
                        workspace_id,
                        client_id: known.client_id.clone(),
                        identity: known
                            .told_identity(to == known.client_id || reader.reads_details),
                        connection_state: known.state(),
                        connection_lost_at: known.lost_at.map(rfc3339),
                    })
                },
            );
        }
        self.announce_client(events::CLIENT_CHANGED, &known);
    }

    pub(super) fn places_changed(&self, client_id: &str, reader: Option<Reader>) {
        let changed = {
            let mut book = self.roster.lock();
            let attachment = self.attachments().get(client_id).cloned();
            let (places, left) = attachment
                .map(|attachment| {
                    attachment
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .places()
                })
                .unwrap_or_default();
            book.order += 1;
            let order = book.order;
            let Some(known) = book.find(client_id) else {
                return;
            };
            if let Some(reader) = reader {
                known.reader = reader;
            }
            let everywhere = places.contains(&None);
            let mut gone: Vec<Option<u64>> = known
                .attached
                .keys()
                .copied()
                .filter(|place| !places.contains(place))
                .collect();
            if everywhere {
                gone.extend(left.difference(&known.left).copied().map(Some));
                gone.sort_unstable();
                gone.dedup();
            }
            let since = now();
            let fresh: Vec<Option<u64>> = places
                .iter()
                .copied()
                .filter(|place| !known.attached.contains_key(place))
                .collect();
            known.attached.retain(|place, _| places.contains(place));
            for place in &fresh {
                known.attached.insert(*place, Place { order, since });
            }
            known.left = left;
            (gone.len() + fresh.len() > 0).then(|| (gone, fresh, since, known.clone()))
        };
        let Some((gone, fresh, since, known)) = changed else {
            return;
        };
        self.disconnected(&known, &gone);
        for workspace_id in fresh {
            self.plugin_notice(crate::worker_lane::PluginNotice::ClientConnected {
                workspace: workspace_id,
                client_id: known.client_id.clone(),
            });
            self.announce(
                Audience::Attached(workspace_id),
                events::CLIENT_CONNECTED,
                |to, reader| {
                    json!(events::ClientConnected {
                        workspace_id,
                        client_id: known.client_id.clone(),
                        identity: known
                            .told_identity(to == known.client_id || reader.reads_details),
                        connected_at: rfc3339(since),
                    })
                },
            );
        }
        self.announce_client(events::CLIENT_CHANGED, &known);
    }

    fn disconnected(&self, known: &Known, left: &[Option<u64>]) {
        for workspace_id in left.iter().copied() {
            self.plugin_notice(crate::worker_lane::PluginNotice::ClientDisconnected {
                workspace: workspace_id,
                client_id: known.client_id.clone(),
            });
            self.announce(
                Audience::Attached(workspace_id),
                events::CLIENT_DISCONNECTED,
                |_, reader| {
                    json!(events::ClientDisconnected {
                        workspace_id,
                        client_id: known.client_id.clone(),
                        identity: known.told_identity(reader.reads_details),
                    })
                },
            );
        }
    }

    pub(super) fn client_left(&self, client_id: &str) {
        let known = {
            let mut book = self.roster.lock();
            let Some(at) = book
                .known
                .iter()
                .position(|known| known.client_id == client_id)
            else {
                return;
            };
            book.known.remove(at)
        };
        let left: Vec<Option<u64>> = known.attached.keys().copied().collect();
        self.disconnected(&known, &left);
        self.announce(Audience::WholeScope, events::CLIENT_LEFT, |_, _| {
            json!(events::ClientLeft {
                client_id: client_id.to_string(),
            })
        });
    }

    pub(super) fn label_client(&self, client_id: &str, label: Option<String>) -> bool {
        let known = {
            let mut book = self.roster.lock();
            let Some(known) = book.find(client_id) else {
                return false;
            };
            let description = known.description.get_or_insert_default();
            if description.label == label {
                return true;
            }
            description.label = label;
            known.clone()
        };
        self.announce_client(events::CLIENT_CHANGED, &known);
        true
    }

    pub(super) fn announce_performed(
        &self,
        performed: &events::ClientPerformed,
        asked_by: &Requester,
    ) {
        self.announce(
            Audience::WholeScope,
            events::CLIENT_PERFORMED,
            |to, reader| {
                let involved = to == performed.client_id || to == asked_by.client_id;
                let mut told = performed.clone();
                told.requester = asked_by.told(
                    involved || reader.reads_details,
                    involved || !reader.sandboxed,
                );
                if reader.sandboxed && !involved {
                    told.error = told.error.map(|mut error| {
                        error.message.clear();
                        error
                    });
                }
                json!(told)
            },
        );
    }

    pub(super) fn reader_of(&self, client_id: &str) -> Reader {
        self.roster.get(client_id).map_or(
            Reader {
                reads_details: false,
                sandboxed: true,
            },
            |known| known.reader,
        )
    }

    pub(super) fn script_missed(
        &self,
        client_id: &str,
        workspace_id: Option<u64>,
        event_name: &str,
    ) {
        self.announce(
            Audience::Scripted(client_id, workspace_id),
            events::CLIENT_SCRIPT_EVENTS_DROPPED,
            |_, _| {
                json!(events::ClientScriptEventsDropped {
                    workspace_id,
                    client_id: client_id.to_string(),
                    event_name: event_name.to_string(),
                })
            },
        );
    }

    pub(super) fn script_stopped(&self, client_id: &str, reason: &str) {
        let kind = events::CLIENT_SCRIPT_STOPPED;
        let told = |reason: &str| {
            json!(events::ClientScriptStopped {
                client_id: client_id.to_string(),
                reason: reason.to_string(),
            })
        };
        self.hub.publish(client_id, kind, told(reason));
        self.announce(Audience::OthersThan(client_id), kind, |_, reader| {
            told(if reader.sandboxed { "" } else { reason })
        });
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Requester {
    pub client_id: String,
    pub info: Option<ClientDescription>,
    pub identity: Option<CallerIdentity>,
}

impl Requester {
    pub fn told(&self, detailed: bool, named: bool) -> events::PerformRequester {
        events::PerformRequester {
            client_id: self.client_id.clone(),
            info: self.info.clone().map(|mut info| {
                if !named {
                    info.name = None;
                    info.label = None;
                }
                info
            }),
            identity: self.identity.clone().map(|known| {
                if detailed {
                    known
                } else {
                    known.without_details()
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_has_left_once_its_process_ended_or_its_minute_passed() {
        let mut ended = std::process::Command::new(if cfg!(windows) { "cmd.exe" } else { "true" })
            .args(if cfg!(windows) {
                &["/C", "exit"][..]
            } else {
                &[]
            })
            .spawn()
            .unwrap();
        ended.wait().unwrap();
        let known = |client_id: &str, lost_at: Option<u64>| Known {
            client_id: client_id.into(),
            description: None,
            pid: Some(1),
            identity: None,
            connected_at: 0,
            lost_at,
            actions: None,
            attached: BTreeMap::new(),
            left: BTreeSet::new(),
            reader: Reader::default(),
        };
        let own = std::process::id();
        let gone = ended.id();
        let roster = Roster::default();
        roster.lock().known = vec![known("connected", None), known("cut", Some(1))];
        for (client, process, left) in [
            ("connected", Some(gone), false),
            ("cut", Some(own), false),
            ("cut", None, false),
            ("cut", Some(gone), true),
            ("forgotten", Some(own), true),
        ] {
            assert_eq!(
                roster.has_left(client, process),
                left,
                "{client} {process:?}"
            );
        }
    }
}
