use std::collections::VecDeque;
use std::time::Instant;

pub const MAX_RECENT_NOTIFICATIONS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentNotification {
    pub number: u64,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCopy {
    pub number: u64,
    pub asked_at: Instant,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentRequests {
    pub seen: u64,
    pub notifications: VecDeque<RecentNotification>,
    pub last_copy: Option<RecentCopy>,
}

impl RecentRequests {
    pub(crate) fn keep_notification(&mut self, title: &str, body: &str) {
        if self.notifications.len() == MAX_RECENT_NOTIFICATIONS {
            self.notifications.pop_front();
        }
        self.notifications.push_back(RecentNotification {
            number: self.seen,
            title: title.to_owned(),
            body: body.to_owned(),
        });
    }

    pub(crate) fn keep_copy(&mut self, text: &str) {
        self.last_copy = Some(RecentCopy {
            number: self.seen,
            asked_at: Instant::now(),
            text: text.to_owned(),
        });
    }
}
