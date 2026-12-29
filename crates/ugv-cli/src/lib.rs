//! The command line of `ugv`.
//!
//! The commands work with any [`Target`]. The binary `ugv` runs them on the
//! reference implementation; a project that attaches its own code implements
//! [`Target`] and calls [`main_with`] from a binary of its own.

mod args;
mod calibrate;
mod compare;
mod contents;
mod explore;
mod frames;
mod judge;
mod live;
mod page;
mod replay;
mod report;
mod rules;
mod run;
mod runs;
mod target;

pub use args::{main_with, run_with};
pub use live::{FirstDifference, LiveComparison, LiveRun, Watched};
pub use rules::RuleSettings;
pub use run::{
    Checker, Deviation, Difference, Judged, Limits, Tolerance, judge_recording, largest_difference,
};
pub use target::{KnownBug, ReferenceTarget, Target};
