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
    /// A slot remembers only the queue that used it last. Work on other queues that
    /// still uses it is forgotten.
    LastQueueOnly,
    /// When a resource cannot be placed, its room in the heap is not given back.
    LeakAfterFailedPlacement,
    /// A slot counts as overwritten as soon as an upload is recorded, although the
    /// submission can still fail or another queue can come first.
    UploadTrustedTooEarly,
    /// A queue clears a reused slot, but the slot does not remember that. Other
    /// queues do not wait for the zeros.
    ClearNotAnnounced,
    /// Maintenance decides under the lock which slots to free, lets go of it, and
    /// frees them without looking again. A resource that came back in between loses
    /// its slot.
    RevivedWhileBeingFreed,
    /// Whether something outside still holds a resource makes no difference to when
    /// its slot is freed.
    PinsIgnored,
    /// A write waits for the last write on another queue, but not for reads there
    /// that are still running.
    WriteIgnoresReads,
    /// If a resource is held twice from outside, letting go once counts for both.
    OneUnpinEndsAll,
    /// Dead resources wait in one list, in the order in which they died. Maintenance
    /// stops at the first one that the GPU still uses.
    WaitsInOrder,
    /// An upload counts as done when its batch is closed, also if the batch was
    /// thrown away.
    DiscardedUploadTrusted,
    /// Resources know only whether some command list uses them. When one list is thrown
    /// away, the slots that it used are no longer held for the others.
    DiscardDropsOtherHolds,
    /// A write waits for reads on other queues, but not for writes.
    WriteIgnoresWrites,
    /// When a command list is submitted once more, nobody notes that its slots are in use
    /// again.
    ResubmissionForgotten,
}

impl Bug {
    /// All bugs.
    pub const ALL: [Self; 18] = [
        Self::LostRevivedCandidate,
        Self::EarlyReturnAfterSignalFailure,
        Self::FencePublishedBeforeSignal,
        Self::RebuildAndSortEveryStep,
        Self::ReuseWithoutZeroing,
        Self::LastQueueOnly,
        Self::LeakAfterFailedPlacement,
        Self::UploadTrustedTooEarly,
        Self::ClearNotAnnounced,
        Self::RevivedWhileBeingFreed,
        Self::PinsIgnored,
        Self::WriteIgnoresReads,
        Self::OneUnpinEndsAll,
        Self::WaitsInOrder,
        Self::DiscardedUploadTrusted,
        Self::DiscardDropsOtherHolds,
        Self::WriteIgnoresWrites,
        Self::ResubmissionForgotten,
    ];

    /// Those that were added after the judge was finished, by somebody who had not
    /// seen it.
    pub const BLIND: [Self; 3] = [
        Self::LastQueueOnly,
        Self::LeakAfterFailedPlacement,
        Self::UploadTrustedTooEarly,
    ];

    /// The name used on the command line and in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::LostRevivedCandidate => "lost-revived-candidate",
            Self::EarlyReturnAfterSignalFailure => "early-return-after-signal-failure",
            Self::FencePublishedBeforeSignal => "fence-published-before-signal",
            Self::RebuildAndSortEveryStep => "rebuild-and-sort-every-step",
            Self::ReuseWithoutZeroing => "reuse-without-zeroing",
            Self::LastQueueOnly => "last-queue-only",
            Self::LeakAfterFailedPlacement => "leak-after-failed-placement",
            Self::UploadTrustedTooEarly => "upload-trusted-too-early",
            Self::ClearNotAnnounced => "clear-not-announced",
            Self::RevivedWhileBeingFreed => "revived-while-being-freed",
            Self::PinsIgnored => "pins-ignored",
            Self::WriteIgnoresReads => "write-ignores-reads",
            Self::OneUnpinEndsAll => "one-unpin-ends-all",
            Self::WaitsInOrder => "waits-in-order",
            Self::DiscardedUploadTrusted => "discarded-upload-trusted",
            Self::DiscardDropsOtherHolds => "discard-drops-other-holds",
            Self::WriteIgnoresWrites => "write-ignores-writes",
            Self::ResubmissionForgotten => "resubmission-forgotten",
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
