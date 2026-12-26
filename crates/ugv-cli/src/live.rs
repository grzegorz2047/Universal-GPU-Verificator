//! A run with real threads in real time, compared with its own replay.

use crate::report::mib;
use crate::run::Watch;
use crate::{Checker, Deviation, Limits, Tolerance, largest_difference};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use ugv_core::live::{self, LiveConfig, run_and_record, run_and_watch};
use ugv_core::{
    BackendOp, Event, HeapRequest, Nanos, Observed, Observer, ReplayConfig, ReplayError, Stage,
    panic_message, replay,
};
use ugv_judge::{JudgeConfig, Verdict};
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::{
    DEFAULT_MEMORY_BYTES, Input, InputTrace, Outcome, Recorded, Recorder, Recording, Snapshot,
};

/// How far dead memory may be off, at any snapshot. A few small textures can come on
/// either side of a snapshot if the code does not record its inputs itself. The most
/// that was measured is 0.44 MiB, see `docs/CALIBRATION.md`.
pub(crate) const LIVE_DEAD_BYTES: u64 = 1 << 20;

/// Heap memory may be off by this part of the recorded value, or by one heap, unless
/// the code records its inputs itself.
const HEAP_PERCENT: f64 = 3.0;

/// Maintenance steps, and with them snapshots, come every 10 ms, but the frames of the
/// workload begin at multiples of 16.67 ms. Every two seconds they would coincide.
const FRAMES_LATER_NS: u64 = 6_000_000;

/// A run in real time and what was recorded.
#[derive(Clone, Debug)]
pub struct LiveRun {
    /// The recording.
    pub recording: Recording,
    /// The same as a file.
    file: Vec<u8>,
    records_inputs: bool,
    /// From this record on, the code gave everything back.
    shutdown_seq: u64,
    /// Every fence that was reached, with the sequence number of the next record.
    fences: Vec<Event>,
}

/// A run in real time that the judge has watched itself.
#[derive(Clone, Debug)]
pub struct Watched {
    /// What it says about it. The times are those since the beginning of the run.
    pub verdict: Verdict,
    /// What the code under test said when it panicked, if it did.
    pub panic: Option<String>,
}

impl Checker<'_> {
    /// Runs a workload with real threads in real time, and applies all rules but rule 5 to the run
    /// itself, as in a replay. So nothing is missing that a recording does not contain. Maintenance
    /// goes on until all queues are empty, and for `settle_ns` more: after the limit of rule 3,
    /// correct code has freed everything.
    pub fn live(
        &self,
        script: &InputTrace,
        settle_ns: Nanos,
    ) -> Result<Watched, Box<dyn std::error::Error>> {
        let config = LiveConfig {
            settle_ns: Some(settle_ns),
            ..LiveConfig::default()
        };
        let watch = Watch::new(self.target, self.rules, JudgeConfig::default());
        let run = || run_and_watch(script, config, self.factory(), watch.observers.clone());
        let panic = match catch_unwind(AssertUnwindSafe(run)) {
            Ok(ended) => ended.map(|_| None)?,
            Err(panic) => Some(panic_message(&*panic)),
        };
        Ok(Watched {
            verdict: watch.verdict(self.rules),
            panic,
        })
    }
}

/// How a replay compares with the live run that it repeats.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LiveComparison {
    /// The code records its inputs itself, in the order in which it handles them. So
    /// the replay has to repeat every single decision.
    pub records_inputs: bool,
    /// Decisions in the live run: slots, heaps, zeroing, ends and revivals.
    pub decisions: usize,
    /// So many of them, from the start, are the same in the replay.
    pub same_decisions: usize,
    /// Decisions in the replay, up to the same place.
    pub replayed_decisions: usize,
    /// Memory snapshots that were compared.
    pub snapshots: usize,
    /// The largest difference in heap memory.
    pub heap_difference: Deviation,
    /// The largest difference in dead memory.
    pub dead_difference: Deviation,
    /// The largest figures of the live run, to compare the differences with.
    pub heap_bytes: u64,
    /// The same for dead memory.
    pub dead_bytes: u64,
    /// What is allowed.
    pub allowed: Limits,
    /// Records that did not make it into the recording.
    pub dropped: u64,
    /// Where the runs part, if they have to be the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difference: Option<FirstDifference>,
}

/// The first decision that is not the same in the live run and in its replay.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FirstDifference {
    /// The records of the live run around it, which is marked, or around the beginning of the
    /// shutdown if it made no more.
    pub live: Vec<String>,
    /// The same for the replay and its decision in that place.
    pub replayed: Vec<String>,
    /// For each queue, the last two fences that the live run had reached there, and the next
    /// one, marked `+`. Also those that no record tells of.
    pub live_fences: Vec<String>,
    /// The same for the replay.
    pub replayed_fences: Vec<String>,
}

/// So many lines before and after a difference.
const AROUND: usize = 12;

/// Lines around the one at `place`, which is marked, or around `end`.
fn around<T>(
    all: &[T],
    place: Option<usize>,
    end: usize,
    line: impl Fn(&T) -> String,
) -> Vec<String> {
    let middle = place.unwrap_or(end);
    let first = middle.saturating_sub(AROUND);
    let lines = all.iter().enumerate().skip(first).take(2 * AROUND + 1);
    let mark = |i| if Some(i) == place { ">" } else { " " };
    let lines = lines.map(|(i, one)| format!("{} {}", mark(i), line(one)));
    lines.collect()
}

/// Of each queue, the last two fences before a place and the one after it.
fn fences_around(before: &[&Event], after: &[&Event]) -> Vec<String> {
    let queue = |event: &Event| match event.what {
        Observed::Op(BackendOp::FenceReached { queue, .. }) => Some(queue),
        _ => None,
    };
    let mut lines = Vec::new();
    for (mark, count, events) in [
        (" ", 2, before.iter().rev().collect::<Vec<_>>()),
        ("+", 1, after.iter().collect()),
    ] {
        let mut seen = BTreeMap::new();
        for event in events {
            let Some(queue) = queue(event) else { continue };
            let seen: &mut u32 = seen.entry(queue).or_default();
            *seen += 1;
            if *seen <= count {
                let text = line(event.seq, event.at_ns, &format!("{:?}", event.what));
                lines.push((event.at_ns, queue, format!("{mark} {text}")));
            }
        }
    }
    lines.sort();
    lines.into_iter().map(|(_, _, line)| line).collect()
}

fn line(seq: u64, at_ns: Nanos, what: &str) -> String {
    format!("{seq:>6} {:>11.6} ms  {what}", at_ns as f64 / 1e6)
}

/// Notes what happens in a replay.
#[derive(Default)]
struct Notes(Mutex<Vec<Event>>);

impl Observer for Notes {
    fn observe(&self, event: &Event) {
        let wanted = match &event.what {
            Observed::Begin(stage) => *stage != Stage::Input,
            Observed::Input(_) | Observed::Outcome(_) => true,
            Observed::Op(op) => {
                matches!(
                    op,
                    BackendOp::FenceReached { .. } | BackendOp::Failed { .. }
                )
            }
            Observed::End(_) => false,
        };
        if wanted {
            let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            list.push(event.clone());
        }
    }
}

fn is_decision(outcome: &Outcome) -> bool {
    !matches!(outcome, Outcome::StepDone { .. } | Outcome::Snapshot(_))
}

/// Selects the workload. With this one, the system refuses memory to the code under test
/// in short runs and in long ones, whichever of the attached allocators it is.
const SEED: u64 = 2;

/// The workload of a live run.
fn script(seconds: u64) -> InputTrace {
    let script = streaming(Streaming {
        // Long enough for the last snapshot to be taken.
        duration_ms: seconds * 1000 + 100,
        small: seconds * 700,
        large: seconds * 3,
        live_bytes: 128 << 20,
        address_space: 256 << 20,
        seed: SEED,
        ..Streaming::quick(1)
    });
    let later = |r: &Recorded<Input>| Recorded {
        at_ns: r.at_ns + FRAMES_LATER_NS,
        ..*r
    };
    let records = script.records().iter().map(later).collect();
    InputTrace::new(script.settings().clone(), records, 0)
}

impl LiveRun {
    /// Runs the code of `checker` for so many seconds, with a workload of small and
    /// large resources that keeps two queues and a maintenance thread busy.
    pub fn record(checker: &Checker<'_>, seconds: u64) -> Result<Self, String> {
        Self::of_script(checker, &script(seconds)).map_err(|e| e.to_string())
    }

    /// Runs the code of `checker` with a workload of your own. If the code panics, the error
    /// says what it said.
    pub fn of_script(
        checker: &Checker<'_>,
        script: &InputTrace,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let config = LiveConfig::default();
        let recorder = Arc::new(Recorder::new(
            Vec::new(),
            &live::settings(script),
            DEFAULT_MEMORY_BYTES,
        )?);
        let run = || run_and_record(script, config, checker.factory(), &recorder);
        let summary = catch_unwind(AssertUnwindSafe(run)).map_err(|panic| {
            format!("the code under test panicked: {}", panic_message(&*panic))
        })??;
        let file = recorder.finish()?.unwrap_or_default();
        Ok(Self {
            recording: Recording::read(&file[..])?,
            file,
            records_inputs: summary.records_inputs,
            shutdown_seq: summary.shutdown_seq,
            fences: summary.fences,
        })
    }

    /// Writes the recording to a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        std::fs::write(path, &self.file)
    }

    /// How the requests for heaps were answered. The code has to report its heaps, or the
    /// refusals are all that is known.
    fn heap_requests(&self) -> Vec<HeapRequest> {
        let refused = self.recording.inputs.records().iter();
        let refused = refused.filter_map(|r| match r.what {
            Input::OutOfMemory {
                pool,
                requested_bytes,
            } => Some((r.seq, pool, requested_bytes, true)),
            _ => None,
        });
        let granted = self.recording.outcomes.records().iter();
        let granted = granted.filter_map(|r| match r.what {
            Outcome::HeapCreated { pool, bytes, .. } => Some((r.seq, pool, bytes, false)),
            _ => None,
        });
        let all = refused.chain(granted);
        let all = all.map(|(seq, pool, bytes, refused)| HeapRequest {
            seq,
            pool,
            bytes,
            refused,
        });
        let mut all: Vec<_> = all.collect();
        all.sort_unstable_by_key(|r| r.seq);
        all
    }

    /// Everything around the first decision that differs, which one of the runs may lack.
    fn difference(
        &self,
        live: Option<u64>,
        notes: &[Event],
        replayed: Option<usize>,
        end: usize,
    ) -> FirstDifference {
        let recording = &self.recording;
        let inputs = recording.inputs.records().iter();
        let inputs = inputs.map(|r| (r.seq, r.at_ns, format!("{:?}", r.what)));
        let outcomes = recording.outcomes.records().iter();
        let outcomes = outcomes.map(|r| (r.seq, r.at_ns, format!("  -> {:?}", r.what)));
        let mut all: Vec<_> = inputs.chain(outcomes).collect();
        all.sort_unstable();
        let shutdown = all.partition_point(|r| r.0 < self.shutdown_seq);
        let at_ns = shutdown.checked_sub(1).map_or(0, |last| all[last].1);
        // The same word as in the replay.
        let finish = format!("{:?}", Stage::Finish);
        all.insert(shutdown, (self.shutdown_seq, at_ns, finish));
        let place = live.map(|seq| all.partition_point(|r| r.0 < seq));
        let live_place = live.unwrap_or(self.shutdown_seq);
        let live_fences: Vec<&Event> = self.fences.iter().collect();
        let passed = live_fences.partition_point(|e| e.seq <= live_place);
        let (before, after) = notes.split_at(replayed.unwrap_or(end));
        let [before, after] = [before, after].map(|notes| notes.iter().collect::<Vec<_>>());
        FirstDifference {
            live_fences: fences_around(&live_fences[..passed], &live_fences[passed..]),
            replayed_fences: fences_around(&before, &after),
            live: around(&all, place, shutdown, |(seq, at, what)| {
                line(*seq, *at, what)
            }),
            replayed: around(notes, replayed, end, |event| {
                let what = match &event.what {
                    Observed::Input(input) => format!("{input:?}"),
                    Observed::Outcome(outcome) => format!("  -> {outcome:?}"),
                    Observed::Op(op) => format!("  GPU: {op:?}"),
                    Observed::Begin(stage) | Observed::End(stage) => format!("{stage:?}"),
                };
                line(event.seq, event.at_ns, &what)
            }),
        }
    }

    /// Replays the recording and compares. Dead memory may be off by `dead_bytes`.
    pub fn compare(
        &self,
        checker: &Checker<'_>,
        dead_bytes: u64,
    ) -> Result<LiveComparison, ReplayError> {
        let recorded = self.recording.outcomes.records();
        let marks = recorded.iter();
        let marks = marks.filter(|r| matches!(r.what, Outcome::Snapshot(_)));
        let config = ReplayConfig {
            snapshots_after: marks.map(|r| r.seq).collect(),
            // Here, only the step itself can have looked at a fence that is recorded
            // before anything else happened, however long the step took.
            step_sees_ns: Nanos::MAX,
            shutdown_seq: Some(self.shutdown_seq),
            // The refusals alone do not show when exactly there was memory again.
            heap_requests: self.records_inputs.then(|| self.heap_requests()),
            ..ReplayConfig::default()
        };
        let notes = Arc::new(Notes::default());
        let watch: [Arc<dyn Observer>; 1] = [notes.clone()];
        let inputs = &self.recording.inputs;
        let summary = replay(inputs, &config, checker.factory(), &watch)?;

        // How the code gives everything back in the end is its own business: it waits for
        // the GPU, and the two runs need not wait in the same places.
        let live = recorded.iter().filter(|r| r.seq < self.shutdown_seq);
        let live: Vec<_> = live.filter(|r| is_decision(&r.what)).collect();
        let notes = notes.0.lock().unwrap_or_else(PoisonError::into_inner);
        let end = notes
            .iter()
            .position(|e| e.what == Observed::Begin(Stage::Finish));
        let end = end.unwrap_or(notes.len());
        let replayed = notes[..end]
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e.what {
                Observed::Outcome(outcome) if is_decision(&outcome) => Some((i, outcome)),
                _ => None,
            });
        let replayed: Vec<(usize, Outcome)> = replayed.collect();
        let same = live.iter().zip(&replayed);
        let same = same.take_while(|(a, (_, b))| a.what == *b).count();
        let differs = same < live.len().max(replayed.len());
        let difference = (self.records_inputs && differs).then(|| {
            let place = replayed.get(same).map(|(i, _)| *i);
            self.difference(live.get(same).map(|r| r.seq), &notes, place, end)
        });

        let snapshots = self.recording.outcomes.snapshots();
        let again: Vec<Snapshot> = summary.snapshots.iter().map(|(_, s)| *s).collect();
        let allowed = self.limits(dead_bytes);
        let d = largest_difference(&snapshots, &again, allowed);
        let largest = |f: fn(&Snapshot) -> u64| snapshots.iter().map(f).max().unwrap_or(0);
        Ok(LiveComparison {
            records_inputs: self.records_inputs,
            decisions: live.len(),
            same_decisions: same,
            replayed_decisions: replayed.len(),
            snapshots: d.snapshots,
            heap_difference: d.heap,
            dead_difference: d.dead,
            heap_bytes: largest(|s| s.heap_bytes),
            dead_bytes: largest(|s| s.dead_bytes),
            allowed,
            dropped: inputs.dropped(),
            difference,
        })
    }

    fn limits(&self, dead_bytes: u64) -> Limits {
        // Whoever comes first gets the last room in a heap, and the next one needs a
        // new heap. That order is only known if the code recorded it.
        let heap = if self.records_inputs {
            Tolerance {
                percent: 0.0,
                bytes: 0,
            }
        } else {
            Tolerance {
                percent: HEAP_PERCENT,
                bytes: self.recording.settings().heap_bytes,
            }
        };
        let dead = Tolerance {
            percent: 0.0,
            bytes: dead_bytes,
        };
        Limits { heap, dead }
    }
}

impl fmt::Display for FirstDifference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, lines, fences) in [
            ("live run", &self.live, &self.live_fences),
            ("replay", &self.replayed, &self.replayed_fences),
        ] {
            writeln!(f, "  the first difference in the {name} (`>`):")?;
            for line in lines {
                writeln!(f, "    {line}")?;
            }
            writeln!(f, "  the fences around it in the {name} (`+`: later):")?;
            for line in fences {
                writeln!(f, "    {line}")?;
            }
        }
        Ok(())
    }
}

impl LiveComparison {
    /// Whether the replay is close enough. None if there was nothing to compare: no
    /// snapshot, or neither memory nor decisions in both runs.
    pub fn fine(&self) -> Option<bool> {
        let nothing = self.heap_bytes + self.dead_bytes == 0 && self.decisions == 0;
        let close = self.heap_difference.exceeded + self.dead_difference.exceeded == 0;
        let same = [self.decisions, self.replayed_decisions] == [self.same_decisions; 2];
        let same = same || !self.records_inputs;
        let fine = close && same;
        (self.snapshots > 0 && !(nothing && fine)).then_some(fine)
    }

    /// What was asked for, without measured numbers.
    pub(crate) fn detail(&self) -> String {
        if self.snapshots == 0 {
            return "too short for a snapshot".to_owned();
        }
        if self.fine().is_none() {
            return "the code reports neither memory nor decisions".to_owned();
        }
        let dead = format!("dead memory within {} MiB", mib(self.allowed.dead.bytes));
        let asked = if self.records_inputs {
            format!("every decision and all heap memory the same, {dead}")
        } else {
            let heap = self.allowed.heap;
            format!(
                "{dead}, heap memory within {} MiB or {} %, whichever is more; decisions not \
                 compared, because the code does not record its inputs itself",
                mib(heap.bytes),
                heap.percent
            )
        };
        if self.fine() == Some(true) {
            asked
        } else {
            format!("not as it should be: {asked}")
        }
    }

    /// The figures, and where the runs part if they have to be the same.
    pub fn text(&self) -> String {
        let mut text = format!(
            "\nLive run against its replay, {} snapshots, {} records dropped\n",
            self.snapshots, self.dropped
        );
        let _ = write!(text, "  decisions: the first {}", self.same_decisions);
        let _ = write!(
            text,
            " of {} are the same, the replay made {}",
            self.decisions, self.replayed_decisions
        );
        let decisions = self.decisions.max(self.replayed_decisions);
        text.push_str(match (self.records_inputs, decisions) {
            (true, 0) => "\n        NOTE: the code reports none, so this check means nothing\n",
            (true, _) => "\n",
            (false, _) => " (not checked)\n",
        });
        if let Some(difference) = &self.difference {
            text.push_str(&difference.to_string());
        }
        for (name, d, most, allowed) in [
            (
                "heap",
                self.heap_difference,
                self.heap_bytes,
                self.allowed.heap,
            ),
            (
                "dead",
                self.dead_difference,
                self.dead_bytes,
                self.allowed.dead,
            ),
        ] {
            let _ = writeln!(
                text,
                "  {name}: up to {:.1} MiB, off by at most {:.2} MiB or {:.2} %{}",
                mib(most),
                mib(d.bytes),
                d.percent,
                if most <= allowed.bytes {
                    "\n        NOTE: this is too little for the check to mean anything; \
                     a replay without any would pass, too"
                } else {
                    ""
                }
            );
        }
        text
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{ReferenceTarget, RuleSettings, Target};

    const MIB: u64 = 1 << 20;

    /// A comparison in which heap and dead memory are off by this much.
    pub(crate) fn off(records_inputs: bool, heap: u64, dead: u64) -> LiveComparison {
        let target = ReferenceTarget;
        let rules = RuleSettings::default();
        let checker = Checker::new(&target, &target.configs()[0], None, &rules).unwrap();
        let script = streaming(Streaming {
            duration_ms: 50,
            ..Streaming::quick(1)
        });
        let mut run = LiveRun::of_script(&checker, &script).unwrap();
        run.records_inputs = records_inputs;
        let allowed = run.limits(LIVE_DEAD_BYTES);
        let shot = |heap_bytes, dead_bytes| Snapshot {
            heap_bytes,
            dead_bytes,
            ..Snapshot::default()
        };
        let live = [shot(1536 * MIB, 1068 * MIB)];
        let again = [shot(1536 * MIB - heap, 1068 * MIB - dead)];
        let d = largest_difference(&live, &again, allowed);
        LiveComparison {
            records_inputs,
            decisions: 100,
            same_decisions: 100,
            replayed_decisions: 100,
            snapshots: d.snapshots,
            heap_difference: d.heap,
            dead_difference: d.dead,
            heap_bytes: live[0].heap_bytes,
            dead_bytes: live[0].dead_bytes,
            allowed,
            dropped: 0,
            difference: None,
        }
    }

    /// The worst that was measured while fences were lost in the replay: 64 MiB of
    /// heap and 28 MiB of dead memory.
    #[test]
    fn differences_that_were_a_mistake_once_are_not_allowed() {
        for own in [true, false] {
            assert_eq!(off(own, 0, 0).fine(), Some(true));
            assert_eq!(off(own, 0, MIB).fine(), Some(true));
            assert_eq!(off(own, 0, MIB + 1).fine(), Some(false));
            assert_eq!(off(own, 0, 28 * MIB).fine(), Some(false));
        }
        assert_eq!(off(true, 1, 0).fine(), Some(false));
        // Only code that does not record its inputs may need another heap.
        assert_eq!(off(false, 64 * MIB, 0).fine(), Some(true));
        assert_eq!(off(false, 129 * MIB, 0).fine(), Some(false));
    }

    #[test]
    fn a_single_other_decision_counts_if_the_code_records_its_inputs() {
        let other = |own| LiveComparison {
            same_decisions: 99,
            ..off(own, 0, 0)
        };
        assert_eq!(other(true).fine(), Some(false));
        assert!(other(true).detail().starts_with("not as it should be"));
        assert_eq!(other(false).fine(), Some(true));
        assert!(other(false).text().contains("99 of 100"));
    }

    /// The replay can also go on where the live run did nothing any more.
    #[test]
    fn a_decision_of_the_replay_alone_counts() {
        let more = |own| LiveComparison {
            replayed_decisions: 101,
            ..off(own, 0, 0)
        };
        assert_eq!(more(true).fine(), Some(false));
        assert_eq!(more(false).fine(), Some(true));
        // Also if the live run made none at all.
        let only = LiveComparison {
            decisions: 0,
            same_decisions: 0,
            replayed_decisions: 7,
            heap_bytes: 0,
            dead_bytes: 0,
            ..off(true, 0, 0)
        };
        assert_eq!(only.fine(), Some(false));
        assert!(only.detail().starts_with("not as it should be"));
        assert!(!only.text().contains("the code reports none"));
        let text = more(true).text();
        assert!(text.contains("100 of 100 are the same, the replay made 101"));
    }

    #[test]
    fn a_figure_below_the_limit_is_called_meaningless() {
        let small = LiveComparison {
            dead_bytes: LIVE_DEAD_BYTES,
            ..off(true, 0, 0)
        };
        assert_eq!(small.text().matches("NOTE").count(), 1);
        assert!(!off(true, 0, 0).text().contains("NOTE"));
        let none = LiveComparison {
            snapshots: 0,
            ..small
        };
        assert_eq!(none.fine(), None);
    }

    /// What comes at the same time as a snapshot counts in one run and not in the other.
    #[test]
    fn nothing_happens_near_a_snapshot() {
        let snapshot = LiveConfig::default().snapshot_ns;
        // Fences do not matter: a step sees the recorded ones.
        let near = |r: &&Recorded<Input>| {
            let fence = matches!(r.what, Input::FenceCompleted { .. });
            !fence && (r.at_ns + 1_000_000) % snapshot < 4_000_000
        };
        let script = script(12);
        let near: Vec<_> = script.records().iter().skip(1).filter(near).collect();
        assert!(near.is_empty(), "{near:?}");
    }

    /// Code that reports nothing does not pass.
    #[test]
    fn nothing_to_compare_is_not_a_pass() {
        let silent = LiveComparison {
            heap_bytes: 0,
            dead_bytes: 0,
            ..off(true, 0, 0)
        };
        assert_eq!(silent.text().matches("NOTE").count(), 2);
        assert_eq!(silent.fine(), Some(true));
        let silent = LiveComparison {
            decisions: 0,
            same_decisions: 0,
            replayed_decisions: 0,
            ..silent
        };
        assert_eq!(silent.text().matches("NOTE").count(), 3);
        assert_eq!(silent.fine(), None);
        assert!(silent.detail().contains("neither memory nor decisions"));
    }
}
