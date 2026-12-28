use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use ureq::unversioned::transport::LazyBuffers;

const LIMIT: Duration = Duration::from_secs(3);
const HANG: Duration = Duration::from_secs(60);
const INTERIM_ANSWER: &[u8] = b"HTTP/1.1 103 \r\n\r\n";
const LARGER_THAN_EVERY_BUFFER: usize = 32 * 1024 * 1024;

fn serve(answer: impl FnOnce(TcpStream) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || answer(listener.accept().unwrap().0));
    address.to_string()
}

fn read_request(stream: &TcpStream) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() > 2 {
        line.clear();
    }
}

fn send_until_refused(mut stream: TcpStream, bytes: &[u8]) {
    while stream.write_all(bytes).is_ok() {
        thread::sleep(Duration::from_millis(1));
    }
}

fn never_answers(stream: TcpStream) {
    read_request(&stream);
    send_until_refused(stream, INTERIM_ANSWER);
}

fn outcome<T: Send + 'static>(request: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    thread::spawn(move || done.send(request()));
    result
        .recv_timeout(HANG)
        .expect("the request outlived its limit")
}

#[track_caller]
fn assert_timeout<T>(result: Result<T, Error>, expected: Timeout) {
    match result {
        Err(Error::Timeout(reason)) if reason == expected => {}
        Err(error) => unreachable!("{error:?}"),
        Ok(_) => unreachable!("the request completed"),
    }
}

#[derive(Debug)]
struct AnswersAsTheLimitExpires;

impl Connector for AnswersAsTheLimitExpires {
    type Out = LateAnswers;

    fn connect(&self, _: &ConnectionDetails, _: Option<()>) -> Result<Option<LateAnswers>, Error> {
        Ok(Some(LateAnswers {
            buffers: LazyBuffers::new(1024, 1024),
            interim_left: 3,
        }))
    }
}

#[derive(Debug)]
struct LateAnswers {
    buffers: LazyBuffers,
    interim_left: usize,
}

impl Transport for LateAnswers {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, _: usize, _: NextTimeout) -> Result<(), Error> {
        Ok(())
    }

    fn await_input(&mut self, step: NextTimeout) -> Result<bool, Error> {
        thread::sleep(*step.after);
        let answer = if self.interim_left > 0 {
            self.interim_left -= 1;
            INTERIM_ANSWER
        } else {
            b"HTTP/1.1 204 No Content\r\n\r\n"
        };
        self.buffers.input_append_buf()[..answer.len()].copy_from_slice(answer);
        self.buffers.input_appended(answer.len());
        Ok(true)
    }

    fn is_open(&mut self) -> bool {
        true
    }
}

fn request_answered_as_the_limit_expires(
    total: Duration,
    config: ConfigBuilder<AgentScope>,
) -> Result<(), Error> {
    agent_over(AnswersAsTheLimitExpires, Instant::now() + total, config)
        .get("http://127.0.0.1/")
        .call()
        .map(drop)
}

#[test]
fn an_answer_that_arrives_as_the_deadline_expires_does_not_extend_it() {
    let result = request_answered_as_the_limit_expires(LIMIT, Agent::config_builder());
    assert_timeout(result, Timeout::Global);
}

#[test]
fn an_answer_that_arrives_as_a_step_expires_does_not_extend_it() {
    let config = Agent::config_builder().timeout_send_request(Some(LIMIT));
    let result = request_answered_as_the_limit_expires(HANG, config);
    assert_timeout(result, Timeout::SendRequest);
}

#[test]
fn a_server_that_never_ends_its_interim_answers_stops_at_the_limit() {
    let address = serve(never_answers);
    let result = outcome(move || {
        agent_within(LIMIT)
            .get(format!("http://{address}/"))
            .call()
            .map(drop)
    });
    assert_timeout(result, Timeout::Global);
}

#[test]
fn an_expired_step_stops_the_request_long_before_its_deadline() {
    let address = serve(never_answers);
    let result = outcome(move || {
        let config = Agent::config_builder().timeout_send_request(Some(LIMIT));
        agent_until(Instant::now() + HANG * 10, config)
            .get(format!("http://{address}/"))
            .call()
            .map(drop)
    });
    assert_timeout(result, Timeout::SendRequest);
}

#[test]
fn a_server_silent_after_the_request_stops_at_the_limit() {
    let (release, held) = mpsc::channel::<()>();
    let address = serve(move |stream| {
        read_request(&stream);
        let _ = held.recv();
    });
    let result = outcome(move || {
        agent_within(LIMIT)
            .get(format!("http://{address}/"))
            .call()
            .map(drop)
    });
    assert_timeout(result, Timeout::Global);
    drop(release);
}

#[test]
fn a_body_that_still_arrives_after_the_limit_is_not_read_to_its_end() {
    let address = serve(|mut stream| {
        read_request(&stream);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {LARGER_THAN_EVERY_BUFFER}\r\n\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&vec![b'.'; LARGER_THAN_EVERY_BUFFER]);
    });
    let result = outcome(move || {
        let deadline = Instant::now() + LIMIT;
        let mut response = agent_until(deadline, Agent::config_builder())
            .get(format!("http://{address}/"))
            .call()
            .unwrap();
        let mut body = response.body_mut().as_reader();
        body.read_exact(&mut [0]).unwrap();
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
        std::io::copy(&mut body, &mut std::io::sink()).map_err(Error::from)
    });
    assert_timeout(result, Timeout::Global);
}

#[test]
fn a_tls_record_that_never_completes_stops_at_the_limit() {
    let address = serve(|mut stream| {
        stream.set_nodelay(true).unwrap();
        stream.write_all(&[0x16, 0x03, 0x03, 0x40, 0x00]).unwrap();
        send_until_refused(stream, &[0]);
    });
    let result = outcome(move || {
        agent_within(LIMIT)
            .get(format!("https://{address}/"))
            .call()
            .map(drop)
    });
    assert_timeout(result, Timeout::Global);
}

#[test]
fn a_slow_body_longer_than_the_stall_limit_completes() {
    let address = serve(|mut stream| {
        read_request(&stream);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n");
        for byte in b"slow body." {
            thread::sleep(LIMIT / 6);
            let _ = stream.write_all(&[*byte]);
        }
    });
    let body = outcome(move || {
        let config = Agent::config_builder()
            .timeout_send_request(Some(LIMIT))
            .timeout_recv_body(Some(LIMIT));
        agent_until(Instant::now() + HANG, config)
            .get(format!("http://{address}/"))
            .call()?
            .body_mut()
            .read_to_string()
    });
    assert_eq!(body.unwrap(), "slow body.");
}

#[derive(Debug)]
struct SlowPeer {
    buffers: LazyBuffers,
    received: Vec<u8>,
    pause: Duration,
}

impl Transport for SlowPeer {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, _: NextTimeout) -> Result<(), Error> {
        thread::sleep(self.pause);
        self.received
            .extend_from_slice(&self.buffers.output()[..amount]);
        Ok(())
    }

    fn await_input(&mut self, _: NextTimeout) -> Result<bool, Error> {
        Ok(false)
    }

    fn is_open(&mut self) -> bool {
        true
    }
}

fn send_to_a_slow_peer(limit: Duration, pause: Duration) -> (Vec<u8>, Vec<u8>, Result<(), Error>) {
    let size = SEND_CHUNK_BYTES * 3 + 7;
    let sent: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
    let mut transport = DeadlineTransport {
        inner: SlowPeer {
            buffers: LazyBuffers::new(1024, size),
            received: Vec::new(),
            pause,
        },
        deadline: Instant::now() + limit,
    };
    transport.buffers().output()[..size].copy_from_slice(&sent);
    let step = NextTimeout {
        after: HANG.into(),
        reason: Timeout::SendBody,
    };
    let result = transport.transmit_output(size, step);
    (sent, transport.inner.received, result)
}

#[test]
fn a_large_output_arrives_whole_and_in_order() {
    let (sent, received, result) = send_to_a_slow_peer(HANG, Duration::ZERO);
    result.unwrap();
    assert_eq!(received, sent);
}

#[test]
fn a_peer_that_reads_too_slowly_stops_the_output_at_the_limit() {
    let limit = Duration::from_millis(500);
    let (sent, received, result) = send_to_a_slow_peer(limit, limit);
    assert_timeout(result, Timeout::Global);
    assert_eq!(received, sent[..SEND_CHUNK_BYTES]);
}
