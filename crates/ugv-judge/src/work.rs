//! Rule 5: the work of a maintenance step.

use crate::{Rule, Status, Verdict, Violation};
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::{BackendOp, Event, Observed, Observer, Stage};
use ugv_trace::{Outcome, synth};

/// How many resources wait in the runs that check rule 5.
pub const WAITING: [u64; 4] = [1_000, 4_000, 16_000, 32_000];

/// The busiest steps before this rank do not count. Whatever happens once to all
/// waiting resources (they die, a grace period ends) makes one or two steps
/// busy, because the resources need not all fall into the same one.
const RANK: usize = 8;

/// Settings of rule 5.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkConfig {
    /// Work that grows by less than one entry for this many waiting resources is
    /// accepted. A step may, for example, look at every heap.
    pub tolerated: u64,
    /// Runs with fewer maintenance steps than this say nothing.
    pub min_steps: u64,
    /// The rule is switched off.
    pub off: bool,
}

impl Default for WorkConfig {
    fn default() -> Self {
        Self {
            tolerated: 128,
            min_steps: 50,
            off: false,
        }
    }
}

/// What one run says about the work per maintenance step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkSample {
    /// How many resources were waiting.
    pub waiting: u64,
    /// Maintenance steps counted.
    pub steps: u64,
    /// Entries examined in them, or `None` if the code did not report any.
    pub examined: Option<u64>,
    /// Changes that happened in the same time: resources placed, unplaced,
    /// ended and revived.
    pub changes: u64,
    /// Entries examined in the 8th busiest step. Work that every waiting resource
    /// needs only once fills fewer steps than that and does not show here; work
    /// that comes back again and again does.
    pub sustained: u64,
}

#[derive(Default)]
struct Meter {
    waiting: u64,
    /// Uses by work on the direct queue, until the resources are held.
    uses: u64,
    /// Position of the work that holds the resources.
    held_by: Option<u64>,
    over: bool,
    reported: bool,
    /// Entries examined since the last step ended.
    examined: u64,
    steps: Vec<u64>,
    changes: u64,
}

/// Watches a run of [`ugv_trace::synth::waiting_plateau`] and measures the work
/// of maintenance while the resources wait.
///
/// That is the time from the submission that uses the resources until its fence.
/// Work reported between two maintenance steps counts for the later one.
pub struct WorkMeter {
    state: Mutex<Meter>,
}

impl WorkMeter {
    /// A meter for a run in which `waiting` resources wait.
    pub fn new(waiting: u64) -> Self {
        let state = Meter {
            waiting,
            ..Meter::default()
        };
        Self {
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Meter> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The measurement, once the run is over.
    pub fn sample(&self) -> WorkSample {
        let state = self.lock();
        let mut sorted = state.steps.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        let total = sorted.iter().fold(0, |sum: u64, n| sum.saturating_add(*n));
        WorkSample {
            waiting: state.waiting,
            steps: sorted.len() as u64,
            examined: state.reported.then_some(total),
            changes: state.changes,
            sustained: sorted.get(RANK - 1).copied().unwrap_or(0),
        }
    }
}

impl Meter {
    fn op(&mut self, op: &BackendOp) {
        match op {
            // The work may arrive in several pieces.
            BackendOp::Submitted {
                queue: synth::DIRECT,
                point,
                accesses,
                ..
            } => {
                self.uses += accesses.len() as u64;
                if self.uses.saturating_mul(2) >= self.waiting {
                    self.held_by = Some(*point);
                }
            }
            BackendOp::FenceReached {
                queue: synth::DIRECT,
                point,
                ..
            } if self.held_by.is_some_and(|p| *point >= p) => self.over = true,
            BackendOp::Placed { .. } | BackendOp::Unplaced { .. } => self.change(),
            _ => {}
        }
    }

    fn change(&mut self) {
        if self.held_by.is_some() {
            self.changes += 1;
        }
    }
}

impl Observer for WorkMeter {
    fn observe(&self, event: &Event) {
        let mut state = self.lock();
        if state.over {
            return;
        }
        let held = state.held_by.is_some();
        match &event.what {
            Observed::Op(op) => state.op(op),
            Observed::Outcome(Outcome::StepDone { examined }) if held => {
                state.examined = state.examined.saturating_add(*examined);
                state.reported = true;
            }
            Observed::Outcome(Outcome::ResourceEnded { .. } | Outcome::ResourceRevived { .. }) => {
                state.change();
            }
            Observed::End(Stage::Maintain) if held => {
                let examined = std::mem::take(&mut state.examined);
                state.steps.push(examined);
            }
            _ => {}
        }
    }
}

/// Why rule 5 cannot be applied to `samples`, which are sorted.
fn unusable(samples: &[WorkSample], config: &WorkConfig) -> Option<&'static str> {
    if config.off {
        return Some("switched off");
    }
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return Some("there were no runs with waiting resources");
    };
    if samples.iter().any(|s| s.examined.is_none()) {
        return Some("the code does not report how many entries a step examines");
    }
    if samples.iter().any(|s| s.steps < config.min_steps) {
        return Some("too few maintenance steps ran while the resources waited");
    }
    if samples.len() < 3 || last.waiting < first.waiting.saturating_mul(8) {
        return Some("the numbers of waiting resources do not differ enough");
    }
    None
}

/// True if the sustained work keeps growing with the number that waits.
///
/// From each sample to the next, it has to grow by one entry for every
/// `tolerated` resources, and at no less than a third of the rate before. The
/// second condition lets logarithmic cost pass, whose rate drops to a quarter
/// when the number goes from 1,000 to 4,000 to 16,000. Both together let work
/// pass that is spread over many steps in portions of fixed size: it stops
/// growing once there is enough for all portions.
fn grows(samples: &[WorkSample], tolerated: u64) -> bool {
    let mut before: Option<(u128, u128)> = None;
    for pair in samples.windows(2) {
        let more = u128::from(pair[1].waiting - pair[0].waiting);
        let work = u128::from(pair[1].sustained.saturating_sub(pair[0].sustained));
        if work.saturating_mul(tolerated.into()) < more {
            return false;
        }
        if let Some((work_before, more_before)) = before
            && work.saturating_mul(more_before).saturating_mul(3) < work_before.saturating_mul(more)
        {
            return false;
        }
        before = Some((work, more));
    }
    true
}

/// Applies rule 5 to one sample for every number in [`WAITING`], with default
/// settings.
pub fn judge_work(samples: &[WorkSample]) -> Verdict {
    judge_work_with(samples, &WorkConfig::default())
}

/// Applies rule 5 to samples from runs with different numbers of waiting
/// resources: at least 3, from the smallest to 8 times as many.
pub fn judge_work_with(samples: &[WorkSample], config: &WorkConfig) -> Verdict {
    let mut samples = samples.to_vec();
    samples.sort_by_key(|s| (s.waiting, s.sustained));
    samples.dedup_by_key(|s| s.waiting);
    let mut violations = Vec::new();
    let status = if let Some(why) = unusable(&samples, config) {
        Status::Skipped { why }
    } else if grows(&samples, config.tolerated) {
        let figures: Vec<String> = samples
            .iter()
            .map(|s| format!("{} with {} waiting", s.sustained, s.waiting))
            .collect();
        violations.push(Violation {
            rule: Rule::BoundedWork,
            seq: 0,
            at_ns: 0,
            resource: None,
            message: format!(
                "maintenance steps keep examining more entries the more resources wait \
                 (8th busiest step: {})",
                figures.join(", ")
            ),
            recent: Vec::new(),
        });
        Status::Broken { times: 1 }
    } else {
        Status::Passed {
            checks: samples.len() as u64,
        }
    };
    let status_of = |rule| match rule {
        Rule::BoundedWork => (rule, status.clone()),
        _ => {
            let why = "not checked by the runs with waiting resources";
            (rule, Status::Skipped { why })
        }
    };
    Verdict {
        rules: Rule::ALL.into_iter().map(status_of).collect(),
        violations,
    }
}
