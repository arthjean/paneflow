use std::time::Duration;

use gpui::Context;

use crate::PaneFlowApp;
use crate::app::notifications::Toast;
use crate::worker_bootstrap::{self, Notice, WAITING_FOR_THE_SERVER, WorkerBoot};

const WORKER_BOOT_POLL: Duration = Duration::from_millis(250);

pub(crate) fn message(step: &str) -> String {
    format!("{WAITING_FOR_THE_SERVER}. {step}")
}

impl PaneFlowApp {
    pub(crate) fn watch_worker_boot(&mut self, cx: &mut Context<Self>) {
        if !matches!(worker_bootstrap::state(), WorkerBoot::Pending { .. }) {
            self.worker_boot_watch = None;
            return;
        }
        if self.worker_boot_watch.is_some() {
            return;
        }
        let mut shown = worker_bootstrap::notice();
        self.worker_boot_watch = Some(cx.spawn(async move |app, cx| {
            loop {
                cx.background_executor().timer(WORKER_BOOT_POLL).await;
                let pending = matches!(worker_bootstrap::state(), WorkerBoot::Pending { .. });
                let notice = worker_bootstrap::notice();
                if notice != shown || !pending {
                    shown = notice;
                    if app.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
                if !pending {
                    break;
                }
            }
        }));
    }

    pub(crate) fn shown_toast(&self, sidebar_tells_of_a_wait: bool) -> Option<Toast> {
        self.toast
            .clone()
            .or_else(|| match worker_bootstrap::notice()? {
                Notice::Waiting(step) if !sidebar_tells_of_a_wait => {
                    Some(Toast::standing(message(step)))
                }
                Notice::Waiting(_) | Notice::Failed(_) => None,
            })
    }
}
