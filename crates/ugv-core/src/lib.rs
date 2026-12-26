//! What code under test talks to, and how it is replayed.
//!
//! Two traits are the interface to other projects:
//!
//! * [`Clock`]: the time.
//! * [`Backend`]: the few GPU operations that lifetime code needs.
//!
//! Code that uses them instead of the graphics API and the system clock can run
//! on real hardware and, unchanged, on [`FakeBackend`] with a [`VirtualClock`].
//! [`Subject`] is the adapter through which the harness drives such code, and
//! [`replay`] does it.
//!
//! A recording that already contains decisions, made by code in any language, can
//! also be shown to the observers as it is: [`play_back`].
//!
//! Replay takes inputs only. Outcomes are a different type and do not fit:
//!
//! ```compile_fail,E0308
//! # fn f(recording: ugv_trace::Recording, make: &ugv_core::Factory) {
//! ugv_core::replay(&recording.outcomes, &Default::default(), make, &[]);
//! # }
//! ```

mod backend;
mod clock;
pub mod explore;
mod fake;
mod faults;
mod journal;
pub mod live;
pub mod locks;
mod playback;
mod replay;
mod subject;
mod sync;

pub use backend::{Access, AccessKind, Backend, BackendError, Placement, PlacementId, Work};
pub use clock::{Clock, Nanos, VirtualClock};
pub use fake::FakeBackend;
pub use faults::{Call, FailCall, FaultPlan, LateFence, MemoryRefusal, Profile, Switch};
pub use journal::{
    BackendOp, CallId, Earlier, Event, Journal, MemoryNow, Misnamed, Observed, Observer,
    OutcomeSink, QueuePoints, Stage, StaleCause, Unclear,
};
pub use playback::play_back;
pub use replay::{HeapRequest, ReplayConfig, ReplayError, ReplaySummary, panic_message, replay};
pub use subject::{Factory, Harness, InputLog, MemoryReport, Subject};
pub use sync::{SyncHook, SyncPoints};
