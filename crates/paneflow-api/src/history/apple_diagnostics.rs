use crate::descriptor::Method;
use crate::methods::apple_privacy::{GrantFileAccess, ReadPrivacyStatus};

use super::{Revision, host_edits};

pub(super) const REVISION: u32 = host_edits::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[GrantFileAccess::SPEC.name, ReadPrivacyStatus::SPEC.name],
        ..Revision::new(REVISION)
    }
}
