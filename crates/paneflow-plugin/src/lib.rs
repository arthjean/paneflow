mod delegation;
pub mod protocol;
mod runtime;

pub use delegation::CallScope;
pub use runtime::{Block, Context, Plugin, run, run_with_scoped_calls};
