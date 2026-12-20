#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use paneflow_host::SessionHost;
use paneflow_serve::Launching;
use serde_json::{Value, json};

struct LiveBytes;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for LiveBytes {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.with(|live| live.set(live.get() + layout.size() as isize));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.with(|live| live.set(live.get() - layout.size() as isize));
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static LIVE_BYTES: LiveBytes = LiveBytes;

const ENDED_SESSIONS: usize = 2_000;
const RETAINED_BUDGET_BYTES: isize = 16 * 1024;

fn ended_row(index: usize) -> Value {
    json!({
        "session": format!("00000000-0000-4000-8000-{index:012x}"),
        "workspace": "00000000-0000-4000-8000-000000000001",
        "generation": 1,
        "cwd": format!("/home/user/projects/churn-{index}"),
        "lifecycle": {"state": "exited", "code": 0},
        "live": false,
        "name": null,
        "title": format!("fixture flood {index}"),
        "agent": null,
        "status": "ended",
        "final_output": {"offset": 65_536, "complete": true, "text_bytes": 2_048, "text_available": true},
        "created_at_ms": 1_766_000_000_000_u64 + index as u64,
        "updated_at_ms": 1_766_000_000_500_u64 + index as u64,
    })
}

#[test]
fn deciding_whether_the_session_list_changed_keeps_no_copy_of_ended_sessions() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, Default::default()).unwrap();
    let server = support::install(&host, Launching::default()).unwrap();
    let worker = server.worker();
    let sessions: Vec<Value> = (0..ENDED_SESSIONS).map(ended_row).collect();

    let before = LIVE.with(Cell::get);
    worker.broadcast_snapshot_if_changed(sessions.clone());
    let retained = LIVE.with(Cell::get) - before;

    assert!(
        retained < RETAINED_BUDGET_BYTES,
        "the worker kept {retained} bytes after announcing {ENDED_SESSIONS} ended sessions"
    );
    server.stop();
}
