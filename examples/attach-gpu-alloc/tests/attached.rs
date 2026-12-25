//! The attached cache keeps all rules, and `ugv` notices if it does not.

use attach_gpu_alloc::adapter::CacheTarget;
use ugv_cli::{Checker, RuleSettings, Target};
use ugv_core::{FaultPlan, Profile, ReplayConfig};
use ugv_judge::Status;
use ugv_trace::synth::Scenario;

#[test]
fn the_cache_keeps_the_rules() {
    for config in CacheTarget.configs() {
        let rules = RuleSettings::default();
        let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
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
                let checked = |(_, s): &&(_, Status)| matches!(s, Status::Passed { .. });
                assert_eq!(
                    judged.verdict.rules.iter().filter(checked).count(),
                    4,
                    "{place}"
                );
            }
        }
        let work = checker.work(1).unwrap();
        assert_eq!(work.violations, [], "{config}");
    }
}
