//! Recordings of GPU memory workloads.
//!
//! A recording holds two kinds of record that are kept in separate types:
//!
//! * [`Input`]: what the application and the GPU did. Replay reads these.
//! * [`Outcome`]: what the code under test decided. Only comparisons read these.
//!
//! [`Recording::read`] splits a file into an [`InputTrace`] and an
//! [`OutcomeTrace`]. Everything that replays takes an `&InputTrace`, so using an
//! outcome to make a replay decision does not compile.

mod file;
mod ids;
mod record;
mod recorder;
mod rng;
pub mod synth;

pub use file::{FORMAT_VERSION, Recording, TraceError, TraceWriter};
pub use ids::{HeapId, Offset, QueueId, ResourceId, SubmissionId};
pub use record::{
    Class, Input, InputTrace, Outcome, OutcomeTrace, Recorded, ResourceDesc, Snapshot, UseKind,
};
pub use recorder::{DEFAULT_MEMORY_BYTES, Recorder, RecorderStats};
pub use rng::Rng;
