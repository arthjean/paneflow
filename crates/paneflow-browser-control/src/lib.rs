#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

mod approvals;
mod control;
mod engine;
mod error;
mod keys;
mod presentation;
mod snapshot;
mod state;
mod surface;

pub use approvals::{Approvals, EvaluateRequest, Refuse, SiteChoice, SiteRequest};
pub use control::{CallContext, Control, Identity, Limits, decode_base64, validate_url};
pub use engine::{Engine, EngineStatus, RunningHost, TabCommand};
pub use error::ControlError;
pub use presentation::{CompositionState, PresentationPath, PresentationPolicy};
pub use snapshot::HIDDEN_VALUE;
pub use surface::{
    ANNOTATION_BINDING, BlockedPermission, FileChooser, HeldSite, PageDialog, SurfaceEvent, TabView,
};
