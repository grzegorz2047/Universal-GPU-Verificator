//! Without calls that overlap, nothing is wrong with any variant.

use order_mistakes::{PLANTED, Planted, SECOND, Variant, correct, factory};
use std::sync::Arc;
use ugv_core::explore::frames;
use ugv_core::{Factory, FaultPlan, Observer, Profile, ReplayConfig, replay};
use ugv_judge::{Judge, JudgeConfig, Status};
use ugv_trace::InputTrace;
use ugv_trace::synth::Scenario;

const CONFIGS: [&str; 6] = [
    "first-fit",
    "first-fit,grace-ms=1",
    "first-fit,grace-ms=0",
    "fullest-heap",
    "fullest-heap,grace-ms=1",
    "fullest-heap,grace-ms=0",
];

/// Replays `trace`. Every rule that is broken is a failure. Returns how many of the first four
/// were checked.
fn assert_clean(trace: &InputTrace, faults: FaultPlan, make: &Factory<'_>, context: &str) -> usize {
    let judge = Arc::new(Judge::new(JudgeConfig::default()));
    let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
    let config = ReplayConfig {
        faults,
        ..ReplayConfig::default()
    };
    let run = replay(trace, &config, make, &observers);
    assert!(run.is_ok(), "{context}: {run:?}");
    let verdict = judge.verdict();
    let first = verdict.violations.first();
    let message = first.map(|v| format!("{}: {}", v.rule, v.message));
    assert_eq!(message, None, "{context}");
    let broken = |status: &Status| matches!(status, Status::Broken { .. });
    assert!(!verdict.rules.iter().any(|(_, s)| broken(s)), "{context}");
    let first = verdict.rules[..4].iter();
    let checked = first.filter(|(_, status)| matches!(status, Status::Passed { .. }));
    checked.count()
}

/// The same for a short workload, as it is and with everything in a frame at the same time.
fn assert_short_ones_clean(make: &Factory<'_>, context: &str) {
    let mut all = 0;
    for (seed, scenario) in (1..=50).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
        let trace = scenario.short(seed);
        let context = format!("{context}, {}, seed {seed}", scenario.name());
        let checked = assert_clean(&trace, FaultPlan::default(), make, &context);
        let context = format!("{context}, frames");
        let in_frames = assert_clean(&frames(&trace), FaultPlan::default(), make, &context);
        all += u32::from(checked == 4 && in_frames == 4);
    }
    // With the usual grace period, no memory is reused in so short a time.
    let expected = if context.contains("grace-ms=") { 40 } else { 0 };
    assert!(
        all >= expected,
        "{context}: only {all} of 100 check all rules"
    );
}

fn assert_all_variants_clean(all: &[Planted]) {
    for planted in all {
        for variant in [Variant::Mistake, Variant::Fixed, Variant::GapMoved] {
            let make = factory(planted.name, variant, planted.config).unwrap();
            let Planted { name, config, .. } = planted;
            assert_short_ones_clean(&*make, &format!("{name} {variant:?}, {config}"));
        }
    }
}

#[test]
fn no_variant_breaks_a_rule() {
    assert_all_variants_clean(PLANTED);
}

#[test]
fn no_variant_of_the_second_set_breaks_a_rule() {
    assert_all_variants_clean(SECOND);
}

#[test]
fn the_correct_copy_breaks_no_rule() {
    for config in CONFIGS {
        let make = correct(config).unwrap();
        assert_short_ones_clean(&*make, config);
    }
}

#[test]
fn the_correct_copy_passes_longer_workloads() {
    for (seed, scenario) in (1..=50).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
        let config = CONFIGS[(seed % 6) as usize];
        let make = correct(config).unwrap();
        let context = format!("{config}, {}, quick seed {seed}", scenario.name());
        let trace = scenario.quick(seed);
        let checked = assert_clean(&trace, FaultPlan::default(), &*make, &context);
        assert_eq!(checked, 4, "{context}");
    }
}

/// Also if calls fail, or if a thread is held up at a named point.
#[test]
fn the_correct_copy_passes_with_faults() {
    let check = |seed: u64, scenario: Scenario| {
        let trace = scenario.quick(seed);
        let duration = scenario.quick_duration_ns();
        for (profile, config) in Profile::ALL
            .into_iter()
            .flat_map(|p| CONFIGS.map(|c| (p, c)))
        {
            let faults = FaultPlan::seeded(profile, seed, trace.queues(), duration);
            let make = correct(config).unwrap();
            let (name, profile) = (scenario.name(), profile.name());
            let context = format!("{config}, {name}, {profile}, quick seed {seed}");
            assert_clean(&trace, faults, &*make, &context);
        }
    };
    std::thread::scope(|scope| {
        for (seed, scenario) in (1..=6).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
            scope.spawn(move || check(seed, scenario));
        }
    });
}

#[test]
fn nonsense_is_refused() {
    let names: Vec<_> = PLANTED.iter().chain(SECOND).map(|p| p.name).collect();
    let error = factory("nothing", Variant::Mistake, "first-fit").err();
    assert!(
        names
            .iter()
            .all(|name| error.as_ref().unwrap().contains(name))
    );
    assert!(correct("first-fit,grace-ms=x").is_err());
    assert!(correct("best-fit").is_err());
}
