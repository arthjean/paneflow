use super::*;
use std::io::{BufRead, BufReader, Cursor};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};

const HANG: Duration = Duration::from_secs(90);
const STALL: Duration = Duration::from_secs(5);
const PAUSE_UNDER_STALL: Duration = Duration::from_millis(150);
const SCALED_OLD_GLOBAL: Duration = Duration::from_millis(800);
const SLOW_CHUNKS: usize = 10;
const LONGER_THAN_THE_STALL: Duration = Duration::from_secs(6);

#[derive(Clone)]
enum Reply {
    Redirect(String),
    Body {
        bytes: Vec<u8>,
        chunks: usize,
        pause: Duration,
    },
    StallAfter {
        bytes: Vec<u8>,
        sent: usize,
        hold: Duration,
    },
    NeverEnding {
        pause: Duration,
    },
    NeverAnswering,
    SilentUntil(Arc<Mutex<()>>),
    TricklingOnceReadInto {
        bytes: Vec<u8>,
        file: PathBuf,
        lasts: Duration,
        pause: Duration,
    },
}

struct Server {
    base: String,
}

impl Server {
    fn start(routes: impl Fn(&str, &str) -> Option<Reply> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let routes = Arc::new(routes);
        let base_for_thread = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let routes = routes.clone();
                let base = base_for_thread.clone();
                std::thread::spawn(move || serve(stream, &base, routes.as_ref()));
            }
        });
        Self { base }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

fn serve(
    stream: TcpStream,
    base: &str,
    routes: &(dyn Fn(&str, &str) -> Option<Reply> + Send + Sync),
) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
            break;
        }
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut stream = stream;
    match routes(base, &path) {
        None => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
        Some(Reply::Redirect(location)) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            );
        }
        Some(Reply::Body {
            bytes,
            chunks,
            pause,
        }) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .as_bytes(),
            );
            let size = bytes.len().div_ceil(chunks.max(1)).max(1);
            for (index, chunk) in bytes.chunks(size).enumerate() {
                if index > 0 {
                    std::thread::sleep(pause);
                }
                if stream
                    .write_all(chunk)
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    return;
                }
            }
        }
        Some(Reply::StallAfter { bytes, sent, hold }) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .as_bytes(),
            );
            let _ = stream.write_all(&bytes[..sent]);
            let _ = stream.flush();
            std::thread::sleep(hold);
        }
        Some(Reply::NeverEnding { pause }) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    1 << 20
                )
                .as_bytes(),
            );
            while stream.write_all(b".").and_then(|()| stream.flush()).is_ok() {
                std::thread::sleep(pause);
            }
        }
        Some(Reply::NeverAnswering) => {
            while stream.write_all(b"HTTP/1.1 103 \r\n\r\n").is_ok() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Some(Reply::SilentUntil(released)) => {
            drop(released.lock());
        }
        Some(Reply::TricklingOnceReadInto {
            bytes,
            file,
            lasts,
            pause,
        }) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .as_bytes(),
            );
            let mut read_since = None;
            let mut sent = 0;
            while read_since.is_none_or(|since: Instant| since.elapsed() < lasts) {
                assert!(sent < bytes.len(), "the client never read what it received");
                if stream
                    .write_all(&bytes[sent..=sent])
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    return;
                }
                sent += 1;
                std::thread::sleep(pause);
                if read_since.is_none() && std::fs::metadata(&file).is_ok_and(|it| it.len() > 0) {
                    read_since = Some(Instant::now());
                }
            }
            let _ = stream.write_all(&bytes[sent..]);
        }
    }
}

pub(crate) fn never_answering_server() -> String {
    Server::start(|_, _| Some(Reply::NeverAnswering)).base
}

fn outcome_of<T: Send + 'static>(request: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || done.send(request()));
    result
        .recv_timeout(HANG)
        .expect("the request outlived its limits")
}

fn download_outcome(server: &Server, transfer: AssetTransfer) -> (anyhow::Error, Vec<PathBuf>) {
    let url = server.url("/asset.tar.gz");
    let key = Signer::new().public;
    outcome_of(move || {
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("asset.tar.gz");
        let error = download_verified_asset_with(&url, &dest, 1 << 20, "test", &transfer, &[key])
            .expect_err("the download fails");
        let left = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|entry| entry.expect("entry").path())
            .collect();
        (error, left)
    })
}

fn loopback_http(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
}

fn test_transfer(total: Duration) -> AssetTransfer {
    AssetTransfer {
        http: HttpTimeouts {
            total,
            connect: Some(Duration::from_secs(5)),
            send_request: Some(Duration::from_secs(5)),
            stall: Some(STALL),
        },
        redirect_allowed: loopback_http,
    }
}

struct Signer {
    public: PublicKey,
    pair: minisign::KeyPair,
}

impl Signer {
    fn new() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let text = pair.pk.to_box().expect("public box").into_string();
        let public = PublicKey::from_base64(text.lines().nth(1).expect("key line")).expect("key");
        Self { public, pair }
    }

    fn sign(&self, data: &[u8]) -> Vec<u8> {
        minisign::sign(
            Some(&self.pair.pk),
            &self.pair.sk,
            Cursor::new(data),
            None,
            None,
        )
        .expect("sign")
        .into_string()
        .into_bytes()
    }
}

fn payload() -> Vec<u8> {
    (0..64 * 1024).map(|i| (i % 251) as u8).collect()
}

fn slow_asset_server(payload: Vec<u8>, signature: Vec<u8>) -> Server {
    Server::start(move |_, path| match path {
        "/asset.tar.gz" => Some(Reply::Body {
            bytes: payload.clone(),
            chunks: SLOW_CHUNKS,
            pause: PAUSE_UNDER_STALL,
        }),
        "/asset.tar.gz.minisig" => Some(Reply::Body {
            bytes: signature.clone(),
            chunks: 1,
            pause: Duration::ZERO,
        }),
        "/never-ending" => Some(Reply::NeverEnding {
            pause: PAUSE_UNDER_STALL,
        }),
        _ => None,
    })
}

#[test]
fn a_slow_transfer_longer_than_the_stall_limit_completes() {
    let signer = Signer::new();
    let payload = payload();
    let server = slow_asset_server(payload.clone(), signer.sign(&payload));

    let old = get_following_redirects(
        &server.url("/never-ending"),
        HttpTimeouts::within(SCALED_OLD_GLOBAL),
        loopback_http,
    )
    .and_then(|mut answer| Ok(answer.body_mut().read_to_vec()?))
    .expect_err("the previous whole-request timeout aborts a transfer that never stalls");
    assert!(format!("{old:#}").contains("timeout: global"), "{old:#}");

    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("asset.tar.gz");
    let slow = Reply::TricklingOnceReadInto {
        bytes: payload.clone(),
        file: dir.path().join("asset.tar.gz.partial"),
        lasts: LONGER_THAN_THE_STALL,
        pause: PAUSE_UNDER_STALL,
    };
    let signature = Reply::Body {
        bytes: signer.sign(&payload),
        chunks: 1,
        pause: Duration::ZERO,
    };
    let server = Server::start(move |_, path| match path {
        "/asset.tar.gz" => Some(slow.clone()),
        "/asset.tar.gz.minisig" => Some(signature.clone()),
        _ => None,
    });
    let started = Instant::now();
    download_verified_asset_with(
        &server.url("/asset.tar.gz"),
        &dest,
        1 << 20,
        "test",
        &test_transfer(Duration::from_secs(120)),
        std::slice::from_ref(&signer.public),
    )
    .expect("a transfer whose pauses stay under the stall limit completes");
    assert!(started.elapsed() > STALL);
    assert_eq!(std::fs::read(&dest).expect("dest"), payload);
    assert!(!dir.path().join("asset.tar.gz.partial").exists());
}

#[test]
fn a_server_that_never_stops_answering_fails_at_the_request_limit() {
    let server = Server::start(|_, _| Some(Reply::NeverAnswering));
    let (error, left) = download_outcome(&server, test_transfer(HANG * 10));
    assert!(
        format!("{error:#}").contains("timeout: send request"),
        "{error:#}"
    );
    assert_eq!(left, Vec::<PathBuf>::new());
}

#[test]
fn a_server_silent_after_the_request_fails_at_the_request_limit() {
    let released = Arc::new(Mutex::new(()));
    let held = released.lock().expect("lock");
    let silent = released.clone();
    let server = Server::start(move |_, _| Some(Reply::SilentUntil(silent.clone())));
    let (error, left) = download_outcome(&server, test_transfer(HANG * 10));
    assert!(
        format!("{error:#}").contains("timeout: send request"),
        "{error:#}"
    );
    assert_eq!(left, Vec::<PathBuf>::new());
    drop(held);
}

#[test]
fn redirects_share_the_total_limit_of_their_request() {
    let pause = Duration::from_secs(1);
    let server = Server::start(move |base, path| {
        std::thread::sleep(pause);
        Some(Reply::Redirect(format!("{base}{path}/again")))
    });
    let url = server.url("/hop");
    let error = outcome_of(move || {
        get_following_redirects(&url, HttpTimeouts::within(pause * 5 / 2), loopback_http)
            .map(drop)
            .expect_err("the redirects take longer than the whole request may")
    });
    assert!(
        format!("{error:#}").contains("timeout: global"),
        "{error:#}"
    );
}

#[test]
fn a_body_that_still_arrives_after_the_total_limit_is_not_read_to_its_end() {
    let size = 32 << 20;
    let server = Server::start(move |_, _| {
        Some(Reply::Body {
            bytes: vec![b'.'; size],
            chunks: 1,
            pause: Duration::ZERO,
        })
    });
    let url = server.url("/asset");
    let error = outcome_of(move || {
        let total = Duration::from_secs(3);
        let deadline = Instant::now() + total;
        let mut answer = get_following_redirects(&url, HttpTimeouts::within(total), loopback_http)
            .expect("the answer starts in time");
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()) + total);
        copy_bounded(
            answer.body_mut().as_reader(),
            &mut std::io::sink(),
            size as u64,
            "test",
        )
        .expect_err("the limit ends a body that never pauses")
    });
    assert_eq!(UpdateError::classify(&error), UpdateError::Timeout);
    assert!(
        format!("{error:#}").contains("took longer than"),
        "{error:#}"
    );
}

#[test]
fn a_server_that_stops_sending_fails_at_the_stall_limit() {
    let signer = Signer::new();
    let payload = payload();
    let signature = signer.sign(&payload);
    let hold = Duration::from_secs(120);
    let server = Server::start(move |_, path| match path {
        "/asset.tar.gz" => Some(Reply::StallAfter {
            bytes: payload.clone(),
            sent: 1024,
            hold,
        }),
        "/asset.tar.gz.minisig" => Some(Reply::Body {
            bytes: signature.clone(),
            chunks: 1,
            pause: Duration::ZERO,
        }),
        _ => None,
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("asset.tar.gz");
    let started = Instant::now();
    let err = download_verified_asset_with(
        &server.url("/asset.tar.gz"),
        &dest,
        1 << 20,
        "test",
        &test_transfer(Duration::from_secs(30)),
        std::slice::from_ref(&signer.public),
    )
    .expect_err("a stalled transfer fails");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= STALL && elapsed < hold,
        "failed after {elapsed:?}"
    );
    assert_eq!(UpdateError::classify(&err), UpdateError::Timeout, "{err:#}");
    assert!(!dest.exists());
    assert!(!dir.path().join("asset.tar.gz.partial").exists());
}

#[test]
fn a_transfer_past_the_total_cap_fails_even_when_it_never_stalls() {
    let signer = Signer::new();
    let payload = payload();
    let server = slow_asset_server(payload.clone(), signer.sign(&payload));
    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("asset.tar.gz");
    let err = download_verified_asset_with(
        &server.url("/asset.tar.gz"),
        &dest,
        1 << 20,
        "test",
        &test_transfer(PAUSE_UNDER_STALL * 3),
        std::slice::from_ref(&signer.public),
    )
    .expect_err("the copy loop enforces the total cap");
    assert_eq!(UpdateError::classify(&err), UpdateError::Timeout, "{err:#}");
    assert!(format!("{err:#}").contains("took longer than"), "{err:#}");
    assert!(!dest.exists());
    assert!(!dir.path().join("asset.tar.gz.partial").exists());
}

#[test]
fn redirects_are_followed_hop_by_hop_and_each_target_is_checked() {
    let signer = Signer::new();
    let payload = payload();
    let signature = signer.sign(&payload);
    let served = payload.clone();
    let server = Server::start(move |base, path| {
        if let Some(rest) = path.strip_prefix("/hop/") {
            let (left, suffix) = rest.split_once('/').unwrap_or((rest, ""));
            let left: usize = left.parse().ok()?;
            let next = if left == 0 {
                format!("{base}/asset.tar.gz{suffix}")
            } else {
                format!("{base}/hop/{}/{suffix}", left - 1)
            };
            return Some(Reply::Redirect(next));
        }
        match path {
            "/asset.tar.gz" => Some(Reply::Body {
                bytes: served.clone(),
                chunks: 1,
                pause: Duration::ZERO,
            }),
            "/asset.tar.gz.minisig" => Some(Reply::Body {
                bytes: signature.clone(),
                chunks: 1,
                pause: Duration::ZERO,
            }),
            "/elsewhere" => Some(Reply::Redirect("http://127.0.0.2:9/asset".to_string())),
            "/downgrade" => Some(Reply::Redirect("https://evil.example/asset".to_string())),
            _ => None,
        }
    });
    let transfer = test_transfer(Duration::from_secs(30));
    let keys = std::slice::from_ref(&signer.public);
    let dir = tempfile::tempdir().expect("tempdir");

    let five = dir.path().join("five");
    download_verified_asset_with(
        &server.url("/hop/4/"),
        &five,
        1 << 20,
        "test",
        &transfer,
        keys,
    )
    .expect("five redirects are followed");
    assert_eq!(std::fs::read(&five).expect("five"), payload);

    let six = dir.path().join("six");
    let err = download_verified_asset_with(
        &server.url("/hop/5/"),
        &six,
        1 << 20,
        "test",
        &transfer,
        keys,
    )
    .expect_err("a sixth redirect is refused");
    assert!(
        format!("{err:#}").contains("gave up after 5 redirects"),
        "{err:#}"
    );
    assert!(!six.exists());

    for refused in ["/elsewhere", "/downgrade"] {
        let dest = dir.path().join("refused");
        let err = download_verified_asset_with(
            &server.url(refused),
            &dest,
            1 << 20,
            "test",
            &transfer,
            keys,
        )
        .expect_err("a redirect outside the allowed hosts is refused");
        assert!(
            format!("{err:#}").contains("refusing a redirect"),
            "{err:#}"
        );
        assert!(!dest.exists());
    }
}

#[test]
fn an_invalid_signature_refuses_the_install_and_leaves_no_file() {
    let signer = Signer::new();
    let impostor = Signer::new();
    let payload = payload();
    let signature = impostor.sign(&payload);
    let server = Server::start(move |_, path| {
        let bytes = match path {
            "/asset.tar.gz" => payload.clone(),
            "/asset.tar.gz.minisig" => signature.clone(),
            _ => return None,
        };
        Some(Reply::Body {
            bytes,
            chunks: 1,
            pause: Duration::ZERO,
        })
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("asset.tar.gz");
    let err = download_verified_asset_with(
        &server.url("/asset.tar.gz"),
        &dest,
        1 << 20,
        "test",
        &test_transfer(Duration::from_secs(30)),
        std::slice::from_ref(&signer.public),
    )
    .expect_err("a signature from an untrusted key is refused");
    assert!(
        matches!(
            UpdateError::classify(&err),
            UpdateError::IntegrityMismatch { .. }
        ),
        "{err:#}"
    );
    assert!(!dest.exists(), "the destination is never created");
    assert!(
        !dir.path().join("asset.tar.gz.partial").exists(),
        "the partial download is removed"
    );
}

#[test]
fn the_release_transfer_streams_without_a_whole_request_deadline() {
    assert!((ASSET_TRANSFER.redirect_allowed)(
        "https://release-assets.githubusercontent.com/x"
    ));
    assert!(!(ASSET_TRANSFER.redirect_allowed)(
        "http://release-assets.githubusercontent.com/x"
    ));
    assert!(!(ASSET_TRANSFER.redirect_allowed)("https://evil.example/x"));
    let http = ASSET_TRANSFER.http;
    assert_eq!(http.total, Duration::from_secs(15 * 60));
    assert_eq!(http.connect, Some(Duration::from_secs(30)));
    assert_eq!(http.send_request, Some(Duration::from_secs(30)));
    assert_eq!(http.stall, Some(Duration::from_secs(60)));
}

#[test]
fn append_suffix_preserves_full_name() {
    assert_eq!(
        append_suffix(Path::new("/tmp/foo.tar.gz"), ".partial").unwrap(),
        PathBuf::from("/tmp/foo.tar.gz.partial")
    );
}

#[test]
fn append_suffix_rejects_pathless_input() {
    assert!(append_suffix(Path::new("/"), ".partial").is_err());
}
