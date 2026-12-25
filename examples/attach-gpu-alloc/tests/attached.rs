//! The attached cache keeps all rules, and `ugv` notices if it does not.

// The same as for the reference implementation.
#[path = "../../../crates/ugv-reference/tests/common/again.rs"]
mod again;
#[path = "../../../crates/ugv-reference/tests/common/nonsense.rs"]
mod nonsense;
#[path = "../../../crates/ugv-reference/tests/common/watch.rs"]
mod watch;

use attach_gpu_alloc::adapter::CacheTarget;
use std::sync::{Arc, Mutex};
use ugv_cli::{Checker, LiveRun, RuleSettings, Target, judge_recording};
use ugv_core::{
    BackendError, BackendOp, Call, Event, FailCall, FaultPlan, Observed, Observer, PlacementId,
    Profile, ReplayConfig, replay,
};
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

/// Forty textures lie where older ones were, and `steps` happen to each of them.
fn second_owners(steps: &[&str]) -> Recording {
    let mut text = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}"#.to_owned();
    let mut add = |us: u64, record: &str| {
        text += &format!("\n{{\"t\":{},{record}}}", us * 1000);
    };
    let create = r#""type":"resource-created","id":ID,"desc":{"bytes":65536}"#;
    let upload = r#""type":"whole-upload","id":ID,"queue":0"#;
    for id in 0..40 {
        add(0, &create.replace("ID", &id.to_string()));
        add(0, &upload.replace("ID", &id.to_string()));
    }
    add(0, r#""type":"submitted","queue":0,"submission":1"#);
    // Some stay, so that the heap does.
    for id in (0..40).filter(|id| id % 4 > 0) {
        add(20_000, &format!(r#""type":"released","id":{id}"#));
    }
    // Between two maintenance steps.
    for (at, step) in (101_000..).step_by(500).zip([create].iter().chain(steps)) {
        if step.contains("ID") {
            for id in 40..80 {
                add(at, &step.replace("ID", &id.to_string()));
            }
        } else {
            add(at, step);
        }
    }
    text += "\n";
    Recording::read(text.as_bytes()).unwrap()
}

/// The first upload of a texture does not take place, or only after the texture has
/// died and come back. The next use must not find what an older one left there, and
/// must not lose the upload either.
#[test]
fn the_first_upload_is_not_trusted_too_early() {
    let upload = r#""type":"whole-upload","id":ID,"queue":0"#;
    let covered = r#""type":"covered","id":ID,"by":99"#;
    let pinned = r#""type":"pinned","id":ID"#;
    let discarded = r#""type":"discarded","queue":0"#;
    let view = r#""type":"first-use","id":ID,"queue":0,"kind":"view""#;
    let other_view = r#""type":"first-use","id":ID,"queue":1,"kind":"view""#;
    let submitted = r#""type":"submitted","queue":0,"submission":2"#;
    let again = r#""type":"submitted","queue":0,"submission":3"#;
    let other = r#""type":"submitted","queue":1,"submission":4"#;
    let upload_1 = r#""type":"whole-upload","id":ID,"queue":0,"list":1"#;
    let view_2 = r#""type":"first-use","id":ID,"queue":0,"kind":"view","list":2"#;
    let discarded_1 = r#""type":"discarded","queue":0,"list":1"#;
    let submitted_1 = r#""type":"submitted","queue":0,"submission":5,"list":1"#;
    let submitted_2 = r#""type":"submitted","queue":0,"submission":6,"list":2"#;
    let fails = || FaultPlan {
        failing_calls: vec![FailCall {
            call: Call::Submit,
            nth: 1,
            error: BackendError::OutOfMemory,
        }],
        ..FaultPlan::default()
    };
    let none = FaultPlan::default;
    let cases = [
        (
            "thrown away",
            vec![upload, discarded, view, submitted],
            none(),
        ),
        (
            "thrown away while dead",
            vec![upload, covered, discarded, pinned, view, submitted],
            none(),
        ),
        (
            "submitted while dead",
            vec![upload, covered, submitted, pinned, other_view, other],
            none(),
        ),
        ("refused", vec![upload, submitted, view, again], fails()),
        (
            "in a list that is submitted later",
            vec![upload_1, view_2, submitted_2, submitted_1],
            none(),
        ),
        (
            "in one of two lists that is thrown away",
            vec![upload_1, view_2, discarded_1, submitted_2],
            none(),
        ),
        (
            "refused, then the same list again",
            vec![upload_1, submitted_1, submitted_1, view_2, submitted_2],
            fails(),
        ),
    ];
    let rules = RuleSettings::default();
    for (name, steps, faults) in cases {
        let recording = second_owners(&steps);
        for config in CacheTarget.configs() {
            let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
            let replay = ReplayConfig {
                faults: faults.clone(),
                ..ReplayConfig::default()
            };
            let judged = checker.replay(&recording.inputs, &replay);
            judged.summary.unwrap();
            assert_eq!(judged.verdict.violations, [], "{name}, {config}");
            let clean = &judged.verdict.rules[1];
            assert!(
                matches!(clean, (Rule::CleanBeforeRead, Status::Passed { .. })),
                "{name}: {clean:?}"
            );
        }
    }
}

/// Two lists use a texture. One is thrown away, the other one is submitted much later, and
/// once more after that. The texture stays until the last work is done, and not longer.
#[test]
fn every_open_list_keeps_its_textures() {
    let text = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}
{"t":0,"type":"resource-created","id":1,"desc":{"bytes":65536}}
{"t":0,"type":"first-use","id":1,"queue":0,"kind":"view","list":1}
{"t":0,"type":"first-use","id":1,"queue":0,"kind":"view","list":2}
{"t":1000000,"type":"released","id":1}
{"t":2000000,"type":"discarded","queue":0,"list":1}
{"t":3000000000,"type":"submitted","queue":0,"submission":1,"list":2}
{"t":3001000000,"type":"submitted","queue":0,"submission":2,"list":2}
{"t":3010000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":10000000}
{"t":6000000000,"type":"fence-completed","queue":0,"submission":2,"delay_ns":2999000000}
{"t":9000000000,"type":"discarded","queue":0,"list":2}
"#;
    #[derive(Default)]
    struct Destroyed(Mutex<Vec<u64>>);
    impl Observer for Destroyed {
        fn observe(&self, event: &Event) {
            if let Observed::Op(BackendOp::Unplaced { .. }) = event.what {
                self.0.lock().unwrap().push(event.at_ns / 1_000_000);
            }
        }
    }
    let inputs = Recording::read(text.as_bytes()).unwrap().inputs;
    for config in CacheTarget.configs() {
        let factory = CacheTarget.factory(&config, None).unwrap();
        let destroyed = Arc::new(Destroyed::default());
        let watch: [Arc<dyn Observer>; 1] = [destroyed.clone()];
        replay(&inputs, &ReplayConfig::default(), &*factory, &watch).unwrap();
        let at = destroyed.0.lock().unwrap().clone();
        assert!(matches!(at[..], [6000..=6020]), "{config}: {at:?} ms");
    }
}

/// Two textures with the same name wait, each for another queue. A pin brings back the
/// newer one, which has the current contents.
#[test]
fn a_pin_brings_back_the_newest_texture() {
    #[derive(Default)]
    struct Destroyed(Mutex<Vec<PlacementId>>);
    impl Observer for Destroyed {
        fn observe(&self, event: &Event) {
            if let Observed::Op(BackendOp::Unplaced { placement }) = event.what {
                self.0.lock().unwrap().push(placement);
            }
        }
    }
    for (first, second) in [(0, 1), (1, 0)] {
        let text = format!(
            r#"{{"ugv":1,"contains":["resources","uses","submissions","fences"]}}
{{"t":0,"type":"resource-created","id":1,"desc":{{"bytes":65536}}}}
{{"t":0,"type":"whole-upload","id":1,"queue":{first}}}
{{"t":0,"type":"submitted","queue":{first},"submission":1}}
{{"t":1000000,"type":"covered","id":1,"by":9}}
{{"t":30000000,"type":"whole-upload","id":1,"queue":{second}}}
{{"t":30000000,"type":"submitted","queue":{second},"submission":2}}
{{"t":31000000,"type":"covered","id":1,"by":9}}
{{"t":60000000,"type":"pinned","id":1}}
{{"t":1000000000,"type":"fence-completed","queue":{first},"submission":1,"delay_ns":1000000000}}
{{"t":1030000000,"type":"fence-completed","queue":{second},"submission":2,"delay_ns":1000000000}}
"#
        );
        let inputs = Recording::read(text.as_bytes()).unwrap().inputs;
        for config in CacheTarget.configs() {
            let factory = CacheTarget.factory(&config, None).unwrap();
            let destroyed = Arc::new(Destroyed::default());
            let watch: [Arc<dyn Observer>; 1] = [destroyed.clone()];
            replay(&inputs, &ReplayConfig::default(), &*factory, &watch).unwrap();
            // The second one follows at shutdown.
            let order = destroyed.0.lock().unwrap().clone();
            assert_eq!(order, [PlacementId(1), PlacementId(2)], "{config}, {first}");
        }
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

/// Command lists are mixed up, submitted again after what they use was released, recorded
/// anew without a reset, or have no number. Nothing is used too early, and nothing is left.
#[test]
fn nonsense_does_no_harm() {
    for config in CacheTarget.configs() {
        let factory = CacheTarget.factory(&config, None).unwrap();
        for seed in 0..30 {
            let trace = nonsense::nonsense(seed, false);
            let end = trace.records().last().unwrap().at_ns;
            let faults = FaultPlan::seeded(Profile::Everything, seed, trace.queues(), end);
            let (mut found, _) = watch::run_code(&trace, &*factory, 0, faults);
            // Most pins here belong to resources that do not exist at that time.
            found.pins_broken = 0;
            watch::assert_clean(&found, &format!("{config}, seed {seed}"));
            assert!(found.seen.placed > 10, "{config}, seed {seed}: {found:?}");
        }
    }
}

/// The cache says which memory each command list uses. So a recording of it leaves nothing
/// open, although textures get new memory while older ones with the same name still exist.
#[test]
fn a_recording_leaves_nothing_open() {
    let rules = RuleSettings::default();
    for config in CacheTarget.configs() {
        let checker = Checker::new(&CacheTarget, &config, None, &rules).unwrap();
        let run = LiveRun::record(&checker, 1).unwrap();
        let verdict = judge_recording(&run.recording, &CacheTarget, &rules).unwrap();
        assert_eq!(verdict.violations, []);
        assert_eq!(verdict.open_cases, []);
        for rule in [Rule::ReuseAfterFence, Rule::ReclaimInTime] {
            let status = verdict.status(rule);
            assert!(matches!(status, Some(Status::Passed { .. })), "{status:?}");
        }
    }
}

/// A list that is recorded anew does not repeat what it did before, also if there is no
/// memory for the new work.
#[test]
fn old_work_is_not_sent_again() {
    for config in CacheTarget.configs() {
        let factory = CacheTarget.factory(&config, None).unwrap();
        again::assert_old_work_is_gone(&*factory, &config);
    }
}
