use std::fmt;
use ugv_trace::{HeapId, PoolId, QueueId};

/// A resource placed in a heap. Opaque: only the backend knows what it means.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlacementId(pub u64);

impl fmt::Display for PlacementId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "p{}", self.0)
    }
}

/// Why an operation failed. Success is 0 where these are used as status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum BackendError {
    /// Not enough memory. Trying again later can work.
    OutOfMemory = 1,
    /// The call failed and had no effect. Trying again can work.
    Failed = 2,
    /// A CPU or queue wait for a value that nobody has signalled yet.
    NotSignaled = 3,
    /// The caller broke the contract, for example with an unknown handle.
    Invalid = 4,
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfMemory => write!(f, "out of memory"),
            Self::Failed => write!(f, "the call failed"),
            Self::NotSignaled => write!(f, "waiting for a value that was never signalled"),
            Self::Invalid => write!(f, "invalid call"),
        }
    }
}

impl std::error::Error for BackendError {}

/// What a submission does to the memory of a placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum AccessKind {
    /// Uses it without reading or writing contents, for example a state change.
    Touch = 0,
    /// Reads the contents.
    Read = 1,
    /// Writes some of it. The rest keeps its contents and may be read later.
    WritePart = 2,
    /// Overwrites all of it.
    WriteAll = 3,
}

/// One use of a placement by a submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Access {
    /// The memory that is used.
    pub placement: PlacementId,
    /// How.
    pub kind: AccessKind,
}

/// Work for a queue.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work<'a> {
    /// Everything the work uses, in the order in which it uses it. A backend for
    /// real hardware may ignore this; the fake one checks it.
    pub accesses: &'a [Access],
    /// A key of the caller's choice, for example an index into its own table of
    /// command lists. The fake backend ignores it.
    pub token: u64,
}

/// Where to place a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placement {
    /// The heap.
    pub heap: HeapId,
    /// Start in the heap, a multiple of the placement alignment.
    pub offset: u64,
    /// Size of the resource.
    pub bytes: u64,
    /// A key of the caller's choice, for example an index into its own table of
    /// resource descriptions. The fake backend ignores it.
    pub token: u64,
}

/// The GPU operations that resource-lifetime code needs.
///
/// Every queue has one fence, a 64-bit number that starts at 0. Callers choose the
/// values they signal and should make them increase.
///
/// All handles are integers, all calls are synchronous and may come from any
/// thread. Errors are part of the contract: every call can fail. Nothing here
/// needs more than C can express; `ARCHITECTURE.md` shows the mapping.
pub trait Backend: Send + Sync {
    /// Creates a heap in a pool. Its memory starts out as zeros. Not every real system
    /// promises that, and code that relies on it is not blamed here.
    fn create_heap(&self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError>;

    /// Destroys a heap. Nothing may be placed in it, and no queue may use it.
    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError>;

    /// Creates a resource at a place in a heap. The memory keeps its contents.
    fn place(&self, placement: &Placement) -> Result<PlacementId, BackendError>;

    /// Destroys a placed resource. No queue may still use it.
    fn unplace(&self, placement: PlacementId) -> Result<(), BackendError>;

    /// Hands work to a queue. It runs after everything the queue already has.
    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError>;

    /// Lets the queue set its fence to `value` after the work it already has.
    fn signal(&self, queue: QueueId, value: u64) -> Result<(), BackendError>;

    /// Blocks the caller until the fence of `queue` has reached `value`.
    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError>;

    /// Makes later work on `queue` start after the fence of `on` has reached
    /// `value`. Does not block the caller.
    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError>;

    /// The value the fence of `queue` has reached.
    fn completed(&self, queue: QueueId) -> Result<u64, BackendError>;

    /// Lets the queue overwrite a range of a heap with zeros, in order with its
    /// other work, as if submitted on its own.
    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError>;

    /// How much more memory the pool would give out now. A recording does not have the
    /// answers: if your code decides by them, a replay of a live run can differ more from it.
    fn free_memory(&self, pool: PoolId) -> Result<u64, BackendError>;
}
