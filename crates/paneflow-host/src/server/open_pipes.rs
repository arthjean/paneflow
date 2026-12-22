use std::time::{Duration, Instant};

use paneflow_wire::Duplex;
use paneflow_wire::transport::AcceptedPipe;

const LAST_ANSWERS: Duration = Duration::from_millis(250);
const POLL: Duration = Duration::from_millis(5);

#[derive(Default)]
pub(crate) struct OpenPipes(Vec<AcceptedPipe>);

impl OpenPipes {
    pub(crate) fn track(&mut self, connection: &Duplex) {
        self.0.retain(|pipe| !pipe.is_closed());
        self.0.extend(connection.accepted_pipe());
    }

    pub(crate) fn close(self) {
        let deadline = Instant::now() + LAST_ANSWERS;
        while self.0.iter().any(|pipe| !pipe.is_closed()) && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        for pipe in &self.0 {
            pipe.close();
        }
    }
}
