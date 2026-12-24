use paneflow_relay_protocol::Identity;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

const MAX_LIST_BYTES: u64 = 1024 * 1024;
const MAX_NAME_BYTES: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessList(BTreeMap<Identity, String>);

#[derive(Debug, thiserror::Error)]
pub enum InvalidAccessList {
    #[error("line {0} is not an identity followed by a name, such as: ed25519:<64 digits> home")]
    Line(usize),
    #[error("line {0} repeats a server or a name listed above")]
    Repeated(usize),
    #[error("a name is 1 to {MAX_NAME_BYTES} letters, digits, dots, dashes or underscores")]
    Name,
    #[error("another server already has this name")]
    Taken,
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn is_a_name(name: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

impl AccessList {
    pub fn parse(text: &str) -> Result<Self, InvalidAccessList> {
        let mut servers = BTreeMap::<Identity, String>::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let words: Vec<&str> = line.split_whitespace().collect();
            let (identity, name) = match words[..] {
                [] => continue,
                [identity, name] if is_a_name(name) => (identity, name),
                _ => return Err(InvalidAccessList::Line(number)),
            };
            let identity = identity
                .parse()
                .map_err(|_| InvalidAccessList::Line(number))?;
            if servers.values().any(|listed| listed == name)
                || servers.insert(identity, name.to_owned()).is_some()
            {
                return Err(InvalidAccessList::Repeated(number));
            }
        }
        Ok(Self(servers))
    }

    pub fn read(path: &Path) -> Result<Self, InvalidAccessList> {
        Self::parse(&paneflow_home::read_regular_string_capped(
            path,
            MAX_LIST_BYTES,
        )?)
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let text: String = self
            .iter()
            .map(|(identity, name)| format!("{identity} {name}\n"))
            .collect();
        #[cfg(unix)]
        let is_new = !path.exists();
        let mut staged = paneflow_home::stage_write(path, text.as_bytes())?;
        staged.keep_owner()?;
        staged.commit()?;
        #[cfg(unix)]
        if is_new {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))?;
        }
        Ok(())
    }

    pub fn allow(&mut self, server: Identity, name: &str) -> Result<(), InvalidAccessList> {
        if !is_a_name(name) {
            return Err(InvalidAccessList::Name);
        }
        if self
            .iter()
            .any(|(listed, taken)| taken == name && *listed != server)
        {
            return Err(InvalidAccessList::Taken);
        }
        self.0.insert(server, name.to_owned());
        Ok(())
    }

    pub fn revoke(&mut self, server: &str) -> Option<(Identity, String)> {
        let identity = self
            .iter()
            .find(|(identity, name)| *name == server || identity.to_string() == server)
            .map(|(identity, _)| *identity)?;
        self.0.remove_entry(&identity)
    }

    pub fn name(&self, server: &Identity) -> Option<&str> {
        self.0.get(server).map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Identity, &str)> {
        self.0
            .iter()
            .map(|(identity, name)| (identity, name.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_back_what_the_commands_wrote() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("servers");
        let (home, office) = (Identity::new([1; 32]), Identity::new([2; 32]));
        let mut list = AccessList::default();
        list.allow(home, "home").unwrap();
        list.allow(office, "office").unwrap();
        list.allow(office, "work").unwrap();
        assert!(matches!(
            list.allow(office, "home"),
            Err(InvalidAccessList::Taken)
        ));
        assert!(matches!(
            list.allow(office, "two words"),
            Err(InvalidAccessList::Name)
        ));
        list.write(&path).unwrap();
        assert_eq!(AccessList::read(&path).unwrap(), list);

        assert_eq!(list.revoke("work"), Some((office, "work".into())));
        assert_eq!(list.revoke("work"), None);
        assert_eq!(list.revoke(&home.to_string()), Some((home, "home".into())));
        assert!(list.is_empty());
    }

    #[test]
    fn one_wrong_line_refuses_the_whole_list() {
        let good = format!("{} home\n", Identity::new([1; 32]));
        let other = Identity::new([2; 32]);
        for added in [
            "ed25519:12 office".to_owned(),
            other.to_string(),
            format!("{other} a b"),
            "home".to_owned(),
        ] {
            assert!(
                matches!(
                    AccessList::parse(&format!("{good}{added}\n")),
                    Err(InvalidAccessList::Line(2))
                ),
                "{added}"
            );
        }
        for repeated in [
            format!("{other} home"),
            format!("{} office", Identity::new([1; 32])),
        ] {
            assert!(matches!(
                AccessList::parse(&format!("{good}\n{repeated}")),
                Err(InvalidAccessList::Repeated(3))
            ));
        }
    }
}
