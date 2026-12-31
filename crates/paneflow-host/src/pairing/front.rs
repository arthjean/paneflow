use super::clock::Clock;
use super::registry::Registry;
use super::relay::Wanted;
use super::{Guest, Hash, Message, PairStream, Token, Window, exchange, objection, send};
use crate::server::{ConnectionGuard, MAX_CONNECTIONS};
use iroh::endpoint::Connection;
use paneflow_wire::http::refused_by_listener;
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::{Duplex, FrontDoor};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

pub(super) struct Front {
    registry: Mutex<Registry>,
    window: Mutex<Option<Window>>,
    pub(super) pin: Hash,
    pub(super) clock: Clock,
    pub(super) wanted: watch::Sender<Wanted>,
    tunnels: Mutex<BTreeMap<Hash, Connection>>,
    paired: Arc<AtomicUsize>,
}

pub(super) struct Exchanged {
    seated: Option<Token>,
    pub(super) is_answered: bool,
}

impl Front {
    pub(super) fn new(registry: Registry, pin: Hash, clock: Clock) -> Self {
        let wanted = Wanted::by(registry.identities());
        Self {
            registry: registry.into(),
            window: Mutex::default(),
            pin,
            clock,
            wanted: watch::Sender::new(wanted),
            tunnels: Mutex::default(),
            paired: Arc::default(),
        }
    }

    pub(super) fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn window(&self) -> MutexGuard<'_, Option<Window>> {
        self.window.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn tunnels(&self) -> MutexGuard<'_, BTreeMap<Hash, Connection>> {
        self.tunnels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn objection(&self, first: &Message, key: Option<Hash>) -> Option<Message> {
        objection(self.window().as_ref(), first, key)
    }

    pub(super) fn pair(
        &self,
        stream: &mut dyn PairStream,
        first: Message,
        key: Option<Hash>,
    ) -> Exchanged {
        let objection = {
            let mut slot = self.window();
            let objection = objection(slot.as_ref(), &first, key);
            if objection.is_none()
                && let Some(window) = slot.as_mut()
                && let Some(key) = key
            {
                window.guest = Some(Guest { key, waiting: None });
            }
            objection
        };
        let answered = |outcome: std::io::Result<()>, seated| Exchanged {
            seated,
            is_answered: outcome.is_ok(),
        };
        if let Some(reply) = objection {
            return answered(send(stream, reply), None);
        }
        let Message::Commit {
            token,
            key,
            name,
            commitment,
        } = first
        else {
            return answered(send(stream, Message::Refused), None);
        };
        let outcome = exchange(self, stream, token, key, name, commitment);
        if let Some(window) = self.window().as_mut()
            && window.hosts(token, key)
        {
            window.guest = None;
        }
        answered(outcome, Some(token))
    }

    pub(super) fn part(&self, exchanged: Exchanged) {
        let Some(token) = exchanged.seated else {
            return;
        };
        let is_still_open = self
            .window()
            .as_ref()
            .is_some_and(|window| window.token == token && window.is_open());
        if !is_still_open {
            self.withdraw(&token);
        }
    }

    pub(super) fn withdraw(&self, token: &Token) {
        self.wanted.send_if_modified(|wanted| {
            let is_current = wanted
                .invite
                .as_ref()
                .is_some_and(|invite| invite.token == *token);
            if is_current {
                wanted.invite = None;
                wanted.round += 1;
            }
            is_current
        });
    }

    pub(super) fn serve(
        &self,
        key: Option<Hash>,
        channel: impl RemoteStream + 'static,
        address: Option<SocketAddr>,
        admitted: impl FnOnce(),
    ) {
        let door = key
            .ok_or_else(refused_by_listener)
            .and_then(|key| self.registry().door(key));
        match door {
            Ok((door, grant, device)) => {
                admitted();
                let Some(_paired) =
                    ConnectionGuard::try_acquire(Arc::clone(&self.paired), MAX_CONNECTIONS)
                else {
                    return;
                };
                let name = Some(device.name).filter(|name| !name.is_empty());
                let duplex = Duplex::remote_from(
                    channel,
                    crate::server::of_paired_device(device.id, name, address),
                );
                let _registered = grant.register(&duplex.peer());
                door.serve(duplex)
            }
            Err(refusal) => FrontDoor::new(Default::default())
                .serve_unless(Duplex::remote(channel), |_| Some(refusal)),
        }
    }

    pub(super) fn welcome(&self, key: Hash, connection: &Connection) -> bool {
        if let Some(earlier) = self.tunnels().insert(key, connection.clone()) {
            earlier.close(super::quic::REPLACED, b"");
        }
        self.registry().is_paired(key)
    }

    pub(super) fn left(&self, key: Hash, connection: &Connection) {
        let mut tunnels = self.tunnels();
        if tunnels
            .get(&key)
            .is_some_and(|held| held.stable_id() == connection.stable_id())
        {
            tunnels.remove(&key);
        }
    }

    pub(super) fn follow_registry(&self) {
        let registry = self.registry();
        self.tunnels().retain(|key, connection| {
            let paired = registry.is_paired(*key);
            if !paired {
                connection.close(super::quic::REMOVED, b"");
            }
            paired
        });
        let identities = registry.identities();
        drop(registry);
        self.wanted.send_if_modified(|wanted| {
            let changed = wanted.devices != identities;
            if changed {
                wanted.devices = identities;
                wanted.round += 1;
            }
            changed
        });
    }

    pub(super) fn close(&self) {
        *self.window() = None;
        self.registry().revoke_all();
    }
}
