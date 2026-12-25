//! Judged replays, one or many at a time.

use crate::{RuleSettings, Target};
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
struct Watch {
    judge: Arc<Judge>,
    custom: Vec<Arc<dyn CustomRule>>,
    observers: Vec<Arc<dyn Observer>>,
}

impl Watch {
    fn new(target: &dyn Target, rules: &RuleSettings, config: JudgeConfig) -> Self {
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

    fn verdict(&self, rules: &RuleSettings) -> Verdict {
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
    target: &'a dyn Target,
    factory: Box<Factory<'static>>,
    rules: &'a RuleSettings,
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
) -> Verdict {
    let watch = Watch::new(target, rules, JudgeConfig::for_recording(recording));
    play_back(recording, &watch.observers);
    let mut verdict = watch.verdict(rules);
    for (rule, status) in &mut verdict.rules {
        if *rule == Rule::BoundedWork && rules.enabled(rule.name()) {
            let why = "needs runs of the code with more and more waiting resources";
            *status = Status::Skipped { why };
        }
    }
    verdict
}

/// The largest difference between two series of snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Difference {
    /// Number of snapshots compared.
    pub snapshots: usize,
    /// Heap bytes, in percent of the recorded value.
    pub heap_percent: f64,
    /// Dead bytes, in percent of the recorded value.
    pub dead_percent: f64,
}

/// Compares snapshots pair by pair. Percentages refer to the recorded value, or
/// to 1 MiB if that is larger, so that a few stray bytes next to none at all do
/// not count as infinitely different.
pub fn largest_difference(recorded: &[Snapshot], replayed: &[Snapshot]) -> Difference {
    let percent = |a: u64, b: u64| 100.0 * a.abs_diff(b) as f64 / a.max(1 << 20) as f64;
    let mut result = Difference::default();
    for (a, b) in recorded.iter().zip(replayed) {
        result.snapshots += 1;
        result.heap_percent = result.heap_percent.max(percent(a.heap_bytes, b.heap_bytes));
        result.dead_percent = result.dead_percent.max(percent(a.dead_bytes, b.dead_bytes));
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
