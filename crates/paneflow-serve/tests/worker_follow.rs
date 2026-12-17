#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_ipc_client::host_control::METHOD_AGENT_FOLLOW;
use serde_json::{Value, json};

const GATE_OUT: &str = "PANEFLOW_GATE_WORKER_STOP_OUT";

fn next_frame(follower: &std::sync::mpsc::Receiver<Value>) -> Value {
    follower
        .recv_timeout(Duration::from_secs(5))
        .expect("the follow stream stays open")
}

#[cfg(target_os = "linux")]
fn worker_thread_switches() -> std::collections::BTreeMap<u64, u64> {
    std::fs::read_dir("/proc/self/task")
        .expect("the task list")
        .flatten()
        .filter(|task| {
            std::fs::read_to_string(task.path().join("comm")).is_ok_and(|comm| {
                [
                    "paneflow-serve-",
                    "paneflow-host-a",
                    "paneflow-host-c",
                    "paneflow-follow",
                ]
                .iter()
                .any(|prefix| comm.starts_with(prefix))
            })
        })
        .filter_map(|task| {
            let tid = task.file_name().to_str()?.parse::<u64>().ok()?;
            let status = std::fs::read_to_string(task.path().join("status")).ok()?;
            let switches = status
                .lines()
                .filter(|line| line.contains("ctxt_switches:"))
                .filter_map(|line| line.split_whitespace().last()?.parse::<u64>().ok())
                .sum();
            Some((tid, switches))
        })
        .collect()
}

#[test]
fn an_idle_worker_sleeps_until_a_frame_or_deadline_and_ends_promptly_on_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let gate_out = std::env::var_os(GATE_OUT);
    let keepalives_awaited = if gate_out.is_some() { 4 } else { 1 };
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
    #[cfg(target_os = "linux")]
    let followed_at = Instant::now();
    #[cfg(target_os = "linux")]
    let switches_before = worker_thread_switches();
    let mut keepalives = 0;
    while keepalives < keepalives_awaited {
        if next_frame(&frames)["type"] == "keepalive" {
            keepalives += 1;
        }
    }
    #[cfg(target_os = "linux")]
    if gate_out.is_some() {
        let elapsed = followed_at.elapsed().as_secs_f64();
        let switches_after = worker_thread_switches();
        let per_thread: Vec<f64> = switches_after
            .iter()
            .map(|(tid, after)| {
                let before = switches_before.get(tid).copied().unwrap_or(0);
                (after - before) as f64 * 10.0 / elapsed
            })
            .collect();
        assert!(
            per_thread.len() >= 4,
            "the accept, core link, pump and connection threads are all counted: {per_thread:?}"
        );
        assert!(
            per_thread
                .iter()
                .all(|per_ten_seconds| *per_ten_seconds <= 10.0),
            "no idle worker thread wakes more than 10 times in 10 s, measured {per_thread:?}"
        );
    }

    let stopping = Instant::now();
    worker.worker().request_shutdown();
    let end = follower
        .frame(Duration::from_secs(5))
        .expect("the stopping server ends agent.follow");
    let ended_in = stopping.elapsed();
    assert_eq!(
        end["type"], "end",
        "a stopping worker ends its follower at once, before the next keepalive is due: {end}"
    );
    assert_eq!(end["reason"], "the worker is stopping", "{end}");
    drop(follower);

    let drain_deadline = paneflow_serve::DRAIN_WAIT.saturating_sub(Duration::from_secs(1));
    let (stopped, stopped_signal) = std::sync::mpsc::channel();
    let stopping = Instant::now();
    let stopper = std::thread::spawn(move || {
        worker.stop();
        let _ = stopped.send(stopping.elapsed());
    });
    let stopped_in = stopped_signal
        .recv_timeout(drain_deadline)
        .unwrap_or_else(|_| {
            panic!(
                "a stopping worker joins its threads without waiting out its {:?} drain",
                paneflow_serve::DRAIN_WAIT
            )
        });
    stopper.join().expect("the stopping thread finishes");
    eprintln!(
        "worker follow: the end frame came {ended_in:?} after shutdown, stop took {stopped_in:?}"
    );
    if let Some(out) = gate_out {
        std::fs::write(
            out,
            serde_json::to_vec_pretty(&json!({
                "end_ms": ended_in.as_secs_f64() * 1000.0,
                "stop_ms": stopped_in.as_secs_f64() * 1000.0,
            }))
            .unwrap(),
        )
        .unwrap();
    }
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
