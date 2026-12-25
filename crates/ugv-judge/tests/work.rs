//! Rule 5 on made-up measurements.

use ugv_judge::{Rule, Status, WAITING, WorkConfig, WorkSample, judge_work};

fn samples(sustained: impl Fn(u64) -> u64) -> Vec<WorkSample> {
    let sample = |waiting| WorkSample {
        waiting,
        steps: 120,
        examined: Some(waiting),
        changes: 480,
        sustained: sustained(waiting),
    };
    WAITING.into_iter().map(sample).collect()
}

fn broken(sustained: impl Fn(u64) -> u64) -> bool {
    match judge_work(&samples(sustained), &WorkConfig::default()).status(Rule::BoundedWork) {
        Some(Status::Broken { .. }) => true,
        Some(Status::Passed { .. }) => false,
        other => panic!("{other:?}"),
    }
}

/// The 8th busiest step if every waiting resource needs `looks` looks, in
/// portions of at most `portion` per step.
fn portions(looks: u64, portion: u64) -> impl Fn(u64) -> u64 {
    move |waiting| (waiting * looks).saturating_sub(7 * portion).min(portion)
}

#[test]
fn work_in_proportion_or_worse_is_found() {
    assert!(broken(|n| n));
    assert!(broken(|n| 12 + n / 100));
    assert!(broken(|n| n * u64::from(n.ilog2())));
    assert!(broken(|n| n * n));
}

#[test]
fn constant_and_logarithmic_work_passes() {
    assert!(!broken(|_| 0));
    assert!(!broken(|_| 5_000));
    assert!(!broken(|n| 30 * u64::from(n.ilog2())));
    assert!(!broken(|n| 500 * u64::from(n.ilog2())));
}

#[test]
fn one_entry_for_each_heap_passes() {
    // Resources of 9 KiB on average in heaps of 4 MiB.
    assert!(!broken(|n| 8 + n * 9 / 4096));
}

#[test]
fn work_in_portions_of_any_size_passes() {
    for looks in [1, 2, 3, 30] {
        for portion in (1..64).chain((64..40_000).step_by(37)) {
            assert!(!broken(portions(looks, portion)), "{looks} {portion}");
        }
    }
}

#[test]
fn what_was_not_measured_is_skipped() {
    let skipped = |samples: &[WorkSample]| {
        let verdict = judge_work(samples, &WorkConfig::default());
        assert_eq!(verdict.rules.len(), 5);
        let status = verdict.status(Rule::BoundedWork);
        matches!(status, Some(Status::Skipped { .. }))
    };
    let good = samples(|n| n);
    assert!(!skipped(&good));
    assert!(skipped(&[]));
    assert!(skipped(&good[..2]));
    let mut silent = good.clone();
    silent[2].examined = None;
    assert!(skipped(&silent));
    let mut short = good.clone();
    short[0].steps = 10;
    assert!(skipped(&short));
}

#[test]
fn the_rule_can_be_switched_off() {
    let config = WorkConfig {
        off: true,
        ..WorkConfig::default()
    };
    let verdict = judge_work(&samples(|n| n), &config);
    let why = "switched off";
    assert_eq!(
        verdict.status(Rule::BoundedWork),
        Some(&Status::Skipped { why })
    );
}
