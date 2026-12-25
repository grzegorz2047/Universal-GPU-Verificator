//! The rules.

use std::fmt;
use ugv_core::{Event, Nanos, Observer};
use ugv_trace::ResourceId;

/// A rule that code under test must keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// 1. A freed slot is not reused before every queue that used it has passed
    ///    its fence.
    ReuseAfterFence,
    /// 2. No queue reads a reused slot before the zeroing or a full overwrite is
    ///    complete and visible to that queue.
    CleanBeforeRead,
    /// 3. A resource that stays dead is reclaimed within a configured time.
    ReclaimInTime,
    /// 4. Units, heaps and handles add up at every step, and nothing is left at
    ///    the end.
    BooksBalance,
    /// 5. Work per maintenance step does not grow with the number of waiting
    ///    resources.
    BoundedWork,
}

impl Rule {
    /// All rules in order.
    pub const ALL: [Self; 5] = [
        Self::ReuseAfterFence,
        Self::CleanBeforeRead,
        Self::ReclaimInTime,
        Self::BooksBalance,
        Self::BoundedWork,
    ];

    /// The number of the rule, from 1.
    pub const fn number(self) -> u32 {
        self as u32 + 1
    }

    /// The name used in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReuseAfterFence => "reuse-after-fence",
            Self::CleanBeforeRead => "clean-before-read",
            Self::ReclaimInTime => "reclaim-in-time",
            Self::BooksBalance => "books-balance",
            Self::BoundedWork => "bounded-work",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rule {} ({})", self.number(), self.name())
    }
}

/// A broken rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The rule.
    pub rule: Rule,
    /// The sequence number of the input that was handled last.
    pub seq: u64,
    /// When it was noticed.
    pub at_ns: Nanos,
    /// The resource, if one is to blame.
    pub resource: Option<ResourceId>,
    /// What is wrong.
    pub message: String,
    /// The last events that have to do with it, oldest first.
    pub recent: Vec<Event>,
}

/// What became of a rule in a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Checked this many times and never broken.
    Passed {
        /// Number of checks, at least 1.
        checks: u64,
    },
    /// Broken this many times.
    Broken {
        /// Number of violations, including those not listed.
        times: u64,
    },
    /// Never checked. Does not count as passed.
    Skipped {
        /// The reason.
        why: &'static str,
    },
}

/// The result of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// One entry for every rule, in order.
    pub rules: Vec<(Rule, Status)>,
    /// The violations, in the order in which they were found. A limited number
    /// for each rule.
    pub violations: Vec<Violation>,
}

/// Settings of a [`Judge`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JudgeConfig {
    /// A dead resource must be reclaimed this long after it died, or after the
    /// GPU finished with it if that is later.
    pub reclaim_within_ns: Nanos,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            reclaim_within_ns: 2_000_000_000,
        }
    }
}

/// Watches one run and applies rules 1 to 4.
pub struct Judge;

impl Judge {
    /// A judge for one run.
    pub fn new(_config: JudgeConfig) -> Self {
        todo!()
    }

    /// The verdict, once the run is over. Rule 5 is always skipped here.
    pub fn verdict(&self) -> Verdict {
        todo!()
    }
}

impl Observer for Judge {
    fn observe(&self, _event: &Event) {
        todo!()
    }
}

/// How many resources wait in the runs that check rule 5.
pub const WAITING: [u64; 4] = [1_000, 4_000, 16_000, 32_000];

/// What one run says about the work per maintenance step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkSample {
    /// How many resources were waiting.
    pub waiting: u64,
    /// Maintenance steps counted.
    pub steps: u64,
    /// Entries examined in them, or `None` if the code did not report any.
    pub examined: Option<u64>,
    /// Changes that happened in the same time.
    pub changes: u64,
}

/// Watches a run of [`ugv_trace::synth::waiting_plateau`] and measures the work
/// of maintenance while the resources wait.
pub struct WorkMeter;

impl WorkMeter {
    /// A meter for a run in which `waiting` resources wait.
    pub fn new(_waiting: u64) -> Self {
        todo!()
    }

    /// The measurement, once the run is over.
    pub fn sample(&self) -> WorkSample {
        todo!()
    }
}

impl Observer for WorkMeter {
    fn observe(&self, _event: &Event) {
        todo!()
    }
}

/// Applies rule 5 to one sample for every number in [`WAITING`].
pub fn judge_work(_samples: &[WorkSample]) -> Verdict {
    todo!()
}
