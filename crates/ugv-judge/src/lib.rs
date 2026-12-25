//! The rules.
//!
//! [`Judge`] is an [`Observer`]: it watches one run, keeps its own books of heaps,
//! slots and queue positions, and compares. It knows nothing about the code under
//! test except what the backend saw and what the code reported. [`WorkMeter`] and
//! [`judge_work`] do the same for rule 5, which needs several runs.
//!
//! A rule that found nothing to check is [`Status::Skipped`], never passed. The
//! same goes for rules whose data is missing from a recording
//! ([`JudgeConfig::contents`]).
//!
//! # How the rules are applied
//!
//! * **Rule 1** goes by what the code can know
//!   ([`FenceObserved`](ugv_core::BackendOp::FenceObserved)), not by what the GPU
//!   has finished. Broken by: placing a resource over memory that work still uses;
//!   destroying a resource or a heap while a queue uses it; zeroing memory that
//!   other work uses, or writing memory that is still being zeroed, without one
//!   waiting for the other. A check is counted each time used memory gets a new
//!   resource or is zeroed.
//! * **Rule 2** counts every wrong read that the fake GPU reports, also in memory
//!   that was never reused: a queue that does not wait for an upload on another
//!   one reads the wrong contents either way. A check is counted for each read of
//!   reused memory.
//! * **Rule 3** measures from the death of a resource, or from the moment a fence
//!   covers the last work that used its slot. Time that passes while a call into
//!   the code is open does not count, because the harness cannot run maintenance
//!   then. Work without a later fence is never held against the code.
//! * **Rule 4** compares reports with operations when no call is open. Within a
//!   call, a report may come before or after its operation, but the reports among
//!   themselves have to be in order: a slot is freed before it is given out again.
//! * **Rule 5** compares the 8th busiest step of runs with more and more waiting
//!   resources, see [`WorkSample::sustained`].
//!
//! # What the judge does not see
//!
//! * Zeroing the memory of a living resource after waiting for its work: the
//!   contents are lost, but no read returns old data.
//! * Zeroing that runs into work which only changed the state of a resource that
//!   had no contents yet.
//! * Pieces of one placed resource. Code that puts a buffer over a whole heap and
//!   hands out parts of it is accepted, but reuse of the parts cannot be judged,
//!   and rule 3 waits for all work on the buffer.
//! * A placed resource outside all reported slots. It could be a helper of the
//!   code itself. If its slot is freed later, that is noticed.
//! * Kinds of report that the code never makes. Without any heap report, heaps
//!   are not compared, and the same goes for slots and deaths. Memory figures
//!   that are always zero count as not reported.
//! * [`ZeroingIssued`](ugv_trace::Outcome::ZeroingIssued) reports are not compared
//!   with the copies. A copy that is missing shows up as a wrong read.
//! * Which of several dead slots of one resource a revival means. All are taken
//!   to be alive again.
//! * A revival after the slot is gone, as long as the code does not use the old
//!   handle.
//! * Work in maintenance that grows by less than one entry per 128 waiting
//!   resources, that comes back less often than about every 12th step, or that
//!   starts only above some number of resources.
//!
//! In a recording that is judged as it is ([`JudgeConfig::for_recording`]), in
//! addition:
//!
//! * Rule 2, and zeroing in rule 1: the recording does not say what waits for what.
//! * Heaps destroyed too early, because freeing may come before the fence.
//! * If the recording does not say what a submission uses, everything allocated at
//!   that time counts as used. Code that reuses memory at once because it knows
//!   that no work ever touched it is then blamed wrongly; the message mentions the
//!   assumption. Recording the uses avoids that.

mod custom;
mod points;
mod ranges;
mod state;
mod trail;
mod verdict;
mod work;

use state::State;
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::{Event, Observer};

pub use custom::CustomRule;
pub use verdict::{JudgeConfig, Rule, Status, Verdict, Violation};
pub use work::{WAITING, WorkConfig, WorkMeter, WorkSample, judge_work};

/// Watches one run and applies rules 1 to 4.
pub struct Judge {
    state: Mutex<State>,
}

impl Judge {
    /// A judge for one run.
    pub fn new(config: JudgeConfig) -> Self {
        Self {
            state: Mutex::new(State::new(config)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The verdict, once the run is over. Rule 5 is always skipped here.
    pub fn verdict(&self) -> Verdict {
        self.lock().verdict()
    }
}

impl Observer for Judge {
    fn observe(&self, event: &Event) {
        self.lock().observe(event);
    }
}
