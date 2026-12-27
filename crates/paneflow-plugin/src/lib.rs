mod delegation;
pub mod protocol;
mod runtime;

pub use delegation::CallScope;
pub use runtime::{
    Acknowledgement, Block, Context, Plugin, SnapshotError, run, run_with_scoped_calls,
};
