use std::time::{Duration, Instant};

use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, RustlsConnector,
    TcpConnector, Transport,
};
use ureq::{Agent, Error, Timeout};

const SEND_CHUNK_BYTES: usize = 16 * 1024;

pub fn agent_within(limit: Duration) -> Agent {
    agent_until(Instant::now() + limit, Agent::config_builder())
}

pub fn agent_until(deadline: Instant, config: ConfigBuilder<AgentScope>) -> Agent {
    let wire = ().chain(ConnectProxyConnector::default()).chain(TcpConnector::default());
    agent_over(wire, deadline, config)
}

fn agent_over(wire: impl Connector, deadline: Instant, config: ConfigBuilder<AgentScope>) -> Agent {
    let config = config
        .timeout_global(Some(deadline.saturating_duration_since(Instant::now())))
        .build();
    let connector = wire
        .chain(DeadlineConnector { deadline })
        .chain(RustlsConnector::default());
    Agent::with_parts(config, connector, DefaultResolver::default())
}

#[derive(Debug)]
struct DeadlineConnector {
    deadline: Instant,
}

impl<In: Transport> Connector<In> for DeadlineConnector {
    type Out = DeadlineTransport<In>;

    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        Ok(chained.map(|inner| DeadlineTransport {
            inner,
            deadline: self.deadline,
        }))
    }
}

#[derive(Debug)]
struct DeadlineTransport<T> {
    inner: T,
    deadline: Instant,
}

impl<T> DeadlineTransport<T> {
    fn time_left(&self, step: NextTimeout) -> Result<NextTimeout, Error> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        let next = if left < *step.after {
            NextTimeout {
                after: left.into(),
                reason: Timeout::Global,
            }
        } else {
            step
        };
        if next.after.is_zero() {
            Err(Error::Timeout(next.reason))
        } else {
            Ok(next)
        }
    }
}

impl<T: Transport> Transport for DeadlineTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, step: NextTimeout) -> Result<(), Error> {
        let mut sent = 0;
        while sent < amount {
            let size = SEND_CHUNK_BYTES.min(amount - sent);
            let left = self.time_left(step)?;
            if sent > 0 {
                self.inner
                    .buffers()
                    .output()
                    .copy_within(sent..sent + size, 0);
            }
            self.inner.transmit_output(size, left)?;
            sent += size;
        }
        Ok(())
    }

    fn await_input(&mut self, step: NextTimeout) -> Result<bool, Error> {
        let left = self.time_left(step)?;
        self.inner.await_input(left)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

#[cfg(test)]
mod tests;
