use crate::{BackendError, Nanos};
use ugv_trace::{PoolId, QueueId, Rng};

/// The calls of a [`Backend`](crate::Backend).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(missing_docs)]
pub enum Call {
    CreateHeap,
    DestroyHeap,
    Place,
    Unplace,
    Submit,
    Signal,
    Wait,
    QueueWait,
    Completed,
    CopyZeros,
    FreeMemory,
}

/// One queue finishes its work late for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LateFence {
    /// The slow queue.
    pub queue: QueueId,
    /// Applies to work submitted from this time on,
    pub from: Nanos,
    /// and before this time.
    pub until: Nanos,
    /// The additional delay.
    pub extra: Nanos,
}

/// A particular call fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailCall {
    /// The call.
    pub call: Call,
    /// Which one, counting all calls of this kind from 0.
    pub nth: u64,
    /// The error it returns.
    pub error: BackendError,
}

/// The system refuses new heaps for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRefusal {
    /// Applies from this time on,
    pub from: Nanos,
    /// and before this time,
    pub until: Nanos,
    /// in this pool, or in all,
    pub pool: Option<PoolId>,
    /// to heaps of at least this size.
    pub at_least: u64,
}

/// Forces a switch to another thread each `every`-th time that a
/// [`SyncPoints::hit`](crate::SyncPoints::hit) is reached.
///
/// At a point that is reached while an input is handled, the other thread runs a
/// maintenance step. At a point inside a maintenance step, it delivers the next
/// inputs of the recording, as if maintenance had been interrupted for a while.
/// Time goes on for as long, but not beyond the next maintenance step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// Only at the point with this name, or at all points.
    pub point: Option<&'static str>,
    /// Skips the first hits.
    pub first: u64,
    /// Then switches at every one of this many.
    pub every: u64,
    /// The most inputs that are delivered at a point inside a maintenance step.
    pub inputs: u64,
}

/// Everything that is going to go wrong in a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultPlan {
    /// Queues that finish late.
    pub late_fences: Vec<LateFence>,
    /// Calls that fail.
    pub failing_calls: Vec<FailCall>,
    /// Periods without memory.
    pub refusals: Vec<MemoryRefusal>,
    /// Forced thread switches.
    pub switches: Vec<Switch>,
}

/// Ready-made kinds of trouble. The details depend on a seed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Profile {
    /// Only what the recording contains.
    None,
    /// One queue finishes up to 400 ms late, twice.
    LateFence,
    /// Some signals fail after the submit before them has succeeded.
    FailedSignal,
    /// The system refuses memory for up to 600 ms, twice.
    OutOfMemory,
    /// Switches to another thread at every few named points, for a maintenance step
    /// or, inside one, for the next inputs.
    ThreadSwitch,
    /// Any call that may be repeated fails now and then.
    FlakyCalls,
    /// All of the above at once.
    Everything,
}

impl Profile {
    /// All profiles.
    pub const ALL: [Self; 7] = [
        Self::None,
        Self::LateFence,
        Self::FailedSignal,
        Self::OutOfMemory,
        Self::ThreadSwitch,
        Self::FlakyCalls,
        Self::Everything,
    ];

    /// The name used on the command line and in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::LateFence => "late-fence",
            Self::FailedSignal => "failed-signal",
            Self::OutOfMemory => "out-of-memory",
            Self::ThreadSwitch => "thread-switch",
            Self::FlakyCalls => "flaky-calls",
            Self::Everything => "everything",
        }
    }
}

impl FaultPlan {
    /// The faults of `profile` for a recording with so many queues that lasts
    /// `duration`.
    pub fn seeded(profile: Profile, seed: u64, queues: u32, duration: Nanos) -> Self {
        const MS: Nanos = 1_000_000;
        let mut rng = Rng::new(seed ^ 0xfa17);
        let mut plan = Self::default();
        let has = |p| profile == p || profile == Profile::Everything;
        if has(Profile::LateFence) {
            for _ in 0..2 {
                let from = rng.below(duration);
                plan.late_fences.push(LateFence {
                    queue: QueueId(rng.below(u64::from(queues)) as u32),
                    from,
                    until: from + rng.between(20, 300) * MS,
                    extra: rng.between(50, 400) * MS,
                });
            }
        }
        if has(Profile::FailedSignal) {
            plan.fail_some(&mut rng, Call::Signal, 40, BackendError::Failed);
        }
        if has(Profile::OutOfMemory) {
            for _ in 0..2 {
                let from = rng.below(duration);
                plan.refusals.push(MemoryRefusal {
                    from,
                    until: from + rng.between(50, 600) * MS,
                    pool: None,
                    at_least: 0,
                });
            }
        }
        if has(Profile::ThreadSwitch) {
            plan.switches.push(Switch {
                point: None,
                first: rng.below(4),
                every: rng.between(1, 4),
                // Enough for the rest of most frames of the generated workloads, so
                // that work is submitted, too, and does not just get recorded. The
                // next maintenance step ends the switch in any case.
                inputs: rng.between(24, 128),
            });
        }
        if has(Profile::FlakyCalls) {
            plan.fail_some(&mut rng, Call::CreateHeap, 6, BackendError::Failed);
            plan.fail_some(&mut rng, Call::Place, 100, BackendError::Failed);
            plan.fail_some(&mut rng, Call::Submit, 60, BackendError::Failed);
            plan.fail_some(&mut rng, Call::CopyZeros, 40, BackendError::Failed);
            plan.fail_some(&mut rng, Call::QueueWait, 40, BackendError::Failed);
        }
        plan
    }

    /// Lets 1 of about `every` calls fail, up to 64 times.
    fn fail_some(&mut self, rng: &mut Rng, call: Call, every: u64, error: BackendError) {
        let mut nth = 0;
        for _ in 0..64 {
            nth += rng.between(1, 2 * every);
            self.failing_calls.push(FailCall { call, nth, error });
        }
    }
}
