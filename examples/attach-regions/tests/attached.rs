//! The region allocator keeps the rules that apply to it.

use attach_regions::adapter::RegionTarget;
use std::collections::BTreeSet;
use ugv_cli::{Checker, LiveRun, RuleSettings, Target};
use ugv_core::{FaultPlan, Profile, ReplayConfig};
use ugv_judge::{Rule, Status};
use ugv_trace::synth::{Scenario, Streaming, streaming};
use ugv_trace::{Input, InputTrace, Recording};

const RULES: &str = include_str!("../rules.json");

#[test]
fn the_allocator_keeps_the_rules() {
    let rules = RuleSettings::parse(RULES).unwrap();
    for config in RegionTarget.configs() {
        let checker = Checker::new(&RegionTarget, &config, None, &rules).unwrap();
        let mut checked = BTreeSet::new();
        // Each seed brings another memory layout.
        for (seed, scenario) in (1..=3).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
            for profile in Profile::ALL {
                let workload = scenario.quick(seed);
                let duration = scenario.quick_duration_ns();
                let queues = workload.queues();
                let replay = ReplayConfig {
                    faults: FaultPlan::seeded(profile, seed, queues, duration),
                    ..ReplayConfig::default()
                };
                let judged = checker.replay(&workload, &replay);
                judged.summary.unwrap();
                let place = format!("{config}, {scenario:?}, seed {seed}, {}", profile.name());
                assert_eq!(judged.verdict.violations, [], "{place}");
                let passed = judged.verdict.rules.into_iter();
                let passed = passed.filter(|(_, s)| matches!(s, Status::Passed { .. }));
                checked.extend(passed.map(|(rule, _)| rule.name()));
            }
        }
        // Not in every single run: with units of 2 MiB, no region is used twice.
        let expected = [
            "books-balance",
            "clean-before-read",
            "regions.recycle-empty",
            "reuse-after-fence",
        ];
        assert_eq!(checked, BTreeSet::from(expected), "{config}");
        let work = checker.work(1).unwrap();
        assert_eq!(work.violations, [], "{config}");
    }
}

/// Work that is recorded but not submitted keeps a region, and the rule accepts that
/// until the work is thrown away.
#[test]
fn recorded_work_keeps_its_region() {
    let text = r#"{"ugv": 1, "contains": ["resources", "uses", "submissions", "fences"]}
{"t": 0, "type": "resource-created", "id": 1, "desc": {"bytes": 65536}}
{"t": 0, "type": "first-use", "id": 1, "queue": 0, "kind": "view"}
{"t": 1000000, "type": "released", "id": 1}
{"t": 3000000000, "type": "discarded", "queue": 0}
{"t": 5000000000, "type": "submitted", "queue": 0, "submission": 1}
{"t": 5005000000, "type": "fence-completed", "queue": 0, "submission": 1, "delay_ns": 5000000}
"#;
    let recording = Recording::read(text.as_bytes()).unwrap();
    let rules = RuleSettings::parse(RULES).unwrap();
    for config in RegionTarget.configs() {
        let checker = Checker::new(&RegionTarget, &config, None, &rules).unwrap();
        let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
        judged.summary.unwrap();
        assert_eq!(judged.verdict.violations, [], "{config}");
        let recycled = judged.verdict.rules.last().unwrap();
        let once = matches!(recycled, (Rule::Custom(_), Status::Passed { checks: 1 }));
        assert!(once, "{recycled:?}");
    }
}

/// Why `rules.json` is needed: the design keeps dead resources for long.
#[test]
fn the_default_rules_do_not_fit_this_design() {
    let rules = RuleSettings::default();
    let checker = Checker::new(&RegionTarget, "whole-heap", None, &rules).unwrap();
    let inputs = streaming(Streaming::quick(3));
    let judged = checker.replay(&inputs, &ReplayConfig::default());
    let broken = |(_, s): &&(Rule, Status)| matches!(s, Status::Broken { .. });
    let broken: Vec<_> = judged.verdict.rules.iter().filter(broken).collect();
    assert!(
        matches!(broken[..], [(Rule::ReclaimInTime, _)]),
        "{broken:?}"
    );
}

/// A view from outside keeps a texture, also if there are several of them, or if it
/// comes when the texture has just been covered.
#[test]
fn pinned_resources_keep_their_memory() {
    let rules = RuleSettings::parse(RULES).unwrap();
    let begin = r#"{"ugv": 1, "contains": ["resources", "uses", "submissions", "fences"]}
{"t": 0, "type": "resource-created", "id": 1, "desc": {"bytes": 65536}}
{"t": 20000000, "type": "first-use", "id": 1, "queue": 0, "kind": "view"}
{"t": 20000000, "type": "submitted", "queue": 0, "submission": 1}
{"t": 25000000, "type": "fence-completed", "queue": 0, "submission": 1, "delay_ns": 5000000}
"#;
    let end = r#"{"t": 900000000, "type": "unpinned", "id": 1}
{"t": 1900000000, "type": "resource-created", "id": 2, "desc": {"bytes": 65536}}
"#;
    let twice = r#"{"t": 26000000, "type": "pinned", "id": 1}
{"t": 26000000, "type": "pinned", "id": 1}
{"t": 27000000, "type": "unpinned", "id": 1}
{"t": 28000000, "type": "released", "id": 1}
"#;
    let covered = r#"{"t": 26000000, "type": "covered", "id": 1, "by": 9}
{"t": 26001000, "type": "pinned", "id": 1}
"#;
    for middle in [twice, covered] {
        let text = format!("{begin}{middle}{end}");
        let recording = Recording::read(text.as_bytes()).unwrap();
        for config in RegionTarget.configs() {
            let checker = Checker::new(&RegionTarget, &config, None, &rules).unwrap();
            let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
            judged.summary.unwrap();
            assert_eq!(judged.verdict.violations, [], "{config}: {middle}");
            let (_, first) = &judged.verdict.rules[0];
            assert!(matches!(first, Status::Passed { .. }), "{first:?}");
        }
    }
}

/// The allocator records its inputs under its lock. So a replay repeats every single
/// decision of a run with real threads, and the comparison notices if it does not.
#[test]
fn a_replay_repeats_every_decision_of_a_live_run() {
    let rules = RuleSettings::parse(RULES).unwrap();
    let checker = Checker::new(&RegionTarget, "whole-heap", None, &rules).unwrap();
    let mut run = LiveRun::record(&checker, 3).unwrap();
    let compared = run.compare(&checker, 0).unwrap();
    assert!(compared.records_inputs, "it has to record them itself");
    assert!(compared.decisions > 3000, "{compared:?}");
    assert_eq!(compared.same_decisions, compared.decisions);
    assert_eq!(compared.fine(), Some(true), "{compared:?}");

    // As if two threads had been recorded in one order and got the lock in the other.
    let inputs = &run.recording.inputs;
    let mut records = inputs.records().to_vec();
    let first_uses: Vec<usize> = (0..records.len())
        .filter(|i| matches!(records[*i].what, Input::WholeUpload { .. }))
        .collect();
    let (a, b) = (first_uses[1000], first_uses[1001]);
    let what = records[a].what;
    records[a].what = records[b].what;
    records[b].what = what;
    run.recording.inputs = InputTrace::new(inputs.settings().clone(), records, 0);
    let compared = run.compare(&checker, 0).unwrap();
    assert_eq!(compared.fine(), Some(false), "{compared:?}");
}

/// One queue is busy for five seconds. What only the other one has used is given back
/// in the meantime, although it died later.
#[test]
fn a_long_job_holds_back_only_what_it_uses() {
    let text = r#"{"ugv": 1, "contains": ["resources", "uses", "submissions", "fences"]}
{"t": 0, "type": "resource-created", "id": 1, "desc": {"bytes": 50331648}}
{"t": 0, "type": "resource-created", "id": 2, "desc": {"bytes": 50331648}}
{"t": 0, "type": "first-use", "id": 2, "queue": 0, "kind": "view"}
{"t": 0, "type": "submitted", "queue": 0, "submission": 2}
{"t": 1000000, "type": "fence-completed", "queue": 0, "submission": 2, "delay_ns": 1000000}
{"t": 2000000, "type": "first-use", "id": 1, "queue": 1, "kind": "view"}
{"t": 2000000, "type": "submitted", "queue": 1, "submission": 1}
{"t": 3000000, "type": "released", "id": 1}
{"t": 40000000, "type": "released", "id": 2}
{"t": 5002000000, "type": "fence-completed", "queue": 1, "submission": 1, "delay_ns": 5000000000}
"#;
    let recording = Recording::read(text.as_bytes()).unwrap();
    let rules = RuleSettings::parse(RULES).unwrap();
    for config in RegionTarget.configs() {
        let checker = Checker::new(&RegionTarget, &config, None, &rules).unwrap();
        let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
        judged.summary.unwrap();
        assert_eq!(judged.verdict.violations, [], "{config}");
    }
}

/// The zeros for a region wait behind a long job. The region cannot be used again until
/// they are written, although no other work in it is left.
#[test]
fn a_region_waits_for_its_zeros() {
    let text = r#"{"ugv": 1, "contains": ["resources", "uses", "submissions", "fences"]}
{"t": 0, "type": "resource-created", "id": 1, "desc": {"bytes": 65536}}
{"t": 0, "type": "first-use", "id": 1, "queue": 1, "kind": "view"}
{"t": 0, "type": "submitted", "queue": 1, "submission": 1}
{"t": 1000000, "type": "fence-completed", "queue": 1, "submission": 1, "delay_ns": 1000000}
{"t": 2000000, "type": "released", "id": 1}
{"t": 100000000, "type": "resource-created", "id": 2, "desc": {"bytes": 50331648}}
{"t": 100000000, "type": "first-use", "id": 2, "queue": 0, "kind": "view"}
{"t": 100000000, "type": "submitted", "queue": 0, "submission": 2}
{"t": 101000000, "type": "resource-created", "id": 3, "desc": {"bytes": 65536}}
{"t": 101000000, "type": "first-use", "id": 3, "queue": 1, "kind": "view"}
{"t": 101000000, "type": "discarded", "queue": 1}
{"t": 102000000, "type": "released", "id": 3}
{"t": 5100000000, "type": "fence-completed", "queue": 0, "submission": 2, "delay_ns": 5000000000}
"#;
    let recording = Recording::read(text.as_bytes()).unwrap();
    let rules = RuleSettings::parse(RULES).unwrap();
    for config in RegionTarget.configs() {
        let checker = Checker::new(&RegionTarget, &config, None, &rules).unwrap();
        let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
        judged.summary.unwrap();
        assert_eq!(judged.verdict.violations, [], "{config}");
    }
}
