use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use interprocess::local_socket::{Listener, Stream, prelude::*};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::IO::CancelIoEx;

const CANCEL_PAUSE: Duration = Duration::from_millis(10);

#[derive(Default)]
struct AcceptState {
    running: bool,
    instance_in_accept: Option<usize>,
}

#[derive(Default)]
pub(crate) struct PipeAccept {
    state: Mutex<AcceptState>,
    #[cfg(test)]
    pub(crate) order: accept_order::AcceptOrder,
}

pub(crate) struct RunningAcceptLoop<'a>(&'a PipeAccept);

struct InstanceInAccept<'a>(&'a PipeAccept);

impl PipeAccept {
    fn state(&self) -> MutexGuard<'_, AcceptState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use = "the accept loop runs until this is dropped"]
    pub(crate) fn enter(&self) -> RunningAcceptLoop<'_> {
        self.state().running = true;
        RunningAcceptLoop(self)
    }

    pub(crate) fn accept(&self, listener: &Listener) -> io::Result<Stream> {
        let Listener::NamedPipe(pipe) = listener;
        let instance = pipe.inner().as_raw_handle() as usize;
        self.state().instance_in_accept = Some(instance);
        let _in_accept = InstanceInAccept(self);
        #[cfg(test)]
        self.order.before_accept();
        listener.accept()
    }

    pub(crate) fn stop_after_shutdown_is_raised(&self) {
        while !self.left_after_a_cancel() {
            std::thread::sleep(CANCEL_PAUSE);
        }
    }

    fn left_after_a_cancel(&self) -> bool {
        let state = self.state();
        if let Some(instance) = state.instance_in_accept {
            unsafe { CancelIoEx(instance as HANDLE, std::ptr::null()) };
        }
        let left = !state.running;
        drop(state);
        #[cfg(test)]
        self.order.cancel_attempted();
        left
    }
}

impl Drop for RunningAcceptLoop<'_> {
    fn drop(&mut self) {
        self.0.state().running = false;
    }
}

impl Drop for InstanceInAccept<'_> {
    fn drop(&mut self) {
        self.0.state().instance_in_accept = None;
    }
}

#[cfg(test)]
pub(crate) mod accept_order {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    const DEADLINE: Duration = Duration::from_secs(30);

    struct HeldAccept {
        reached: Sender<()>,
        released: Receiver<()>,
    }

    #[derive(Default)]
    pub(crate) struct AcceptOrder {
        held: Mutex<Option<HeldAccept>>,
        release: Mutex<Option<Sender<()>>>,
    }

    pub(crate) struct NextAccept(Receiver<()>);

    impl NextAccept {
        pub(crate) fn wait_until_held(&self) {
            self.0
                .recv_timeout(DEADLINE)
                .expect("the accept loop never came back to accept");
        }
    }

    impl AcceptOrder {
        pub(crate) fn hold_next_accept_until_a_cancel(&self) -> NextAccept {
            let (reached, held) = channel();
            let (release, released) = channel();
            *self.release.lock().unwrap() = Some(release);
            *self.held.lock().unwrap() = Some(HeldAccept { reached, released });
            NextAccept(held)
        }

        pub(super) fn before_accept(&self) {
            let held = self.held.lock().unwrap().take();
            if let Some(held) = held {
                let _ = held.reached.send(());
                let _ = held.released.recv();
            }
        }

        pub(super) fn cancel_attempted(&self) {
            if let Some(release) = self.release.lock().unwrap().take() {
                let _ = release.send(());
            }
        }
    }

    pub(crate) fn assert_returns(what: &str, stop: impl FnOnce() + Send + 'static) {
        let (returned, outcome) = channel();
        std::thread::spawn(move || {
            stop();
            let _ = returned.send(());
        });
        assert!(
            outcome.recv_timeout(DEADLINE).is_ok(),
            "{what} never returned"
        );
    }
}
