mod archive;
mod budget;
mod counted;
mod listing;
mod local;
mod names;
mod pack;
mod problem;
mod reach;
mod rename;
mod staging;
mod trash;
mod unpack;
mod working;

pub use archive::{Broken, Entry, Kind, Reader, Stamp, Writer};
pub use budget::{Budget, NoMemory, Share, Used};
pub use counted::Counted;
pub use listing::{Listed, ListedKind, Listing, list};
pub use local::{asks_for_a_folder, folder_named, resolve, shown};
pub use names::{check_name, windows_refuses};
pub use pack::{MOST_ENTRIES, Plan, Totals, expand};
pub use problem::{Problem, Reason};
pub use rename::{New, create, rename};
pub use staging::{Closed, left_behind, remove_tree_counted, sweep};
pub use trash::{SystemTrash, Trash};
pub use unpack::{
    Arrived, Destination, Failure, Inventory, Parked, Placed, Received, Refusal, Report,
    RetainedFile, RetainedFolder, Staged, numbered, seal_of,
};
pub use working::Working;

pub const ROOM_LEFT_FREE: u64 = 2 * 1024 * 1024 * 1024;
