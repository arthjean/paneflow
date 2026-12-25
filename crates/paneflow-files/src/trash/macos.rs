use std::path::Path;

use objc2_foundation::{NSFileManager, NSString, NSURL};

use super::refused;
use crate::problem::Problem;

pub(super) fn take(path: &Path) -> Result<(), Problem> {
    let text = path
        .to_str()
        .ok_or_else(|| refused(path, "its name is not UTF-8"))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| refused(path, &error.localizedDescription().to_string()))
}
