use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_serve::surface_types::Outage;

use super::*;

#[derive(Clone)]
struct Balky {
    counter: Counter,
    failures: Arc<AtomicU32>,
    starts: Arc<AtomicU32>,
    gate: Arc<Gate>,
}

impl Balky {
    fn failing(counter: &Counter, failures: u32) -> Self {
        let balky = Self {
            counter: counter.clone(),
            failures: Arc::new(AtomicU32::new(failures)),
            starts: Arc::default(),
            gate: Arc::default(),
        };
        balky.gate.open();
        balky
    }

    fn held(counter: &Counter) -> Self {
        Self {
            gate: Arc::default(),
            ..Self::failing(counter, 0)
        }
    }
}

impl SurfaceDriver for Balky {
    fn describe(&self) -> SurfaceType {
        self.counter.describe()
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        self.gate.wait();
        self.starts.fetch_add(1, Ordering::AcqRel);
        let left = self
            .failures
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            });
        match left {
            Ok(_) => Err(ServeError::internal("the counter is broken")),
            Err(_) => self.counter.start(starting),
        }
    }
}

pub(super) struct Placed {
    pub(super) workspace: u64,
    pub(super) pane: Value,
    pub(super) surface: u64,
}

pub(super) fn place(bench: &Bench, client: &mut Client) -> Placed {
    let (workspace, terminal) = bench.workspace(client);
    let made = ok(
        client,
        "surface.create",
        json!({"variant": "counter", "options": {"from": 4}, "surface_id": terminal,
            "direction": "vertical"}),
    );
    Placed {
        workspace,
        pane: made["pane_id"].clone(),
        surface: made["surface_id"].as_u64().unwrap(),
    }
}

pub(super) fn worker(bench: &Bench) -> &Arc<paneflow_serve::server::Worker> {
    bench.server.as_ref().unwrap().worker()
}

pub(super) fn crashed() -> Outage {
    Outage {
        reason: "crashed".into(),
        message: "The counter stopped.".into(),
        retry_at: Some(UNIX_EPOCH + Duration::from_secs(4_102_444_800)),
    }
}

fn crashed_as_read() -> Value {
    json!({"state": "unavailable", "reason": "crashed", "message": "The counter stopped.",
        "retry_at": "2100-01-01T00:00:00Z"})
}

fn seen_in_the_view(client: &mut Client, placed: &Placed) -> (Value, Value) {
    let view = ok(
        client,
        "workspace.view",
        json!({"workspace_id": placed.workspace}),
    );
    let pane = view["tabs"][0]["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["surface"]["surface_id"] == placed.surface)
        .expect("the surface keeps its place")
        .clone();
    assert_eq!(pane["pane_id"], placed.pane);
    (
        pane["surface"]["availability"].clone(),
        view["revision"].clone(),
    )
}

pub(super) fn told(events: &mut Client, surface: u64) -> Value {
    next(events, |event| {
        about(event, "surface.availability_changed", surface)
    })["data"]
        .clone()
}

pub(super) fn add(surface: u64) -> Value {
    json!({"surface_id": surface, "method": "add", "args": {"by": 1}})
}

#[test]
fn a_type_that_leaves_and_returns_keeps_its_pane_and_gives_its_reason_and_next_try() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let placed = place(&bench, &mut client);
    let surface = placed.surface;
    let (available, before) = seen_in_the_view(&mut client, &placed);
    assert_eq!(available, Value::Null);
    ok(&mut events, "events.follow", json!({}));
    worker(&bench)
        .withdraw_surface_type("counter", crashed())
        .unwrap();

    assert_eq!(
        told(&mut events, surface),
        json!({"availability": crashed_as_read()})
    );
    bench.counter.has_stopped(&[surface]);
    let (seen, after) = seen_in_the_view(&mut client, &placed);
    assert_eq!(seen, crashed_as_read());
    assert!(after.as_u64() > before.as_u64());
    let shown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    assert_eq!(shown["surface"]["availability"], crashed_as_read());
    assert_eq!(shown["surface"]["live"], false);
    let listed = ok(&mut client, "surface_type.list", json!({}));
    assert_eq!(
        described(&listed, "counter")["availability"],
        crashed_as_read()
    );
    let actions = ok(
        &mut client,
        "surface.actions",
        json!({"surface_id": surface}),
    );
    assert_eq!(
        actions["actions"][0]["disabled_reason"],
        "The counter stopped."
    );
    for (method, params) in [
        ("surface.call", add(surface)),
        (
            "surface.event",
            json!({"workspace_id": placed.workspace, "surface_id": surface,
                "event": {"type": "paste", "payload": {"text": "abc"}}}),
        ),
        (
            "data.connect",
            json!({"surface_id": surface, "ref": "echo"}),
        ),
        ("surface.create", json!({"variant": "counter"})),
    ] {
        let error = refused(&mut client, method, params);
        assert_eq!(error["code"], "surface_unavailable", "{method}: {error}");
        assert_eq!(error["status"], 409, "{method}: {error}");
        assert_eq!(error["data"], crashed_as_read(), "{method}: {error}");
    }

    worker(&bench)
        .register_surface_type(Arc::new(bench.counter.clone()))
        .unwrap();
    assert_eq!(count(&mut client, surface, 1), 5);
    assert_eq!(told(&mut events, surface), json!({}));
    assert_eq!(seen_in_the_view(&mut client, &placed).0, Value::Null);
    let listed = ok(&mut client, "surface_type.list", json!({}));
    assert!(described(&listed, "counter").get("availability").is_none());

    worker(&bench).remove_surface_type("counter").unwrap();
    let gone = told(&mut events, surface);
    assert_eq!(gone["availability"]["reason"], "type_missing");
    assert!(gone["availability"].get("retry_at").is_none(), "{gone}");
    let error = refused(&mut client, "surface.call", add(surface));
    assert_eq!(error["data"]["reason"], "type_missing", "{error}");
    let listed = ok(&mut client, "surface_type.list", json!({}));
    assert!(!listed.to_string().contains("counter"), "{listed}");
    worker(&bench)
        .register_surface_type(Arc::new(bench.counter.clone()))
        .unwrap();
    assert_eq!(count(&mut client, surface, 2), 6);
}

#[test]
fn a_call_to_a_starting_surface_waits_until_it_runs() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let placed = place(&bench, &mut client);
    let surface = placed.surface;
    worker(&bench)
        .withdraw_surface_type("counter", crashed())
        .unwrap();
    ok(&mut events, "events.follow", json!({}));
    let held = Balky::held(&bench.counter);
    worker(&bench)
        .register_surface_type(Arc::new(held.clone()))
        .unwrap();
    let starting = told(&mut events, surface);
    assert_eq!(starting["availability"]["state"], "starting", "{starting}");
    assert_eq!(
        seen_in_the_view(&mut client, &placed).0["state"],
        "starting"
    );

    let paste = json!({"workspace_id": placed.workspace, "surface_id": surface,
        "event": {"type": "paste", "payload": {"text": "abc"}}});
    let callers: Vec<_> = [
        ("surface.actions", json!({"surface_id": surface})),
        ("surface.call", add(surface)),
        ("surface.event", paste),
    ]
    .into_iter()
    .map(|(method, params)| {
        let mut caller = bench.client();
        std::thread::spawn(move || caller.call(method, params, WAIT))
    })
    .collect();
    std::thread::sleep(Duration::from_millis(300));
    assert!(callers.iter().all(|caller| !caller.is_finished()));
    held.gate.open();
    let answers: Vec<Value> = callers
        .into_iter()
        .map(|caller| caller.join().unwrap().expect("the call is answered"))
        .collect();
    assert!(
        answers[0]["actions"][0].get("disabled_reason").is_none(),
        "{answers:?}"
    );
    assert_eq!(count(&mut client, surface, 0), 8);
    assert_eq!(told(&mut events, surface), json!({}));
}

#[test]
fn a_surface_that_fails_to_start_is_tried_at_the_time_it_gives() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let surface = place(&bench, &mut client).surface;
    ok(&mut events, "events.follow", json!({}));
    let failing = |failures| {
        let balky = Balky::failing(&bench.counter, failures);
        worker(&bench).remove_surface_type("counter").unwrap();
        worker(&bench)
            .register_surface_type(Arc::new(balky.clone()))
            .unwrap();
        balky
    };
    let failed = |events: &mut Client| {
        let told = next(events, |event| {
            about(event, "surface.availability_changed", surface)
                && event["data"]["availability"]["reason"] == "restore_failed"
        });
        told["data"]["availability"].clone()
    };

    let once = failing(1);
    let first = failed(&mut events);
    assert_eq!(first["state"], "unavailable");
    let at = first["retry_at"]
        .as_str()
        .expect("the time of the next try");
    next(&mut events, |event| {
        about(event, "surface.availability_changed", surface)
            && event["data"].get("availability").is_none()
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!(paneflow_api::time::rfc3339(now.as_secs()).as_str() >= at);
    assert_eq!(once.starts.load(Ordering::Acquire), 2);
    assert_eq!(count(&mut client, surface, 1), 5);

    let twice = failing(2);
    assert!(failed(&mut events)["retry_at"].is_string());
    let last = failed(&mut events);
    assert!(last.get("retry_at").is_none(), "{last}");
    assert_eq!(twice.starts.load(Ordering::Acquire), 2);
    let error = refused(&mut client, "surface.call", add(surface));
    assert_eq!(error["data"], last, "{error}");
    worker(&bench)
        .register_surface_type(Arc::new(bench.counter.clone()))
        .unwrap();
    assert_eq!(count(&mut client, surface, 1), 5);
}

#[test]
fn a_detached_surface_that_ended_stays_ended_and_another_comes_back_with_its_type() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    bench.workspace(&mut client);
    let [ended, kept] = [(); 2].map(|()| {
        ok(
            &mut client,
            "surface.create",
            json!({"variant": "counter", "detached": true}),
        )["surface_id"]
            .as_u64()
            .unwrap()
    });
    ok(
        &mut client,
        "surface.call",
        json!({"surface_id": ended, "method": "finish"}),
    );
    ok(&mut events, "events.follow", json!({}));
    worker(&bench)
        .withdraw_surface_type("counter", crashed())
        .unwrap();
    assert_eq!(
        told(&mut events, kept),
        json!({"availability": crashed_as_read()})
    );
    worker(&bench)
        .register_surface_type(Arc::new(bench.counter.clone()))
        .unwrap();
    assert_eq!(count(&mut client, kept, 2), 2);
    let error = refused(&mut client, "surface.call", add(ended));
    assert_eq!(error["code"], "conflict", "{error}");
    assert_eq!(error["data"]["reason"], "surface_not_live", "{error}");
}

#[test]
fn a_client_from_before_keeps_the_answers_it_knew_for_an_unavailable_surface() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = place(&bench, &mut client);
    let before =
        paneflow_api::history::History::shipped().event_since("surface.availability_changed") - 1;
    let mut older = Client::connect_revision(&bench.endpoint(), "before", before).unwrap();
    worker(&bench)
        .withdraw_surface_type("counter", crashed())
        .unwrap();
    let error = refused(&mut older, "surface.call", add(placed.surface));
    assert_eq!(
        (&error["code"], &error["data"]),
        (&json!("conflict"), &json!({"reason": "surface_not_live"}))
    );
    assert_eq!(seen_in_the_view(&mut older, &placed).0, Value::Null);
}

#[test]
fn the_terminal_and_an_unknown_type_cannot_be_withdrawn() {
    let bench = Bench::open();
    for name in ["terminal", "abacus"] {
        for refused in [
            worker(&bench).withdraw_surface_type(name, crashed()),
            worker(&bench).remove_surface_type(name),
        ] {
            assert!(refused.unwrap_err().contains(name));
        }
    }
}
