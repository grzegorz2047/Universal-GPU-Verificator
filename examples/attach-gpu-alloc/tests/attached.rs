//! The attached cache keeps all rules, and `ugv` notices if it does not.

use attach_gpu_alloc::adapter::CacheTarget;
use ugv_cli::{Checker, RuleSettings, Target};
use ugv_core::{FaultPlan, Profile, ReplayConfig};
use ugv_judge::{Rule, Status};
use ugv_trace::Recording;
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

/// A view from outside keeps a texture, also if there are several of them, or if it
/// comes when the texture has just been covered.
#[test]
fn pinned_resources_keep_their_memory() {
    let rules = RuleSettings::default();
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
        for config in CacheTarget.configs() {
            let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
            let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
            judged.summary.unwrap();
            assert_eq!(judged.verdict.violations, [], "{config}: {middle}");
            let (_, first) = &judged.verdict.rules[0];
            assert!(matches!(first, Status::Passed { .. }), "{first:?}");
        }
    }
}

/// The first upload of a texture is thrown away. Its memory still has what an earlier
/// texture left there, so the next use has to clear it.
#[test]
fn an_upload_that_was_thrown_away_leaves_no_old_contents() {
    let mut text = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}"#.to_owned();
    let mut add = |ms: u64, record: String| {
        text += &format!("\n{{\"t\":{},{record}}}", ms * 1_000_000);
    };
    let create = |id| format!(r#""type":"resource-created","id":{id},"desc":{{"bytes":65536}}"#);
    let upload = |id| format!(r#""type":"whole-upload","id":{id},"queue":0"#);
    let submit = |n| format!(r#""type":"submitted","queue":0,"submission":{n}"#);
    for id in 0..40 {
        add(0, create(id));
        add(0, upload(id));
    }
    add(0, submit(1));
    // Some stay, so that the heap does.
    for id in (0..40).filter(|id| id % 4 > 0) {
        add(20, format!(r#""type":"released","id":{id}"#));
    }
    for id in 40..80 {
        add(100, create(id));
        add(100, upload(id));
    }
    add(100, r#""type":"discarded","queue":0"#.to_owned());
    for id in 40..80 {
        add(
            110,
            format!(r#""type":"first-use","id":{id},"queue":0,"kind":"view""#),
        );
    }
    add(110, submit(2));
    text += "\n";
    let recording = Recording::read(text.as_bytes()).unwrap();
    let rules = RuleSettings::default();
    for config in CacheTarget.configs() {
        let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
        let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
        judged.summary.unwrap();
        assert_eq!(judged.verdict.violations, [], "{config}");
        let clean = &judged.verdict.rules[1];
        assert!(
            matches!(clean, (Rule::CleanBeforeRead, Status::Passed { .. })),
            "{clean:?}"
        );
    }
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
    let rules = RuleSettings::default();
    for config in CacheTarget.configs() {
        let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
        let judged = checker.replay(&recording.inputs, &ReplayConfig::default());
        judged.summary.unwrap();
        assert_eq!(judged.verdict.violations, [], "{config}");
    }
}
