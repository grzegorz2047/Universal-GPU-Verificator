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
//!
//! A recording also has [`Settings`]: the sizes, pools and queues of the system it
//! comes from, and what it contains. `docs/FORMAT.md` specifies the binary and the
//! text form for programs in any language.

mod file;
mod ids;
mod record;
mod recorder;
mod recording;
mod rng;
mod settings;
pub mod synth;
mod text;

pub use file::{FORMAT_VERSION, TraceError, TraceWriter};
pub use ids::{HeapId, ListId, Offset, PoolId, QueueId, ResourceId, SubmissionId};
pub use record::{
    Input, Kind, Memory, OtherRecord, Outcome, Record, Recorded, ResourceDesc, Snapshot, UseKind,
};
pub use recorder::{DEFAULT_MEMORY_BYTES, Recorder, RecorderStats};
pub use recording::{InputTrace, OutcomeTrace, Recording};
pub use rng::Rng;
pub use settings::{Content, Contents, Pool, PoolAccess, Settings};
