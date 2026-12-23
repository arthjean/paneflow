#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;
use std::time::Duration;

use paneflow_api::methods::config::InvokeContext;
use paneflow_script::{FakeClock, Outcome};
use serde_json::{Value, json};
use support::{FakeBackend, Harness, failed, harness, harness_with, returned};

fn ticking() -> Harness {
    harness_with(FakeBackend::new(), |options| {
        options.clock = Arc::new(FakeClock::ticking(Duration::from_millis(1)));
    })
}

#[test]
fn a_profile_names_the_function_and_the_line_that_cost_the_most() {
    let value = returned(ticking().run(
        "local function slow()\n\
           local n = 0\n\
           for i = 1, 200000 do n = n + i end\n\
           return n\n\
         end\n\
         paneflow.profile.start{ interval = 0.002 }\n\
         slow()\n\
         local report = paneflow.profile.stop()\n\
         return { report = report, text = tostring(report), stopped = select(2, paneflow.profile.stop()) }",
    ));
    let report = &value["report"];
    let samples = report["samples"].as_u64().unwrap();
    assert!(samples > 10, "{report}");
    assert_eq!(report["interval"], 0.002);
    assert!(report["duration"].as_f64().unwrap() > 0.0);
    assert!(report["dropped"].is_u64());
    let slowest = &report["functions"][0];
    assert_eq!(slowest["name"], "slow");
    assert_eq!(slowest["source"], "script.lua");
    assert_eq!(slowest["line"], 1);
    assert!(slowest["self"].as_f64().unwrap() > 0.0);
    let main = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "main chunk")
        .unwrap();
    assert!(main["total"].as_f64().unwrap() > main["self"].as_f64().unwrap());
    let line = &report["lines"][0];
    assert_eq!(line["line"], 3);
    assert!(line["total"].as_f64().unwrap() >= line["self"].as_f64().unwrap());
    let text = value["text"].as_str().unwrap();
    assert!(
        text.starts_with(&format!("{samples} samples in ")),
        "{text}"
    );
    assert!(text.contains("script.lua:3"), "{text}");
    assert_eq!(value["stopped"], "no profile is running");
}

#[test]
fn a_step_longer_than_the_interval_counts_the_samples_it_hid() {
    let harness = harness(FakeBackend::new());
    harness.define_clock();
    let value = returned(harness.run(
        "paneflow.profile.start{ interval = 0.5 } advance(5) \
         for i = 1, 5000 do local n = i end \
         return paneflow.profile.stop()",
    ));
    assert_eq!(value["samples"], 1);
    assert_eq!(value["dropped"], 9);
    assert_eq!(value["duration"], 5.0);
}

#[test]
fn time_spent_waiting_is_not_sampled() {
    let value = returned(harness(FakeBackend::new()).run(
        "paneflow.profile.start() paneflow.sleep(5) \
         for i = 1, 5000 do local n = i end return paneflow.profile.stop()",
    ));
    assert_eq!(value["samples"], 0);
    assert_eq!(value["dropped"], 0);
}

#[test]
fn a_second_start_is_refused_until_the_first_ends() {
    let message = failed(
        harness(FakeBackend::new()).run("paneflow.profile.start()\npaneflow.profile.start()"),
    );
    assert!(message.starts_with("script.lua:2: "), "{message}");
    assert!(message.contains("paneflow.profile.stop"), "{message}");
}

#[test]
fn callbacks_count_the_runs_errors_and_running_time_of_each_function() {
    let harness = harness(FakeBackend::new());
    harness.define_clock();
    let value = returned(harness.run(
        "local n = 0\n\
         local timer timer = paneflow.every(1, function()\n\
           n = n + 1 advance(n / 4) paneflow.sleep(0.125)\n\
           if n == 2 then timer:cancel() error('last') end\n\
         end)\n\
         paneflow.sleep(5) return paneflow.profile.callbacks()",
    ));
    assert_eq!(
        value,
        json!([{
            "callback": "timer script.lua:2", "calls": 2, "errors": 1, "timeouts": 0,
            "max": 0.5, "total": 0.75
        }])
    );
}

fn action(harness: &Harness, name: &str) -> Outcome {
    harness
        .runtime
        .run_action(name.into(), json!({}), InvokeContext::default())
}

fn serving(source: &str) -> Harness {
    let harness = harness_with(FakeBackend::new(), |options| options.serving = true);
    let chunk = harness
        .runtime
        .compile(source.as_bytes(), "@init.lua")
        .unwrap();
    harness.runtime.attach().unwrap();
    let report = harness.runtime.load(chunk);
    assert!(report.ok, "{report:?}");
    harness
}

#[test]
fn an_action_stopped_by_its_limit_is_counted_as_a_timeout() {
    let harness = serving(
        "paneflow.action{ name = 'stuck', title = 'Stuck', run = function() paneflow.sleep(60) end }\n\
         paneflow.action{ name = 'cost', title = 'Cost', run = function() return paneflow.profile.callbacks() end }",
    );
    assert!(matches!(action(&harness, "stuck"), Outcome::Failed(_)));
    let Outcome::Returned(Some(rows)) = action(&harness, "cost") else {
        panic!("the action answers");
    };
    assert_eq!(rows[0]["callback"], "action stuck");
    assert_eq!(rows[0]["calls"], 1);
    assert_eq!(rows[0]["timeouts"], 1);
    assert_eq!(rows[0]["errors"], 0);
}

#[test]
fn time_left_counts_down_inside_an_action_and_is_nil_without_a_limit() {
    let harness = serving(
        "paneflow.action{ name = 'left', title = 'Left', run = function()\n\
           local before = paneflow.time_left() paneflow.sleep(10) return { before, paneflow.time_left() } end }\n\
         assert(paneflow.time_left() == nil)",
    );
    assert_eq!(
        action(&harness, "left"),
        Outcome::Returned(Some(json!([30.0, 20.0])))
    );
    let bounded = harness_with(FakeBackend::new(), |options| {
        options.run_for = Some(Duration::from_secs(8));
    });
    let left: Value = returned(bounded.run("paneflow.sleep(3) return paneflow.time_left()"));
    assert_eq!(left, 5.0);
}
