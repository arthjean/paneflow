pub mod frame;
pub mod generate;
pub mod jsonl;
pub mod metrics;
pub mod oracle;
pub mod suite;
pub mod trace;

pub use frame::FrameRecord;
pub use generate::{Direction, FrameClock, NotchTrain, Rng, Stroke};
pub use jsonl::{LoadError, read_jsonl, write_jsonl};
pub use metrics::{Expectation, InputMark, Targets, Verdict, score};
pub use suite::{Family, SuiteTrace, suite};
pub use trace::{DeltaKind, InputRecord, Phase, Source};
