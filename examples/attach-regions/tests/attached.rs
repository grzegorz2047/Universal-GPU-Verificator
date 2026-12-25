//! The region allocator keeps the rules that apply to it.

use attach_regions::adapter::RegionTarget;
use std::collections::BTreeSet;
use ugv_cli::{Checker, RuleSettings, Target};
use ugv_core::{FaultPlan, Profile, ReplayConfig};
use ugv_judge::{Rule, Status};
use ugv_trace::synth::{Scenario, Streaming, streaming};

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
