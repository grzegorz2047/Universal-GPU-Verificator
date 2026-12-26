//! Judged replays, one or many at a time.

use crate::{RuleSettings, Target};
use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use ugv_core::{Factory, Observer, ReplayConfig, ReplayError, ReplaySummary, play_back, replay};
use ugv_judge::{
    CustomRule, Judge, JudgeConfig, Rule, Status, Verdict, WAITING, WorkMeter, judge_work,
};
use ugv_trace::synth::waiting_plateau;
use ugv_trace::{InputTrace, Recording, Snapshot};

/// A replay and what the judge said about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judged {
    /// What happened, or why the replay did not reach its end.
    pub summary: Result<ReplaySummary, ReplayError>,
    /// The verdict on what happened until then.
    pub verdict: Verdict,
}

/// The judge and the rules of a project, watching the same run.
pub(crate) struct Watch {
    judge: Arc<Judge>,
    custom: Vec<Arc<dyn CustomRule>>,
    pub observers: Vec<Arc<dyn Observer>>,
}

impl Watch {
    pub fn new(target: &dyn Target, rules: &RuleSettings, config: JudgeConfig) -> Self {
        let judge = Arc::new(Judge::new(rules.judge(config)));
        let custom = target.rules(rules);
        let mut observers: Vec<Arc<dyn Observer>> = vec![judge.clone()];
        let on = custom.iter().filter(|c| rules.enabled(c.name()));
        observers.extend(on.map(|c| c.clone() as Arc<dyn Observer>));
        Self {
            judge,
            custom,
            observers,
        }
    }

    pub fn verdict(&self, rules: &RuleSettings) -> Verdict {
        let mut verdict = self.judge.verdict();
        for rule in &self.custom {
            let (status, violations) = if rules.enabled(rule.name()) {
                rule.verdict()
            } else {
                let why = "switched off";
                (Status::Skipped { why }, Vec::new())
            };
            verdict.rules.push((Rule::Custom(rule.name()), status));
            verdict.violations.extend(violations);
        }
        verdict
    }
}

/// Runs one configuration of a target under the eyes of the judge.
pub struct Checker<'a> {
    pub(crate) target: &'a dyn Target,
    factory: Box<Factory<'static>>,
    pub(crate) rules: &'a RuleSettings,
}

/// Maintenance steps in each run for rule 5.
const STEPS: u64 = 100;

impl<'a> Checker<'a> {
    /// Fails if the target does not know the configuration or the bug.
    pub fn new(
        target: &'a dyn Target,
        config: &str,
        bug: Option<&str>,
        rules: &'a RuleSettings,
    ) -> Result<Self, String> {
        Ok(Self {
            target,
            factory: target.factory(config, bug)?,
            rules,
        })
    }

    /// Replays `inputs` and applies all rules but rule 5.
    pub fn replay(&self, inputs: &InputTrace, config: &ReplayConfig) -> Judged {
        let watch = Watch::new(self.target, self.rules, JudgeConfig::default());
        let summary = replay(inputs, config, &*self.factory, &watch.observers);
        let verdict = watch.verdict(self.rules);
        Judged { summary, verdict }
    }

    /// Applies rule 5: replays with more and more waiting resources.
    pub fn work(&self, seed: u64) -> Result<Verdict, ReplayError> {
        let config = self.rules.work();
        let mut samples = Vec::new();
        for waiting in WAITING.into_iter().filter(|_| !config.off) {
            let meter = Arc::new(WorkMeter::new(waiting));
            let observers: [Arc<dyn Observer>; 1] = [meter.clone()];
            let inputs = waiting_plateau(seed, waiting, STEPS);
            replay(
                &inputs,
                &ReplayConfig::default(),
                &*self.factory,
                &observers,
            )?;
            samples.push(meter.sample());
        }
        Ok(judge_work(&samples, &config))
    }

    pub(crate) fn factory(&self) -> &Factory<'static> {
        &*self.factory
    }
}

/// Applies the rules to a recording as it is. No code runs. Of the target, only
/// its rules are used.
pub fn judge_recording(
    recording: &Recording,
    target: &dyn Target,
    rules: &RuleSettings,
) -> Result<Verdict, ReplayError> {
    let watch = Watch::new(target, rules, JudgeConfig::for_recording(recording));
    play_back(recording, &watch.observers)?;
    let mut verdict = watch.verdict(rules);
    for (rule, status) in &mut verdict.rules {
        if *rule == Rule::BoundedWork && rules.enabled(rule.name()) {
            let why = "needs runs of the code with more and more waiting resources";
            *status = Status::Skipped { why };
        }
    }
    Ok(verdict)
}

/// The largest difference between two series of snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Difference {
    /// Number of snapshots compared.
    pub snapshots: usize,
    /// Heap memory.
    pub heap: Deviation,
    /// Dead memory.
    pub dead: Deviation,
}

/// How far a figure is off, at most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Deviation {
    /// The largest difference in bytes.
    pub bytes: u64,
    /// The largest difference in percent of the recorded value, or of 1 MiB if that
    /// is larger. Not necessarily at the same snapshot.
    pub percent: f64,
    /// At how many snapshots the difference was more than allowed.
    pub exceeded: usize,
}

/// How much two runs may differ: by a part of the recorded value or by a fixed
/// amount, whichever is more. The amount is for figures that are nearly zero.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Tolerance {
    /// Percent of the recorded value.
    pub percent: f64,
    /// Bytes.
    pub bytes: u64,
}

/// How much the memory of two runs may differ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Limits {
    /// Heap memory.
    pub heap: Tolerance,
    /// Dead memory.
    pub dead: Tolerance,
}

impl Deviation {
    fn add(&mut self, recorded: u64, replayed: u64, allowed: Tolerance) {
        let bytes = recorded.abs_diff(replayed);
        let percent = 100.0 * bytes as f64 / recorded.max(1 << 20) as f64;
        self.bytes = self.bytes.max(bytes);
        self.percent = self.percent.max(percent);
        let part = recorded as f64 * allowed.percent / 100.0;
        let within = bytes <= allowed.bytes || bytes as f64 <= part;
        self.exceeded += usize::from(!within);
    }
}

/// Compares snapshots pair by pair.
pub fn largest_difference(
    recorded: &[Snapshot],
    replayed: &[Snapshot],
    allowed: Limits,
) -> Difference {
    let mut result = Difference::default();
    for (a, b) in recorded.iter().zip(replayed) {
        result.snapshots += 1;
        result.heap.add(a.heap_bytes, b.heap_bytes, allowed.heap);
        result.dead.add(a.dead_bytes, b.dead_bytes, allowed.dead);
    }
    result
}

/// Calls `run` for 0 to `count - 1` on all processors. The results are in order,
/// whichever finishes first.
pub(crate) fn parallel<T: Send>(count: usize, run: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(count));
    let workers = thread::available_parallelism().map_or(1, usize::from);
    thread::scope(|scope| {
        for _ in 0..workers.min(count) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        break;
                    }
                    let result = run(index);
                    let mut done = done.lock().unwrap_or_else(PoisonError::into_inner);
                    done.push((index, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_larger_of_both_limits_applies() {
        let limit = Tolerance {
            percent: 3.0,
            bytes: 1000,
        };
        let allowed = Limits {
            heap: limit,
            dead: limit,
        };
        let shot = |heap_bytes, dead_bytes| Snapshot {
            heap_bytes,
            dead_bytes,
            ..Snapshot::default()
        };
        // 3 % of a lot, and the fixed amount next to nothing.
        let recorded = [shot(100_000_000, 0), shot(100_000_000, 500)];
        let fine = [shot(103_000_000, 1000), shot(97_000_000, 0)];
        let d = largest_difference(&recorded, &fine, allowed);
        assert_eq!((d.snapshots, d.heap.exceeded, d.dead.exceeded), (2, 0, 0));
        assert_eq!((d.heap.bytes, d.dead.bytes), (3_000_000, 1000));
        assert!((d.heap.percent - 3.0).abs() < 1e-9);
        let off = [shot(103_000_001, 1001), shot(100_000_000, 500)];
        let d = largest_difference(&recorded, &off, allowed);
        assert_eq!((d.heap.exceeded, d.dead.exceeded), (1, 1));
    }
}
