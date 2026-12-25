//! The region allocator keeps the rules that apply to it.

use attach_regions::adapter::RegionTarget;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use ugv_cli::{Checker, LiveRun, RuleSettings, Target};
use ugv_core::{
    BackendOp, Event, FakeBackend, FaultPlan, Harness, InputLog, Journal, Observed, Observer,
    Profile, ReplayConfig, Subject, SyncPoints, VirtualClock, replay,
};
use ugv_judge::{Rule, Status};
use ugv_trace::synth::{Scenario, Streaming, streaming};
use ugv_trace::{Input, InputTrace, ListId, Outcome, QueueId, Recording, ResourceId};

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

/// Two lists use a resource, and one of them is thrown away. The other one still keeps the
/// region.
#[test]
fn every_open_list_keeps_its_region() {
    let text = r#"{"ugv": 1, "contains": ["resources", "uses", "submissions", "fences"]}
{"t": 0, "type": "resource-created", "id": 1, "desc": {"bytes": 65536}}
{"t": 0, "type": "first-use", "id": 1, "queue": 0, "kind": "view", "list": 1}
{"t": 0, "type": "first-use", "id": 1, "queue": 0, "kind": "view", "list": 2}
{"t": 1000000, "type": "released", "id": 1}
{"t": 2000000, "type": "discarded", "queue": 0, "list": 1}
{"t": 3000000000, "type": "submitted", "queue": 0, "submission": 1, "list": 2}
{"t": 3001000000, "type": "submitted", "queue": 0, "submission": 2, "list": 2}
{"t": 3010000000, "type": "fence-completed", "queue": 0, "submission": 1, "delay_ns": 10000000}
{"t": 6000000000, "type": "fence-completed", "queue": 0, "submission": 2, "delay_ns": 2999000000}
{"t": 9000000000, "type": "discarded", "queue": 0, "list": 2}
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
    for config in RegionTarget.configs() {
        let factory = RegionTarget.factory(&config, None).unwrap();
        let destroyed = Arc::new(Destroyed::default());
        let watch: [Arc<dyn Observer>; 1] = [destroyed.clone()];
        replay(&inputs, &ReplayConfig::default(), &*factory, &watch).unwrap();
        let at = destroyed.0.lock().unwrap().clone();
        assert!(matches!(at[..], [6000..=6020]), "{config}: {at:?} ms");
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

/// Which resources got memory and which lost it, in this order.
#[derive(Default)]
struct Slots(Mutex<Vec<(ResourceId, bool)>>);

impl Observer for Slots {
    fn observe(&self, event: &Event) {
        let change = match event.what {
            Observed::Outcome(Outcome::SlotAllocated { resource, .. }) => (resource, true),
            Observed::Outcome(Outcome::SlotFreed { resource, .. }) => (resource, false),
            _ => return,
        };
        self.0.lock().unwrap().push(change);
    }
}

/// Lets two threads hand over `first` and `second`. The thread that records first is held
/// just before or just after its record is written, until the other one is done with
/// everything, or half a second passes because it cannot go on. Returns the recorded order
/// and what happened to the slots.
fn race(
    before: &[Input],
    (first, second): (Input, Input),
    hold_after: bool,
) -> (Vec<Input>, Vec<(ResourceId, bool)>) {
    #[derive(Default)]
    struct Stage {
        recorded: Vec<Input>,
        /// The first thread is about to record.
        arrived: bool,
        second_done: bool,
    }
    let stage = Arc::new((Mutex::new(Stage::default()), Condvar::new()));
    let hold = |stage: &(Mutex<Stage>, Condvar)| {
        let limit = Duration::from_millis(500);
        let waiting = |s: &mut Stage| !s.second_done;
        let guard = stage.0.lock().unwrap();
        drop(stage.1.wait_timeout_while(guard, limit, waiting));
    };
    let log = {
        let stage = stage.clone();
        move |input: &Input| {
            let held = *input == first;
            if held {
                stage.0.lock().unwrap().arrived = true;
                stage.1.notify_all();
            }
            if held && !hold_after {
                hold(&stage);
            }
            stage.0.lock().unwrap().recorded.push(*input);
            if held && hold_after {
                hold(&stage);
            }
        }
    };
    let settings = streaming(Streaming::quick(1)).settings().clone();
    let (queues, clock) = (2, Arc::new(VirtualClock::new()));
    let slots = Arc::new(Slots::default());
    let journal = Arc::new(Journal::new(clock.clone(), vec![slots.clone()]));
    let faults = FaultPlan::default();
    let (gpu_clock, gpu_journal) = (clock.clone(), journal.clone());
    let gpu = FakeBackend::new(gpu_clock, gpu_journal, settings.clone(), queues, 1, faults);
    let factory = RegionTarget.factory("whole-heap", None).unwrap();
    let subject = factory(Harness {
        settings,
        queues,
        clock,
        backend: Arc::new(gpu),
        outcomes: journal,
        points: SyncPoints::none(),
        inputs: InputLog::new(Arc::new(log)),
    });
    let hand_over = |input: &Input| match input {
        Input::Maintenance => subject.maintain(),
        input => Subject::input(&*subject, input),
    };
    before.iter().for_each(hand_over);
    thread::scope(|scope| {
        scope.spawn(|| hand_over(&first));
        let guard = stage.0.lock().unwrap();
        drop(stage.1.wait_while(guard, |s| !s.arrived));
        hand_over(&second);
        stage.0.lock().unwrap().second_done = true;
        stage.1.notify_all();
    });
    let recorded = stage.0.lock().unwrap().recorded[before.len()..].to_vec();
    let slots = slots.0.lock().unwrap().clone();
    (recorded, slots)
}

/// The recorded order is the one in which the allocator handled the inputs, also if a
/// thread is interrupted at the worst moment.
#[test]
fn the_recorded_order_is_the_real_one() {
    let desc = |r: &ugv_trace::Recorded<Input>| match r.what {
        Input::ResourceCreated { desc, .. } if desc.bytes < 1 << 20 => Some(desc),
        _ => None,
    };
    let desc = streaming(Streaming::quick(1))
        .records()
        .iter()
        .find_map(desc);
    let [a, b] = [1, 2].map(ResourceId);
    let create = |id| Input::ResourceCreated {
        id,
        desc: desc.unwrap(),
    };
    let queue = QueueId(0);
    let list = ListId::new(1);
    let upload = |id| Input::WholeUpload { id, queue, list };

    for hold_after in [false, true] {
        // The first one to be handled gets memory first.
        let both = (upload(a), upload(b));
        let (recorded, slots) = race(&[create(a), create(b)], both, hold_after);
        let order = |input: &Input| match input {
            Input::WholeUpload { id, .. } => (*id, true),
            other => panic!("{other:?}"),
        };
        assert_eq!(recorded.iter().map(order).collect::<Vec<_>>(), slots);

        // Maintenance only takes the slot away if the resource is released before.
        let discarded = Input::Discarded { queue, list };
        let before = [create(a), upload(a), discarded];
        let released = Input::Released { id: a };
        for both in [
            (released, Input::Maintenance),
            (Input::Maintenance, released),
        ] {
            let (recorded, slots) = race(&before, both, hold_after);
            let freed = slots.contains(&(a, false));
            assert_eq!(freed, recorded[0] == released, "{recorded:?}, {slots:?}");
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
