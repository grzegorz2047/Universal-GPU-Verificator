use crate::{Backend, Clock, OutcomeSink, SyncPoints};
use std::sync::Arc;
use ugv_trace::{Input, Settings};

/// Everything the harness gives to the code under test.
#[derive(Clone)]
pub struct Harness {
    /// Sizes, pools and queues of the system that the recording comes from.
    pub settings: Arc<Settings>,
    /// Number of queues.
    pub queues: u32,
    /// The only source of time.
    pub clock: Arc<dyn Clock>,
    /// The only way to the GPU.
    pub backend: Arc<dyn Backend>,
    /// Where decisions are reported.
    pub outcomes: Arc<dyn OutcomeSink>,
    /// Named points for forced thread switches.
    pub points: SyncPoints,
}

/// Memory figures as the code under test sees them itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    /// Bytes of all heaps.
    pub heap_bytes: u64,
    /// Bytes of slots whose resource has ended but which cannot be reused yet.
    pub dead_bytes: u64,
    /// Bytes inside heaps that belong to no slot.
    pub free_bytes: u64,
}

/// The adapter between the harness and code under test.
///
/// It translates recorded inputs into calls of that code. All methods take
/// `&self`, because the harness may run [`maintain`](Self::maintain) on a second
/// thread while an input is being handled, and the other way round.
pub trait Subject: Send + Sync {
    /// The application did something.
    ///
    /// [`Input::Maintenance`] never arrives here, but calls
    /// [`maintain`](Self::maintain). [`Input::FenceCompleted`] and
    /// [`Input::OutOfMemory`] do not arrive either. They tell the fake backend how to behave, and the code under test learns
    /// about them the way it does in reality: from the backend.
    fn input(&self, input: &Input);

    /// One maintenance step: whatever the code does regularly in the background.
    /// Reports [`StepDone`](ugv_trace::Outcome::StepDone) if it counts its work.
    fn maintain(&self);

    /// Current memory figures.
    fn memory(&self) -> MemoryReport;

    /// The application is gone: wait for the GPU and give everything back.
    fn finish(&self);
}

/// Builds the code under test on top of a harness.
pub type Factory<'a> = dyn Fn(Harness) -> Box<dyn Subject> + Sync + 'a;
