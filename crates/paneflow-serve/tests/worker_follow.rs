#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_api::Principal;
use paneflow_api::methods::prompt::PromptKind;
use paneflow_ipc_client::host_control::METHOD_AGENT_FOLLOW;
use paneflow_serve::event_log::{Delivery, Filter};
use paneflow_serve::layout_authority::ConnectionId;
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const NEVER: Duration = Duration::from_secs(24 * 3600);

fn next_frame(follower: &std::sync::mpsc::Receiver<Value>) -> Value {
    follower
        .recv_timeout(PATIENCE)
        .expect("the follow stream stays open")
}

#[test]
fn an_idle_worker_sends_a_keepalive_once_it_is_due() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let (header, frames) = support::lane_frames(&worker, METHOD_AGENT_FOLLOW, json!({}));
    assert_eq!(header["following"], true);
    while next_frame(&frames)["type"] != "keepalive" {}
    drop(frames);
    worker.stop();
}

#[test]
fn a_stopping_worker_wakes_its_sleeping_threads_and_ends_them_all() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open_with(
        home.path(),
        paneflow_serve::Launching {
            follow_keepalive: NEVER,
            ..Default::default()
        },
    )
    .expect("the worker takes the home");
    let connected_by = Instant::now() + PATIENCE;
    while worker.worker().snapshot_frame()["core_connected"] != true {
        assert!(Instant::now() < connected_by, "the worker follows the core");
        std::thread::sleep(Duration::from_millis(20));
    }
    worker.worker().publish_usage();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut follower =
        HostControl::connect(&endpoint, "worker-follow-test").expect("a Controller connects");
    let header = follower
        .request(METHOD_AGENT_FOLLOW, json!({}))
        .expect("agent.follow");
    assert_eq!(header["following"], true);

    let events = worker
        .worker()
        .events
        .follow(None, None, Filter::new(None, None).unwrap())
        .unwrap_or_else(|_| panic!("the log follows from now"));
    let prompts = worker.worker().prompts.follow(
        vec![PromptKind::Input],
        Principal::Window,
        ConnectionId(u64::MAX),
    );

    worker.worker().request_shutdown();
    loop {
        match events.next(PATIENCE) {
            Delivery::Event(_) => {}
            Delivery::Closed => break,
            Delivery::Quiet => panic!("the stopping worker leaves a follower of its events asleep"),
            Delivery::Overflowed => panic!("nobody floods the log"),
        }
    }
    assert_eq!(
        prompts.frames.recv_timeout(PATIENCE),
        Err(RecvTimeoutError::Disconnected),
        "the stopping worker leaves a follower of its prompts asleep"
    );
    let end = loop {
        let frame = follower
            .frame(PATIENCE)
            .expect("the stopping server ends agent.follow");
        assert_ne!(frame["type"], "keepalive", "none is due yet: {frame}");
        if frame["type"] == "end" {
            break frame;
        }
    };
    assert_eq!(end["reason"], "the worker is stopping", "{end}");
    drop(follower);

    let config = Arc::downgrade(&worker.worker().config);
    worker.stop();
    assert!(
        config.upgrade().is_none(),
        "a thread of the stopped worker still runs"
    );
}

#[test]
fn a_zero_keepalive_sends_at_most_one_keepalive_per_ten_milliseconds() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open_with(
        home.path(),
        paneflow_serve::Launching {
            follow_keepalive: Duration::ZERO,
            ..Default::default()
        },
    )
    .expect("the worker takes the home");
    let started = Instant::now();
    let (header, frames) = support::lane_frames(&worker, METHOD_AGENT_FOLLOW, json!({}));
    assert_eq!(header["following"], true);
    let mut keepalives: u128 = 0;
    while keepalives < 20 {
        if next_frame(&frames)["type"] == "keepalive" {
            keepalives += 1;
        }
    }
    let window_ms = started.elapsed().as_millis();
    assert!(
        keepalives <= window_ms / 10 + 1,
        "{keepalives} keepalives in {window_ms} ms"
    );
    drop(frames);
    worker.stop();
}
