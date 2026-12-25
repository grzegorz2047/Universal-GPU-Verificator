//! The reference implementation: a small allocator with delayed release.
//!
//! It is what `ugv` is calibrated with, and an example of code that uses the
//! traits of `ugv-core`. It is correct unless a [`Bug`] is switched on.
//!
//! * `heaps` packs slots into heaps. It knows nothing of the GPU.
//! * `books` knows every resource: whether it is in use, which slot it has and
//!   which fence values must pass before the slot can be given to another one.
//! * `subject` connects the books to the harness: it submits work, runs the
//!   maintenance step and shuts down.
//!
//! There is one lock, around the books. It is released wherever another thread
//! can get in between two steps that belong together, and
//! [`SyncPoints::hit`](ugv_core::SyncPoints::hit) marks those places.

mod books;
mod heaps;
mod subject;

use ugv_core::{Harness, Nanos, Subject};

/// Which heap receives a new resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Strategy {
    /// The oldest heap with enough room.
    FirstFit,
    /// The heap with the least free memory that still has enough room.
    FullestHeap,
}

impl Strategy {
    /// All strategies.
    pub const ALL: [Self; 2] = [Self::FirstFit, Self::FullestHeap];

    /// The name used on the command line and in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::FirstFit => "first-fit",
            Self::FullestHeap => "fullest-heap",
        }
    }
}

/// A mistake that can be switched on, to see whether the harness finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bug {
    /// A resource that is revived and dies again is not queued for release again.
    LostRevivedCandidate,
    /// When a signal fails after a successful submit, the submit function returns
    /// early and does not note what the work uses.
    EarlyReturnAfterSignalFailure,
    /// A fence value becomes public before the queue was told to signal it.
    FencePublishedBeforeSignal,
    /// Every maintenance step collects all waiting resources anew and sorts them.
    RebuildAndSortEveryStep,
    /// A reused slot is not zeroed.
    ReuseWithoutZeroing,
}

impl Bug {
    /// All bugs.
    pub const ALL: [Self; 5] = [
        Self::LostRevivedCandidate,
        Self::EarlyReturnAfterSignalFailure,
        Self::FencePublishedBeforeSignal,
        Self::RebuildAndSortEveryStep,
        Self::ReuseWithoutZeroing,
    ];

    /// The name used on the command line and in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::LostRevivedCandidate => "lost-revived-candidate",
            Self::EarlyReturnAfterSignalFailure => "early-return-after-signal-failure",
            Self::FencePublishedBeforeSignal => "fence-published-before-signal",
            Self::RebuildAndSortEveryStep => "rebuild-and-sort-every-step",
            Self::ReuseWithoutZeroing => "reuse-without-zeroing",
        }
    }
}

/// Settings of the reference implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Where new resources go.
    pub strategy: Strategy,
    /// Size of a shared heap, if not the one in the settings of the recording.
    pub heap_bytes: Option<u64>,
    /// How long a dead resource keeps its slot, in case it comes back.
    pub grace_ns: Nanos,
    /// The mistake to make.
    pub bug: Option<Bug>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            strategy: Strategy::FirstFit,
            heap_bytes: None,
            grace_ns: 500_000_000,
            bug: None,
        }
    }
}

/// Builds the reference implementation on top of a harness.
pub fn build(config: Config, harness: Harness) -> Box<dyn Subject> {
    Box::new(subject::Reference::new(config, harness))
}
