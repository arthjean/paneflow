#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use serde_json::json;
use support::{FakeBackend, harness, returned, run};

#[test]
fn a_held_lock_is_busy_until_it_is_released() {
    let value = returned(run("local first = paneflow.lock('deploy') \
         local second, reason = paneflow.lock('deploy') \
         local other = paneflow.lock('test') \
         local released, twice = first:release(), first:release() \
         local again = paneflow.lock('deploy') \
         local stale = first:release() \
         return { second = second == nil, reason = reason, other = other ~= nil, \
                  released = released, twice = twice, abandoned = again.abandoned, stale = stale, \
                  held = paneflow.lock('deploy') == nil }"));
    assert_eq!(
        value,
        json!({
            "second": true, "reason": "busy", "other": true, "released": true, "twice": false,
            "abandoned": false, "stale": false, "held": true
        })
    );
}

#[test]
fn a_lock_ends_with_the_timer_that_took_it_and_says_it_was_abandoned() {
    let value = returned(run("local during \
         paneflow.after(0, function() paneflow.lock('build') paneflow.sleep(2) error('gave up') end) \
         paneflow.sleep(1) during = select(2, paneflow.lock('build')) \
         paneflow.sleep(2) local lock = paneflow.lock('build') lock:release() \
         return { during = during, abandoned = lock.abandoned, after = paneflow.lock('build').abandoned }"));
    assert_eq!(
        value,
        json!({"during": "busy", "abandoned": true, "after": false})
    );
}

#[test]
fn two_runtimes_of_one_server_share_a_lock() {
    let first = harness(FakeBackend::new());
    let second = std::rc::Rc::new(harness(FakeBackend::new()));
    let inner = second.clone();
    first.define("elsewhere", move |_, _| {
        let value = returned(inner.run("return select(2, paneflow.lock('shared'))"));
        assert_eq!(value, "busy");
        Ok(mlua::MultiValue::new())
    });
    assert_eq!(
        returned(first.run("paneflow.lock('shared') elsewhere() return true")),
        true
    );
    assert_eq!(
        returned(second.run("return paneflow.lock('shared').abandoned")),
        true
    );
}
