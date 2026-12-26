use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

pub const REFUSED: &str = "ssh: you declined the question, so the connection was not made.";
pub const CANCELED: &str = "ssh: the connection was canceled.";
pub const CUT: &str = "The host closed the connection after your last answer, so it asks again.";
const HOST_CHECKS_AN_ANSWER_WITHIN: Duration = Duration::from_secs(30);
const FRESH_LOGIN_AFTER: Duration = Duration::from_secs(10);
pub const UNATTENDED: &str =
    "ssh: this connection needs an answer from you. Connect again to give it.";

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionKind {
    Secret,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub kind: QuestionKind,
    pub destination: String,
    pub text: String,
    pub after_a_cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Given(Secret),
    Refused,
    Unavailable(String),
}

pub trait Asker: Send + Sync {
    fn ask(&self, question: &Question, canceled: &dyn Fn() -> bool) -> Answer;
}

struct Unattended;

impl Asker for Unattended {
    fn ask(&self, _: &Question, _: &dyn Fn() -> bool) -> Answer {
        Answer::Unavailable(UNATTENDED.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Refused,
    Canceled,
}

impl Stop {
    pub const fn message(&self) -> &'static str {
        match self {
            Self::Refused => REFUSED,
            Self::Canceled => CANCELED,
        }
    }
}

struct Inner {
    askpass: Option<PathBuf>,
    asker: Box<dyn Asker>,
    settled: AtomicBool,
    unanswered: AtomicBool,
    reconnect_asker: Mutex<Option<Box<dyn Asker>>>,
    reconnect_serial: AtomicUsize,
    stop: Mutex<Option<Stop>>,
    missing_at: Mutex<Option<String>>,
}

#[derive(Clone)]
pub struct Questions(Arc<Inner>);

impl fmt::Debug for Questions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Questions(..)")
    }
}

impl Questions {
    pub fn to(asker: impl Asker + 'static) -> Self {
        Self(Arc::new(Inner {
            askpass: None,
            asker: Box::new(asker),
            settled: AtomicBool::new(false),
            unanswered: AtomicBool::new(false),
            reconnect_asker: Mutex::default(),
            reconnect_serial: AtomicUsize::new(0),
            stop: Mutex::new(None),
            missing_at: Mutex::new(None),
        }))
    }

    #[must_use]
    pub fn through(mut self, askpass: PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.0) {
            inner.askpass = Some(askpass);
        }
        self
    }

    pub(super) fn askpass(&self) -> io::Result<PathBuf> {
        self.0
            .askpass
            .clone()
            .map_or_else(std::env::current_exe, Ok)
    }

    pub fn unattended() -> Self {
        Self::to(Unattended)
    }

    pub fn settle(&self) {
        self.0.settled.store(true, Ordering::Release);
    }

    pub fn cancel(&self) {
        lock(&self.0.stop).get_or_insert(Stop::Canceled);
    }

    pub fn stopped(&self) -> Option<Stop> {
        lock(&self.0.stop).clone()
    }

    pub fn went_unanswered(&self) -> bool {
        self.0.unanswered.load(Ordering::Acquire)
    }

    pub(crate) fn offer_reconnect(&self, asker: impl Asker + 'static) -> bool {
        let mut offered = lock(&self.0.reconnect_asker);
        if !self.0.unanswered.swap(false, Ordering::AcqRel) {
            return false;
        }
        *offered = Some(Box::new(asker));
        self.0.reconnect_serial.fetch_add(1, Ordering::Release);
        true
    }

    pub(super) fn reconnect_serial(&self) -> usize {
        self.0.reconnect_serial.load(Ordering::Acquire)
    }

    pub fn note_missing(&self, address: &str) {
        *lock(&self.0.missing_at) = Some(address.to_owned());
    }

    pub fn paneflow_is_missing_at(&self) -> Option<String> {
        lock(&self.0.missing_at).clone()
    }

    pub fn put(&self, question: &Question, abandoned: &dyn Fn() -> bool) -> Answer {
        let answer = if self.0.settled.load(Ordering::Acquire) {
            let offered = lock(&self.0.reconnect_asker).take();
            match offered.map(|asker| asker.ask(question, abandoned)) {
                Some(Answer::Given(value)) => Answer::Given(value),
                Some(Answer::Unavailable(message)) => Answer::Unavailable(message),
                Some(Answer::Refused) | None => Answer::Unavailable(UNATTENDED.into()),
            }
        } else {
            self.0
                .asker
                .ask(question, &|| abandoned() || self.stopped().is_some())
        };
        match &answer {
            Answer::Refused if !abandoned() => {
                lock(&self.0.stop).get_or_insert(Stop::Refused);
            }
            Answer::Unavailable(_) => self.0.unanswered.store(true, Ordering::Release),
            Answer::Refused | Answer::Given(_) => {}
        }
        answer
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Remembered {
    asked: String,
    answer: Secret,
    used: bool,
}

struct Undelivered {
    asked: String,
    answer: Secret,
}

#[derive(Default)]
struct LoginState {
    trusted: Vec<Remembered>,
    undelivered: Option<Undelivered>,
    wants_a_fresh_login: bool,
    secret_given_in_this_attempt: bool,
    cut_after_a_secret: bool,
    asking_since: Option<Instant>,
    asked_for: Duration,
    last_answer: Option<Instant>,
    asked_in_this_attempt: bool,
    unavailable: Option<String>,
}

pub(super) struct LoginQuestions {
    questions: Questions,
    destination: String,
    state: Mutex<LoginState>,
    one_at_a_time: Mutex<()>,
}

impl LoginQuestions {
    pub(super) fn new(questions: Questions, destination: String) -> Self {
        Self {
            questions,
            destination,
            state: Mutex::default(),
            one_at_a_time: Mutex::default(),
        }
    }

    pub(super) fn begin_attempt(&self) {
        let mut state = lock(&self.state);
        state.asked_in_this_attempt = false;
        state.wants_a_fresh_login = false;
        state.cut_after_a_secret |= state.secret_given_in_this_attempt;
        state.secret_given_in_this_attempt = false;
        for trusted in &mut state.trusted {
            trusted.used = false;
        }
    }

    pub(super) fn wants_a_fresh_login(&self) -> bool {
        lock(&self.state).wants_a_fresh_login
    }

    pub(super) fn asked_in_this_attempt(&self) -> bool {
        lock(&self.state).asked_in_this_attempt
    }

    pub(super) fn time_with_the_user(&self) -> Duration {
        let state = lock(&self.state);
        state.asked_for
            + state
                .asking_since
                .map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub(super) fn host_is_too_slow(&self, started: Instant, timeout: Duration) -> bool {
        let state = lock(&self.state);
        if state.asking_since.is_some() {
            return false;
        }
        match state.last_answer {
            Some(answered) if answered > started => {
                answered.elapsed() >= timeout.max(HOST_CHECKS_AN_ANSWER_WITHIN)
            }
            _ => started.elapsed() >= timeout,
        }
    }

    pub(super) fn gave_a_secret_in_this_attempt(&self) -> bool {
        lock(&self.state).secret_given_in_this_attempt
    }

    pub(super) fn failure(&self) -> Option<String> {
        self.questions
            .stopped()
            .map(|stop| stop.message().to_owned())
            .or_else(|| lock(&self.state).unavailable.clone())
    }

    fn known(&self, kind: QuestionKind, asked: &str) -> Option<Secret> {
        let mut state = lock(&self.state);
        if kind == QuestionKind::Secret {
            let answer = state
                .undelivered
                .take_if(|undelivered| undelivered.asked == asked)?
                .answer;
            state.secret_given_in_this_attempt = true;
            return Some(answer);
        }
        let known = state
            .trusted
            .iter()
            .position(|trusted| trusted.asked == asked)?;
        if state.trusted[known].used {
            state.trusted.remove(known);
            return None;
        }
        state.trusted[known].used = true;
        Some(state.trusted[known].answer.clone())
    }

    pub(super) fn answer(
        &self,
        kind: QuestionKind,
        asked: &str,
        abandoned: &dyn Fn() -> bool,
    ) -> Option<Secret> {
        let _turn = lock(&self.one_at_a_time);
        if abandoned() || self.failure().is_some() {
            return None;
        }
        lock(&self.state).asked_in_this_attempt = true;
        if let Some(answer) = self.known(kind, asked) {
            lock(&self.state).last_answer = Some(Instant::now());
            return Some(answer);
        }
        let after_a_cut = {
            let mut state = lock(&self.state);
            state.asking_since = Some(Instant::now());
            kind == QuestionKind::Secret && std::mem::take(&mut state.cut_after_a_secret)
        };
        let question = Question {
            kind,
            destination: self.destination.clone(),
            text: printable(asked),
            after_a_cut,
        };
        let answer = self.questions.put(&question, abandoned);
        let mut state = lock(&self.state);
        let waited = state
            .asking_since
            .take()
            .map_or(Duration::ZERO, |since| since.elapsed());
        state.asked_for += waited;
        state.last_answer = Some(Instant::now());
        match answer {
            Answer::Given(answer) if kind == QuestionKind::Confirm => {
                if names_a_host_key(asked) {
                    state.trusted.push(Remembered {
                        asked: asked.to_owned(),
                        answer: answer.clone(),
                        used: true,
                    });
                }
                Some(answer)
            }
            Answer::Given(answer)
                if waited >= FRESH_LOGIN_AFTER
                    && !state.secret_given_in_this_attempt
                    && fits_another_login(asked) =>
            {
                state.undelivered = Some(Undelivered {
                    asked: asked.to_owned(),
                    answer,
                });
                state.wants_a_fresh_login = true;
                None
            }
            Answer::Given(answer) => {
                state.secret_given_in_this_attempt = true;
                Some(answer)
            }
            Answer::Refused => None,
            Answer::Unavailable(reason) => {
                state.unavailable = Some(reason);
                None
            }
        }
    }
}

fn names_a_host_key(asked: &str) -> bool {
    asked.contains("key fingerprint is")
}

fn fits_another_login(asked: &str) -> bool {
    let asked = asked.trim();
    let bare = asked
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(") "))
        .map_or(asked, |(_, rest)| rest);
    !asked.contains('\n')
        && (asked.starts_with("Enter passphrase for key '")
            || bare.ends_with("'s password:")
            || bare == "Password:")
}

fn printable(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settled_ssh_connection_asks_once_after_an_explicit_retry() {
        struct Counted(Arc<AtomicUsize>);
        impl Asker for Counted {
            fn ask(&self, _: &Question, _: &dyn Fn() -> bool) -> Answer {
                self.0.fetch_add(1, Ordering::Relaxed);
                Answer::Given(Secret::new("fixture answer".into()))
            }
        }

        let asked = Arc::new(AtomicUsize::new(0));
        let questions = Questions::to(Counted(Arc::clone(&asked)));
        questions.settle();
        let prompt = Question {
            kind: QuestionKind::Secret,
            destination: "lab".into(),
            text: "Password:".into(),
            after_a_cut: false,
        };
        assert!(!questions.offer_reconnect(Counted(Arc::clone(&asked))));
        assert!(matches!(
            questions.put(&prompt, &|| false),
            Answer::Unavailable(_)
        ));
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        assert!(questions.offer_reconnect(Counted(Arc::clone(&asked))));
        assert!(!questions.offer_reconnect(Counted(Arc::clone(&asked))));
        assert!(matches!(
            questions.put(&prompt, &|| false),
            Answer::Given(_)
        ));
        assert!(matches!(
            questions.put(&prompt, &|| false),
            Answer::Unavailable(_)
        ));
        assert_eq!(asked.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn only_a_lasting_password_waits_for_another_login() {
        for lasting in [
            "Enter passphrase for key '/k': ",
            "me@lab's password: ",
            "(me@lab) Password: ",
            "Password:",
        ] {
            assert!(fits_another_login(lasting), "{lasting}");
        }
        for tied in [
            "(me@lab) Verification code: ",
            "One-time password:",
            "Enter PIN for ED25519-SK key /k: ",
            "Challenge 1234\nPassword:",
        ] {
            assert!(!fits_another_login(tied), "{tied}");
        }
    }

    #[test]
    fn only_a_host_key_answer_serves_twice() {
        let key = "ED25519 key fingerprint is SHA256:abc.\nContinue (yes/no/[fingerprint])?";
        for (kind, asked, twice) in [
            (QuestionKind::Confirm, key, true),
            (QuestionKind::Confirm, "Allow use of key /k?", false),
            (QuestionKind::Secret, "me@lab's password: ", false),
        ] {
            struct Always(Arc<Mutex<u32>>);
            impl Asker for Always {
                fn ask(&self, _: &Question, _: &dyn Fn() -> bool) -> Answer {
                    *lock(&self.0) += 1;
                    Answer::Given(Secret::new("yes".into()))
                }
            }
            let times = Arc::new(Mutex::new(0));
            let login =
                LoginQuestions::new(Questions::to(Always(Arc::clone(&times))), "me@lab".into());
            for _ in 0..2 {
                login.begin_attempt();
                assert!(login.answer(kind, asked, &|| false).is_some());
            }
            assert_eq!(*lock(&times), if twice { 1 } else { 2 }, "{asked}");
        }
    }
}
