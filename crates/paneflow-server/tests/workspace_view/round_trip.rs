use super::*;
use paneflow_host::data_stream::{InbandScanner, Piece, StreamRead, open_terminal};

const NOISE_TOLERANCE: f64 = 0.10;
const MAX_ATTEMPTS: usize = 5;

fn measure(name: &str, count: usize, mut sample: impl FnMut()) -> Value {
    assert!(count > 0, "missing samples for {name}");
    for _ in 0..50.min(count) {
        sample();
    }
    let mut discarded = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let mut run = || {
            let mut times = Vec::with_capacity(count);
            for _ in 0..count {
                let started = Instant::now();
                sample();
                times.push(started.elapsed().as_secs_f64() * 1_000_000.0);
            }
            times.sort_by(f64::total_cmp);
            times
        };
        let mut first = run();
        let second = run();
        let a = first[count / 2];
        let b = second[count / 2];
        let spread = (a - b).abs() / a.min(b).max(f64::EPSILON);
        if count > 1 && spread > NOISE_TOLERANCE {
            discarded.push(json!({"attempt": attempt, "first": a, "second": b, "spread": spread}));
            continue;
        }
        first.extend(second);
        first.sort_by(f64::total_cmp);
        let percentile = |p: usize| first[((first.len() - 1) * p + 50) / 100];
        return json!({
            "request":name, "requests_per_run":count, "unit":"us",
            "median":percentile(50), "p95":percentile(95), "max":first.last(),
            "runs":{"attempts":attempt,"discarded":discarded}
        });
    }
    panic!("{name}: every attempt differed by more than 10 %: {discarded:?}");
}

fn suite(count: usize) -> Value {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    let control = measure("system.ping on /api/control", count, || {
        assert_eq!(
            call(&link, "system.ping", json!({}))["pong"],
            true,
            "system.ping failed"
        );
    });

    let workspace = create_workspace(&link, "bench", Some(format!("{} echo-enter", fixture())));
    let key = key_echo(&link, workspace, count);
    let layout = layout_view(&link, &events, workspace, count);
    link.close();
    json!({
        "schema":2, "suite":"paneflow-server-bench",
        "stamp":std::env::var("PANEFLOW_BENCH_STAMP").ok(),
        "git_sha":std::env::var("PANEFLOW_BENCH_SHA").ok(),
        "git_dirty":std::env::var("PANEFLOW_BENCH_DIRTY").ok(),
        "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
        "debug_build":cfg!(debug_assertions),
        "control":control, "key_echo":key, "layout_view":layout
    })
}

fn key_echo(link: &Link, workspace: u64, count: usize) -> Value {
    let session = bound_session(link, workspace);
    let surface = first_surface(&view(link, workspace));
    let session = serde_json::from_value(json!(session)).expect("client.key needs a session");
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = call(link, "session.text", json!({"session":session,"from":0}));
        if reply["text"]
            .as_str()
            .is_some_and(|text| text.contains("READY-ENTER!"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "client.key echo fixture never became ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let endpoint = link
        .endpoint()
        .local_path()
        .expect("key echo requires a local test server");
    let mut terminal = open_terminal(endpoint, "key-echo", &session, PATIENCE)
        .expect("client.key needs a terminal stream");
    let mut scanner = InbandScanner::new(terminal.stream.nonce());
    scanner.feed(&terminal.pending);
    let mut index = 0;
    measure(
        "client.key Enter to numbered PTY echo on /api/data",
        count,
        || {
            let marker = format!("ENTER-{index}!");
            index += 1;
            let reply = call(
                link,
                "client.key",
                json!({
                    "workspace_id": workspace, "surface_id": surface,
                    "key":{"key":"enter","mods":"","consumed_mods":"","text":"","unshifted_codepoint":0,"composing":false,"action":"press"}
                }),
            );
            assert_eq!(reply["handled"], true, "client.key was not handled");
            let deadline = Instant::now() + PATIENCE;
            let mut output = Vec::new();
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "client.key missing echo {marker}");
                match terminal.stream.read(left) {
                    StreamRead::Bytes(bytes) => {
                        for piece in scanner.feed(&bytes) {
                            if let Piece::Bytes(program) = piece {
                                output.extend(program);
                            }
                        }
                        if output
                            .windows(marker.len())
                            .any(|part| part == marker.as_bytes())
                        {
                            break;
                        }
                        let keep = output.len().saturating_sub(marker.len() - 1);
                        output.drain(..keep);
                    }
                    StreamRead::Idle => {}
                    _ => panic!("client.key stream closed before echo {marker}"),
                }
            }
        },
    )
}

fn layout_view(link: &Link, events: &Receiver<LinkEvent>, workspace: u64, count: usize) -> Value {
    call(link, "workspace.attach", json!({"workspace_id":workspace}));
    let mut current = revision(link, workspace);
    measure(
        "layout.apply to workspace_view_changed and workspace.view",
        count,
        || {
            let title = format!("after-{current}");
            call(
                link,
                "layout.apply",
                json!({"ops":[{"op":"rename_workspace","workspace":workspace,"title":title}]}),
            );
            let event = next_event(events, |kind, payload| {
                kind == "workspace_view_changed"
                    && payload["workspace_id"] == workspace
                    && payload["data"]["revision"].as_u64() > Some(current)
            });
            let applied = view(link, workspace);
            assert_eq!(applied["title"], title, "layout.apply missing title");
            assert_eq!(
                applied["revision"], event["data"]["revision"],
                "layout.apply stale view"
            );
            current = applied["revision"].as_u64().unwrap();
        },
    )
}

fn write_report(path: &Path, result: &Value) -> Result<(), String> {
    for name in ["control", "key_echo", "layout_view"] {
        if !result[name]["p95"].is_number() {
            return Err(format!("missing server round trip: {name}"));
        }
    }
    let bytes = serde_json::to_vec_pretty(result).map_err(|error| error.to_string())?;
    std::fs::write(path, bytes)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[test]
#[ignore = "run with benchmarks/worker.sh on a quiet machine"]
fn server_round_trip_benchmark() {
    let path = std::env::var_os("PANEFLOW_BENCH_OUT").expect("PANEFLOW_BENCH_OUT is required");
    let result = suite(1000);
    write_report(Path::new(&path), &result).expect("write server results");
}

#[test]
fn the_server_returns_all_three_round_trips() {
    let result = suite(1);
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("server.json");
    write_report(&path, &result).unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for scenario in ["control", "key_echo", "layout_view"] {
        assert!(saved[scenario]["p95"].is_number(), "missing {scenario}");
    }
}

#[test]
fn incomplete_reports_name_the_missing_scenario_and_write_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("server.json");
    for scenario in ["control", "key_echo", "layout_view"] {
        let sample = json!({"p95":1});
        let mut result = json!({"control":sample,"key_echo":sample,"layout_view":sample});
        result.as_object_mut().unwrap().remove(scenario);
        assert!(write_report(&path, &result).unwrap_err().contains(scenario));
        assert!(!path.exists());
    }
}
