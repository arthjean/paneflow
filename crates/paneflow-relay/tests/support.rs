use bytes::Bytes;
use futures_util::{Sink, SinkExt, StreamExt};
use iroh::dns::DnsResolver;
use iroh_base::{EndpointId, SecretKey};
use iroh_relay::client::{Client, ClientBuilder};
use iroh_relay::protos::relay::{ClientToRelayMsg, RelayToClientMsg};
use iroh_relay::tls::{CaTlsConfig, default_provider};
use paneflow_relay_protocol::{
    Answer, Declaration, Identity, PairingAccess, PairingSecret, RelayAddress, seal,
};
use rustls::pki_types::CertificateDer;
use std::future::Future;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PATIENCE: Duration = Duration::from_secs(60);
const QUIET: Duration = Duration::from_millis(700);

pub async fn patiently<T>(what: &str, wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(PATIENCE, wait)
        .await
        .unwrap_or_else(|_| gives_up(what))
}

fn gives_up(what: &str) -> ! {
    std::panic::panic_any(format!("nothing happened: {what}"))
}

pub async fn eventually(what: &str, mut holds: impl AsyncFnMut() -> bool) {
    patiently(what, async {
        while !holds().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

#[cfg(not(target_os = "macos"))]
pub fn allow_many_sockets() {
    #[cfg(unix)]
    unsafe {
        let mut limit = std::mem::zeroed();
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
        limit.rlim_cur = limit.rlim_max;
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
    }
}

pub fn free_port() -> u16 {
    static CLAIMS: Mutex<Vec<std::net::TcpListener>> = Mutex::new(Vec::new());
    let first = std::process::id() % 11_000;
    for step in 0..11_000 {
        let claimed = 10_000 + ((first + step) % 11_000) as u16 * 2;
        let Ok(claim) = std::net::TcpListener::bind(("127.0.0.1", claimed)) else {
            continue;
        };
        let port = claimed + 1;
        let is_free = ["127.0.0.1", "::1"].iter().all(|host| {
            std::net::TcpListener::bind((*host, port)).is_ok()
                && std::net::UdpSocket::bind((*host, port)).is_ok()
        });
        if is_free {
            CLAIMS.lock().unwrap().push(claim);
            return port;
        }
    }
    gives_up("a free port")
}

pub struct Authority {
    root: CertificateDer<'static>,
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
}

impl Authority {
    pub fn new() -> Self {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Test authority");
        let root = params.self_signed(&key).unwrap().der().clone();
        Self {
            root,
            issuer: rcgen::Issuer::new(params, key),
        }
    }

    pub fn issue(&self, folder: &Path) {
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
            .unwrap()
            .signed_by(&key, &self.issuer)
            .unwrap();
        std::fs::write(folder.join("chain.crt"), certificate.pem()).unwrap();
        std::fs::write(folder.join("tls.key"), key.serialize_pem()).unwrap();
    }

    pub fn trusted(&self) -> CaTlsConfig {
        CaTlsConfig::custom_roots([self.root.clone()])
    }

    pub fn trust(&self) -> rustls::ClientConfig {
        self.trusted().client_config(default_provider()).unwrap()
    }
}

pub struct Relay {
    pub folder: tempfile::TempDir,
    pub address: RelayAddress,
    pub authority: Authority,
    pub discovery: u16,
    log: Arc<Mutex<String>>,
    child: Option<Child>,
}

impl Relay {
    pub fn start(allowed: &[&Server]) -> Self {
        Self::start_with(allowed, "")
    }

    pub fn start_with(allowed: &[&Server], settings: &str) -> Self {
        let (port, discovery) = (free_port(), free_port());
        let relay = Self::prepare(
            allowed,
            &format!("https://127.0.0.1:{port}/"),
            &format!(
                "certificate = 'chain.crt'
private_key = 'tls.key'
listen = ['127.0.0.1:{port}']
discovery = ['127.0.0.1:{discovery}']
{settings}"
            ),
        );
        relay.running(discovery)
    }

    pub fn start_in_the_clear(allowed: &[&Server], address: &str, listen: &str) -> Self {
        let settings = format!("listen = [{listen}]");
        Self::prepare(allowed, address, &settings).running(0)
    }

    pub fn prepare(allowed: &[&Server], address: &str, settings: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let authority = Authority::new();
        authority.issue(folder.path());
        let text = format!("address = '{address}'\n{settings}");
        std::fs::write(folder.path().join("relay.toml"), text).unwrap();
        let relay = Self {
            folder,
            address: address.parse().unwrap(),
            authority,
            discovery: 0,
            log: Arc::default(),
            child: None,
        };
        for (index, server) in allowed.iter().enumerate() {
            let identity = server.identity().to_string();
            let name = format!("server-{index}");
            assert!(relay.run(&["allow", &identity, &name]).status.success());
        }
        relay
    }

    fn running(mut self, discovery: u16) -> Self {
        self.discovery = discovery;
        self.restart();
        self
    }

    pub fn servers(&self) -> PathBuf {
        self.folder.path().join("servers")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow-relay"));
        command
            .arg("--config")
            .arg(self.folder.path().join("relay.toml"))
            .args(arguments)
            .env("PANEFLOW_HOME", self.folder.path());
        command
    }

    pub fn run(&self, arguments: &[&str]) -> std::process::Output {
        let mut child = self
            .command(arguments)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                gives_up("the end of a command");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    }

    pub fn memory(&self) -> u64 {
        let pid = sysinfo::Pid::from_u32(self.child.as_ref().unwrap().id());
        let mut system = sysinfo::System::new();
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]));
        system.process(pid).unwrap().memory()
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    pub fn restart(&mut self) {
        self.stop();
        let mut child = self
            .command(&["serve"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let (log, errors) = (self.log.clone(), child.stderr.take().unwrap());
        self.child = Some(child);
        std::thread::spawn(move || {
            for line in BufReader::new(errors).lines().map_while(Result::ok) {
                let is_serving = line.contains("serving on");
                log.lock().unwrap().push_str(&(line + "\n"));
                if is_serving {
                    let _ = ready.send(());
                }
            }
        });
        if is_ready.recv_timeout(PATIENCE).is_err() {
            gives_up(&self.log());
        }
    }

    pub fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    pub async fn send(&self, request: &[u8]) -> std::io::Result<String> {
        let host = self.address.ip().unwrap();
        let stream = TcpStream::connect((host, self.address.port())).await?;
        if !self.address.is_encrypted() {
            return converse(stream, request).await;
        }
        let tls = tokio_rustls::TlsConnector::from(Arc::new(self.authority.trust()));
        converse(tls.connect(host.into(), stream).await?, request).await
    }

    pub async fn get(&self, path: &str) -> std::io::Result<String> {
        let request = format!("GET /{path} HTTP/1.1\r\nHost: relay\r\n\r\n");
        self.send(request.as_bytes()).await
    }

    pub async fn post(&self, body: &str) -> std::io::Result<String> {
        let request = format!(
            "POST /v1/declaration HTTP/1.1\r\nHost: relay\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        self.send(request.as_bytes()).await
    }

    pub async fn link(
        &self,
        space: &str,
        key: &SecretKey,
        token: Option<&str>,
    ) -> Result<Client, String> {
        let url: iroh_base::RelayUrl = space.parse().unwrap();
        let mut builder = ClientBuilder::new(url, key.clone(), DnsResolver::new())
            .tls_client_config(self.authority.trust());
        if let Some(token) = token {
            builder = builder.auth_token(token);
        }
        patiently("a link", builder.connect())
            .await
            .map_err(|error| format!("{error:#} {error:?}"))
    }

    pub async fn device(&self, server: &Server, key: &SecretKey) -> Result<Client, String> {
        let space = self.address.server_space(&server.identity());
        self.link(&space, key, None).await
    }

    pub async fn server(&self, server: &Server) -> Client {
        self.device(server, &server.key).await.unwrap()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

pub async fn converse(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    request: &[u8],
) -> std::io::Result<String> {
    let sent = stream.write_all(request).await;
    let mut answer = Vec::new();
    let read = tokio::time::timeout(PATIENCE, stream.read_to_end(&mut answer)).await?;
    if answer.is_empty() {
        sent?;
        read?;
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

pub struct Server {
    pub key: SecretKey,
    issued_ms: Mutex<u64>,
}

impl Server {
    pub fn new() -> Self {
        Self {
            key: SecretKey::generate(),
            issued_ms: Mutex::new(0),
        }
    }

    pub fn identity(&self) -> Identity {
        identity(&self.key)
    }

    pub fn sealed(
        &self,
        relay: &Relay,
        devices: &[&SecretKey],
        pairing: Option<(&PairingSecret, Duration)>,
    ) -> String {
        let clock = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let mut issued_ms = self.issued_ms.lock().unwrap();
        *issued_ms = clock.max(*issued_ms + 1);
        let declaration = Declaration {
            relay: relay.address.to_string(),
            server: self.identity(),
            issued_ms: *issued_ms,
            devices: devices.iter().map(|key| identity(key)).collect(),
            pairing: pairing.map(|(secret, remaining)| PairingAccess {
                access: secret.access(),
                remaining_ms: remaining.as_millis() as u64,
            }),
        };
        seal(&declaration, |message| {
            Ok::<_, serde_json::Error>(self.key.sign(message).to_bytes().to_vec())
        })
        .unwrap()
    }

    pub async fn declare(&self, relay: &Relay, devices: &[&SecretKey]) -> Answer {
        self.declare_pairing(relay, devices, None).await
    }

    pub async fn declare_pairing(
        &self,
        relay: &Relay,
        devices: &[&SecretKey],
        pairing: Option<(&PairingSecret, Duration)>,
    ) -> Answer {
        let sealed = self.sealed(relay, devices, pairing);
        answer(&relay.post(&sealed).await.unwrap())
    }
}

pub fn answer(response: &str) -> Answer {
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(body).unwrap()
}

fn identity(key: &SecretKey) -> Identity {
    Identity::new(*key.public().as_bytes())
}

pub async fn say<L>(link: &mut L, to: &SecretKey, content: &[u8])
where
    L: Sink<ClientToRelayMsg, Error: std::fmt::Debug> + Unpin,
{
    let message = ClientToRelayMsg::Datagrams {
        dst_endpoint_id: to.public(),
        datagrams: content.into(),
    };
    patiently("sending", link.send(message)).await.unwrap();
}

pub async fn hear(link: &mut Client) -> Option<(EndpointId, Bytes)> {
    loop {
        match link.next().await? {
            Ok(RelayToClientMsg::Datagrams {
                remote_endpoint_id,
                datagrams,
            }) => return Some((remote_endpoint_id, datagrams.contents)),
            Ok(RelayToClientMsg::Ping(ping)) => {
                link.send(ClientToRelayMsg::Pong(ping)).await.ok()?;
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

pub async fn is_cut(link: &mut Client) -> bool {
    patiently("the end of a link", async {
        while hear(link).await.is_some() {}
    })
    .await;
    true
}

pub async fn delivers(from: &mut Client, to: &SecretKey, at: &mut Client, content: &[u8]) {
    say(from, to, content).await;
    let heard = patiently("a datagram", hear(at)).await.unwrap().1;
    assert!(heard == content, "another datagram arrived");
}

pub async fn hears_nothing(link: &mut Client) {
    let heard = tokio::time::timeout(QUIET, hear(link)).await;
    assert!(heard.is_err(), "{heard:?}");
}
