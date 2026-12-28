use std::cell::RefCell;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

const REFUSED_AT_MOST: Duration =
    Duration::from_secs(paneflow_api::methods::terminal::REFUSED_AFTER_A_LOSS_S);
const LOSSES_REMEMBERED: usize = 64;
const INTERRUPT: &[u8] = b"\x03";

#[derive(Debug)]
pub(crate) struct Receipt(SyncSender<()>);

#[derive(Debug)]
pub(crate) struct Arrival(Receiver<()>);

pub(crate) fn pair() -> (Receipt, Arrival) {
    let (arrived, heard) = sync_channel(1);
    (Receipt(arrived), Arrival(heard))
}

impl Receipt {
    pub(crate) fn arrived(self) {
        let _ = self.0.try_send(());
    }
}

impl Arrival {
    pub(crate) fn wait(self, before_a_long_wait: impl FnOnce()) -> bool {
        match self.0.try_recv() {
            Ok(()) => true,
            Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => {
                before_a_long_wait();
                self.0.recv().is_ok()
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Sender {
    pub(crate) client: Arc<str>,
    pub(crate) since: Instant,
    pub(crate) is_a_window: bool,
    pub(crate) place: Option<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    Pane(String),
    Device(String),
    Tailnet(String),
    Account(u32),
}

impl Place {
    fn is_elsewhere(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other) && self != other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LostBefore {
    ByThisCaller,
    ByAnother,
}

thread_local! {
    static SENDER: RefCell<Option<Sender>> = const { RefCell::new(None) };
}

struct Restored(Option<Sender>);

impl Drop for Restored {
    fn drop(&mut self) {
        SENDER.set(self.0.take());
    }
}

impl Sender {
    pub(crate) fn current() -> Option<Self> {
        SENDER.with_borrow(Clone::clone)
    }

    pub(crate) fn asks<T>(self, act: impl FnOnce() -> T) -> T {
        let _before = Restored(SENDER.replace(Some(self)));
        act()
    }
}

#[derive(Debug, Default)]
enum Told {
    #[default]
    ByTheWindow,
    WithTheNextInput,
    To(Receipt),
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    told: Told,
    sender: Option<Sender>,
    at: Option<Instant>,
    ends_a_command: bool,
}

impl Report {
    fn from_the_sender(told: Told) -> Self {
        Self {
            told,
            sender: Sender::current(),
            at: Some(Instant::now()),
            ends_a_command: false,
        }
    }

    pub(crate) fn with_the_next_input() -> Self {
        Self::from_the_sender(Told::WithTheNextInput)
    }

    pub(crate) fn to(receipt: Receipt) -> Self {
        Self::from_the_sender(Told::To(receipt))
    }

    pub(crate) fn of_a_whole_command(mut self) -> Self {
        self.ends_a_command = true;
        self
    }

    pub(crate) fn carrying(mut self, bytes: &[u8]) -> Self {
        self.ends_a_command |= bytes.ends_with(b"\r") || bytes.ends_with(b"\n");
        self.ends_a_command |= bytes.ends_with(INTERRUPT);
        self
    }

    pub(crate) fn is_for_a_window(&self) -> bool {
        matches!(self.told, Told::ByTheWindow)
    }

    pub(crate) fn arrived(self) {
        if let Told::To(receipt) = self.told {
            receipt.arrived();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    Untold,
    UntilTheLinkIsBack,
    Since(Instant),
    Over,
}

impl Refusal {
    fn starting(now: Instant, connected: bool) -> Self {
        if connected {
            Self::Since(now)
        } else {
            Self::UntilTheLinkIsBack
        }
    }

    fn at(self, now: Instant, connected: bool) -> Self {
        match self {
            Self::UntilTheLinkIsBack => Self::starting(now, connected),
            Self::Since(start) if now.saturating_duration_since(start) >= REFUSED_AT_MOST => {
                Self::Over
            }
            refusal => refusal,
        }
    }
}

#[derive(Debug)]
struct Loss {
    by: Option<Sender>,
    sent_at: Instant,
    of_its_sender: Refusal,
    of_newcomers: Refusal,
}

impl Loss {
    fn is_by(&self, sender: Option<&Sender>) -> bool {
        match (&self.by, sender) {
            (Some(by), Some(sender)) => by.client == sender.client,
            (None, None) => true,
            _ => false,
        }
    }

    fn may_be_by(&self, sender: Option<&Sender>) -> bool {
        let (Some(by), Some(sender)) = (&self.by, sender) else {
            return true;
        };
        let elsewhere = by
            .place
            .as_ref()
            .zip(sender.place.as_ref())
            .is_some_and(|(there, here)| there.is_elsewhere(here));
        sender.since >= self.sent_at && !elsewhere
    }

    fn passes(&mut self, now: Instant, connected: bool) {
        self.of_its_sender = self.of_its_sender.at(now, connected);
        self.of_newcomers = self.of_newcomers.at(now, connected);
    }

    fn refuses(&mut self, input: &Report, now: Instant, connected: bool) -> Option<LostBefore> {
        self.passes(now, connected);
        let sender = input.sender.as_ref();
        if self.is_by(sender) {
            let refused = self.of_its_sender != Refusal::Over;
            if refused && input.ends_a_command {
                self.of_its_sender = Refusal::Over;
                self.of_newcomers = Refusal::Over;
            } else if self.of_its_sender == Refusal::Untold {
                self.of_its_sender = Refusal::starting(now, connected);
            }
            return refused.then_some(LostBefore::ByThisCaller);
        }
        if self.of_newcomers == Refusal::Over || !self.may_be_by(sender) {
            return None;
        }
        if input.ends_a_command {
            self.of_newcomers = Refusal::Over;
        }
        Some(LostBefore::ByAnother)
    }
}

#[derive(Debug, Default)]
pub(super) struct LossGap(Vec<Loss>);

impl LossGap {
    pub(super) fn link_is_back(&mut self, now: Instant) {
        for loss in &mut self.0 {
            loss.passes(now, true);
        }
    }

    pub(super) fn opens_for(&mut self, lost: &Report, now: Instant, connected: bool) {
        if lost.is_for_a_window() {
            return;
        }
        let same_sender = |loss: &Loss| match (&loss.by, &lost.sender) {
            (Some(by), Some(sender)) => by.client == sender.client,
            (None, None) => true,
            _ => false,
        };
        let earlier = self.0.iter().position(same_sender);
        let earlier = earlier.map(|at| self.0.remove(at));
        let untold = matches!(lost.told, Told::WithTheNextInput)
            || earlier
                .as_ref()
                .is_some_and(|loss| loss.of_its_sender == Refusal::Untold);
        if !untold && lost.ends_a_command {
            return;
        }
        if self.0.len() == LOSSES_REMEMBERED {
            self.0.remove(0);
        }
        let sent_at = lost.at.unwrap_or(now);
        let of_newcomers = Refusal::starting(now, connected);
        self.0.push(Loss {
            by: lost.sender.clone(),
            sent_at: earlier.map_or(sent_at, |loss| loss.sent_at.min(sent_at)),
            of_its_sender: if untold {
                Refusal::Untold
            } else {
                of_newcomers
            },
            of_newcomers,
        });
    }

    pub(super) fn refuses(
        &mut self,
        input: &Report,
        bytes: &[u8],
        now: Instant,
        connected: bool,
    ) -> Option<LostBefore> {
        let mut refused = None;
        for loss in &mut self.0 {
            let lost = loss.refuses(input, now, connected);
            if refused != Some(LostBefore::ByThisCaller) {
                refused = lost.or(refused);
            }
        }
        self.0.retain(|loss| {
            loss.of_its_sender != Refusal::Over || loss.of_newcomers != Refusal::Over
        });
        refused.filter(|_| bytes != INTERRUPT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Senders(Instant);

    impl LossGap {
        fn opens(&mut self, lost: &Report, now: Instant) {
            self.opens_for(lost, now, true);
        }

        fn stops(&mut self, input: &Report, bytes: &[u8], now: Instant) -> bool {
            self.refuses(input, bytes, now, true).is_some()
        }
    }

    impl Senders {
        fn after(&self, ms: u64) -> Instant {
            self.0 + Duration::from_millis(ms)
        }

        fn sends(&self, client: &str, since: u64, bytes: &[u8]) -> Report {
            let sender = Sender {
                client: client.into(),
                since: self.after(since),
                is_a_window: false,
                place: None,
            };
            Report {
                at: Some(self.after(1000)),
                ..sender.asks(|| Report::to(pair().0)).carrying(bytes)
            }
        }

        fn answered_when_queued(&self, client: &str, since: u64, bytes: &[u8]) -> Report {
            Report {
                told: Told::WithTheNextInput,
                ..self.sends(client, since, bytes)
            }
        }
    }

    #[test]
    fn a_command_whose_beginning_was_lost_is_refused_up_to_its_end() {
        let the = Senders(Instant::now());
        let mut gap = LossGap::default();
        let refuses = |gap: &mut LossGap, client, since, bytes: &[u8], at| {
            gap.stops(&the.sends(client, since, bytes), bytes, the.after(at))
        };
        assert!(!refuses(&mut gap, "a", 0, b"echo ", 900));
        gap.opens(&the.sends("a", 0, b"echo "), the.after(1000));
        assert!(refuses(&mut gap, "a", 0, b"one ", 2500));
        assert!(!refuses(&mut gap, "beside", 500, b"ls ", 2600));
        assert!(refuses(&mut gap, "a script goes on", 2700, b"two", 2800));
        assert!(refuses(&mut gap, "a", 0, b"\r", 4500));
        assert!(!refuses(&mut gap, "a", 0, b"echo ", 4501));
        assert!(!refuses(&mut gap, "a script goes on", 2700, b"ls", 4502));
    }

    #[test]
    fn a_newcomer_never_answers_for_the_one_whose_command_broke() {
        let the = Senders(Instant::now());
        for ends in [b"ls\r".as_slice(), b"\x03"] {
            let mut gap = LossGap::default();
            gap.opens(&the.answered_when_queued("a", 0, b"rm x"), the.after(1000));
            let newcomer = the.sends("newcomer", 1100, ends);
            gap.stops(&the.sends("newcomer", 1100, b"l"), b"l", the.after(1200));
            gap.stops(&newcomer, ends, the.after(1300));
            assert!(!gap.stops(&newcomer, ends, the.after(1400)));
            let rest = the.sends("a", 0, b"y\r");
            assert!(gap.stops(&rest, b"y\r", the.after(60_000)));
            assert!(!gap.stops(&rest, b"y\r", the.after(60_001)));
        }
    }

    #[test]
    fn a_newcomer_is_refused_for_a_time_that_starts_once_the_link_is_back() {
        let the = Senders(Instant::now());
        let limit = u64::try_from(REFUSED_AT_MOST.as_millis()).unwrap();
        let back = 60_000;
        let newcomer = the.sends("newcomer", back, b"ls\r");
        let by_another = Some(LostBefore::ByAnother);
        for lost in [
            the.answered_when_queued("a", 0, b"rm x"),
            the.sends("a", 0, b"rm x"),
        ] {
            for (at, refused) in [(limit - 1, by_another), (limit, None)] {
                let mut gap = LossGap::default();
                gap.opens_for(&lost, the.after(1000), false);
                gap.link_is_back(the.after(back));
                gap.link_is_back(the.after(back + 1000));
                let now = the.after(back + at);
                assert_eq!(gap.refuses(&newcomer, b"ls\r", now, true), refused);
            }
        }
        let mut gap = LossGap::default();
        gap.opens(&the.answered_when_queued("a", 0, b"rm x"), the.after(1000));
        assert!(!gap.stops(&newcomer, b"ls\r", the.after(back)));
        let rest = the.sends("a", 0, b"y\r");
        let told = gap.refuses(&rest, b"y\r", the.after(back), true);
        assert_eq!(told, Some(LostBefore::ByThisCaller));
    }

    #[test]
    fn a_newcomer_known_to_run_elsewhere_is_never_refused() {
        let the = Senders(Instant::now());
        let from = |client, place: Option<Place>| {
            let mut report = the.sends(client, 2000, b"x");
            report.sender.as_mut().unwrap().place = place;
            report
        };
        let pane = |name: &str| Some(Place::Pane(name.into()));
        let mut gap = LossGap::default();
        gap.opens(&from("a", pane("one")), the.after(2000));
        for (place, refused) in [
            (pane("two"), false),
            (pane("one"), true),
            (Some(Place::Device("one".into())), true),
            (None, true),
        ] {
            let input = from("newcomer", place);
            assert_eq!(gap.stops(&input, b"x", the.after(2001)), refused);
        }
    }

    #[test]
    fn refusals_never_make_the_wait_longer() {
        let the = Senders(Instant::now());
        let mut gap = LossGap::default();
        gap.opens(&the.sends("a", 0, b"j"), the.after(1000));
        let end = 1000 + u64::try_from(REFUSED_AT_MOST.as_millis()).unwrap();
        for at in (1500..end).step_by(500) {
            assert!(gap.stops(&the.sends("a", 0, b"j"), b"j", the.after(at)));
        }
        assert!(!gap.stops(&the.sends("a", 0, b"j"), b"j", the.after(end)));
    }

    #[test]
    fn a_whole_command_that_was_lost_leaves_nothing_to_refuse() {
        let the = Senders(Instant::now());
        let mut gap = LossGap::default();
        gap.opens(&the.sends("a", 0, b"ls\r"), the.after(1000));
        let pasted = the.sends("a", 0, b"ls").of_a_whole_command();
        gap.opens(&pasted, the.after(1000));
        assert!(!gap.stops(&the.sends("a", 0, b"l"), b"l", the.after(1001)));
        gap.opens(&the.sends("a", 0, b"l"), the.after(1002));
        gap.opens(&the.sends("a", 0, b"s\r"), the.after(1002));
        assert!(!gap.stops(&the.sends("a", 0, b"l"), b"l", the.after(1003)));
    }

    #[test]
    fn a_loss_nobody_was_told_is_told_once_however_late() {
        let the = Senders(Instant::now());
        let mut gap = LossGap::default();
        for sent in [b"ls\r".as_slice(), b"l"] {
            gap.opens(&the.answered_when_queued("a", 0, sent), the.after(1000));
            let next = the.answered_when_queued("a", 0, b"ls\r");
            assert!(gap.stops(&next, b"ls\r", the.after(60_000)));
            assert!(!gap.stops(&next, b"ls\r", the.after(60_001)));
        }
    }

    #[test]
    fn an_interrupt_drops_the_line_and_a_window_answers_for_its_own_keys() {
        let the = Senders(Instant::now());
        let mut gap = LossGap::default();
        gap.opens(&Report::default(), the.0);
        assert!(!gap.stops(&the.sends("a", 0, b"b"), b"b", the.0));
        gap.opens(&the.answered_when_queued("a", 0, b"b"), the.0);
        assert!(!gap.stops(&the.sends("a", 0, b"\x03"), b"\x03", the.0));
        assert!(!gap.stops(&the.sends("a", 0, b"b"), b"b", the.0));
    }

    #[test]
    fn an_arrival_is_known_only_from_its_receipt() {
        let (receipt, arrival) = pair();
        receipt.arrived();
        assert!(arrival.wait(|| panic!("nothing to wait for")));
        let (receipt, arrival) = pair();
        drop(receipt);
        assert!(!arrival.wait(|| panic!("nothing to wait for")));
        let (receipt, arrival) = pair();
        assert!(arrival.wait(|| receipt.arrived()));
    }
}
