use std::path::Path;

use paneflow_api::grants::PaneGrant;
use paneflow_config::schema::SessionId;

pub trait GrantSource: Send + Sync {
    fn grants(&self) -> Vec<PaneGrant>;
}

pub fn manifest_generation(home: &Path, session: &str) -> Option<u64> {
    let session = SessionId::parse(session).ok()?;
    crate::manifest::read_manifest(&crate::manifest::manifest_path(home, &session))
        .ok()
        .map(|manifest| manifest.generation.get())
}
