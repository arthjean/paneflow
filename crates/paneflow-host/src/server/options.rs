use std::io;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct BuildInfo {
    pub commit: Option<&'static str>,
    pub dirty: Option<bool>,
    pub built_at: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    pub listen: Vec<String>,
    pub allow_anonymous: bool,
    pub allowed_origins: Vec<OriginPattern>,
    pub exit_when_empty_for: Option<Duration>,
    pub socket_mode: Option<u32>,
    pub elevated: bool,
    pub tailnet_allow_identified: bool,
    pub tailscaled_socket: Option<PathBuf>,
    pub tailscale: Option<paneflow_api::methods::tailscale::EnableParams>,
    pub build: BuildInfo,
}

impl ServeOptions {
    pub(crate) fn lets_the_group_in(&self) -> bool {
        self.socket_mode.is_some_and(|mode| mode & 0o020 != 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginPattern(String);

impl std::str::FromStr for OriginPattern {
    type Err = String;

    fn from_str(pattern: &str) -> Result<Self, String> {
        let invalid = |why: &str| Err(format!("invalid origin pattern {pattern:?}: {why}"));
        if !pattern.contains('*') {
            return Ok(Self(pattern.to_string()));
        }
        let Some((scheme, authority)) = pattern.split_once("://") else {
            return invalid("write a scheme first, as in https://*.example.com");
        };
        if scheme.contains('*') {
            return invalid("a scheme takes no *");
        }
        if authority.contains(['/', '?', '#', '@']) {
            return invalid("an origin ends after its port");
        }
        let (host, _) = split_port(authority);
        if !host
            .chars()
            .any(|character| character.is_ascii_alphanumeric())
        {
            return invalid("name at least a part of the host, or any website is accepted");
        }
        Ok(Self(pattern.to_string()))
    }
}

fn split_port(authority: &str) -> (&str, Option<&str>) {
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (authority, None),
    }
}

fn wildcard(pattern: &[u8], text: &[u8], star: fn(u8) -> bool) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => {
            let reach = text.iter().take_while(|byte| star(**byte)).count();
            (1..=reach).any(|taken| wildcard(rest, &text[taken..], star))
        }
        Some((byte, rest)) => text
            .split_first()
            .is_some_and(|(first, left)| first == byte && wildcard(rest, left, star)),
    }
}

impl OriginPattern {
    pub fn admits(&self, origin: &str) -> bool {
        if !self.0.contains('*') {
            return self.0 == origin;
        }
        let (Some((scheme, asked)), Some((given_scheme, given))) =
            (self.0.split_once("://"), origin.split_once("://"))
        else {
            return false;
        };
        let (host, port) = split_port(asked);
        let (given_host, given_port) = split_port(given);
        scheme == given_scheme
            && wildcard(host.as_bytes(), given_host.as_bytes(), |byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.')
            })
            && match (port, given_port) {
                (Some(port), Some(given)) => wildcard(port.as_bytes(), given.as_bytes(), |byte| {
                    byte.is_ascii_digit()
                }),
                (None, None) => true,
                _ => false,
            }
    }
}

pub(super) fn refused(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_pattern_reaches_only_the_sites_it_names() {
        let admits =
            |pattern: &str, origin: &str| pattern.parse::<OriginPattern>().unwrap().admits(origin);
        assert!(admits("https://*.example.com", "https://app.example.com"));
        assert!(admits("https://*.example.com", "https://a.b.example.com"));
        assert!(admits("http://localhost:*", "http://localhost:5173"));
        assert!(admits("https://example.com", "https://example.com"));
        for (pattern, origin) in [
            ("https://*.example.com", "https://example.com"),
            ("https://*.example.com", "https://.example.com.evil.net"),
            ("https://*.example.com", "https://evil.net/.example.com"),
            ("https://*.example.com", "https://evil.net#.example.com"),
            ("https://*.example.com", "https://me@app.example.com"),
            ("https://*.example.com", "http://app.example.com"),
            ("https://*.example.com", "https://app.example.com:8443"),
            ("http://localhost:*", "http://localhost"),
            ("http://localhost:*", "http://localhost:80.evil.net"),
            ("https://example.com", "https://EXAMPLE.com"),
        ] {
            assert!(!admits(pattern, origin), "{pattern} admits {origin}");
        }
        for pattern in [
            "*",
            "https://*",
            "https://*:443",
            "*://desk",
            "https://*.a/b",
        ] {
            assert!(pattern.parse::<OriginPattern>().is_err(), "{pattern}");
        }
    }
}
