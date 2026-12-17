use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};
use x509_parser::prelude::*;

pub(super) fn server() -> io::Result<([u8; 32], Arc<ServerConfig>)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(io::Error::other)?;
    let cert = rcgen::CertificateParams::default()
        .self_signed(&key)
        .map_err(io::Error::other)?;
    let mut config = ServerConfig::builder_with_provider(default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .map_err(io::Error::other)?;
    config.send_tls13_tickets = 0;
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
            || Sha256::digest(key.subject_public_key.data.as_ref())[..] != self.0
            || cert.verify_signature(None).is_err()
        {
            return Err(invalid());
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

pub(super) fn client(pin: [u8; 32]) -> io::Result<rustls::ClientConnection> {
    let config = ClientConfig::builder_with_provider(default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pin(pin)))
        .with_no_client_auth();
    rustls::ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("pair.invalid").map_err(io::Error::other)?,
    )
    .map_err(io::Error::other)
}
