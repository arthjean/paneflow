use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};
use x509_parser::prelude::*;

pub(super) fn server(
    key: &rcgen::KeyPair,
    relay: Option<&str>,
) -> io::Result<([u8; 32], Arc<ServerConfig>)> {
    let mut params = rcgen::CertificateParams::default();
    if let Some(relay) = relay {
        let address = relay.try_into().map_err(io::Error::other)?;
        params.subject_alt_names = vec![rcgen::SanType::URI(address)];
    }
    let cert = params.self_signed(key).map_err(io::Error::other)?;
    let mut config = ServerConfig::builder_with_provider(default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(Arc::new(DeviceVerifier))
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .map_err(io::Error::other)?;
    config.send_tls13_tickets = 0;
    config.alpn_protocols = vec![PAIR.to_vec()];
    Ok((
        Sha256::digest(key.public_key_raw()).into(),
        Arc::new(config),
    ))
}

#[derive(Debug)]
struct Pin([u8; 32]);

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if Sha256::digest(public_key(end, chain)?)[..] != self.0 {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &default_provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

pub(super) const PAIR: &[u8] = b"paneflow-pair";

pub(super) fn public_key(
    end: &CertificateDer<'_>,
    chain: &[CertificateDer<'_>],
) -> Result<super::Hash, Error> {
    let invalid =
        || Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure);
    let (tail, cert) = parse_x509_certificate(end.as_ref()).map_err(|_| invalid())?;
    let key = cert.public_key();
    if !chain.is_empty()
        || !tail.is_empty()
        || cert.issuer() != cert.subject()
        || !cert.validity().is_valid()
        || key.algorithm.algorithm != x509_parser::oid_registry::OID_SIG_ED25519
        || key.subject_public_key.data.len() != 32
        || key.subject_public_key.unused_bits != 0
        || cert.verify_signature(None).is_err()
    {
        return Err(invalid());
    }
    key.subject_public_key
        .data
        .as_ref()
        .try_into()
        .map_err(|_| invalid())
}

pub(super) fn relay(end: &CertificateDer<'_>) -> Option<String> {
    let (_, cert) = parse_x509_certificate(end.as_ref()).ok()?;
    let names = cert.subject_alternative_name().ok()??;
    names
        .value
        .general_names
        .iter()
        .find_map(|name| match name {
            GeneralName::URI(address) => address
                .parse::<paneflow_relay_protocol::RelayAddress>()
                .ok()
                .map(|address| address.to_string()),
            _ => None,
        })
}

#[derive(Debug)]
struct DeviceVerifier;

impl rustls::server::danger::ClientCertVerifier for DeviceVerifier {
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        end: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, Error> {
        public_key(end, chain)?;
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &default_provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

pub(super) fn client(
    pin: [u8; 32],
    key: &rcgen::KeyPair,
    pairing: bool,
) -> io::Result<rustls::ClientConnection> {
    let cert = rcgen::CertificateParams::default()
        .self_signed(key)
        .map_err(io::Error::other)?;
    let mut config = ClientConfig::builder_with_provider(default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pin(pin)))
        .with_client_auth_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .map_err(io::Error::other)?;
    if pairing {
        config.alpn_protocols.push(PAIR.to_vec());
    }
    rustls::ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("pair.invalid").map_err(io::Error::other)?,
    )
    .map_err(io::Error::other)
}
