use crate::access::AccessList;
use crate::budget::TotalBudget;
use crate::locked;
use crate::report::say;
use crate::space::Space;
use paneflow_relay_protocol::{
    CLOCK_TOLERANCE, Declaration, Identity, LEASE, PAIRING_LIFETIME, PairingAccess, Refusal,
    RelayAddress, unseal,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) struct Relay {
    address: RelayAddress,
    bytes_per_second: u32,
    allowed: Mutex<AccessList>,
    served: Mutex<HashMap<Identity, Served>>,
    waiting: TotalBudget,
}

struct Served {
    issued_ms: u64,
    ends: Instant,
    devices: Arc<Space>,
    pairing: Option<Pairing>,
}

struct Pairing {
    access: [u8; 32],
    ends: Instant,
    space: Arc<Space>,
}

pub(crate) enum Found {
    Open(Arc<Space>),
    Gone,
    Unknown,
}

impl Relay {
    pub(crate) fn new(address: RelayAddress, bytes_per_second: u32, allowed: AccessList) -> Self {
        Self {
            address,
            bytes_per_second,
            allowed: Mutex::new(allowed),
            served: Mutex::default(),
            waiting: TotalBudget::new(),
        }
    }

    pub(crate) fn declare(
        &self,
        sealed: &[u8],
        clock_ms: u64,
        now: Instant,
    ) -> Result<(), Refusal> {
        let declaration = unseal(sealed).map_err(|_| Refusal::Invalid)?;
        let server = declaration.server;
        if declaration.relay != self.address.to_string() {
            return Err(Refusal::WrongRelay);
        }
        let allowed = locked(&self.allowed);
        let name = allowed.name(&server).ok_or(Refusal::ServerNotAllowed)?;
        let skew = Duration::from_millis(declaration.issued_ms.abs_diff(clock_ms));
        if skew > CLOCK_TOLERANCE {
            return Err(Refusal::ClockSkew);
        }
        let mut served = locked(&self.served);
        let known = match served.entry(server) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(place) => {
                let url = self.address.server_space(&server);
                let devices = Space::of_devices(
                    name,
                    server,
                    &url,
                    self.bytes_per_second,
                    self.waiting.clone(),
                )
                .ok_or(Refusal::Invalid)?;
                place.insert(Served {
                    issued_ms: 0,
                    ends: now,
                    devices,
                    pairing: None,
                })
            }
        };
        if declaration.issued_ms <= known.issued_ms {
            return Err(Refusal::Replayed);
        }
        known.issued_ms = declaration.issued_ms;
        known.ends = now + LEASE;
        known.devices.declare(&declaration.devices);
        self.declare_pairing(known, name, &declaration, now)
    }

    fn declare_pairing(
        &self,
        known: &mut Served,
        name: &str,
        declaration: &Declaration,
        now: Instant,
    ) -> Result<(), Refusal> {
        let wanted = declaration.pairing.as_ref();
        if let Some(open) = &mut known.pairing {
            if let Some(same) = wanted.filter(|wanted| wanted.access == open.access) {
                open.ends = open.ends.min(now + remaining(same));
                return Ok(());
            }
            open.space.close();
            known.pairing = None;
        }
        let Some(wanted) = wanted else {
            return Ok(());
        };
        let server = declaration.server;
        let url = self.address.pairing_space(&server, &wanted.access);
        let space = Space::of_pairing(
            name,
            server,
            wanted.access,
            &url,
            self.bytes_per_second,
            self.waiting.clone(),
        )
        .ok_or(Refusal::Invalid)?;
        say(format_args!("{name}: pairing opened"));
        known.pairing = Some(Pairing {
            access: wanted.access,
            ends: now + remaining(wanted),
            space,
        });
        Ok(())
    }

    pub(crate) fn find(&self, path: &str, now: Instant) -> Found {
        let Some((server, access)) = RelayAddress::parse_space(path) else {
            return Found::Unknown;
        };
        let served = locked(&self.served);
        let Some(known) = served.get(&server) else {
            return Found::Unknown;
        };
        let Some(access) = access else {
            return Found::Open(known.devices.clone());
        };
        match &known.pairing {
            Some(open) if open.access == access && now < open.ends => {
                Found::Open(open.space.clone())
            }
            _ => Found::Gone,
        }
    }

    pub(crate) fn close_what_ended(&self, now: Instant) {
        locked(&self.served).retain(|_, known| {
            if known.devices.has_its_server() {
                known.ends = now + LEASE;
            }
            let ended = now >= known.ends;
            if let Some(pairing) = known
                .pairing
                .as_ref()
                .filter(|open| ended || now >= open.ends)
            {
                pairing.space.close();
            }
            if ended {
                known.devices.close();
            }
            !ended
        });
    }

    pub(crate) fn allow_only(&self, list: AccessList) {
        let mut allowed = locked(&self.allowed);
        if *allowed == list {
            return;
        }
        locked(&self.served).retain(|server, known| {
            let stays = list.name(server).is_some();
            if !stays {
                known.devices.close();
                if let Some(pairing) = &known.pairing {
                    pairing.space.close();
                }
            }
            stays
        });
        say(format_args!(
            "the access list changed: {} servers allowed",
            list.iter().count()
        ));
        *allowed = list;
    }
}

fn remaining(pairing: &PairingAccess) -> Duration {
    Duration::from_millis(pairing.remaining_ms).min(PAIRING_LIFETIME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_relay_protocol::{PairingSecret, seal};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    const CLOCK: u64 = 1_800_000_000_000;

    struct Server(Ed25519KeyPair);

    impl Server {
        fn new(seed: u8) -> Self {
            Self(Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap())
        }

        fn identity(&self) -> Identity {
            Identity::new(self.0.public_key().as_ref().try_into().unwrap())
        }

        fn declaration(&self, issued_ms: u64) -> Declaration {
            Declaration {
                relay: "https://relay.example.com/".into(),
                server: self.identity(),
                issued_ms,
                devices: [Identity::new([9; 32])].into(),
                pairing: None,
            }
        }

        fn sealed(&self, declaration: &Declaration) -> Vec<u8> {
            seal(declaration, |message| {
                Ok::<_, serde_json::Error>(self.0.sign(message).as_ref().to_vec())
            })
            .unwrap()
            .into_bytes()
        }
    }

    fn relay_for(server: &Server) -> Relay {
        let mut list = AccessList::default();
        list.allow(server.identity(), "home").unwrap();
        Relay::new("https://relay.example.com/".parse().unwrap(), 100_000, list)
    }

    fn path(server: &Server, pairing: Option<&PairingSecret>) -> String {
        let relay: RelayAddress = "https://relay.example.com/".parse().unwrap();
        let server = server.identity();
        let url = match pairing {
            Some(secret) => relay.pairing_space(&server, &secret.access()),
            None => relay.server_space(&server),
        };
        url[relay.to_string().len()..].to_owned()
    }

    #[test]
    fn a_declaration_counts_only_here_now_once_and_from_an_allowed_server() {
        let (home, stranger) = (Server::new(1), Server::new(2));
        let relay = relay_for(&home);
        let now = Instant::now();
        let declare = |server: &Server, declaration: &Declaration| {
            relay.declare(&server.sealed(declaration), CLOCK, now)
        };
        assert_eq!(relay.declare(b"{}", CLOCK, now), Err(Refusal::Invalid));
        assert_eq!(
            declare(&stranger, &stranger.declaration(CLOCK)),
            Err(Refusal::ServerNotAllowed)
        );
        let mut elsewhere = home.declaration(CLOCK);
        elsewhere.relay = "https://other.example.com/".into();
        assert_eq!(declare(&home, &elsewhere), Err(Refusal::WrongRelay));
        for issued in [CLOCK - 61_000, CLOCK + 61_000] {
            assert_eq!(
                declare(&home, &home.declaration(issued)),
                Err(Refusal::ClockSkew)
            );
        }
        assert!(matches!(
            relay.find(&path(&home, None), now),
            Found::Unknown
        ));
        assert_eq!(declare(&home, &home.declaration(CLOCK)), Ok(()));
        assert_eq!(
            declare(&home, &home.declaration(CLOCK)),
            Err(Refusal::Replayed)
        );
        assert!(matches!(
            relay.find(&path(&home, None), now),
            Found::Open(_)
        ));
    }

    #[test]
    fn a_server_that_stops_declaring_loses_its_space() {
        let home = Server::new(1);
        let relay = relay_for(&home);
        let now = Instant::now();
        let first = home.sealed(&home.declaration(CLOCK));
        relay.declare(&first, CLOCK, now).unwrap();
        relay.close_what_ended(now + LEASE - Duration::from_secs(1));
        assert!(matches!(
            relay.find(&path(&home, None), now),
            Found::Open(_)
        ));
        relay.close_what_ended(now + LEASE);
        assert!(matches!(
            relay.find(&path(&home, None), now),
            Found::Unknown
        ));
        assert!(LEASE > CLOCK_TOLERANCE);
        assert_eq!(
            relay.declare(&first, CLOCK + LEASE.as_millis() as u64, now + LEASE),
            Err(Refusal::ClockSkew)
        );
    }

    #[test]
    fn a_connected_server_keeps_its_space_without_a_new_declaration() {
        let home = Server::new(1);
        let relay = relay_for(&home);
        let now = Instant::now();
        let first = home.sealed(&home.declaration(CLOCK));
        relay.declare(&first, CLOCK, now).unwrap();
        let Found::Open(space) = relay.find(&path(&home, None), now) else {
            unreachable!("the space was declared");
        };
        space.pretend_connected(home.identity());
        let later = now + LEASE * 10;
        relay.close_what_ended(later);
        let is_open = |at| matches!(relay.find(&path(&home, None), at), Found::Open(_));
        assert!(is_open(later));
        space.close();
        relay.close_what_ended(later + LEASE);
        assert!(!is_open(later + LEASE));
    }

    #[test]
    fn a_pairing_access_ends_on_time_whatever_the_server_repeats() {
        let home = Server::new(1);
        let relay = relay_for(&home);
        let now = Instant::now();
        let secret = PairingSecret::generate().unwrap();
        let declare = |after: Duration, secret: &PairingSecret| {
            let clock = CLOCK + after.as_millis() as u64;
            let mut declaration = home.declaration(clock);
            declaration.pairing = Some(PairingAccess {
                access: secret.access(),
                remaining_ms: u64::MAX,
            });
            relay
                .declare(&home.sealed(&declaration), clock, now + after)
                .unwrap();
        };
        let is_open = |after: Duration, secret: &PairingSecret| {
            matches!(
                relay.find(&path(&home, Some(secret)), now + after),
                Found::Open(_)
            )
        };
        let last = PAIRING_LIFETIME - Duration::from_secs(1);
        declare(Duration::ZERO, &secret);
        declare(Duration::from_secs(60), &secret);
        declare(last, &secret);
        assert!(is_open(last, &secret));
        assert!(!is_open(PAIRING_LIFETIME, &secret));

        let next = PairingSecret::generate().unwrap();
        declare(PAIRING_LIFETIME, &next);
        assert!(is_open(PAIRING_LIFETIME, &next));
        assert!(matches!(
            relay.find(&path(&home, Some(&secret)), now),
            Found::Gone
        ));
    }

    #[test]
    fn a_revoked_server_loses_its_space_and_cannot_declare_again() {
        let home = Server::new(1);
        let relay = relay_for(&home);
        let now = Instant::now();
        relay
            .declare(&home.sealed(&home.declaration(CLOCK)), CLOCK, now)
            .unwrap();
        relay.allow_only(AccessList::default());
        assert!(matches!(
            relay.find(&path(&home, None), now),
            Found::Unknown
        ));
        assert_eq!(
            relay.declare(&home.sealed(&home.declaration(CLOCK + 1)), CLOCK, now),
            Err(Refusal::ServerNotAllowed)
        );
    }
}
