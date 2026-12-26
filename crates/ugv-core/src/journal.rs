use crate::{Access, BackendError, Call, Clock, Nanos, PlacementId};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use ugv_trace::{HeapId, Input, ListId, Outcome, PoolId, QueueId, ResourceId};

/// A position on every queue, by queue number. Position `n` means the `n`-th piece
/// of work that was given to the queue, counting submissions and zeroing copies
/// from 1.
pub type QueuePoints = Vec<u64>;

/// Receives what the code under test decides.
pub trait OutcomeSink: Send + Sync {
    /// Reports a decision right after it took effect. If a lock protects the decision, report
    /// it before giving the lock back. Otherwise another thread can report first what it did
    /// because of the decision, and correct code is blamed.
    fn report(&self, outcome: Outcome);
}

/// Why a read returned the wrong contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StaleCause {
    /// The memory still holds what an earlier placement wrote.
    OldContents {
        /// The placement that wrote it.
        written_by: PlacementId,
    },
    /// The memory was written, but the reading queue does not wait for that.
    NotVisible {
        /// The queue that writes.
        queue: QueueId,
        /// The position of the write on that queue.
        point: u64,
    },
}

/// What earlier work does with memory that is written without waiting for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Earlier {
    /// It reads.
    Reads,
    /// It writes, or fills the memory with zeros.
    Writes,
}

/// Why a recording leaves open whether work uses a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unclear {
    /// Some records of the queue name a command list and some do not.
    MixedLists,
    /// The use was recorded without a list, and what was recorded was thrown away before
    /// this submission. That could have been another list.
    Discarded,
    /// Something is wrong with the record that names the slot. See [`Misnamed`]. Or it is
    /// the first one, comes after the submission, and names a slot that was allocated
    /// after it, too, although the resource had one before.
    WrongName,
    /// The record that names the slot is right only if the work uses memory that the resource
    /// had lost before. See [`Misnamed::Lost`].
    LostSlot,
    /// The resource had lost all its slots when the use was recorded, and got none for it.
    /// Either the use was left out, or the work uses the memory that it had before.
    NoSlotLeft,
    /// The use can mean several slots of the resource, or none, and nothing says which.
    Slot,
    /// The use was recorded without a list, and the slot was freed before the submission.
    /// The work could have been thrown away.
    NoList,
    /// Several lists have the same submission number, and a completion can mean the first of
    /// them or all.
    Completion,
}

/// What is wrong with a [`SlotUsed`](Outcome::SlotUsed) that cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Misnamed {
    /// There is no slot in this place.
    NoSlot,
    /// The slot in this place belongs to another resource.
    SlotOf(ResourceId),
    /// The resource has the slot, but nothing that is recorded in this list uses it.
    NoUse,
    /// The resource had a slot in this place and has lost it. Either the record is wrong, or
    /// the work uses memory that was given up, as with a handle that is out of date. So this is
    /// not only a matter of the program that writes the recording.
    Lost {
        /// The sequence number of the record that freed the slot.
        freed_seq: u64,
        /// Its time.
        freed_at_ns: Nanos,
        /// What became of the memory in the place that is named.
        now: MemoryNow,
    },
    /// Work without a list that was submitted before is the last that uses the resource. It has
    /// another slot by name, or was finished before this one was allocated.
    TooLate,
}

/// What became of memory that a resource has lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryNow {
    /// Nobody has it.
    Nobodys,
    /// Another resource has it, or some of it if nobody has the place itself. It can have the
    /// same id.
    Of(ResourceId),
    /// The resource itself has got it again, or some of it, in another slot.
    InAnotherSlot,
    /// The heap was destroyed. Another one can have its number.
    HeapDestroyed,
}

/// Something that happened at the backend.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BackendOp {
    /// A heap was created.
    HeapCreated {
        /// The heap.
        heap: HeapId,
        /// The pool its memory comes from.
        pool: PoolId,
        /// Its size.
        bytes: u64,
    },
    /// A heap was destroyed.
    HeapDestroyed {
        /// The heap.
        heap: HeapId,
        /// Its size.
        bytes: u64,
    },
    /// A resource was placed.
    Placed {
        /// Its handle.
        placement: PlacementId,
        /// The heap.
        heap: HeapId,
        /// Start in the heap.
        offset: u64,
        /// Size.
        bytes: u64,
    },
    /// A placed resource was destroyed.
    Unplaced {
        /// Its handle.
        placement: PlacementId,
    },
    /// Work was given to a queue.
    Submitted {
        /// The queue.
        queue: QueueId,
        /// The position of the work on that queue.
        point: u64,
        /// What the work uses.
        accesses: Vec<Access>,
        /// All work that is certain to be finished before this starts.
        after: QueuePoints,
    },
    /// A zeroing copy was given to a queue.
    ZerosCopied {
        /// The queue.
        queue: QueueId,
        /// The position of the copy on that queue.
        point: u64,
        /// The heap that is written.
        heap: HeapId,
        /// Start of the range.
        offset: u64,
        /// Size of the range.
        bytes: u64,
        /// All work that is certain to be finished before this starts.
        after: QueuePoints,
    },
    /// A read in the submission just reported returned the wrong contents.
    StaleRead {
        /// The queue that reads.
        queue: QueueId,
        /// The position of the reading work.
        point: u64,
        /// What was read.
        placement: PlacementId,
        /// The heap that holds it.
        heap: HeapId,
        /// The first wrong byte in the heap.
        offset: u64,
        /// What is wrong.
        cause: StaleCause,
    },
    /// A write in the submission just reported can land while earlier work on another
    /// queue still reads or writes the same memory, because nothing makes the writing
    /// queue wait for it.
    UnorderedWrite {
        /// The queue that writes.
        queue: QueueId,
        /// The position of the writing work.
        point: u64,
        /// What is written.
        placement: PlacementId,
        /// The other queue.
        other: QueueId,
        /// The position of the earlier work on that queue: its last read, or its write.
        other_at: u64,
        /// What the earlier work does.
        earlier: Earlier,
    },
    /// Only from [`play_back`](crate::play_back): work that is recorded and not submitted
    /// yet uses this slot, or perhaps does.
    Recorded {
        /// The slot.
        placement: PlacementId,
        /// Why it is not certain.
        unclear: Option<Unclear>,
    },
    /// Only from [`play_back`](crate::play_back): an earlier
    /// [`Recorded`](Self::Recorded) with the same fields is over. The work was submitted
    /// or thrown away, or uses another slot now. If the slot is freed first, this does
    /// not come.
    RecordedOver {
        /// The slot.
        placement: PlacementId,
        /// As before.
        unclear: Option<Unclear>,
    },
    /// Only from [`play_back`](crate::play_back): work that was submitted, just now or
    /// earlier, uses a slot that is not among its accesses. Either the slot was freed
    /// before the submission, or it was allocated after it, or it is not certain that
    /// the work uses it.
    UsesSlot {
        /// The queue.
        queue: QueueId,
        /// The position of the work on that queue.
        point: u64,
        /// The slot.
        placement: PlacementId,
        /// The resource that has or had the slot.
        resource: ResourceId,
        /// The heap.
        heap: HeapId,
        /// Start in the heap.
        offset: u64,
        /// Size.
        bytes: u64,
        /// The resource that got the memory between the release of the slot and the
        /// submission.
        taken_by: Option<ResourceId>,
        /// The heap was destroyed between the release of the slot and the submission, and
        /// nobody had got the memory before.
        heap_gone: bool,
        /// Why it is not certain.
        unclear: Option<Unclear>,
    },
    /// Only from [`play_back`](crate::play_back): the recording names a slot in a way that
    /// says nothing. The uses that it was perhaps meant for are not certain.
    NameIgnored {
        /// The resource that is said to have the slot.
        resource: ResourceId,
        /// The queue.
        queue: QueueId,
        /// The command list.
        list: Option<ListId>,
        /// The heap.
        heap: HeapId,
        /// Start in the heap.
        offset: u64,
        /// What is wrong with it.
        why: Misnamed,
    },
    /// Only from [`play_back`](crate::play_back): the completion just reported perhaps
    /// means more work than [`FenceReached`](Self::FenceReached) says.
    PerhapsFinished {
        /// The queue.
        queue: QueueId,
        /// The last work that is perhaps finished.
        point: u64,
        /// There are as many completions as lists in this submission. So a later one tells
        /// for certain when the rest was finished.
        one_for_each: bool,
    },
    /// A queue was told to signal its fence.
    Signaled {
        /// The queue.
        queue: QueueId,
        /// The value.
        value: u64,
        /// The last work before the signal.
        point: u64,
    },
    /// A queue was told to wait for another one.
    QueueWaited {
        /// The queue that waits.
        queue: QueueId,
        /// The queue it waits for.
        on: QueueId,
        /// The value it waits for.
        value: u64,
    },
    /// On the GPU, a fence reached a value. The code does not know yet.
    FenceReached {
        /// The queue.
        queue: QueueId,
        /// The value.
        value: u64,
        /// The last work that is finished now.
        point: u64,
        /// When that was. The event itself can come later.
        at_ns: Nanos,
    },
    /// The code learned, from `completed` or `wait`, that a fence reached a value.
    /// Reported only when this is news.
    FenceObserved {
        /// The queue.
        queue: QueueId,
        /// The value.
        value: u64,
        /// All work the code can now know to be finished, on every queue.
        finished: QueuePoints,
    },
    /// A call returned an error and had no effect.
    Failed {
        /// The call.
        call: Call,
        /// The error.
        error: BackendError,
        /// More about it, if there is more to say.
        why: &'static str,
        /// The pool that was asked for, if any.
        pool: Option<PoolId>,
        /// The size that was asked for, or 0 if the call has none.
        bytes: u64,
    },
}

/// What the harness is doing with the code under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Handing over an input.
    Input,
    /// Running a maintenance step.
    Maintain,
    /// Shutting down.
    Finish,
}

/// One call of the harness into the code under test. They are numbered from 1, in the order in
/// which they begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallId(pub u64);

/// What an [`Observer`] can see.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Observed {
    /// The code under test was called. Several calls can be open at the same time, on
    /// different threads, and end in any order. [`Event::call`] says which one it is.
    Begin(Stage),
    /// The call returned. The others go on.
    End(Stage),
    /// What the application did. It comes right after [`Begin`](Self::Begin), before
    /// the code under test learns of it.
    Input(Input),
    /// The backend did something.
    Op(BackendOp),
    /// The code under test reported something.
    Outcome(Outcome),
}

/// One observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Position in the sequence of all observations, from 0.
    pub index: u64,
    /// When it happened.
    pub at_ns: Nanos,
    /// The sequence number of the input that was handed over last.
    pub seq: u64,
    /// The call that it belongs to: the last one that is open on the thread on which it
    /// happened. None if there is no such call, as on a thread that the code under test has
    /// started itself.
    pub call: Option<CallId>,
    /// What happened.
    pub what: Observed,
}

/// Watches a run. Called in order, one event at a time. An observer must not call
/// back into the backend, the journal or the code under test.
pub trait Observer: Send + Sync {
    /// Something happened.
    fn observe(&self, event: &Event);
}

/// Puts everything that happens in a run into one order.
pub struct Journal {
    clock: Arc<dyn Clock>,
    observers: Vec<Arc<dyn Observer>>,
    seq: AtomicU64,
    next: Mutex<Next>,
}

/// What the journal needs for the next event.
#[derive(Default)]
struct Next {
    index: u64,
    at_ns: Nanos,
    /// Number of calls so far.
    calls: u64,
    /// The calls that did not return yet, in the order in which they began.
    /// Threads have the numbers of [`this_thread`].
    open: Vec<(u64, CallId)>,
}

/// A number for this thread. `thread::current` panics in destructors that the system calls after
/// those of Rust, for example those of `thread_local` objects in C++ on Windows, and code can
/// call the backend there.
fn this_thread() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static NUMBER: Cell<u64> = const { Cell::new(0) };
    }
    if NUMBER.get() == 0 {
        NUMBER.set(NEXT.fetch_add(1, Ordering::Relaxed));
    }
    NUMBER.get()
}

impl Next {
    /// Finds out to which call something belongs that happens on this thread.
    fn call(&mut self, what: &Observed) -> Option<CallId> {
        let thread = this_thread();
        if let Observed::Begin(_) = what {
            self.calls += 1;
            self.open.push((thread, CallId(self.calls)));
        }
        let own = self.open.iter().rposition(|(on, _)| *on == thread)?;
        if let Observed::End(_) = what {
            return Some(self.open.remove(own).1);
        }
        Some(self.open[own].1)
    }
}

impl Journal {
    /// A journal that tells `observers` about everything.
    pub fn new(clock: Arc<dyn Clock>, observers: Vec<Arc<dyn Observer>>) -> Self {
        Self {
            clock,
            observers,
            seq: AtomicU64::new(0),
            next: Mutex::default(),
        }
    }

    /// Events from now on belong to the input with this sequence number.
    pub fn set_seq(&self, seq: u64) {
        self.seq.store(seq, Ordering::SeqCst);
    }

    /// Adds an event. It belongs to the call that is open on this thread, so
    /// [`Observed::Begin`] and [`Observed::End`] have to come from the thread that makes the
    /// call.
    pub fn add(&self, what: Observed) {
        self.add_at(self.clock.now(), what);
    }

    pub(crate) fn add_at(&self, at_ns: Nanos, what: Observed) {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        next.at_ns = next.at_ns.max(at_ns);
        let event = Event {
            index: next.index,
            at_ns: next.at_ns,
            seq: self.seq.load(Ordering::SeqCst),
            call: next.call(&what),
            what,
        };
        next.index += 1;
        for observer in &self.observers {
            observer.observe(&event);
        }
    }

    /// Number of events so far.
    pub fn len(&self) -> u64 {
        self.next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .index
    }

    /// True if nothing has happened yet.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl OutcomeSink for Journal {
    fn report(&self, outcome: Outcome) {
        self.add(Observed::Outcome(outcome));
    }
}
