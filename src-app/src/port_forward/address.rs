use std::fmt;

const LOCALHOST: &str = "localhost";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl Target {
    pub(crate) fn on_the_host(address: Option<&str>, port: u16) -> Self {
        let host = address.unwrap_or(LOCALHOST).to_owned();
        Self { host, port }
    }

    pub(crate) fn is_localhost(&self) -> bool {
        matches!(self.host.as_str(), LOCALHOST | "127.0.0.1" | "::1")
    }
}

impl fmt::Display for Target {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(formatter, "[{}]:{}", self.host, self.port)
        } else {
            write!(formatter, "{}:{}", self.host, self.port)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Page {
    scheme: String,
    rest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    pub(crate) target: Target,
    page: Option<Page>,
}

fn named(host: &str) -> Option<String> {
    let host = host
        .strip_prefix('[')
        .and_then(|inside| inside.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty() || host == "0.0.0.0" {
        return Some(LOCALHOST.into());
    }
    let foreign = |ch: char| ch.is_whitespace() || ch.is_control() || "/\\?#@[]".contains(ch);
    (!host.contains(foreign)).then(|| host.to_lowercase())
}

fn numbered(port: &str) -> Option<u16> {
    let digits = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    port.parse().ok().filter(|port| digits && *port != 0)
}

impl Address {
    pub(crate) fn typed(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some((scheme, rest)) = text.split_once("://") {
            return Self::web(scheme, rest);
        }
        let (host, port) = text.rsplit_once(':').unwrap_or(("", text));
        Some(Self::from(Target {
            host: named(host)?,
            port: numbered(port)?,
        }))
    }

    pub(crate) fn of_a_local_page(url: &str) -> Option<Self> {
        Self::typed(url).filter(|address| address.page.is_some() && address.target.is_localhost())
    }

    fn web(scheme: &str, rest: &str) -> Option<Self> {
        let scheme = scheme.to_ascii_lowercase();
        let usual_port = match scheme.as_str() {
            "http" | "ws" => 80,
            "https" | "wss" => 443,
            _ => return None,
        };
        let (authority, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let authority = authority.rsplit_once('@').map_or(authority, |(_, at)| at);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => (host, port),
            _ => (authority, ""),
        };
        Some(Self {
            target: Target {
                host: named(host)?,
                port: if port.is_empty() {
                    usual_port
                } else {
                    numbered(port)?
                },
            },
            page: Some(Page {
                scheme,
                rest: rest.to_owned(),
            }),
        })
    }

    pub(crate) fn page_at(&self, port: u16) -> String {
        match &self.page {
            Some(Page { scheme, rest }) => format!("{scheme}://{LOCALHOST}:{port}{rest}"),
            None => format!("http://{LOCALHOST}:{port}/"),
        }
    }
}

impl From<Target> for Address {
    fn from(target: Target) -> Self {
        Self { target, page: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_a_host_and_port_or_a_url_names_what_to_forward() {
        for (typed, target, page) in [
            ("8080", "localhost:8080", "http://localhost:9/"),
            (" :3000 ", "localhost:3000", "http://localhost:9/"),
            ("0.0.0.0:3000", "localhost:3000", "http://localhost:9/"),
            (
                "DB.internal:5432",
                "db.internal:5432",
                "http://localhost:9/",
            ),
            ("[::1]:80", "[::1]:80", "http://localhost:9/"),
            ("http://localhost", "localhost:80", "http://localhost:9"),
            (
                "https://me:secret@Studio/a?b=1#c",
                "studio:443",
                "https://localhost:9/a?b=1#c",
            ),
            (
                "HTTP://[::1]:5173/app",
                "[::1]:5173",
                "http://localhost:9/app",
            ),
            ("http://[::1]/app", "[::1]:80", "http://localhost:9/app"),
            ("ws://0.0.0.0:81?x", "localhost:81", "ws://localhost:9?x"),
        ] {
            let address = Address::typed(typed).unwrap_or_else(|| panic!("{typed} is refused"));
            assert_eq!(address.target.to_string(), target, "{typed}");
            assert_eq!(address.page_at(9), page, "{typed}");
        }
        for typed in [
            "",
            "0",
            "65536",
            "+80",
            "studio",
            "a b:80",
            "localhost:3000/app",
            "ftp://localhost:21",
            "http://localhost:port",
        ] {
            assert_eq!(Address::typed(typed), None, "{typed}");
        }
    }

    #[test]
    fn only_a_page_of_the_machine_itself_is_a_local_page() {
        for url in [
            "http://localhost:3000/a",
            "https://127.0.0.1:8443",
            "http://0.0.0.0:80",
            "http://[::1]:5173/",
        ] {
            assert!(Address::of_a_local_page(url).is_some(), "{url}");
        }
        for url in [
            "http://example.com:3000",
            "localhost:3000",
            "mailto:me@localhost",
            "http://localhost.example.com",
        ] {
            assert_eq!(Address::of_a_local_page(url), None, "{url}");
        }
    }
}
