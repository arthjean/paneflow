#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use paneflow_api::methods::facts::{AgentRow, SessionLifecycle};
use paneflow_host::SessionHost;
use paneflow_serve::Launching;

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

fn ended_row(index: usize) -> AgentRow {
    AgentRow {
        session: format!("00000000-0000-4000-8000-{index:012x}"),
        workspace: Some("00000000-0000-4000-8000-000000000001".to_string()),
        generation: 1,
        cwd: Some(format!("/home/user/projects/churn-{index}")),
        lifecycle: Some(SessionLifecycle::Exited {
            code: 0,
            signal: None,
        }),
        title: Some(format!("fixture flood {index}")),
        health: "stopped".to_string(),
        status: "idle".to_string(),
        updated_at_ms: 1_766_000_000_500_u64 + index as u64,
        ..AgentRow::default()
    }
}

#[test]
fn deciding_whether_the_session_list_changed_keeps_no_copy_of_ended_sessions() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(home.path(), &endpoint, Default::default()).unwrap();
    let server = support::install(&host, Launching::default()).unwrap();
    let worker = server.worker();
    let sessions: Vec<AgentRow> = (0..ENDED_SESSIONS).map(ended_row).collect();

    let before = LIVE.with(Cell::get);
    worker.broadcast_snapshot_if_changed(sessions.clone());
    let retained = LIVE.with(Cell::get) - before;

    assert!(
        retained < RETAINED_BUDGET_BYTES,
        "the worker kept {retained} bytes after announcing {ENDED_SESSIONS} ended sessions"
    );
    server.stop();
}
