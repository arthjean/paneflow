use log::{LevelFilter, Log, Metadata, Record};

const WRITTEN_BY: &[&str] = &[
    "h2",
    "hyper",
    "iroh",
    "n0_",
    "netwatch",
    "noq",
    "reqwest",
    "rustls",
    "tokio_websockets",
];

pub struct ConfidentialLogger<L>(pub L);

fn may_hold_a_pairing_secret(metadata: &Metadata<'_>) -> bool {
    WRITTEN_BY
        .iter()
        .any(|library| metadata.target().starts_with(library))
}

impl<L: Log> Log for ConfidentialLogger<L> {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        !may_hold_a_pairing_secret(metadata) && self.0.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if !may_hold_a_pairing_secret(record.metadata()) {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

pub fn log_through(logger: impl Log + 'static, most: LevelFilter) {
    if log::set_boxed_logger(Box::new(ConfidentialLogger(logger))).is_ok() {
        log::set_max_level(most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Kept(Arc<Mutex<Vec<String>>>);

    impl Log for Kept {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &Record<'_>) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(record.target().to_owned());
        }

        fn flush(&self) {}
    }

    #[test]
    fn what_carries_a_pairing_is_never_written_even_when_the_log_asks_for_it() {
        let kept = Arc::default();
        let logger = ConfidentialLogger(Kept(Arc::clone(&kept)));
        for target in [
            "paneflow_host::pairing",
            "iroh::socket::remote_map",
            "iroh_relay::client",
            "noq_proto::connection",
            "hyper_util::client",
            "rustls::client::hs",
        ] {
            let record = Record::builder().target(target).build();
            assert_eq!(
                logger.enabled(record.metadata()),
                target.starts_with("paneflow"),
                "{target}"
            );
            logger.log(&record);
        }
        assert_eq!(*kept.lock().unwrap(), ["paneflow_host::pairing"]);
    }
}
