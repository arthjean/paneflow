#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
pub(crate) use notify::{RecommendedWatcher, recommended_watcher};
#[cfg(windows)]
pub(crate) use windows::DirectoryWatcher as RecommendedWatcher;

#[cfg(windows)]
pub(crate) fn recommended_watcher(
    handler: impl notify::EventHandler,
) -> notify::Result<RecommendedWatcher> {
    <RecommendedWatcher as notify::Watcher>::new(handler, notify::Config::default())
}
