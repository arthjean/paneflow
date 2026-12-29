use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use super::receipt::Report;
use super::renewal::Fate;
use super::{
    CALL_TIMEOUT, CLOSE_TIMEOUT, Far, Loss, Outbox, READ_SLICE, REMOTE_SURFACES_REVISION, Relayed,
    Relaying, Task, Typed, lock,
};
use crate::host::{CellSize, SessionAppearance};

const INPUT_CHUNK: usize = crate::protocol::DATA_CHUNK_RAW_BYTES;
const SLOWEST_CHUNK: Duration = Duration::from_secs(1);
const TERMINAL_INPUT: &str = "terminal.input";
const BUSY_RETRY: Duration = Duration::from_millis(50);

pub(super) fn start(far: &Arc<Far>) -> std::io::Result<()> {
    let far = Arc::clone(far);
    let relaying = Relaying::on(&far.machine().relays);
    std::thread::Builder::new()
        .name("paneflow-host-far-terminal".into())
        .spawn(move || {
            Relay::of(far).run();
            drop(relaying);
        })
        .map(drop)
}

pub(super) fn close(far: &Arc<Far>) {
    let closed = Arc::clone(far);
    let relaying = Relaying::on(&far.machine().relays);
    let spawned = std::thread::Builder::new()
        .name("paneflow-host-far-close".into())
        .spawn(move || {
            closed.close_there();
            drop(relaying);
        });
    if let Err(error) = spawned {
        log::warn!("paneflow-host: a remote terminal is closed after the next start: {error}");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Awaited,
    Bounded,
}

struct Relay {
    far: Arc<Far>,
    owner: Option<String>,
    owns: bool,
    size: Option<(u16, u16, CellSize)>,
    look: Option<SessionAppearance>,
    end_by: Cell<Option<Instant>>,
}

impl Far {
    pub(super) fn ask(&self, task: Task) {
        let mut outbox = lock(&self.outbox);
        if outbox.ending || outbox.exit.is_some() {
            return;
        }
        let replaced = match (outbox.tasks.back(), &task) {
            (Some(last), new) => {
                std::mem::discriminant(last) == std::mem::discriminant(new)
                    && matches!(new, Task::Size(..) | Task::Owner(_) | Task::Appearance(_))
            }
            (None, _) => false,
        };
        if replaced {
            outbox.tasks.pop_back();
        }
        outbox.tasks.push_back(task);
        self.changed.notify_all();
    }

    pub(super) fn ended(&self, code: u32) {
        let mut outbox = lock(&self.outbox);
        outbox.exit.get_or_insert(code);
        outbox.tasks.retain(|task| !matches!(task, Task::Input(_)));
        outbox.typed = 0;
        drop(outbox);
        self.changed.notify_all();
    }

    fn close_there(&self) {
        let owner = self.owner();
        let machine = self.machine();
        let was_asked_here = !self.closes_here.load(Ordering::Acquire);
        if was_asked_here && owner.is_some() && owner != machine.host_id() {
            lock(&machine.terminals).remove(&self.remote().session);
            machine.close_if_unused();
        } else if machine.end(&self.remote(), true) {
            self.clear_record();
        }
    }

    fn fate_there(&self) -> Fate {
        let mut asked_until = Instant::now() + CLOSE_TIMEOUT;
        loop {
            if lock(&self.outbox).ending || self.machine().is_over() {
                return Fate::ClosesItself;
            }
            match self.machine().fate_of(&self.remote(), self.exit_policy()) {
                Ok(Some(Fate::Kept)) if !self.is_shown() => return Fate::ClosesItself,
                Ok(Some(fate)) => return fate,
                Ok(None) if Instant::now() >= asked_until => return Fate::Kept,
                Ok(None) => {}
                Err(error) if error.code == super::ERR_HOST_UNREACHABLE => {
                    asked_until = Instant::now() + CLOSE_TIMEOUT;
                }
                Err(_) => return Fate::ClosesItself,
            }
            let _woken = self
                .changed
                .wait_timeout(lock(&self.outbox), READ_SLICE)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub(super) fn lose_input_of(&self, program: u64, mut by_the_user: bool) {
        let mut outbox = lock(&self.outbox);
        let now = Instant::now();
        let connected = self.machine().is_connected();
        let mut dropped = 0;
        let Outbox { tasks, gap, .. } = &mut *outbox;
        tasks.retain(|task| match task {
            Task::Input(typed) if typed.program == program => {
                dropped += typed.bytes.len();
                by_the_user |= typed.by_the_user;
                for report in &typed.reports {
                    gap.opens_for(report, now, connected);
                }
                false
            }
            _ => true,
        });
        outbox.typed -= dropped;
        let shown = by_the_user && !outbox.ending && outbox.exit.is_none();
        outbox.lost = Some(Loss {
            program,
            found_at: now,
            told: by_the_user,
        });
        drop(outbox);
        self.changed.notify_all();
        if shown {
            self.tell_lost_input();
        }
    }
}

impl Relay {
    fn of(far: Arc<Far>) -> Self {
        Self {
            far,
            owner: None,
            owns: false,
            size: None,
            look: None,
            end_by: Cell::new(None),
        }
    }

    fn next(&self) -> Option<Task> {
        let mut outbox = lock(&self.far.outbox);
        loop {
            if outbox.exit.is_some() && !outbox.ending {
                return None;
            }
            if let Some(task) = outbox.tasks.pop_front() {
                if let Task::Input(typed) = &task {
                    outbox.typed -= typed.bytes.len();
                    outbox.sending = true;
                    self.far.changed.notify_all();
                }
                return Some(task);
            }
            outbox = self
                .far
                .changed
                .wait(outbox)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn run(mut self) {
        while let Some(task) = self.next() {
            match task {
                Task::Input(typed) => self.type_in(typed),
                Task::Size(cols, rows, cell) => self.resize((cols, rows, cell)),
                Task::Owner(owner) => self.owned_by(owner),
                Task::Appearance(appearance) => {
                    self.look = Some(appearance);
                    self.paint();
                }
                Task::Clear { program } => {
                    self.call(
                        None,
                        "session.clear_history",
                        json!({"generation": program}),
                    );
                }
                Task::Reset { program } => {
                    self.call(None, "session.reset", json!({"generation": program}));
                }
                Task::Renewed => self.serve_the_new_one(),
                Task::End { close_remote: true } => break,
                Task::End {
                    close_remote: false,
                } => {
                    lock(&self.far.machine().terminals).remove(&self.far.remote().session);
                    return;
                }
            }
        }
        if !lock(&self.far.outbox).ending {
            let fate = self.far.fate_there();
            let mut outbox = lock(&self.far.outbox);
            if !outbox.ending {
                if fate == Fate::Kept {
                    outbox.relayed = Relayed::StaysThere;
                    return;
                }
                outbox.relayed = Relayed::Over;
                drop(outbox);
                self.far.close_here();
                self.far.record_closing();
            } else if !outbox.closes_there {
                drop(outbox);
                lock(&self.far.machine().terminals).remove(&self.far.remote().session);
                return;
            }
        }
        lock(&self.far.outbox).relayed = Relayed::Over;
        self.far.close_there();
    }

    fn time_left(&self, give_up_at: Instant) -> Option<Duration> {
        let now = Instant::now();
        let mut until = give_up_at;
        if lock(&self.far.outbox).ending {
            let end_by = self.end_by.get().unwrap_or(now + CLOSE_TIMEOUT);
            self.end_by.set(Some(end_by));
            until = until.min(end_by);
        }
        Some(until.saturating_duration_since(now)).filter(|left| !left.is_zero())
    }

    fn call(&self, client: Option<&str>, method: &str, payload: Value) -> bool {
        self.call_by(
            (Instant::now() + CALL_TIMEOUT, Duration::ZERO),
            Start::Awaited,
            client,
            method,
            payload,
        )
    }

    fn call_by(
        &self,
        (mut give_up_at, longer_to_arrive): (Instant, Duration),
        start: Start,
        client: Option<&str>,
        method: &str,
        mut payload: Value,
    ) -> bool {
        if payload["session"].is_null() {
            payload["session"] = json!(self.far.remote().session);
        }
        loop {
            let machine = self.far.machine_once_moved(give_up_at);
            let Some(left) = self.time_left(give_up_at) else {
                log::warn!("paneflow-host: {} gives up {method}", machine.label);
                return false;
            };
            let answer = match client {
                Some(client) => machine.link.call_for(client, method, payload.clone(), left),
                None => machine.link.call_sent_by(
                    method,
                    payload.clone(),
                    Instant::now() + left,
                    left + longer_to_arrive,
                ),
            };
            match answer {
                Ok(_) => return true,
                Err(error) if error.is_capacity_refusal() && machine.is_connected() => {
                    std::thread::sleep(BUSY_RETRY);
                }
                Err(error)
                    if crate::client::legacy_code(&error)
                        == crate::protocol::ERR_LAUNCH_PENDING
                        && lock(&self.far.outbox).exit.is_none() =>
                {
                    if start == Start::Awaited {
                        give_up_at = Instant::now() + CALL_TIMEOUT;
                        self.lose_late_input();
                    }
                    std::thread::sleep(BUSY_RETRY);
                }
                Err(error) => {
                    log::debug!("paneflow-host: {} on {}: {error}", method, machine.label);
                    return false;
                }
            }
        }
    }

    fn type_in(&self, typed: Typed) {
        let delivered = self.deliver(&typed);
        let mut outbox = lock(&self.far.outbox);
        outbox.sending = false;
        if delivered {
            drop(outbox);
            typed.reports.into_iter().for_each(Report::arrived);
            return;
        }
        let connected = self.far.machine().is_connected();
        for report in &typed.reports {
            outbox.gap.opens_for(report, Instant::now(), connected);
        }
        drop(outbox);
        self.far.lose_input_of(typed.program, typed.by_the_user);
    }

    fn deliver(&self, typed: &Typed) -> bool {
        if typed.bytes.len() > INPUT_CHUNK
            && let Ok(text) = std::str::from_utf8(&typed.bytes)
        {
            let whole = json!({"generation": typed.program, "parts": [{"text": text}]});
            if self.far.machine().link.supports(TERMINAL_INPUT, &whole) {
                return self.deliver_part(typed, TERMINAL_INPUT, whole);
            }
        }
        typed.bytes.chunks(INPUT_CHUNK).all(|part| {
            let data = base64::engine::general_purpose::STANDARD.encode(part);
            let part = json!({"generation": typed.program, "data": data});
            self.deliver_part(typed, "session.input", part)
        })
    }

    fn deliver_part(&self, typed: &Typed, method: &str, mut payload: Value) -> bool {
        let Some(session) = self.far.session_meant_by(typed) else {
            return false;
        };
        payload["session"] = json!(session);
        let waits_from = if self.far.machine().is_connected() {
            Instant::now()
        } else {
            typed.at
        };
        let chunks = u32::try_from(typed.bytes.len() / INPUT_CHUNK).unwrap_or(u32::MAX);
        self.call_by(
            (
                waits_from + CALL_TIMEOUT,
                SLOWEST_CHUNK.saturating_mul(chunks),
            ),
            Start::Bounded,
            None,
            method,
            payload,
        )
    }

    fn lose_late_input(&self) {
        let late = lock(&self.far.outbox)
            .tasks
            .iter()
            .find_map(|task| match task {
                Task::Input(typed) => Some((typed.program, typed.at)),
                _ => None,
            })
            .filter(|(_, at)| at.elapsed() >= CALL_TIMEOUT);
        if let Some((program, _)) = late {
            self.far.lose_input_of(program, false);
        }
    }

    fn serve_the_new_one(&mut self) {
        self.owns = false;
        if let Some(size) = self.size {
            self.resize(size);
        }
        let owner = self.owner.take();
        self.owned_by(owner);
        if !self.owns {
            self.paint();
        }
    }

    fn sized(&self) -> Value {
        self.size.map_or(Value::Null, |(cols, rows, cell)| {
            let mut size = json!({"cols": cols, "rows": rows});
            if cell.width > 0 && cell.height > 0 {
                size["cell"] = json!(cell);
            }
            size
        })
    }

    fn resize(&mut self, size: (u16, u16, CellSize)) {
        self.size = Some(size);
        let owner = self.owner.as_deref().filter(|_| self.owns);
        let method = if owner.is_some() {
            "terminal.resize"
        } else {
            "session.resize"
        };
        self.call(owner, method, self.sized());
    }

    fn paint(&self) {
        if let Some(look) = &self.look {
            let owner = self.owner.as_deref().filter(|_| self.owns);
            self.call(owner, "session.appearance", json!({"appearance": look}));
        }
    }

    fn owned_by(&mut self, owner: Option<String>) {
        if self.owner == owner {
            return;
        }
        let forwards = self.far.machine().revision >= REMOTE_SURFACES_REVISION;
        let previous = std::mem::replace(&mut self.owner, owner);
        if !forwards {
            return;
        }
        let owned = std::mem::take(&mut self.owns);
        if let Some(owner) = &self.owner {
            let mut asked = json!({"mode": "take"});
            if self.size.is_some() {
                asked["preferred_size"] = self.sized();
            }
            self.owns = self.call(Some(owner), "surface.own", asked);
            if self.owns {
                self.paint();
            }
        }
        if owned && let Some(previous) = previous {
            self.call(Some(&previous), "surface.disown", json!({}));
        }
    }
}
