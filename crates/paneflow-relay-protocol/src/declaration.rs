use crate::{Identity, MAX_DECLARATION_BYTES, MAX_DEVICES};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const DOMAIN: &[u8] = b"paneflow-relay-declaration-v1\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declaration {
    pub relay: String,
    pub server: Identity,
    pub issued_ms: u64,
    pub devices: BTreeSet<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<PairingAccess>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingAccess {
    #[serde(with = "access_hex")]
    pub access: [u8; 32],
    pub remaining_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    declaration: String,
    signature: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the declaration is malformed, too long or not signed by its server")]
pub struct Invalid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Invalid,
    WrongRelay,
    ClockSkew,
    Replayed,
    ServerNotAllowed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refusal>,
    pub clock_ms: u64,
    pub renew_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_port: Option<u16>,
}

pub fn seal<E>(
    declaration: &Declaration,
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
) -> Result<String, E>
where
    E: From<serde_json::Error>,
{
    let text = serde_json::to_string(declaration)?;
    let signature = sign(&[DOMAIN, text.as_bytes()].concat())?;
    Ok(serde_json::to_string(&Sealed {
        declaration: text,
        signature: URL_SAFE_NO_PAD.encode(signature),
    })?)
}

pub fn unseal(sealed: &[u8]) -> Result<Declaration, Invalid> {
    if sealed.len() > MAX_DECLARATION_BYTES {
        return Err(Invalid);
    }
    let sealed: Sealed = serde_json::from_slice(sealed).map_err(|_| Invalid)?;
    let declaration: Declaration =
        serde_json::from_str(&sealed.declaration).map_err(|_| Invalid)?;
    let signature = URL_SAFE_NO_PAD
        .decode(&sealed.signature)
        .map_err(|_| Invalid)?;
    UnparsedPublicKey::new(&ED25519, declaration.server.as_bytes())
        .verify(
            &[DOMAIN, sealed.declaration.as_bytes()].concat(),
            &signature,
        )
        .map_err(|_| Invalid)?;
    if declaration.devices.len() > MAX_DEVICES {
        return Err(Invalid);
    }
    Ok(declaration)
}

mod access_hex {
    use crate::identity::{hex, unhex};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(
        access: &[u8; 32],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(access))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; 32], D::Error> {
        unhex(&String::deserialize(deserializer)?)
            .ok_or_else(|| D::Error::custom("not 64 hexadecimal digits"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InvalidAddress, PairingSecret, RelayAddress};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key(seed: u8) -> (Ed25519KeyPair, Identity) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let identity = Identity::new(key.public_key().as_ref().try_into().unwrap());
        (key, identity)
    }

    fn declaration(server: Identity) -> Declaration {
        Declaration {
            relay: "https://relay.example.com/".into(),
            server,
            issued_ms: 7,
            devices: [key(2).1, key(3).1].into(),
            pairing: Some(PairingAccess {
                access: PairingSecret::generate().unwrap().access(),
                remaining_ms: 300_000,
            }),
        }
    }

    fn sealed(declaration: &Declaration, signer: &Ed25519KeyPair) -> String {
        seal(declaration, |message| {
            Ok::<_, serde_json::Error>(signer.sign(message).as_ref().to_vec())
        })
        .unwrap()
    }

    #[test]
    fn a_declaration_opens_only_as_its_server_signed_it() {
        let (signer, server) = key(1);
        let written = declaration(server);
        let text = sealed(&written, &signer);
        assert_eq!(unseal(text.as_bytes()), Ok(written.clone()));

        let altered = text.replacen("\\\"issued_ms\\\":7", "\\\"issued_ms\\\":8", 1);
        assert_ne!(altered, text);
        assert_eq!(unseal(altered.as_bytes()), Err(Invalid));
        assert_eq!(unseal(sealed(&written, &key(9).0).as_bytes()), Err(Invalid));
        assert_eq!(unseal(&text.as_bytes()[..text.len() - 1]), Err(Invalid));
        assert_eq!(unseal(b""), Err(Invalid));
    }

    #[test]
    fn a_full_list_of_devices_fits_and_one_more_is_refused() {
        let (signer, server) = key(1);
        let mut written = declaration(server);
        written.devices = (0..MAX_DEVICES)
            .map(|index| {
                let mut key = [0xff; 32];
                key[..8].copy_from_slice(&index.to_le_bytes());
                Identity::new(key)
            })
            .collect();
        assert!(unseal(sealed(&written, &signer).as_bytes()).is_ok());
        written.devices.insert(Identity::new([1; 32]));
        assert_eq!(unseal(sealed(&written, &signer).as_bytes()), Err(Invalid));
    }

    #[test]
    fn a_space_address_reads_back_and_nothing_else_does() {
        let server = key(1).1;
        let secret = PairingSecret::generate().unwrap();
        let relay: RelayAddress = "https://relay.example.com".parse().unwrap();
        let path = |space: String| space["https://relay.example.com/".len()..].to_owned();
        let own = path(relay.server_space(&server));
        let pairing = path(relay.pairing_space(&server, &secret.access()));
        assert_eq!(RelayAddress::parse_space(&own), Some((server, None)));
        assert_eq!(
            RelayAddress::parse_space(&pairing),
            Some((server, Some(secret.access())))
        );
        for wrong in [
            "",
            "s/",
            "s//",
            own.trim_end_matches('/'),
            &own.to_uppercase(),
            &format!("{pairing}x/"),
            &format!("/{own}"),
        ] {
            assert_eq!(RelayAddress::parse_space(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn an_address_without_encryption_is_only_for_this_machine() {
        for good in [
            "https://relay.example.com/",
            "https://relay.example.com:8443",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080/",
            "http://localhost/",
        ] {
            assert!(good.parse::<RelayAddress>().is_ok(), "{good}");
        }
        assert_eq!(
            "http://relay.example.com/".parse::<RelayAddress>(),
            Err(InvalidAddress::Plaintext)
        );
        for wrong in [
            "relay.example.com",
            "ftp://relay.example.com/",
            "https://relay.example.com/path/",
            "https://relay.example.com/?a=b",
            "https://user@relay.example.com/",
        ] {
            assert_eq!(
                wrong.parse::<RelayAddress>(),
                Err(InvalidAddress::Malformed),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_pairing_secret_opens_its_own_access_and_is_never_printed() {
        let secret = PairingSecret::generate().unwrap();
        let other = PairingSecret::generate().unwrap();
        let read = PairingSecret::from_token(&secret.token()).unwrap();
        assert!(read.opens(&secret.access()));
        assert!(!other.opens(&secret.access()));
        assert!(PairingSecret::from_token("short").is_none());
        assert!(!format!("{secret:?}").contains(&secret.token()));
    }
}
