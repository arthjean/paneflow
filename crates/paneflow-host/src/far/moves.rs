use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::hosts::{Host, PAIRED_PREFIX};

use super::FarError;
use super::{
    Far, FarBlock, Machine, Machines, READ_SLICE, RECONNECT_CEILING, RECONNECT_FIRST, Relayed,
    Task, lock,
};
use crate::ssh::Questions;

pub(super) struct Moving {
    endpoints: Vec<String>,
    questions: Questions,
    wait: Duration,
    tried_at: Option<Instant>,
    next_try: Option<Instant>,
    to: Option<Arc<Machine>>,
}

impl Moving {
    fn towards(record: &Host) -> Self {
        Self {
            endpoints: record.endpoints.clone(),
            questions: Questions::unattended(),
            wait: RECONNECT_FIRST,
            tried_at: None,
            next_try: None,
            to: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Connection {
    machine: Weak<Machine>,
    number: u64,
}

impl Connection {
    pub(super) fn of(machine: &Arc<Machine>) -> Self {
        Self {
            machine: Arc::downgrade(machine),
            number: machine.link.connections(),
        }
    }

    pub(super) fn is_to_the_machine_of(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.machine, &other.machine)
    }
}

impl PartialEq for Connection {
    fn eq(&self, other: &Self) -> bool {
        self.is_to_the_machine_of(other) && self.number == other.number
    }
}

impl Machine {
    pub(super) fn is_moving(&self) -> bool {
        lock(&self.moving).is_some()
    }

    pub(super) fn is_over(&self) -> bool {
        self.link.is_closed() && !self.is_moving()
    }

    fn successor(&self) -> Option<Arc<Self>> {
        lock(&self.moving).as_ref()?.to.clone()
    }

    pub(super) fn stops_moving(&self) {
        lock(&self.moving).take_if(|moving| moving.to.is_none());
    }

    pub(super) fn questions(&self) -> Questions {
        lock(&self.moving)
            .as_ref()
            .map_or_else(|| self.questions.clone(), |moving| moving.questions.clone())
    }

    pub(super) fn questions_of(&self, record: &Host) -> Option<Questions> {
        let mut moving = lock(&self.moving);
        let moving = moving.as_mut()?;
        if moving.endpoints != record.endpoints {
            *moving = Moving::towards(record);
        }
        Some(moving.questions.clone())
    }

    pub(super) fn next_reconnect(&self) -> Option<Instant> {
        match &*lock(&self.moving) {
            Some(moving) => moving.next_try,
            None => self.link.next_reconnect(),
        }
    }

    pub(super) fn reconnect_soon(&self) {
        self.link.retry_within(RECONNECT_FIRST);
        let tried = lock(&self.moving).as_mut().and_then(|moving| {
            moving
                .tried_at
                .take_if(|tried| tried.elapsed() >= RECONNECT_FIRST)
        });
        if tried.is_some() {
            self.settling.ask();
        }
    }

    pub(super) fn waits_before_the_next_try(&self) -> Duration {
        let mut moving = lock(&self.moving);
        let Some(moving) = moving.as_mut() else {
            return RECONNECT_FIRST;
        };
        let wait = moving.wait;
        let now = Instant::now();
        moving.tried_at = Some(now);
        moving.next_try = Some(now + wait);
        moving.wait = wait.saturating_mul(2).min(RECONNECT_CEILING);
        wait
    }

    pub(super) fn record_with_another_address(&self) -> Option<Host> {
        let record = self.serving_host()?.known_server(&self.record).ok()?;
        let is_elsewhere = self.is_moving()
            || !(record.id.starts_with(PAIRED_PREFIX) || record.endpoints.contains(&self.address));
        is_elsewhere.then_some(record)
    }

    pub(super) fn moves_to(self: &Arc<Self>, record: &Host) -> bool {
        let Some(host) = self.serving_host() else {
            return false;
        };
        if !self.is_moving() {
            *lock(&self.moving) = Some(Moving::towards(record));
            lock(&host.machines().left_for_another_address)
                .insert(self.record.clone(), Arc::downgrade(self));
            self.link.close();
            self.link.endpoint().hang_up();
            self.surface_clients.hang_up();
            host.machines().forget_who_answers(&self.record);
            for terminal in self.shown_terminals() {
                terminal.wake();
            }
        }
        let reached = host.machines().reach(record, host.home());
        if let Err(error) = &reached {
            log::debug!(
                "paneflow-host: the new address does not answer: {}",
                error.message
            );
        }
        reached.is_ok()
    }

    pub(super) fn hands_its_panes_to(&self, next: &Arc<Self>) {
        match lock(&self.moving).as_mut() {
            Some(moving) => moving.to = Some(Arc::clone(next)),
            None => return,
        }
        *lock(&next.workspace) = lock(&self.workspace).clone();
        let terminals = std::mem::take(&mut *lock(&self.terminals));
        for (session, held) in terminals {
            if let Some(terminal) = held.upgrade() {
                terminal.is_looked_for_on(next);
                lock(&next.terminals).insert(session, held);
                lock(&terminal.outbox).gap.link_is_back(Instant::now());
                terminal.ask(Task::Renewed);
                terminal.wake();
            }
        }
        let blocks = std::mem::take(&mut *lock(&self.blocks));
        for held in blocks {
            if let Some(block) = held.upgrade() {
                next.live_blocks.fetch_add(1, Ordering::AcqRel);
                *lock(&block.machine) = Arc::clone(next);
                self.live_blocks.fetch_sub(1, Ordering::AcqRel);
                lock(&next.blocks).push(held);
            }
        }
    }
}

impl Machines {
    pub(super) fn panes_are_moving(&self, record: &str) -> bool {
        let left = lock(&self.left_for_another_address)
            .get(record)
            .and_then(Weak::upgrade);
        left.is_some_and(|machine| machine.is_moving() && !machine.holds_nothing())
    }
}

impl FarBlock {
    pub(super) fn machine(&self) -> Arc<Machine> {
        Arc::clone(&lock(&self.machine))
    }

    pub(super) fn is_held_by_its_machine(self: &Arc<Self>) {
        let mut has_moved = false;
        loop {
            let machine = self.machine();
            let mut blocks = lock(&machine.blocks);
            if let Some(next) = machine.successor() {
                *lock(&self.machine) = next;
                has_moved = true;
                continue;
            }
            machine.live_blocks.fetch_add(1, Ordering::AcqRel);
            blocks.push(Arc::downgrade(self));
            if has_moved {
                machine.unsettle();
            }
            return;
        }
    }
}

impl Far {
    pub(super) fn machine(&self) -> Arc<Machine> {
        Arc::clone(&lock(&self.machine))
    }

    pub(super) fn is_held_by_its_machine(self: &Arc<Self>, session: &str) -> Result<(), FarError> {
        loop {
            let machine = self.machine();
            let mut attached = lock(&machine.terminals);
            if let Some(next) = machine.successor() {
                self.is_looked_for_on(&next);
                continue;
            }
            let slot = attached.entry(session.to_owned()).or_default();
            if slot
                .upgrade()
                .is_some_and(|shown| lock(&shown.outbox).relayed == Relayed::Running)
            {
                return Err(FarError::invalid(
                    "the remote terminal is already attached here",
                ));
            }
            *slot = Arc::downgrade(self);
            return Ok(());
        }
    }

    fn is_looked_for_on(&self, next: &Arc<Machine>) {
        let mut machine = lock(&self.machine);
        self.is_found.store(false, Ordering::Release);
        *machine = Arc::clone(next);
    }

    pub(super) fn is_found_on(&self, found: &Machine) {
        let machine = lock(&self.machine);
        if std::ptr::eq(Arc::as_ptr(&machine), found) {
            self.runs_on(found);
            self.is_found.store(true, Ordering::Release);
        }
    }

    pub(super) fn machine_that_shows_it(&self) -> Result<Arc<Machine>, FarError> {
        let machine = self.machine();
        if self.is_found.load(Ordering::Acquire) {
            return Ok(machine);
        }
        Err(FarError::unreachable(format!(
            "{} is not connected",
            machine.label
        )))
    }

    pub(super) fn machine_once_moved(&self, until: Instant) -> Arc<Machine> {
        let mut outbox = lock(&self.outbox);
        loop {
            let machine = self.machine();
            if !machine.is_moving() || outbox.ending || Instant::now() >= until {
                return machine;
            }
            outbox = self
                .changed
                .wait_timeout(outbox, READ_SLICE)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}
