use crate::locked;
use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const KEPT_FOR_THE_TRUSTED: usize = 8;
const TRUST: Duration = Duration::from_secs(600);

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) at_once: usize,
    pub(crate) at_once_per_source: usize,
    pub(crate) burst_per_source: u32,
    pub(crate) pace_per_source: Duration,
    pub(crate) sources: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    V4([u8; 4]),
    V6([u8; 8]),
}

impl From<IpAddr> for Source {
    fn from(address: IpAddr) -> Self {
        match address.to_canonical() {
            IpAddr::V4(address) => Self::V4(address.octets()),
            IpAddr::V6(address) => {
                let [a, b, c, d, e, f, g, h, ..] = address.octets();
                Self::V6([a, b, c, d, e, f, g, h])
            }
        }
    }
}

struct Place {
    number: u64,
    evicted: CancellationToken,
}

struct Visitor {
    places: VecDeque<Place>,
    paid_until: Instant,
    trusted_until: Option<Instant>,
}

impl Visitor {
    fn is_trusted(&self, now: Instant) -> bool {
        self.trusted_until.is_some_and(|until| until > now)
    }

    fn may_lose_a_place(&self, now: Instant) -> bool {
        let kept = if self.is_trusted(now) {
            KEPT_FOR_THE_TRUSTED
        } else {
            0
        };
        self.places.len() > kept
    }
}

#[derive(Default)]
struct Visitors {
    present: usize,
    last_number: u64,
    by_source: HashMap<Source, Visitor>,
}

pub(crate) struct Admission {
    limits: Limits,
    visitors: Mutex<Visitors>,
}

pub(crate) struct Permit {
    admission: Arc<Admission>,
    source: Source,
    number: u64,
    evicted: CancellationToken,
}

impl Admission {
    pub(crate) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            visitors: Mutex::default(),
        })
    }

    pub(crate) fn admit(self: &Arc<Self>, address: IpAddr, now: Instant) -> Option<Permit> {
        let source = Source::from(address);
        let limits = &self.limits;
        let mut visitors = locked(&self.visitors);
        if !visitors.by_source.contains_key(&source) {
            visitors.forget_one(limits.sources, now)?;
        }
        let visitor = visitors.by_source.entry(source).or_insert(Visitor {
            places: VecDeque::new(),
            paid_until: now,
            trusted_until: None,
        });
        let paid_until = visitor.paid_until.max(now) + limits.pace_per_source;
        if paid_until - now > limits.pace_per_source * limits.burst_per_source {
            return None;
        }
        visitor.paid_until = paid_until;
        if visitor.places.len() >= limits.at_once_per_source {
            visitors.evict_from(&source);
        } else if visitors.present >= limits.at_once {
            let crowded = visitors.most_crowded(now)?;
            visitors.evict_from(&crowded);
        }
        visitors.last_number += 1;
        visitors.present += 1;
        let number = visitors.last_number;
        let evicted = CancellationToken::new();
        visitors
            .by_source
            .get_mut(&source)?
            .places
            .push_back(Place {
                number,
                evicted: evicted.clone(),
            });
        Some(Permit {
            admission: self.clone(),
            source,
            number,
            evicted,
        })
    }
}

impl Visitors {
    fn forget_one(&mut self, capacity: usize, now: Instant) -> Option<()> {
        if self.by_source.len() < capacity {
            return Some(());
        }
        self.by_source.retain(|_, visitor| {
            !visitor.places.is_empty() || visitor.paid_until > now || visitor.is_trusted(now)
        });
        if self.by_source.len() < capacity {
            return Some(());
        }
        let least_missed = self
            .by_source
            .iter()
            .filter(|(_, visitor)| visitor.places.is_empty())
            .min_by_key(|(_, visitor)| (visitor.trusted_until, visitor.paid_until))
            .map(|(source, _)| *source)?;
        self.by_source.remove(&least_missed);
        Some(())
    }

    fn most_crowded(&self, now: Instant) -> Option<Source> {
        self.by_source
            .iter()
            .filter(|(_, visitor)| !visitor.places.is_empty())
            .max_by_key(|(_, visitor)| {
                let oldest = visitor.places.front().map(|place| Reverse(place.number));
                (visitor.may_lose_a_place(now), visitor.places.len(), oldest)
            })
            .map(|(source, _)| *source)
    }

    fn evict_from(&mut self, source: &Source) {
        let oldest = self
            .by_source
            .get_mut(source)
            .and_then(|visitor| visitor.places.pop_front());
        if let Some(place) = oldest {
            place.evicted.cancel();
            self.present -= 1;
        }
    }
}

impl Permit {
    pub(crate) fn evicted(&self) -> CancellationToken {
        self.evicted.clone()
    }

    pub(crate) fn vouch(&self, now: Instant) {
        if let Some(visitor) = locked(&self.admission.visitors)
            .by_source
            .get_mut(&self.source)
        {
            visitor.trusted_until = Some(now + TRUST);
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut visitors = locked(&self.admission.visitors);
        let left = visitors
            .by_source
            .get_mut(&self.source)
            .and_then(|visitor| {
                let place = visitor
                    .places
                    .iter()
                    .position(|place| place.number == self.number)?;
                visitor.places.remove(place)
            });
        if left.is_some() {
            visitors.present -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        at_once: 5,
        at_once_per_source: 3,
        burst_per_source: 4,
        pace_per_source: Duration::from_secs(1),
        sources: 3,
    };

    fn v4(last: u8) -> IpAddr {
        [192, 0, 2, last].into()
    }

    fn held(permits: &[Permit]) -> usize {
        permits
            .iter()
            .filter(|permit| !permit.evicted.is_cancelled())
            .count()
    }

    #[test]
    fn a_newcomer_takes_the_place_of_the_most_crowded_address() {
        let admission = Admission::new(LIMITS);
        let now = Instant::now();
        let take = |address| -> Vec<Permit> {
            (0..4)
                .filter_map(|_| admission.admit(address, now))
                .collect()
        };
        let first = take(v4(1));
        assert_eq!((first.len(), held(&first)), (4, 3));
        assert!(first[0].evicted.is_cancelled());
        let second = [
            admission.admit(v4(2), now).unwrap(),
            admission.admit(v4(2), now).unwrap(),
        ];
        let third = [admission.admit(v4(3), now).unwrap()];
        assert_eq!((held(&first), held(&second), held(&third)), (2, 2, 1));
        assert_eq!(locked(&admission.visitors).present, LIMITS.at_once);
        drop((first, second, third));
        assert_eq!(locked(&admission.visitors).present, 0);
    }

    #[test]
    fn an_address_that_proved_itself_keeps_its_place_in_a_crowd() {
        let limits = Limits {
            sources: 100,
            ..LIMITS
        };
        let admission = Admission::new(limits);
        let now = Instant::now();
        let server = admission.admit(v4(200), now).unwrap();
        server.vouch(now);
        let crowd: Vec<Permit> = (0..50)
            .filter_map(|n| admission.admit(v4(n), now))
            .collect();
        assert_eq!((crowd.len(), held(&crowd)), (50, 4));
        assert!(!server.evicted.is_cancelled());
        drop(server);
        assert!(admission.admit(v4(200), now).is_some());
    }

    #[test]
    fn an_address_that_comes_back_too_often_waits_and_the_others_do_not() {
        let admission = Admission::new(LIMITS);
        let now = Instant::now();
        let visits = |address, at| {
            (0..10)
                .filter(|_| admission.admit(address, at).is_some())
                .count()
        };
        assert_eq!(visits(v4(1), now), 4);
        assert_eq!(visits(v4(2), now), 4);
        assert_eq!(visits(v4(1), now + Duration::from_secs(2)), 2);
        assert_eq!(visits(v4(1), now + Duration::from_secs(60)), 4);
    }

    #[test]
    fn addresses_of_one_ipv6_network_share_their_places() {
        let admission = Admission::new(LIMITS);
        let now = Instant::now();
        let address =
            |network: u16, host: u16| IpAddr::from([0x2001, 0xdb8, 0, network, 0, 0, 0, host]);
        let permits: Vec<_> = (0..4)
            .filter_map(|host| admission.admit(address(1, host), now))
            .collect();
        assert_eq!(held(&permits), 3);
        assert!(admission.admit(address(2, 0), now).is_some());
    }

    #[test]
    fn the_memory_of_past_visitors_stays_bounded_and_never_locks_a_new_one_out() {
        let admission = Admission::new(LIMITS);
        let now = Instant::now();
        for last in 0..200 {
            assert!(admission.admit(v4(last), now).is_some(), "{last}");
            assert!(locked(&admission.visitors).by_source.len() <= LIMITS.sources);
        }
    }
}
