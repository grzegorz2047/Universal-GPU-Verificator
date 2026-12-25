//! Whole replays of lifetime code that keeps the rules, and of the same code with
//! one bug.

mod sample;

use sample::{Bug, Design, PLAIN, Sample};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use ugv_core::{
    BackendOp, Event, FaultPlan, Harness, Observed, Observer, Profile, ReplayConfig, Subject,
    play_back, replay,
};
use ugv_judge::{
    Judge, JudgeConfig, Rule, Status, Verdict, WAITING, WorkConfig, WorkMeter, WorkSample,
    judge_work,
};
use ugv_trace::synth::{Scenario, waiting_plateau};
use ugv_trace::{
    Content, Input, InputTrace, Outcome, QueueId, Record, Recorded, Recording, ResourceId,
    Settings, SubmissionId,
};

fn run(inputs: &InputTrace, design: Design, faults: FaultPlan, observer: Arc<dyn Observer>) {
    let config = ReplayConfig {
        faults,
        ..ReplayConfig::default()
    };
    let make =
        move |harness: Harness| -> Box<dyn Subject> { Box::new(Sample::new(harness, design)) };
    replay(inputs, &config, &make, &[observer]).expect("the replay reaches its end");
}

/// Writes down what a recorder in the code would have seen.
#[derive(Default)]
struct Pen(Mutex<Notes>);

#[derive(Default)]
struct Notes {
    records: Vec<Recorded<Record>>,
    /// The submissions that are being handled.
    current: Vec<Option<(QueueId, SubmissionId)>>,
    /// Submissions of every queue whose fence is still open, with their positions.
    open: BTreeMap<QueueId, VecDeque<(u64, SubmissionId)>>,
}

impl Observer for Pen {
    fn observe(&self, event: &Event) {
        let mut notes = self.0.lock().expect("nothing panics here");
        let notes = &mut *notes;
        let mut add = |what| {
            let seq = notes.records.len() as u64;
            let at_ns = event.at_ns;
            notes.records.push(Recorded { seq, at_ns, what });
        };
        match &event.what {
            Observed::Begin(_) => notes.current.push(None),
            Observed::End(_) => {
                notes.current.pop();
            }
            Observed::Input(input) => {
                if let Input::Submitted {
                    queue, submission, ..
                } = *input
                    && let Some(current) = notes.current.last_mut()
                {
                    *current = Some((queue, submission));
                }
                add(Record::Input(*input));
            }
            Observed::Outcome(outcome) => add(Record::Outcome(*outcome)),
            Observed::Op(BackendOp::Submitted { queue, point, .. }) => {
                if let Some(Some((q, submission))) = notes.current.last()
                    && q == queue
                {
                    let open = notes.open.entry(*queue).or_default();
                    open.push_back((*point, *submission));
                }
            }
            Observed::Op(BackendOp::FenceObserved { finished, .. }) => {
                for (queue, open) in &mut notes.open {
                    let done = finished[queue.0 as usize];
                    while let Some(&(point, submission)) = open.front()
                        && point <= done
                    {
                        open.pop_front();
                        add(Record::Input(Input::FenceCompleted {
                            queue: *queue,
                            submission,
                            delay_ns: 1,
                        }));
                    }
                }
            }
            Observed::Op(_) => {}
        }
    }
}

/// Resources with a use for which there was no memory, so that no slot is named for it.
fn left_out(recording: &Recording) -> BTreeSet<ResourceId> {
    let mut uses = BTreeSet::new();
    let mut named = BTreeSet::new();
    for record in recording.records() {
        match record.what {
            Record::Input(
                Input::FirstUse {
                    id, queue, list, ..
                }
                | Input::WholeUpload { id, queue, list },
            ) => {
                uses.insert((id, queue, list));
            }
            Record::Outcome(Outcome::SlotUsed {
                resource,
                queue,
                list,
                ..
            }) => {
                named.insert((resource, queue, list));
            }
            _ => {}
        }
    }
    uses.difference(&named).map(|(id, ..)| *id).collect()
}

/// Only that a use was left out may be open: no record says so.
#[track_caller]
fn assert_explained(verdict: &Verdict, left_out: &BTreeSet<ResourceId>) {
    for case in &verdict.open_cases {
        let resource = case.resource.expect("it is about a resource");
        assert!(left_out.contains(&resource), "{case:#?}");
    }
}

/// Replays, writes a recording of that and judges the recording as it is.
fn judge_recorded(
    scenario: Scenario,
    seed: u64,
    design: Design,
    profile: Profile,
) -> (Verdict, BTreeSet<ResourceId>) {
    let inputs = scenario.quick(seed);
    let time = scenario.quick_duration_ns();
    let faults = FaultPlan::seeded(profile, seed, inputs.queues(), time);
    let pen = Arc::new(Pen::default());
    run(&inputs, design, faults, pen.clone());
    let records = std::mem::take(&mut pen.0.lock().expect("nothing panics here").records);
    let contains = Content::ALL.map(|c| c.name().to_owned()).to_vec();
    let settings = Settings {
        contains: Some(contains),
        ..Settings::clone(inputs.settings())
    };
    let recording = Recording::new(settings, records, 0, true).expect("a valid recording");
    let judge = Arc::new(Judge::new(JudgeConfig::for_recording(&recording)));
    let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
    play_back(&recording, &observers).expect("few queues");
    (judge.verdict(), left_out(&recording))
}

fn judge(scenario: Scenario, seed: u64, design: Design, profile: Profile) -> Verdict {
    let inputs = scenario.quick(seed);
    let faults = FaultPlan::seeded(profile, seed, inputs.queues(), scenario.quick_duration_ns());
    let judge = Arc::new(Judge::new(JudgeConfig::default()));
    run(&inputs, design, faults, judge.clone());
    judge.verdict()
}

/// Seeds for each design and kind of fault.
///
/// The seed also selects the unit size, the number of queues and the pools.
const SEEDS: u64 = 3;

const DEDICATED: Design = Design {
    dedicated: true,
    ..PLAIN
};
const ROUNDED: Design = Design {
    round: 4,
    report_first: true,
    heaps_per_usual: 2,
    ..PLAIN
};
const EAGER: Design = Design {
    zero_when_freed: true,
    heaps_per_usual: 4,
    ..PLAIN
};

/// Every rule is kept under every fault, and checked where the design allows it.
#[track_caller]
fn keeps_the_rules(design: Design) {
    let runs = Scenario::ALL.into_iter().flat_map(|scenario| {
        let profiles = Profile::ALL.into_iter();
        profiles.map(move |profile| (scenario, profile))
    });
    for (scenario, profile) in runs {
        for seed in 0..SEEDS {
            let verdict = judge(scenario, seed, design, profile);
            assert_eq!(verdict.violations, [], "{scenario:?} {profile:?} {seed}");
            for (rule, status) in verdict.rules {
                let skipped = matches!(status, Status::Skipped { .. });
                let expected = match rule {
                    Rule::BoundedWork => true,
                    // Rule 1 still has the pins.
                    Rule::CleanBeforeRead => design.dedicated,
                    _ => false,
                };
                assert_eq!(skipped, expected, "{scenario:?} {profile:?} {seed} {rule}");
            }
        }
    }
}

#[test]
fn code_that_zeroes_at_first_use_keeps_the_rules() {
    keeps_the_rules(PLAIN);
}

#[test]
fn code_with_a_heap_for_each_resource_keeps_the_rules() {
    keeps_the_rules(DEDICATED);
}

#[test]
fn code_that_rounds_up_and_reports_first_keeps_the_rules() {
    keeps_the_rules(ROUNDED);
}

#[test]
fn code_that_zeroes_free_memory_keeps_the_rules() {
    keeps_the_rules(EAGER);
}

#[test]
fn recordings_of_correct_code_are_quiet_too() {
    for design in [PLAIN, DEDICATED, ROUNDED, EAGER] {
        for scenario in Scenario::ALL {
            for (seed, profile) in (0..).zip(Profile::ALL) {
                for names_slots in [true, false] {
                    let design = Design {
                        names_slots,
                        ..design
                    };
                    let (verdict, left_out) = judge_recorded(scenario, seed, design, profile);
                    assert_eq!(verdict.violations, [], "{scenario:?} {profile:?} {seed}");
                    if names_slots {
                        assert_explained(&verdict, &left_out);
                    }
                    for rule in [Rule::ReclaimInTime, Rule::BooksBalance] {
                        let status = verdict.status(rule);
                        assert!(matches!(status, Some(Status::Passed { .. })), "{status:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn bugs_are_found_in_recordings_too() {
    for (bug, rule) in [
        (Bug::ForgetsCopyQueue, Rule::ReuseAfterFence),
        (Bug::TrustsLuck, Rule::ReuseAfterFence),
        (Bug::LosesSecondDeath, Rule::ReclaimInTime),
        (Bug::Leaks, Rule::BooksBalance),
    ] {
        let judged = (0..6).map(|seed| {
            let design = Design { bug, ..PLAIN };
            judge_recorded(Scenario::Streaming, seed, design, Profile::Everything)
        });
        let caught = judged.filter(|(verdict, left_out)| {
            assert_explained(verdict, left_out);
            matches!(verdict.status(rule), Some(Status::Broken { .. }))
        });
        let caught = caught.count();
        println!("{bug:?}: {caught} of 6");
        assert!(caught > 0, "{bug:?}");
    }
}

#[test]
fn every_bug_breaks_its_rule() {
    let cases = [
        (Bug::ForgetsCopyQueue, PLAIN, Rule::ReuseAfterFence),
        (Bug::IgnoresPins, PLAIN, Rule::ReuseAfterFence),
        (Bug::LooksOnce, PLAIN, Rule::ReuseAfterFence),
        (Bug::TrustsLuck, PLAIN, Rule::ReuseAfterFence),
        (Bug::ForgetsZeroing, EAGER, Rule::ReuseAfterFence),
        (Bug::DropsHeapEarly, EAGER, Rule::ReuseAfterFence),
        (Bug::NeverZeroes, PLAIN, Rule::CleanBeforeRead),
        (Bug::NeverWaits, PLAIN, Rule::CleanBeforeRead),
        (Bug::LosesSecondDeath, PLAIN, Rule::ReclaimInTime),
        (Bug::Leaks, PLAIN, Rule::BooksBalance),
        (Bug::FreesTooMuch, PLAIN, Rule::BooksBalance),
        (Bug::MiscountsDead, PLAIN, Rule::BooksBalance),
        (Bug::WrongOrder, PLAIN, Rule::BooksBalance),
    ];
    for (bug, design, rule) in cases {
        let mut caught = 0;
        let mut others = Vec::new();
        for seed in 0..6 {
            let verdict = judge(
                Scenario::Streaming,
                seed,
                Design { bug, ..design },
                Profile::Everything,
            );
            let broken = matches!(verdict.status(rule), Some(Status::Broken { .. }));
            caught += u32::from(broken);
            others.extend(
                verdict
                    .rules
                    .into_iter()
                    .filter(|(_, s)| matches!(s, Status::Broken { .. })),
            );
            for violation in &verdict.violations {
                assert!(violation.recent.len() <= 8 && !violation.recent.is_empty());
            }
        }
        println!("{bug:?}: {caught} of 6, {others:?}");
        assert!(caught > 0, "{bug:?} was never caught by {rule}: {others:?}");
    }
}

#[test]
fn the_same_input_gives_the_same_verdict() {
    let bug = Bug::FreesTooMuch;
    let run = || {
        judge(
            Scenario::Streaming,
            3,
            Design { bug, ..PLAIN },
            Profile::Everything,
        )
    };
    assert_eq!(run(), run());
}

fn measure(bug: Bug, sizes: &[u64], steps: u64) -> Vec<WorkSample> {
    let sample = |&waiting: &u64| {
        let meter = Arc::new(WorkMeter::new(waiting));
        let inputs = waiting_plateau(1, waiting, steps);
        let design = Design { bug, ..PLAIN };
        run(&inputs, design, FaultPlan::default(), meter.clone());
        meter.sample()
    };
    sizes.iter().map(sample).collect()
}

#[test]
fn looking_at_each_resource_a_few_times_is_bounded_work() {
    let samples = measure(Bug::None, &WAITING, 100);
    println!("{samples:?}");
    let last = samples[3];
    assert!(last.examined >= Some(32_000), "{last:?}");
    assert!(last.steps >= 100 && last.steps < 110, "{last:?}");
    let verdict = judge_work(&samples, &WorkConfig::default());
    assert_eq!(
        verdict.status(Rule::BoundedWork),
        Some(&Status::Passed { checks: 4 })
    );
}

#[test]
fn scans_are_found_even_if_rare_or_partial() {
    for (every, part) in [(1, 1), (10, 1), (1, 64)] {
        let samples = measure(Bug::Scans(every, part), &WAITING, 120);
        let verdict = judge_work(&samples, &WorkConfig::default());
        assert_eq!(
            verdict.status(Rule::BoundedWork),
            Some(&Status::Broken { times: 1 }),
            "{every} {part} {samples:?}"
        );
    }
}
