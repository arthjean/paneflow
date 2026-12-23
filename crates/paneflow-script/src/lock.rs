use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value as LuaValue};

use crate::error::located;
use crate::executor::TaskId;
use crate::options::{nil_and, one};
use crate::runtime::{Shared, shared};

pub const MAX_ABANDONED: usize = 1024;
pub const BUSY: &str = "busy";

static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(1);
static NEXT_HOLD: AtomicU64 = AtomicU64::new(1);
static TABLE: Mutex<Option<Names>> = Mutex::new(None);

pub(crate) fn next_runtime() -> u64 {
    NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed)
}

struct Holder {
    hold: u64,
    runtime: u64,
    task: TaskId,
}

#[derive(Default)]
struct Names {
    held: HashMap<String, Holder>,
    abandoned: VecDeque<String>,
}

impl Names {
    fn take(&mut self, name: &str, holder: Holder) -> Option<bool> {
        if self.held.contains_key(name) {
            return None;
        }
        self.held.insert(name.to_string(), holder);
        let marked = self.abandoned.iter().position(|held| held == name);
        if let Some(at) = marked {
            self.abandoned.remove(at);
        }
        Some(marked.is_some())
    }

    fn release(&mut self, name: &str, hold: u64) -> bool {
        let ours = self.held.get(name).is_some_and(|held| held.hold == hold);
        if ours {
            self.held.remove(name);
        }
        ours
    }

    fn abandon(&mut self, runtime: u64, task: TaskId) {
        let mut left: Vec<String> = self
            .held
            .iter()
            .filter(|(_, held)| held.runtime == runtime && held.task == task)
            .map(|(name, _)| name.clone())
            .collect();
        left.sort();
        for name in left {
            self.held.remove(&name);
            if self.abandoned.len() >= MAX_ABANDONED {
                self.abandoned.pop_front();
            }
            self.abandoned.push_back(name);
        }
    }
}

fn with_names<T>(change: impl FnOnce(&mut Names) -> T) -> T {
    let mut table: MutexGuard<'_, Option<Names>> =
        TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    change(table.get_or_insert_default())
}

pub(crate) fn end_task(shared: &Shared, task: TaskId) {
    with_names(|names| names.abandon(shared.runtime_id, task));
}

struct Lock {
    name: String,
    hold: u64,
    abandoned: bool,
}

impl UserData for Lock {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("abandoned", |_, lock| Ok(lock.abandoned));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, lock, ()| {
            Ok(with_names(|names| names.release(&lock.name, lock.hold)))
        });
    }
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    paneflow.set(
        "lock",
        lua.create_function(|lua, name: LuaValue| {
            let name = match &name {
                LuaValue::String(name) if !name.as_bytes().is_empty() => name.to_string_lossy(),
                LuaValue::String(_) => {
                    return Err(located(lua, "paneflow.lock: the name is empty"));
                }
                other => {
                    return Err(located(
                        lua,
                        format!(
                            "paneflow.lock: the name must be a string, not a {}",
                            other.type_name()
                        ),
                    ));
                }
            };
            let shared = shared(lua)?;
            let Some((task, _)) = shared.executor.current() else {
                return Err(located(lua, "paneflow.lock: no script is running"));
            };
            let hold = NEXT_HOLD.fetch_add(1, Ordering::Relaxed);
            let taken = with_names(|names| {
                names.take(
                    &name,
                    Holder {
                        hold,
                        runtime: shared.runtime_id,
                        task,
                    },
                )
            });
            match taken {
                Some(abandoned) => Ok(one(LuaValue::UserData(lua.create_userdata(Lock {
                    name,
                    hold,
                    abandoned,
                })?))),
                None => nil_and(lua, BUSY),
            }
        })?,
    )
}
