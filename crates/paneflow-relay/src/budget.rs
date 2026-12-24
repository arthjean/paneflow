use crate::locked;
use bytes::Bytes;
use paneflow_relay_protocol::Identity;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const PER_DEVICE: usize = 512 * 1024;
const PER_SERVER: usize = 4 * 1024 * 1024;
const PER_SPACE: usize = 64 * 1024 * 1024;
const IN_TOTAL: usize = 512 * 1024 * 1024;
const PER_MESSAGE: usize = 256;
const SENDING_PER_SPACE: usize = 32 * 1024 * 1024;
const SENDING_IN_TOTAL: usize = 256 * 1024 * 1024;
const KEPT_BY_THE_SYSTEM: usize = 64 * 1024;

#[derive(Debug)]
struct Account {
    limit: usize,
    held: AtomicUsize,
}

impl Account {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            held: AtomicUsize::new(0),
        })
    }

    fn take(&self, bytes: usize) -> bool {
        self.held
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |held| {
                held.checked_add(bytes).filter(|held| *held <= self.limit)
            })
            .is_ok()
    }
}

#[derive(Debug)]
pub(crate) struct Share {
    account: Arc<Account>,
    bytes: usize,
}

impl Share {
    fn of(account: &Arc<Account>, bytes: usize) -> Option<Self> {
        account.take(bytes).then(|| Self {
            account: account.clone(),
            bytes,
        })
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.account.held.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Waiting {
    message: Box<[u8]>,
    _shares: [Share; 3],
}

impl AsRef<[u8]> for Waiting {
    fn as_ref(&self) -> &[u8] {
        &self.message
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TotalBudget {
    waiting: Arc<Account>,
    sending: Arc<Account>,
}

impl TotalBudget {
    pub(crate) fn new() -> Self {
        Self {
            waiting: Account::new(IN_TOTAL),
            sending: Account::new(SENDING_IN_TOTAL),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Budget {
    total: TotalBudget,
    space: Arc<Account>,
    sending: Arc<Account>,
    receivers: Mutex<HashMap<Identity, Arc<Account>>>,
}

impl Budget {
    pub(crate) fn new(total: TotalBudget) -> Arc<Self> {
        Arc::new(Self {
            total,
            space: Account::new(PER_SPACE),
            sending: Account::new(SENDING_PER_SPACE),
            receivers: Mutex::default(),
        })
    }

    pub(crate) fn open(&self, receiver: Identity, is_server: bool) {
        let limit = if is_server { PER_SERVER } else { PER_DEVICE };
        locked(&self.receivers)
            .entry(receiver)
            .or_insert_with(|| Account::new(limit));
    }

    pub(crate) fn close(&self, receiver: &Identity) {
        locked(&self.receivers).remove(receiver);
    }

    pub(crate) fn send(&self, message: &[u8]) -> Option<[Share; 2]> {
        let bytes = message.len() + KEPT_BY_THE_SYSTEM;
        Some([
            Share::of(&self.sending, bytes)?,
            Share::of(&self.total.sending, bytes)?,
        ])
    }

    pub(crate) fn hold(&self, receiver: &[u8; 32], message: &[u8]) -> Option<Bytes> {
        let account = locked(&self.receivers)
            .get(&Identity::new(*receiver))
            .cloned()?;
        let bytes = message.len() + PER_MESSAGE;
        let shares = [
            Share::of(&account, bytes)?,
            Share::of(&self.space, bytes)?,
            Share::of(&self.total.waiting, bytes)?,
        ];
        Some(Bytes::from_owner(Waiting {
            message: message.into(),
            _shares: shares,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &[u8] = &[1; 60 * 1024];

    fn fill(budget: &Budget, receiver: u8) -> Vec<Bytes> {
        budget.open(Identity::new([receiver; 32]), false);
        std::iter::from_fn(|| budget.hold(&[receiver; 32], MESSAGE)).collect()
    }

    fn bytes(held: &[Vec<Bytes>]) -> usize {
        held.iter().flatten().map(Bytes::len).sum()
    }

    #[test]
    fn a_receiver_that_does_not_read_fills_its_own_share_only() {
        let budget = Budget::new(TotalBudget::new());
        let stalled = fill(&budget, 1);
        assert!(!stalled.is_empty() && bytes(std::slice::from_ref(&stalled)) <= 1024 * 1024);
        let other = fill(&budget, 2);
        assert_eq!(other.len(), stalled.len());
        drop(stalled);
        assert_eq!(fill(&budget, 1).len(), other.len());
        assert!(budget.hold(&[3; 32], MESSAGE).is_none());
    }

    #[test]
    fn messages_being_sent_count_apart_from_those_that_wait() {
        let total = TotalBudget::new();
        let spaces: Vec<_> = (0..12).map(|_| Budget::new(total.clone())).collect();
        let send =
            |space: &Budget| -> Vec<_> { std::iter::from_fn(|| space.send(MESSAGE)).collect() };
        let first = send(&spaces[0]);
        assert!((100..600).contains(&first.len()), "{}", first.len());
        let rest: Vec<_> = spaces[1..].iter().map(|space| send(space)).collect();
        let all = first.len() + rest.iter().map(Vec::len).sum::<usize>();
        assert!(all < 2500, "{all}");
        assert!(!fill(&spaces[0], 1).is_empty());
        drop((first, rest));
        assert!(spaces[0].send(MESSAGE).is_some());
    }

    #[test]
    fn a_space_and_the_whole_relay_stay_within_their_limits() {
        let total = TotalBudget::new();
        let spaces: Vec<_> = (0..12).map(|_| Budget::new(total.clone())).collect();
        let held: Vec<Vec<Vec<Bytes>>> = spaces
            .iter()
            .map(|space| (0..200).map(|receiver| fill(space, receiver)).collect())
            .collect();
        assert!(held.iter().all(|space| bytes(space) <= PER_SPACE));
        assert!(bytes(&held[0]) > PER_SPACE / 2);
        let all: usize = held.iter().map(|space| bytes(space)).sum();
        assert!(all > IN_TOTAL / 2 && all <= IN_TOTAL, "{all}");
        drop(held);
        assert!(!fill(&spaces[11], 1).is_empty());
    }
}
