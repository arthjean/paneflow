use rustls::CertificateError;
use std::error::Error;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Obstacle {
    UnknownName,
    NoAnswer,
    NoSecureConnection,
    ExpiredCertificate,
    CertificateOfAnotherName,
    UntrustedCertificate,
    Other,
}

impl Obstacle {
    pub(super) fn of(error: &reqwest::Error) -> Self {
        let mut next = error.source();
        while let Some(cause) = next {
            if cause.to_string() == "dns error" {
                return Self::UnknownName;
            }
            match cause.downcast_ref() {
                Some(rustls::Error::InvalidCertificate(problem)) => {
                    return Self::in_a_certificate(problem);
                }
                Some(rustls::Error::InvalidMessage(_)) => return Self::NoSecureConnection,
                _ => {}
            }
            let read = cause.downcast_ref::<io::Error>();
            if read.is_some_and(|error| error.kind() == io::ErrorKind::UnexpectedEof) {
                return Self::NoSecureConnection;
            }
            next = match read.and_then(io::Error::get_ref) {
                Some(wrapped) => Some(wrapped),
                None => cause.source(),
            };
        }
        if error.is_connect() || error.is_timeout() {
            Self::NoAnswer
        } else {
            Self::Other
        }
    }

    fn in_a_certificate(problem: &CertificateError) -> Self {
        match problem {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                Self::ExpiredCertificate
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                Self::CertificateOfAnotherName
            }
            _ => Self::UntrustedCertificate,
        }
    }

    pub(super) fn advice(self) -> &'static str {
        match self {
            Self::UnknownName => {
                "No computer has this name. Check its address, and that this computer is online."
            }
            Self::NoAnswer => "Nothing answers there. Check that it is running.",
            Self::NoSecureConnection => {
                "What answers there does not use a secure connection (HTTPS). Check its address."
            }
            Self::ExpiredCertificate => {
                "Its certificate has expired, or this computer's clock is wrong."
            }
            Self::CertificateOfAnotherName => {
                "Its certificate is for another name. Check its address."
            }
            Self::UntrustedCertificate => {
                "This computer does not trust its certificate. The relay needs one from a public certificate authority."
            }
            Self::Other => "Check its address, and that it is running.",
        }
    }
}
