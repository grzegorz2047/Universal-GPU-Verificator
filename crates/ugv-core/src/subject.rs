use crate::{Backend, Clock, OutcomeSink, SyncPoints};
use std::fmt;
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
    /// Where the code can record its inputs itself, see
    /// [`Subject::records_inputs`].
    pub inputs: InputLog,
}

type Log = dyn Fn(&Input) + Send + Sync;

/// Records inputs in a live run, from inside the code under test. Does nothing in a
/// replay.
#[derive(Clone, Default)]
pub struct InputLog {
    log: Option<Arc<Log>>,
}

impl InputLog {
    /// A log that records nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// A log that calls `log` for each input.
    pub fn new(log: Arc<Log>) -> Self {
        Self { log: Some(log) }
    }

    /// Records an input. Call it while holding the lock under which the input is
    /// handled.
    pub fn record(&self, input: &Input) {
        if let Some(log) = &self.log {
            log(input);
        }
    }
}

impl fmt::Debug for InputLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InputLog")
    }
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
    /// [`Input::OutOfMemory`] do not arrive either. They tell the fake backend how to
    /// behave, and the code under test learns about them the way it does in reality: from
    /// the backend.
    ///
    /// Nothing here makes one queue wait for another. If the code under test leaves that to
    /// its caller, the adapter has to do it, with
    /// [`Backend::queue_wait`](crate::Backend::queue_wait).
    ///
    /// [`Input::Discarded`] means that a command list was reset. If it was not submitted
    /// before, the GPU never sees its work, and nothing has to be kept for it any more. If
    /// it was, its work goes on.
    fn input(&self, input: &Input);

    /// One maintenance step: whatever the code does regularly in the background.
    /// Reports [`StepDone`](ugv_trace::Outcome::StepDone) if it counts its work.
    fn maintain(&self);

    /// Whether the code calls [`InputLog::record`] itself: for every input it gets,
    /// and with [`Input::Maintenance`] for every maintenance step.
    ///
    /// Otherwise a live run records an input just before handing it over. If two
    /// threads come within microseconds, the recording can then have them in another
    /// order than the lock of the code. A replay of code that depends on the order
    /// differs from the live run after that.
    ///
    /// A replay shows the recorded time, and in a maintenance step the time of the last fence
    /// that the step saw. Code that reads the clock after it has recorded an input saw a
    /// slightly different one in the live run, so what it decides by the time can differ.
    fn records_inputs(&self) -> bool {
        false
    }

    /// Whether the code announces **all** its locks, also those of libraries that it calls.
    /// See [`locks`](crate::locks).
    ///
    /// Then `ugv explore` can stop a thread at each lock, each call of the
    /// [`Backend`](crate::Backend) and each named point. Otherwise, only at the named points and
    /// between two calls into the code. It cannot see that a lock was forgotten: then nothing
    /// moves any more, and it says so after 20 seconds.
    ///
    /// The order in which decisions take effect has to be the order in which they are reported.
    /// So whatever a lock protects is reported before the lock is given back, and a place in
    /// memory is not given to anybody else before [`Backend::unplace`](crate::Backend::unplace)
    /// of the old placement has returned.
    fn announces_all_locks(&self) -> bool {
        false
    }

    /// Whether each call into the code takes a lock before it does or looks at anything else,
    /// for the same input always the same one. Only for code that announces all its locks.
    ///
    /// If another thread has that lock, the call could only wait for it. So `ugv explore` does
    /// not let it begin there, which saves many orders that make no difference. But if a call
    /// looks at something before, for example at an atomic variable, orders are left out in
    /// which it matters. Without this, the beginning of a call can always be chosen.
    fn begins_with_a_lock(&self) -> bool {
        false
    }

    /// Current memory figures.
    fn memory(&self) -> MemoryReport;

    /// The application is gone: wait for the GPU and give everything back.
    ///
    /// [`Backend::wait`] waits. Asking for [`Backend::completed`] in a loop does, too, but
    /// in a replay only here: in the other methods, the virtual time stands still meanwhile.
    fn finish(&self);
}

/// Builds the code under test on top of a harness.
pub type Factory<'a> = dyn Fn(Harness) -> Box<dyn Subject> + Sync + 'a;
