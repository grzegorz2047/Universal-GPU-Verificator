//! What several test files use. The two examples include `again`, `nonsense` and `watch`, too.
#![allow(dead_code)] // not every test file uses everything

pub mod again;
pub mod nonsense;
pub mod watch;

use ugv_core::*;
use ugv_reference::{Config, build};
use ugv_trace::*;
pub use watch::*;

/// Replays `trace` against the reference implementation.
pub fn run(trace: &InputTrace, config: Config, faults: FaultPlan) -> (Findings, ReplaySummary) {
    let make = |h: Harness| build(config, h);
    run_code(trace, &make, config.grace_ns, faults)
}

/// Faults for a recording of [`Streaming::quick`](synth::Streaming::quick).
pub fn faults(profile: Profile, seed: u64, trace: &InputTrace) -> FaultPlan {
    FaultPlan::seeded(profile, seed, trace.queues(), 6_000 * MS)
}
