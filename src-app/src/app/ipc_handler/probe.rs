use super::*;

pub(super) const PATH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) async fn probe_off_thread<T: Send + 'static>(
    timeout: Duration,
    probe: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let work = smol::unblock(probe);
    smol::future::or(async { Some(work.await) }, async {
        smol::Timer::after(timeout).await;
        None
    })
    .await
}

pub(super) fn unresolved_path_error(what: &str) -> JsonRpcError {
    JsonRpcError::invalid_params(format!(
        "{what} did not resolve within {} s",
        PATH_PROBE_TIMEOUT.as_secs()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stuck_probe_times_out_instead_of_blocking() {
        let outcome = smol::block_on(probe_off_thread(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(2));
        }));
        assert!(outcome.is_none());
    }
}
