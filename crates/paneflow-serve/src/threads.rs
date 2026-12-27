use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const JOIN_POLL: Duration = Duration::from_millis(10);

pub(crate) fn reap(threads: &mut Vec<JoinHandle<()>>) {
    let (ended, running) = threads.drain(..).partition(JoinHandle::is_finished);
    *threads = running;
    join_until(ended, Instant::now());
}

pub(crate) fn join_until(threads: Vec<JoinHandle<()>>, deadline: Instant) {
    for thread in threads {
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(JOIN_POLL);
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}
