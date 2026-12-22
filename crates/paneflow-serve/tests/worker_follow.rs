#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_ipc_client::host_control::METHOD_AGENT_FOLLOW;
use serde_json::{Value, json};

fn next_frame(follower: &std::sync::mpsc::Receiver<Value>) -> Value {
    follower
        .recv_timeout(Duration::from_secs(5))
        .expect("the follow stream stays open")
}

#[test]
fn an_idle_worker_sleeps_until_a_frame_or_deadline_and_ends_promptly_on_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let connected_by = Instant::now() + Duration::from_secs(5);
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

    let (probe, frames) = support::lane_frames(&worker, METHOD_AGENT_FOLLOW, json!({}));
    assert_eq!(probe["following"], true);
    while next_frame(&frames)["type"] != "keepalive" {}

    worker.worker().request_shutdown();
    let end = follower
        .frame(Duration::from_secs(5))
        .expect("the stopping server ends agent.follow");
    assert_eq!(
        end["type"], "end",
        "a stopping worker ends its follower at once, before the next keepalive is due: {end}"
    );
    assert_eq!(end["reason"], "the worker is stopping", "{end}");
    drop(follower);

    let drain_deadline = paneflow_serve::DRAIN_WAIT.saturating_sub(Duration::from_secs(1));
    let (stopped, stopped_signal) = std::sync::mpsc::channel();
    let stopper = std::thread::spawn(move || {
        worker.stop();
        let _ = stopped.send(());
    });
    stopped_signal
        .recv_timeout(drain_deadline)
        .unwrap_or_else(|_| {
            panic!(
                "a stopping worker joins its threads without waiting out its {:?} drain",
                paneflow_serve::DRAIN_WAIT
            )
        });
    stopper.join().expect("the stopping thread finishes");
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
