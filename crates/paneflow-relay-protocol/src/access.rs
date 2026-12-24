use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::fmt;
use subtle::ConstantTimeEq;

const DOMAIN: &[u8] = b"paneflow-relay-pairing-access-v1";

#[derive(Clone)]
pub struct PairingSecret([u8; 32]);

impl PairingSecret {
    pub fn generate() -> std::io::Result<Self> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(std::io::Error::other)?;
        Ok(Self(secret))
    }

    pub fn token(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn from_token(token: &str) -> Option<Self> {
        let secret = URL_SAFE_NO_PAD.decode(token).ok()?;
        Some(Self(secret.try_into().ok()?))
    }

    pub fn access(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(DOMAIN)
            .chain_update(self.0)
            .finalize()
            .into()
    }

    pub fn opens(&self, access: &[u8; 32]) -> bool {
        self.access().ct_eq(access).into()
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret")
    }
}
