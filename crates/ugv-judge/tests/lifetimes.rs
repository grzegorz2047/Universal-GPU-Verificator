//! Whole replays of lifetime code that keeps the rules, and of the same code with
//! one bug.

mod sample;

use sample::{Bug, Design, PLAIN, Sample};
use std::sync::Arc;
use ugv_core::{FaultPlan, Harness, Observer, Profile, ReplayConfig, Subject, replay};
use ugv_judge::{
    Judge, JudgeConfig, Rule, Status, Verdict, WAITING, WorkConfig, WorkMeter, WorkSample,
    judge_work,
};
use ugv_trace::InputTrace;
use ugv_trace::synth::{Scenario, waiting_plateau};

fn run(inputs: &InputTrace, design: Design, faults: FaultPlan, observer: Arc<dyn Observer>) {
    let config = ReplayConfig {
        faults,
        ..ReplayConfig::default()
    };
    let make =
        move |harness: Harness| -> Box<dyn Subject> { Box::new(Sample::new(harness, design)) };
    replay(inputs, &config, &make, &[observer]).expect("the replay reaches its end");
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
