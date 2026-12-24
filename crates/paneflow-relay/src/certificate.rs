use crate::locked;
use rustls::ServerConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(PartialEq, Eq)]
struct Files {
    chain: Vec<u8>,
    key: Vec<u8>,
}

pub(crate) struct Certificate {
    chain: PathBuf,
    key: PathBuf,
    provider: Arc<CryptoProvider>,
    current: Mutex<(Files, Arc<CertifiedKey>)>,
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Certificate")
    }
}

impl Certificate {
    pub(crate) fn read(chain: PathBuf, key: PathBuf) -> io::Result<Arc<Self>> {
        let provider = iroh_relay::tls::default_provider();
        let files = Files::read(&chain, &key)?;
        let certified = files.certify(&provider)?;
        Ok(Arc::new(Self {
            chain,
            key,
            provider,
            current: Mutex::new((files, certified)),
        }))
    }

    pub(crate) fn refresh(&self) -> io::Result<bool> {
        let files = Files::read(&self.chain, &self.key)?;
        if locked(&self.current).0 == files {
            return Ok(false);
        }
        let certified = files.certify(&self.provider)?;
        *locked(&self.current) = (files, certified);
        Ok(true)
    }

    pub(crate) fn tls(self: &Arc<Self>, protocol: &[u8]) -> io::Result<ServerConfig> {
        let mut config = ServerConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_cert_resolver(self.clone());
        config.alpn_protocols = vec![protocol.to_vec()];
        Ok(config)
    }
}

impl ResolvesServerCert for Certificate {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(locked(&self.current).1.clone())
    }
}

impl Files {
    fn read(chain: &Path, key: &Path) -> io::Result<Self> {
        let read = |path: &Path| {
            paneflow_home::read_regular_capped(path, MAX_FILE_BYTES).map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            })
        };
        Ok(Self {
            chain: read(chain)?,
            key: read(key)?,
        })
    }

    fn certify(&self, provider: &CryptoProvider) -> io::Result<Arc<CertifiedKey>> {
        let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what);
        let chain = CertificateDer::pem_slice_iter(&self.chain)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|chain| !chain.is_empty())
            .ok_or_else(|| invalid("the certificate file holds no PEM certificate"))?;
        let key = PrivateKeyDer::from_pem_slice(&self.key)
            .map_err(|_| invalid("the private key file holds no PEM private key"))?;
        CertifiedKey::from_der(chain, key, provider)
            .map(Arc::new)
            .map_err(|_| invalid("the certificate and the private key do not belong together"))
    }
}
