use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::PoisonError;

use paneflow_api::history::MACHINES_REVISION;
use paneflow_api::methods::config::{ConfigProblem, Severity};
use paneflow_api::methods::events::{HOSTS_CHANGED, HostsChanged};
use paneflow_api::methods::hosts::{
    ADDED_FROM_MAX_CHARS, ADDRESS_MAX_BYTES, Host, HostInput, HostList, ICON_MAX_CHARS,
    PAIRED_PREFIX, PatchParams, PutParams, RemoveParams, display_text_fault, folded_label,
    label_fault, labels_match, paired_endpoint, remote_address, without_controls,
};
use paneflow_wire::{ApiError, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::ControlShared;

const MAX_BYTES: u64 = 1024 * 1024 - 4096;
const DIAGNOSTICS_ROOM: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeclaredHosts {
    #[serde(default)]
    pub hosts: Vec<Host>,
    #[serde(default)]
    pub problems: Vec<ConfigProblem>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    hosts: Vec<Host>,
    hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed: Vec<Removal>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Removal {
    id: String,
    declaration: String,
}

impl Removal {
    fn of(host: &Host) -> Result<Self, ApiError> {
        let declaration = Host {
            label: host.label.clone(),
            endpoints: host.endpoints.clone(),
            icon: host.icon.clone(),
            ..Host::default()
        };
        Ok(Self {
            id: host.id.clone(),
            declaration: hash_of(&[declaration])?,
        })
    }
}

struct Book {
    saved: Saved,
    declared: DeclaredHosts,
    unread: Option<String>,
}

pub(super) struct Asker<'a> {
    pub client: &'a str,
    pub local_owner: bool,
    pub revision: u32,
    pub host: Option<&'a crate::host::SessionHost>,
}

impl Asker<'_> {
    fn host_id_of(&self, record: &str) -> Option<String> {
        self.host?.host_id_of(record)
    }
}

fn invalid(field: &str, message: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, format!("{field}: {message}"))
        .with_data(Some(json!({"field":field})))
}

fn storage_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorCode::Internal, format!("host list: {error}"))
}

fn hash_of(hosts: &[Host]) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(hosts).map_err(storage_error)?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn size_of(value: &impl Serialize) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len() + 1)
}

fn within(mut problems: Vec<ConfigProblem>, room: usize) -> Vec<ConfigProblem> {
    let mut used = 0;
    let kept = problems
        .iter()
        .take_while(|problem| {
            used += size_of(problem);
            used <= room.saturating_sub(256)
        })
        .count();
    let dropped = problems.len() - kept;
    problems.truncate(kept);
    if dropped > 0 && room >= 256 {
        problems.push(ConfigProblem {
            action: None,
            key: None,
            mode: None,
            file: None,
            line: None,
            severity: Severity::Warning,
            message: format!("{dropped} more diagnostics do not fit in this answer"),
        });
    }
    problems
}

fn sorted(mut hosts: Vec<Host>) -> Vec<Host> {
    hosts.sort_by_cached_key(|host| (folded_label(&host.label), host.id.clone()));
    hosts
}

fn left_out(host: &Host, reason: &str) -> ConfigProblem {
    let place = host.source.as_deref().and_then(|at| at.rsplit_once(':'));
    ConfigProblem {
        action: None,
        key: None,
        mode: None,
        file: place.map(|(file, _)| file.to_string()),
        line: place.and_then(|(_, line)| line.parse().ok()),
        severity: Severity::Warning,
        message: format!(
            "paneflow.host: {reason}, so the declaration of \"{}\" is left out",
            host.label
        ),
    }
}

impl Book {
    fn read(home: &Path, declared: DeclaredHosts) -> Result<Self, ApiError> {
        let path = paneflow_home::hosts_path_in(home);
        let mut saved = match paneflow_home::read_regular_capped(&path, MAX_BYTES) {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes).map_err(storage_error)?,
            Err(error) if error.kind() == ErrorKind::NotFound => Saved::default(),
            Err(error) => return Err(storage_error(error)),
        };
        for host in &mut saved.hosts {
            host.label = without_controls(&host.label);
        }
        Ok(Self {
            saved,
            declared,
            unread: None,
        })
    }

    fn open(home: &Path) -> Result<Self, ApiError> {
        let error = match last_declared(home) {
            Ok(declared) => return Self::read(home, declared),
            Err(error) => error.to_string(),
        };
        let mut book = Self::read(
            home,
            DeclaredHosts {
                hosts: Vec::new(),
                problems: vec![ConfigProblem {
                    file: Some(paneflow_config::declared::HOSTS_FILE_NAME.to_string()),
                    line: None,
                    severity: Severity::Warning,
                    message: format!(
                        "the servers init.lua declares cannot be read until it loads again: {error}"
                    ),
                    action: None,
                    key: None,
                    mode: None,
                }],
            },
        )?;
        book.unread = Some(error);
        Ok(book)
    }

    fn save(&mut self, home: &Path) -> Result<(), ApiError> {
        self.saved.hash = hash_of(&self.shown().0)?;
        let bytes = serde_json::to_vec(&self.saved).map_err(storage_error)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(ApiError::new(
                ErrorCode::TooLarge,
                "host list exceeds the control message budget",
            ));
        }
        paneflow_home::write_atomically(&paneflow_home::hosts_path_in(home), &bytes)
            .map_err(storage_error)
    }

    fn shown(&self) -> (Vec<Host>, Vec<ConfigProblem>) {
        let mut hosts = self.saved.hosts.clone();
        let mut diagnostics = self.declared.problems.clone();
        let mut used = size_of(&hosts);
        for host in &self.declared.hosts {
            let reason = if self.saved.hosts.iter().any(|saved| saved.id == host.id) {
                "a server saved with hosts.put has the same id".to_string()
            } else if self.hidden(host) {
                "hosts.remove removed it. Edit this declaration or save a server with the same label and addresses to bring it back".to_string()
            } else if let Some(other) = self
                .saved
                .hosts
                .iter()
                .find(|saved| labels_match(&saved.label, &host.label))
            {
                format!(
                    "a server saved with hosts.put, {}, has the same label",
                    without_controls(&other.id)
                )
            } else {
                let size = size_of(host);
                if used.saturating_add(size + DIAGNOSTICS_ROOM) <= MAX_BYTES as usize {
                    used += size;
                    hosts.push(host.clone());
                    continue;
                }
                "the list of servers is full".to_string()
            };
            diagnostics.push(left_out(host, &reason));
        }
        let room = (MAX_BYTES as usize).saturating_sub(used + 128);
        (hosts, within(diagnostics, room))
    }

    fn hidden(&self, declared: &Host) -> bool {
        Removal::of(declared).is_ok_and(|removal| self.saved.removed.contains(&removal))
    }

    fn forget_changed_declarations(&mut self) -> bool {
        let current: Vec<Removal> = self
            .declared
            .hosts
            .iter()
            .filter_map(|host| Removal::of(host).ok())
            .collect();
        let before = self.saved.removed.len();
        self.saved
            .removed
            .retain(|removal| current.contains(removal));
        before != self.saved.removed.len()
    }

    fn declaration_asked_again(&self, asked: &HostInput) -> Option<Host> {
        let endpoints: Vec<String> = asked
            .endpoints
            .iter()
            .map(|address| remote_address(address).unwrap_or_else(|| address.clone()))
            .collect();
        self.declared
            .hosts
            .iter()
            .find(|host| {
                asked.id.as_ref().is_none_or(|id| *id == host.id)
                    && host.label == asked.label
                    && host.endpoints == endpoints
                    && asked
                        .icon
                        .as_ref()
                        .is_none_or(|icon| *icon == *host.icon.as_deref().unwrap_or_default())
                    && (asked.id.is_some() || self.hidden(host))
            })
            .cloned()
    }

    fn hash(&self) -> Result<String, ApiError> {
        hash_of(&self.shown().0)
    }

    fn list(&self, revision: u32) -> Result<HostList, ApiError> {
        let (hosts, diagnostics) = self.shown();
        Ok(HostList {
            hash: hash_of(&hosts)?,
            hosts: if revision < MACHINES_REVISION {
                hosts
            } else {
                sorted(hosts)
            },
            diagnostics,
        })
    }

    fn put(
        &mut self,
        asked: HostInput,
        home: &Path,
        asker: &Asker<'_>,
    ) -> Result<(Host, bool), ApiError> {
        if let Some(fault) = label_fault(&asked.label) {
            return Err(invalid("host.label", fault));
        }
        for (field, given, most) in [
            ("host.icon", &asked.icon, ICON_MAX_CHARS),
            ("host.added_from", &asked.added_from, ADDED_FROM_MAX_CHARS),
        ] {
            if let Some(fault) = given
                .as_deref()
                .and_then(|given| display_text_fault(given, most))
            {
                return Err(invalid(field, fault));
            }
        }
        let (shown, _) = self.shown();
        if let Some(host) = self.declaration_asked_again(&asked)
            && !self.saved.hosts.iter().any(|saved| saved.id == host.id)
            && !shown
                .iter()
                .any(|held| held.id != host.id && labels_match(&held.label, &host.label))
        {
            let before = self.saved.removed.len();
            self.saved.removed.retain(|removal| removal.id != host.id);
            return Ok((host, before != self.saved.removed.len()));
        }
        let endpoints = endpoints_of(&asked, home, asker.local_owner)?;
        let id = asked
            .id
            .unwrap_or_else(|| format!("host:{}", Uuid::new_v4()));
        if id.trim().is_empty() {
            return Err(invalid("host.id", "expected a nonempty ID"));
        }
        if id.chars().any(char::is_control) && !shown.iter().any(|host| host.id == id) {
            return Err(invalid("host.id", "control characters are not allowed"));
        }
        if let Some(other) = shown
            .iter()
            .find(|host| host.id != id && labels_match(&host.label, &asked.label))
        {
            let place = other
                .source
                .as_ref()
                .map_or(String::new(), |source| format!(", declared at {source}"));
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!(
                    "host.label already belongs to {} ({}){place}",
                    other.label,
                    without_controls(&other.id)
                ),
            )
            .with_data(Some(json!({"field":"host.label","id":other.id}))));
        }
        let previous = shown.into_iter().find(|host| host.id == id);
        let held = previous.clone().unwrap_or_default();
        let mut host = Host {
            id,
            label: asked.label,
            endpoints,
            icon: asked.icon.or(held.icon).filter(|icon| !icon.is_empty()),
            added_from: asked
                .added_from
                .or(held.added_from)
                .filter(|name| !name.is_empty()),
            updated_at: held.updated_at,
            source: held.source,
            host_id: None,
        };
        if previous.as_ref() == Some(&host) {
            return Ok((host, false));
        }
        if host.added_from.is_none() && previous.is_none_or(|held| held.source.is_some()) {
            host.added_from = display_name(asker.client);
        }
        host.updated_at = Some(paneflow_api::time::now());
        host.source = None;
        self.saved.removed.retain(|removal| removal.id != host.id);
        match self.saved.hosts.iter_mut().find(|held| held.id == host.id) {
            Some(held) => *held = host.clone(),
            None => self.saved.hosts.push(host.clone()),
        }
        Ok((host, true))
    }

    fn patch(
        &mut self,
        asked: PatchParams,
        home: &Path,
        asker: &Asker<'_>,
    ) -> Result<(Host, bool), ApiError> {
        if asked.id.trim().is_empty() {
            return Err(invalid(
                "id",
                "expected the id of a server hosts.list gives",
            ));
        }
        if asked.id.starts_with(PAIRED_PREFIX) && !asker.local_owner {
            return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
        }
        let current = self
            .shown()
            .0
            .into_iter()
            .find(|host| host.id == asked.id)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!(
                        "no server is saved as {}: read hosts.list",
                        without_controls(&asked.id)
                    ),
                )
            })?;
        self.put(
            HostInput {
                id: Some(current.id),
                label: asked.label.unwrap_or(current.label),
                endpoints: asked.endpoints.unwrap_or(current.endpoints),
                icon: asked.icon,
                added_from: None,
            },
            home,
            asker,
        )
    }

    fn remove(&mut self, id: &str) -> Result<bool, ApiError> {
        let shown = self.shown().0.iter().any(|host| host.id == id);
        self.saved.hosts.retain(|host| host.id != id);
        if shown && let Some(declared) = self.declared.hosts.iter().find(|host| host.id == id) {
            self.saved.removed.push(Removal::of(declared)?);
        }
        Ok(shown)
    }
}

fn display_name(client: &str) -> Option<String> {
    let name: String = client
        .chars()
        .filter(|c| !c.is_control())
        .take(ADDED_FROM_MAX_CHARS)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn endpoints_of(
    asked: &HostInput,
    home: &Path,
    local_owner: bool,
) -> Result<Vec<String>, ApiError> {
    if let Some(pin) = asked
        .id
        .as_deref()
        .and_then(|id| id.strip_prefix(PAIRED_PREFIX))
    {
        if !local_owner {
            return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
        }
        let entry = crate::pairing::Entry::load(home, pin)
            .map_err(|_| invalid("host.id", "unknown pairing"))?;
        let relay = entry.relay_address();
        let reaches_it = |address: &String| {
            Some(address) == relay.as_ref()
                || address.starts_with("wss://")
                    && address.len() <= ADDRESS_MAX_BYTES
                    && paired_endpoint(address)
        };
        if asked.endpoints.is_empty() || !asked.endpoints.iter().all(reaches_it) {
            return Err(invalid(
                "host.endpoints",
                "expected wss:// addresses, or the relay this server was paired through",
            ));
        }
        return Ok(asked.endpoints.clone());
    }
    asked
        .endpoints
        .iter()
        .map(|address| remote_address(address))
        .collect::<Option<Vec<String>>>()
        .filter(|endpoints| !endpoints.is_empty())
        .ok_or_else(|| {
            invalid(
                "host.endpoints",
                "expected a remote server address or a name with an optional port",
            )
        })
}

fn last_declared(home: &Path) -> io::Result<DeclaredHosts> {
    match paneflow_config::declared::load_hosts(home)? {
        Some(held) => Ok(serde_json::from_value(held)?),
        None => Ok(DeclaredHosts::default()),
    }
}

fn dated(mut declared: DeclaredHosts, held: &DeclaredHosts) -> DeclaredHosts {
    for host in &mut declared.hosts {
        let same = held.hosts.iter().find(|held| {
            held.id == host.id
                && held.label == host.label
                && held.endpoints == host.endpoints
                && held.icon == host.icon
        });
        host.updated_at = same
            .and_then(|held| held.updated_at.clone())
            .or_else(|| Some(paneflow_api::time::now()));
    }
    declared
}

const RECORD_ID_MAX_BYTES: usize = 256;

impl ControlShared {
    pub(super) fn allows_tailnet_address(
        &self,
        home: &Path,
        name: &str,
        port: u16,
    ) -> Result<bool, ApiError> {
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(Book::open(home)?.shown().0.into_iter().any(|entry| {
            entry.endpoints.iter().any(|address| {
                super::super::network_plugins::embedded::tailnet_address(address)
                    .is_some_and(|(known, saved_port, _)| known == name && saved_port == port)
            })
        }))
    }

    pub(crate) fn known_host(&self, home: &Path, id: &str) -> Result<Host, ApiError> {
        if id.trim().is_empty()
            || id.len() > RECORD_ID_MAX_BYTES
            || id.chars().any(char::is_control)
        {
            return Err(invalid(
                "host",
                "expected the id of a server hosts.list gives",
            ));
        }
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let book = Book::open(home)?;
        let listed = book.shown().0.into_iter().find(|host| host.id == id);
        listed.ok_or_else(|| match book.unread {
            Some(error) => storage_error(error),
            None => ApiError::new(
                ErrorCode::NotFound,
                format!("no server is saved as {id}: read hosts.list"),
            ),
        })
    }

    pub(crate) fn lists_address(&self, home: &Path, address: &str) -> Result<bool, ApiError> {
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let book = Book::open(home)?;
        let listed = book
            .shown()
            .0
            .iter()
            .any(|host| host.endpoints.iter().any(|endpoint| endpoint == address));
        match book.unread {
            Some(error) if !listed => Err(storage_error(error)),
            _ => Ok(listed),
        }
    }

    pub(super) fn hosts(
        &self,
        home: &Path,
        method: &str,
        params: Value,
        asker: &Asker<'_>,
    ) -> Result<Value, ApiError> {
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut book = Book::open(home)?;
        let before = book.hash()?;
        let (mut result, changed) = match method {
            "hosts.list" => {
                let mut list = book.list(asker.revision)?;
                for host in &mut list.hosts {
                    host.host_id = asker.host_id_of(&host.id);
                }
                return serde_json::to_value(list).map_err(storage_error);
            }
            "hosts.put" => {
                let PutParams { host } =
                    serde_json::from_value(params).map_err(|e| invalid("host", e))?;
                let (host, changed) = book.put(host, home, asker)?;
                (json!({"host":host}), changed)
            }
            "hosts.patch" => {
                let asked = serde_json::from_value(params).map_err(|e| invalid("host", e))?;
                let (host, changed) = book.patch(asked, home, asker)?;
                (json!({"host":host}), changed)
            }
            "hosts.remove" => {
                let RemoveParams { id } =
                    serde_json::from_value(params).map_err(|e| invalid("id", e))?;
                if id.starts_with(PAIRED_PREFIX) && !asker.local_owner {
                    return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
                }
                let removed = book.remove(&id)?;
                (json!({"removed":removed}), removed)
            }
            _ => return Err(ApiError::new(ErrorCode::MethodNotFound, method)),
        };
        if changed {
            book.save(home)?;
        }
        let after = book.hash()?;
        if after != before {
            self.announce_hosts(&after);
            if let Some(host) = asker.host {
                host.machines().list_changed();
            }
        }
        result["hash"] = Value::String(after);
        Ok(result)
    }

    pub(crate) fn declare_hosts(
        &self,
        home: &Path,
        declared: DeclaredHosts,
        machines: &crate::far::Machines,
    ) -> io::Result<()> {
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let held = last_declared(home).unwrap_or_default();
        let declared = dated(declared, &held);
        let kept = (declared != DeclaredHosts::default())
            .then(|| serde_json::to_value(&declared))
            .transpose()?;
        let before = Book::read(home, held).and_then(|book| book.hash());
        paneflow_config::declared::save_hosts(home, kept.as_ref())?;
        let Ok(mut book) = Book::read(home, declared) else {
            return Ok(());
        };
        if book.forget_changed_declarations() {
            book.save(home)
                .map_err(|error| io::Error::other(error.message))?;
        }
        if let (Ok(before), Ok(after)) = (before, book.hash())
            && before != after
        {
            self.announce_hosts(&after);
            machines.list_changed();
        }
        Ok(())
    }

    fn announce_hosts(&self, hash: &str) {
        self.hub.broadcast(
            HOSTS_CHANGED,
            &json!(HostsChanged {
                hash: hash.to_string()
            }),
        );
    }
}
