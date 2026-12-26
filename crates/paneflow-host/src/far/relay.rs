use std::cell::Cell;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use super::{CALL_TIMEOUT, CLOSE_TIMEOUT, Far, REMOTE_SURFACES_REVISION, Relaying, Task, lock};
use crate::host::{CellSize, SessionAppearance};

const TYPED_AT_ONCE: usize = 32 * 1024;
const BUSY_RETRY: Duration = Duration::from_millis(50);

pub(super) fn start(far: &Arc<Far>) -> std::io::Result<()> {
    let far = Arc::clone(far);
    let relaying = Relaying::on(&far.machine.relays);
    std::thread::Builder::new()
        .name("paneflow-host-far-terminal".into())
        .spawn(move || {
            Relay::of(far).run();
            drop(relaying);
        })
        .map(drop)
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
        lock(&self.outbox).exit.get_or_insert(code);
        self.changed.notify_all();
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
                    outbox.typed -= typed.len();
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
                Task::Input(typed) => self.type_in(&typed),
                Task::Size(cols, rows, cell) => self.resize((cols, rows, cell)),
                Task::Owner(owner) => self.owned_by(owner),
                Task::Appearance(appearance) => {
                    self.look = Some(appearance);
                    self.paint();
                }
                Task::Clear => self.tell("session.clear_history", json!({})),
                Task::Reset => self.tell("session.reset", json!({})),
                Task::End { close_remote: true } => break,
                Task::End {
                    close_remote: false,
                } => {
                    lock(&self.far.machine.terminals).remove(&self.far.remote.session);
                    return;
                }
            }
        }
        if !lock(&self.far.outbox).ending {
            self.far.record_closing();
        }
        if self.far.machine.end(&self.far.remote, true) {
            self.far.clear_record();
        }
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

    fn call(&self, client: Option<&str>, method: &str, mut payload: Value) -> bool {
        let machine = &self.far.machine;
        payload["session"] = json!(self.far.remote.session);
        let give_up_at = Instant::now() + CALL_TIMEOUT;
        loop {
            let Some(left) = self.time_left(give_up_at) else {
                log::warn!("paneflow-host: {} gives up {method}", machine.label);
                return false;
            };
            let answer = match client {
                Some(client) => machine.link.call_for(client, method, payload.clone(), left),
                None => machine.link.call(method, payload.clone(), left),
            };
            match answer {
                Ok(_) => return true,
                Err(error) if error.is_capacity_refusal() && machine.is_connected() => {
                    std::thread::sleep(BUSY_RETRY);
                }
                Err(error) => {
                    log::debug!("paneflow-host: {} on {}: {error}", method, machine.label);
                    return false;
                }
            }
        }
    }

    fn tell(&self, method: &str, payload: Value) {
        self.call(None, method, payload);
    }

    fn type_in(&self, typed: &[u8]) {
        for part in typed.chunks(TYPED_AT_ONCE) {
            let data = base64::engine::general_purpose::STANDARD.encode(part);
            self.tell("session.input", json!({"data": data}));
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
        let forwards = self.far.machine.revision >= REMOTE_SURFACES_REVISION;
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
