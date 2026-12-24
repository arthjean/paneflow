use std::collections::BTreeMap;

use super::availability::{add, crashed, place, told, worker};
use super::*;

#[derive(Clone)]
struct Held {
    counter: Counter,
    deadline: Duration,
    start: Arc<Gate>,
    event: Arc<Gate>,
    stop: Arc<Gate>,
    heard: Arc<Mutex<Vec<String>>>,
    slow_event: Arc<Mutex<Option<Duration>>>,
    alive: Arc<Mutex<BTreeMap<u64, usize>>>,
    starts: Arc<AtomicUsize>,
}

struct Holding {
    surface: u64,
    counting: Arc<dyn RunningSurface>,
    held: Held,
}

impl Held {
    fn new(bench: &Bench, deadline: Duration) -> Self {
        Self {
            counter: bench.counter.clone(),
            deadline,
            start: Arc::default(),
            event: Arc::default(),
            stop: Arc::default(),
            heard: Arc::default(),
            slow_event: Arc::default(),
            alive: Arc::default(),
            starts: Arc::default(),
        }
    }

    fn enters(&self, surface: u64) {
        let mut alive = self.alive.lock().unwrap();
        let here = alive.entry(surface).or_default();
        *here += 1;
        assert_eq!(*here, 1, "surface {surface} runs twice");
    }

    fn hears(&self, text: &str) {
        self.heard.lock().unwrap().push(text.to_string());
    }

    fn replaces(&self, bench: &Bench) {
        worker(bench)
            .withdraw_surface_type("counter", crashed())
            .unwrap();
        worker(bench)
            .register_surface_type(Arc::new(self.clone()))
            .unwrap();
    }
}

impl SurfaceDriver for Held {
    fn describe(&self) -> SurfaceType {
        self.counter.describe()
    }

    fn deadline(&self) -> Duration {
        self.deadline
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let surface = starting.surface;
        self.starts.fetch_add(1, Ordering::AcqRel);
        self.enters(surface);
        self.start.wait();
        Ok(Arc::new(Holding {
            surface,
            counting: self.counter.start(starting)?,
            held: self.clone(),
        }))
    }
}

impl RunningSurface for Holding {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        self.counting.call(method, args)
    }

    fn event(&self, event: &SurfaceEvent) -> Result<bool, ServeError> {
        self.held.event.wait();
        let first = self
            .held
            .slow_event
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(time) = first {
            std::thread::sleep(time);
        }
        if let SurfaceEvent::Paste { text, .. } = event {
            self.held.hears(text);
        }
        Ok(true)
    }

    fn stop(&self) {
        self.held.stop.wait();
        *self
            .held
            .alive
            .lock()
            .unwrap()
            .get_mut(&self.surface)
            .unwrap() -= 1;
    }
}

fn reached(gate: &Gate, wanted: usize) {
    let deadline = Instant::now() + WAIT;
    while gate.waiting.load(Ordering::Acquire) < wanted {
        assert!(Instant::now() < deadline, "the gate is never reached");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn availability(client: &mut Client, surface: u64) -> Value {
    ok(client, "surface.describe", json!({"surface_id": surface}))["surface"]["availability"]
        .clone()
}

fn becomes(client: &mut Client, surface: u64, reason: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let seen = availability(client, surface);
        if seen["reason"] == reason {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "surface {surface} is {seen}, not {reason}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn paste(workspace: u64, surface: u64, text: &str) -> Value {
    json!({"workspace_id": workspace, "surface_id": surface,
        "event": {"type": "paste", "payload": {"text": text}}})
}

fn counted_again(client: &mut Client, surface: u64) {
    let deadline = Instant::now() + WAIT;
    loop {
        match client.call("surface.call", add(surface), WAIT) {
            Ok(_) => return,
            Err(error) => assert!(
                Instant::now() < deadline,
                "surface {surface} stays away: {error}"
            ),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn closing_a_starting_surface_answers_the_calls_that_wait_for_it() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let surface = place(&bench, &mut client).surface;
    ok(&mut events, "events.follow", json!({}));
    let held = Held::new(&bench, WAIT * 10);
    held.stop.open();
    held.replaces(&bench);
    while told(&mut events, surface)["availability"]["state"] != "starting" {}
    let mut caller = bench.client();
    let asked = caller.send("surface.call", add(surface));
    std::thread::sleep(Duration::from_millis(300));
    close(&mut client, surface);
    let error = caller.answer(&asked, WAIT).unwrap_err();
    assert_ne!(error["code"], "timeout", "{error}");
    held.start.open();
}

#[test]
fn a_surface_never_runs_twice_and_says_when_its_last_run_does_not_end() {
    let bench = Bench::open();
    let mut client = bench.client();
    let surface = place(&bench, &mut client).surface;
    let held = Held::new(&bench, Duration::from_millis(500));
    held.start.open();
    held.replaces(&bench);
    counted_again(&mut client, surface);
    held.replaces(&bench);
    reached(&held.stop, 1);

    let seen = becomes(&mut client, surface, "still_ending");
    assert_eq!(seen["state"], "unavailable");
    assert!(seen.get("retry_at").is_none(), "{seen}");
    let error = refused(&mut client, "surface.call", add(surface));
    assert_eq!(error["code"], "surface_unavailable", "{error}");
    assert_eq!(error["data"], seen);
    assert_eq!(held.starts.load(Ordering::Acquire), 1);

    held.stop.open();
    counted_again(&mut client, surface);
    assert_eq!(held.starts.load(Ordering::Acquire), 2);
    assert_eq!(availability(&mut client, surface), Value::Null);
}

#[test]
fn surfaces_whose_starts_never_end_say_why_and_run_once_they_do() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut surfaces = vec![place(&bench, &mut client).surface];
    for _ in 0..4 {
        surfaces.push(
            ok(&mut client, "surface.create", json!({"variant": "counter"}))["surface_id"]
                .as_u64()
                .unwrap(),
        );
    }
    let held = Held::new(&bench, Duration::from_millis(500));
    held.stop.open();
    held.replaces(&bench);
    reached(&held.start, 4);
    let deadline = Instant::now() + WAIT;
    loop {
        let mut reasons: Vec<String> = surfaces
            .iter()
            .map(|surface| {
                availability(&mut client, *surface)["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        reasons.sort_unstable();
        if reasons
            == [
                "still_ending",
                "still_ending",
                "still_ending",
                "still_ending",
                "type_busy",
            ]
        {
            break;
        }
        assert!(Instant::now() < deadline, "{reasons:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    held.start.open();
    for surface in surfaces {
        counted_again(&mut client, surface);
        assert_eq!(availability(&mut client, surface), Value::Null);
    }
}

#[test]
fn a_slow_surface_delays_no_other_target_and_keeps_the_order_of_its_events() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (workspace, terminal) = bench.workspace(&mut client);
    let slow = ok(
        &mut client,
        "surface.create",
        json!({"variant": "counter", "surface_id": terminal, "direction": "vertical"}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    let held = Held::new(&bench, WAIT * 10);
    held.stop.open();
    held.replaces(&bench);
    reached(&held.start, 1);
    let session = ok(&mut client, "surface.list", json!({}))["surfaces"][0]["session"].clone();
    let texts = |from: usize| (from..from + 10).map(|text| text.to_string());
    let mut sent = Vec::new();
    let unhindered = |client: &mut Client| {
        for (method, params) in [
            (
                "surface.send_text",
                json!({"session": session, "text": "x"}),
            ),
            ("surface_type.list", json!({})),
        ] {
            let asked = client.send(method, params);
            client
                .answer(&asked, WAIT)
                .unwrap_or_else(|error| panic!("{method}: {error}"));
        }
    };
    for text in texts(0) {
        sent.push(client.send("surface.event", paste(workspace, slow, &text)));
    }
    let calls: Vec<String> = (0..30)
        .map(|_| client.send("surface.call", add(slow)))
        .collect();
    unhindered(&mut client);

    held.start.open();
    reached(&held.event, 1);
    for text in texts(10) {
        sent.push(client.send("surface.event", paste(workspace, slow, &text)));
    }
    unhindered(&mut client);
    assert!(held.heard.lock().unwrap().is_empty());

    held.event.open();
    for asked in sent {
        assert_eq!(client.answer(&asked, WAIT), Ok(json!({"sent": true})));
    }
    let wanted: Vec<String> = texts(0).chain(texts(10)).collect();
    assert_eq!(*held.heard.lock().unwrap(), wanted);
    for asked in calls {
        let _ = client.answer(&asked, WAIT);
    }
}

#[test]
fn an_event_that_outlasts_its_deadline_is_never_overtaken_by_a_later_one() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = place(&bench, &mut client);
    let held = Held::new(&bench, Duration::from_millis(1500));
    held.start.open();
    held.stop.open();
    held.event.open();
    *held.slow_event.lock().unwrap() = Some(Duration::from_secs(4));
    held.replaces(&bench);
    counted_again(&mut client, placed.surface);
    let mut sent = Vec::new();
    for number in 0..12 {
        let text = number.to_string();
        let asked = client.send(
            "surface.event",
            paste(placed.workspace, placed.surface, &text),
        );
        sent.push((text, asked));
        std::thread::sleep(Duration::from_millis(500));
    }
    let mut wanted = vec!["0".to_string()];
    for (text, asked) in sent {
        match client.answer(&asked, WAIT) {
            Ok(_) => wanted.push(text),
            Err(error) => assert_eq!(error["code"], "timeout", "{text}: {error}"),
        }
    }
    assert!(wanted.len() > 1, "events reach the surface again");
    assert_eq!(*held.heard.lock().unwrap(), wanted);
}

#[test]
fn an_event_that_never_ends_does_not_hold_the_next_run_of_its_surface() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = place(&bench, &mut client);
    let held = Held::new(&bench, Duration::from_millis(500));
    held.start.open();
    held.stop.open();
    held.replaces(&bench);
    counted_again(&mut client, placed.surface);
    let lost = paste(placed.workspace, placed.surface, "lost");
    let error = refused(&mut client, "surface.event", lost);
    assert_eq!(error["code"], "timeout", "{error}");
    let next = Held::new(&bench, Duration::from_millis(500));
    next.start.open();
    next.stop.open();
    next.event.open();
    next.replaces(&bench);
    counted_again(&mut client, placed.surface);
    ok(
        &mut client,
        "surface.event",
        paste(placed.workspace, placed.surface, "kept"),
    );
    assert_eq!(*next.heard.lock().unwrap(), ["kept"]);
    held.event.open();
}
