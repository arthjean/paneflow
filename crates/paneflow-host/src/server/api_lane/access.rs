use crate::far::receipt::Place;
use paneflow_api::Principal;
use paneflow_wire::Peer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[derive(Clone)]
pub(super) enum Origin {
    Local,
    #[cfg_attr(windows, allow(dead_code))]
    OtherAccount(u32),
    Pane(Principal),
    Remote(RemoteAccess),
}

impl Origin {
    pub(super) fn is_local(&self) -> bool {
        matches!(self, Self::Local | Self::OtherAccount(_))
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self, Self::Remote(access) if access.0.revoked.load(Ordering::Acquire))
    }

    pub(super) fn identified_remote(&self) -> bool {
        matches!(self, Self::Remote(access) if access.0.identity.is_some() && self.active())
    }

    pub(super) fn same_grant(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::OtherAccount(a), Self::OtherAccount(b)) => a == b,
            (Self::Pane(a), Self::Pane(b)) => a == b,
            (Self::Remote(a), Self::Remote(b)) => Arc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }

    pub(super) fn same_quota(&self, other: &Self, caller: &Principal, peer: &Principal) -> bool {
        match (self, other) {
            (Self::Remote(a), Self::Remote(b)) => a.0.identity == b.0.identity,
            (Self::Remote(_), _) | (_, Self::Remote(_)) => false,
            (Self::OtherAccount(a), Self::OtherAccount(b)) => a == b && caller == peer,
            (Self::OtherAccount(_), _) | (_, Self::OtherAccount(_)) => false,
            _ => caller == peer,
        }
    }
}

impl Origin {
    pub(super) fn place(&self, principal: &Principal) -> Option<Place> {
        match (principal, self) {
            (Principal::Pane { session, .. }, _) => Some(Place::Pane(session.clone())),
            (_, Self::Remote(access)) => access.place(),
            (_, Self::OtherAccount(uid)) => Some(Place::Account(*uid)),
            _ => None,
        }
    }
}

const OF_THIS_MACHINE: &str = "local:";
const OF_A_TAILNET: &str = "tailnet:";

enum Role {
    Fixed(Principal),
    Undecided(Principal),
    ByClientKind,
}

struct Grant {
    identity: Option<String>,
    role: Role,
    control_key: String,
    revoked: AtomicBool,
    controls: Mutex<Vec<Weak<Peer>>>,
}

#[derive(Clone)]
pub struct RemoteAccess(Arc<Grant>);

impl RemoteAccess {
    pub fn authenticated_app(identity: String) -> Self {
        Self::new(Some(identity), Role::Fixed(Principal::Window))
    }

    pub fn authenticated(identity: String) -> Self {
        Self::new(Some(identity), Role::Fixed(Principal::External))
    }

    pub fn anonymous() -> Self {
        Self::new(None, Role::Fixed(Principal::External))
    }

    pub(in crate::server) fn program_of_this_machine(principal: Principal) -> Self {
        Self::new(
            Some(format!("{OF_THIS_MACHINE}{}", principal.whoami_value())),
            Role::Fixed(principal),
        )
    }

    pub(in crate::server) fn undecided(principal: Principal) -> Self {
        Self::new(
            Some(format!("{OF_THIS_MACHINE}{}", principal.whoami_value())),
            Role::Undecided(principal),
        )
    }

    pub(super) fn is_undecided(&self) -> bool {
        matches!(self.0.role, Role::Undecided(_))
    }

    pub(crate) fn paired(id: String) -> Self {
        Self::new(Some(id), Role::ByClientKind)
    }

    pub(in crate::server) fn tailnet(node: &str) -> Self {
        Self::new(Some(format!("{OF_A_TAILNET}{node}")), Role::ByClientKind)
    }

    fn new(identity: Option<String>, role: Role) -> Self {
        Self(Arc::new(Grant {
            identity,
            role,
            control_key: paneflow_wire::data::Ticket::random().encode(),
            revoked: AtomicBool::new(false),
            controls: Mutex::default(),
        }))
    }

    pub(super) fn principal(&self, app: bool) -> Principal {
        match &self.0.role {
            Role::Fixed(principal) | Role::Undecided(principal) => principal.clone(),
            Role::ByClientKind if app => Principal::Window,
            Role::ByClientKind => Principal::External,
        }
    }

    pub(super) fn place(&self) -> Option<Place> {
        let identity = self.0.identity.as_deref()?;
        if identity.starts_with(OF_THIS_MACHINE) {
            return None;
        }
        Some(match identity.strip_prefix(OF_A_TAILNET) {
            Some(node) => Place::Tailnet(node.to_owned()),
            None => Place::Device(identity.to_owned()),
        })
    }

    pub(super) fn control_key(&self) -> String {
        self.0.control_key.clone()
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.0
            .controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|entry| entry.strong_count() > 0)
    }

    pub(crate) fn register(&self, peer: &Peer) -> Arc<Peer> {
        let peer = Arc::new(peer.clone());
        let mut controls = self
            .0
            .controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.0.revoked.load(Ordering::Acquire) {
            peer.break_off();
        } else {
            controls.retain(|entry| entry.strong_count() > 0);
            controls.push(Arc::downgrade(&peer));
        }
        peer
    }

    pub fn revoke(&self) {
        self.0.revoked.store(true, Ordering::Release);
        let mut controls = self
            .0
            .controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for peer in controls.drain(..).filter_map(|entry| entry.upgrade()) {
            peer.break_off();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tests::{shell_in, test_endpoint};
    use crate::server::{METHOD_WHOAMI, bind_owner_only, remote_front_door};
    use interprocess::local_socket::traits::Listener;
    use paneflow_api::history::API_REVISION;
    use paneflow_wire::client::{Control, Opened, call_once, hello};
    use paneflow_wire::data::{
        DataStream, OpenError, Reject, StreamRead, TERMINAL_SUBPROTOCOL, Ticket,
    };
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn a_caller_is_placed_only_where_it_is_known_to_run() {
        let pane = Principal::Pane {
            session: "s-1".into(),
            workspace: None,
        };
        let outside = Principal::External;
        let in_the_pane = Some(Place::Pane("s-1".into()));
        let remote = Origin::Remote;
        for (origin, principal, place) in [
            (Origin::Local, &pane, in_the_pane.clone()),
            (Origin::Local, &outside, None),
            (remote(RemoteAccess::anonymous()), &outside, None),
            (
                remote(RemoteAccess::program_of_this_machine(pane.clone())),
                &pane,
                in_the_pane,
            ),
            (
                remote(RemoteAccess::program_of_this_machine(outside.clone())),
                &outside,
                None,
            ),
            (
                remote(RemoteAccess::paired("d-1".into())),
                &outside,
                Some(Place::Device("d-1".into())),
            ),
            (
                remote(RemoteAccess::tailnet("n-1")),
                &outside,
                Some(Place::Tailnet("n-1".into())),
            ),
            (Origin::OtherAccount(7), &outside, Some(Place::Account(7))),
        ] {
            assert_eq!(origin.place(principal), place);
        }
    }

    #[test]
    fn a_method_the_help_marks_local_is_refused_to_a_paired_window() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let door = remote_front_door(
            host.clone(),
            Arc::new(AtomicBool::new(false)),
            RemoteAccess::authenticated_app("device-a".into()),
        );
        let catalog = paneflow_api::host_catalog().unwrap();
        let local: Vec<_> = catalog
            .iter()
            .filter(|descriptor| descriptor.spec.local)
            .collect();
        assert!(!local.is_empty());
        for descriptor in local {
            let path = test_endpoint(home.path());
            let listener = bind_owner_only(&path, "paneflow-host").unwrap();
            let door = door.clone();
            std::thread::spawn(move || {
                let stream = listener.accept().unwrap();
                door.serve(paneflow_wire::Duplex::accepted(stream, Vec::new()).unwrap());
            });
            let example = descriptor.describe()["examples"][0]["params"].clone();
            let answer = call_once(
                &path,
                &json!({"api_revision": API_REVISION, "method": descriptor.name(), "payload": example}),
                Duration::from_secs(10),
            )
            .unwrap()
            .json()
            .unwrap();
            assert_eq!(answer["error"]["code"], "refused", "{}", descriptor.name());
            let message = answer["error"]["message"].as_str().unwrap();
            assert!(
                message.contains("Local control") || message.contains("on this computer"),
                "{}: {message}",
                descriptor.name()
            );
        }
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn only_the_account_of_a_server_without_administrator_rights_dials_its_paired_servers() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let pane = Principal::Pane {
            session: "s".into(),
            workspace: None,
        };
        for (origin, status) in [
            (Origin::Local, 404),
            (Origin::Local, 400),
            (Origin::OtherAccount(4242), 403),
            (Origin::Pane(pane), 403),
            (Origin::Remote(RemoteAccess::paired("device-a".into())), 403),
            (Origin::Remote(RemoteAccess::anonymous()), 403),
        ] {
            let stop = Arc::new(AtomicBool::new(false));
            let door = super::super::local_front_door(host.clone(), stop, origin);
            let path = test_endpoint(home.path());
            let listener = bind_owner_only(&path, "paneflow-host").unwrap();
            std::thread::spawn(move || {
                let stream = listener.accept().unwrap();
                door.serve(paneflow_wire::Duplex::accepted(stream, Vec::new()).unwrap());
            });
            let unknown = format!("{}?server={}", crate::pairing::DIAL_PATH, "A".repeat(43));
            let answer =
                paneflow_wire::client::tunnel(&path, &unknown, Duration::from_secs(20)).unwrap();
            let paneflow_wire::client::Tunnelled::Refused(answer) = answer else {
                panic!("dialed an unknown server")
            };
            assert_eq!(answer.status, status, "{answer:?}");
            host.control_shared().network.close_for_good();
        }
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn public_routes_bind_reconnects_tickets_and_reads_to_the_authenticated_grant() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let door =
            |access| remote_front_door(host.clone(), Arc::new(AtomicBool::new(false)), access);
        let endpoint = |access: &paneflow_wire::FrontDoor| {
            let path = test_endpoint(home.path());
            let listener = bind_owner_only(&path, "paneflow-host").unwrap();
            let door = access.clone();
            std::thread::spawn(move || {
                let stream = listener.accept().unwrap();
                door.serve(paneflow_wire::Duplex::accepted(stream, Vec::new()).unwrap());
            });
            path
        };
        let wait = Duration::from_secs(10);
        let connect = |access: &paneflow_wire::FrontDoor, token: Option<&str>| {
            let mut request = hello(1, 1, token);
            request["client"]["kind"] = json!("app");
            let Opened::Welcome(control) =
                Control::open(&endpoint(access), &request, wait).unwrap()
            else {
                panic!("expected welcome")
            };
            *control
        };
        let grant = RemoteAccess::authenticated_app("device-a".into());
        let a = door(grant.clone());
        let b = door(RemoteAccess::authenticated_app("device-b".into()));
        for (access, principal) in [
            (&a, "window"),
            (
                &door(RemoteAccess::authenticated("device-c".into())),
                "external",
            ),
            (&door(RemoteAccess::anonymous()), "external"),
        ] {
            let mut control = connect(access, None);
            let who = control.call(METHOD_WHOAMI, json!({})).unwrap();
            assert_eq!(who["payload"]["principal"], principal);
            let post = call_once(
                &endpoint(access),
                &json!({"api_revision":1,"method":METHOD_WHOAMI,"payload":{}}),
                wait,
            )
            .unwrap();
            assert_eq!(post.json().unwrap()["payload"], who["payload"]);
            let over_control = control.call("session.list", json!([])).unwrap();
            let over_call = call_once(
                &endpoint(access),
                &json!({"api_revision":1,"method":"session.list","payload":[]}),
                wait,
            )
            .unwrap();
            assert_eq!(over_control["error"]["code"], "bad_request");
            assert_eq!(over_call.json().unwrap()["error"], over_control["error"]);
        }
        let mut first = connect(&a, None);
        let mut second = connect(&b, Some(first.reconnect_token()));
        assert_eq!(second.welcome["client"]["resumed"], false);
        let workspace = paneflow_config::schema::WorkspaceId::new();
        let created = first.call("session.create", shell_in(&workspace)).unwrap();
        let session = created["payload"]["session"]
            .as_str()
            .unwrap_or_else(|| panic!("{created}"));
        let target = json!({"session":session});
        let foreign = first
            .call(
                "session.create",
                shell_in(&paneflow_config::schema::WorkspaceId::new()),
            )
            .unwrap();
        let sent = first
            .call(
                "surface.send_text",
                json!({"session":foreign["payload"]["session"],"text":"echo admitted"}),
            )
            .unwrap();
        assert_eq!(sent["payload"]["sent"], true, "{sent}");
        let issue = |client: &mut Control| {
            let answer = client.call("data.connect", target.clone()).unwrap();
            Ticket::decode(answer["payload"]["ticket"].as_str().unwrap()).unwrap()
        };
        let ticket = issue(&mut first);
        for _ in 1..64 {
            issue(&mut first);
        }
        let mut resumed = connect(&a, Some(first.reconnect_token()));
        assert_eq!(resumed.welcome["client"]["resumed"], true);
        assert_eq!(
            resumed.call("data.connect", target.clone()).unwrap()["error"]["code"],
            "refused"
        );
        issue(&mut second);
        let open = |access: &paneflow_wire::FrontDoor| {
            DataStream::hello(&endpoint(access), TERMINAL_SUBPROTOCOL, ticket, wait)
        };
        assert!(matches!(
            open(&b),
            Err(OpenError::Rejected(Reject::Unknown, Some(1)))
        ));
        let mut stream = open(&a).unwrap();
        assert!(matches!(stream.read(wait), StreamRead::Bytes(_)));
        let token = stream.token();
        let count = stream.received();
        let resume = |access: &paneflow_wire::FrontDoor| {
            DataStream::resume(&endpoint(access), TERMINAL_SUBPROTOCOL, token, count, wait)
        };
        assert!(matches!(
            resume(&b),
            Err(OpenError::Rejected(Reject::Unknown, Some(1)))
        ));
        grant.revoke();
        let deadline = Instant::now() + wait;
        loop {
            assert!(Instant::now() < deadline);
            match stream.read(wait) {
                StreamRead::Closed(_) => break,
                StreamRead::Dropped => panic!("missing close"),
                _ => {}
            }
        }
        assert!(matches!(
            resume(&a),
            Err(OpenError::Rejected(Reject::Unknown, Some(1)))
        ));
        assert!(resumed.call(METHOD_WHOAMI, json!({})).is_err());
        issue(&mut second);
        let _ = host.request_shutdown(true);
    }
}
