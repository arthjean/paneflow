use std::cell::Cell;
use std::sync::LazyLock;

use paneflow_layout::IdSource;

static IDS: LazyLock<IdSource> = LazyLock::new(IdSource::default);

pub(crate) const ALIAS_FLOOR: u64 = 1 << 54;

const _: () = assert!(ALIAS_FLOOR > paneflow_serve::layout_authority::PLACEHOLDER_FLOOR);

static ALIASES: LazyLock<IdSource> = LazyLock::new(|| IdSource::starting_at(ALIAS_FLOOR));

thread_local! {
    static REQUESTED_SURFACE: Cell<Option<u64>> = const { Cell::new(None) };
    static LAUNCHING_NOW: Cell<bool> = const { Cell::new(false) };
    static AWAITING_SERVER_LAYOUT: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn source() -> IdSource {
    IDS.clone()
}

pub(crate) fn allocate() -> u64 {
    IDS.allocate()
}

pub(crate) fn allocate_alias() -> u64 {
    ALIASES.allocate()
}

pub(crate) fn is_alias(id: u64) -> bool {
    id >= ALIAS_FLOOR
}

pub(crate) fn claim(id: u64) {
    IDS.claim(id);
}

#[cfg(test)]
pub(crate) fn restart_below_the_placeholders() {
    IDS.adopt(&IdSource::default());
}

pub(crate) fn assigning_surface<R>(id: u64, build: impl FnOnce() -> R) -> R {
    claim(id);
    let previous = REQUESTED_SURFACE.with(|requested| requested.replace(Some(id)));
    let built = build();
    REQUESTED_SURFACE.with(|requested| requested.set(previous));
    built
}

pub(crate) fn launching_now<R>(build: impl FnOnce() -> R) -> R {
    let previous = LAUNCHING_NOW.with(|now| now.replace(true));
    let built = build();
    LAUNCHING_NOW.with(|now| now.set(previous));
    built
}

pub(crate) fn awaiting_server_layout<R>(build: impl FnOnce() -> R) -> R {
    let previous = AWAITING_SERVER_LAYOUT.with(|awaiting| awaiting.replace(true));
    let built = build();
    AWAITING_SERVER_LAYOUT.with(|awaiting| awaiting.set(previous));
    built
}

pub(crate) fn awaits_server_layout() -> bool {
    AWAITING_SERVER_LAYOUT.with(Cell::get)
}

pub(crate) fn awaits_server_id(surface_id: u64) -> bool {
    surface_id >= paneflow_serve::layout_authority::PLACEHOLDER_FLOOR
        && !LAUNCHING_NOW.with(Cell::get)
}

pub(crate) fn surface_id_for_new_terminal() -> u64 {
    REQUESTED_SURFACE.with(Cell::take).unwrap_or_else(allocate)
}
