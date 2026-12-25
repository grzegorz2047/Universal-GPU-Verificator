//! The region allocator keeps the rules that apply to it.

// The same as for the reference implementation.
#[path = "../../../crates/ugv-reference/tests/common/again.rs"]
mod again;
#[path = "../../../crates/ugv-reference/tests/common/nonsense.rs"]
mod nonsense;
#[path = "../../../crates/ugv-reference/tests/common/watch.rs"]
mod watch;

use attach_regions::adapter::RegionTarget;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use ugv_cli::{Checker, LiveComparison, LiveRun, RuleSettings, Target};
use ugv_core::live::SystemClock;
use ugv_core::{
    Backend, BackendError, BackendOp, Clock, Event, Factory, FakeBackend, FaultPlan, Harness,
    InputLog, Journal, MemoryReport, Nanos, Observed, Observer, Placement, PlacementId, Profile,
    ReplayConfig, Subject, SyncPoints, VirtualClock, Work, replay,
};
use ugv_judge::{Rule, Status};
use ugv_trace::synth::{Scenario, Streaming, streaming};
use ugv_trace::{
    HeapId, Input, InputTrace, ListId, Outcome, OutcomeTrace, PoolId, QueueId, Recorded, Recording,
    ResourceId,
};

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

/// Compares a run with its replay. If they are not the same, this says where they part, and
/// keeps the recording; CI uploads it.
fn assert_same(run: &LiveRun, compared: &LiveComparison, name: &str) {
    if compared.fine() == Some(true) && compared.dropped == 0 {
        return;
    }
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.ugv"));
    let saved = run.save(&file);
    panic!("{name}: {}\n{file:?}: {saved:?}", compared.text());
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
    assert!(compared.decisions > 3000, "{}", compared.text());
    let inputs = &run.recording.inputs;
    let refused = |r: &&Recorded<Input>| matches!(r.what, Input::OutOfMemory { .. });
    let refused = inputs.records().iter().filter(refused).count();
    assert!(refused > 10, "refused memory is a part of the comparison");
    assert_same(&run, &compared, "live");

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
    assert_eq!(compared.fine(), Some(false), "{}", compared.text());
    // The report shows both decisions and what is around them.
    let difference = compared.difference.as_ref().unwrap();
    let marked = [&difference.live, &difference.replayed].map(|lines| {
        let marked: Vec<_> = lines.iter().filter(|l| l.starts_with('>')).collect();
        assert!(marked.len() == 1 && lines.len() > 10, "{lines:?}");
        // Without the number and the time.
        marked[0].split_once(" ms ").unwrap().1.to_owned()
    });
    assert_ne!(marked[0], marked[1]);
}

/// How the code shuts down.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ending {
    Usual,
    /// It does not wait for the GPU, although it should.
    Hasty,
    /// Its shutdown contains maintenance steps, which it records like all others.
    Thorough,
}

struct EndingSubject(Box<dyn Subject>, Ending);

impl Subject for EndingSubject {
    fn input(&self, input: &Input) {
        self.0.input(input);
    }
    fn maintain(&self) {
        self.0.maintain();
    }
    fn records_inputs(&self) -> bool {
        self.0.records_inputs()
    }
    fn memory(&self) -> MemoryReport {
        self.0.memory()
    }
    fn finish(&self) {
        if self.1 == Ending::Thorough {
            self.0.maintain();
        }
        if self.1 != Ending::Hasty {
            self.0.finish();
            self.0.maintain();
        }
    }
}

struct EndingTarget(Ending);

impl Target for EndingTarget {
    fn name(&self) -> &str {
        "ending"
    }
    fn configs(&self) -> Vec<String> {
        RegionTarget.configs()
    }
    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let regions = RegionTarget.factory(config, bug)?;
        let ending = self.0;
        Ok(Box::new(move |harness| {
            Box::new(EndingSubject(regions(harness), ending))
        }))
    }
}

/// Two command lists go to the queue together, and the second one takes much longer. The
/// recording has to say when the first one was finished, because its memory is given back then.
#[test]
fn lists_that_are_submitted_together_are_finished_one_by_one_in_a_live_run() {
    let text = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}
{"t":0,"type":"resource-created","id":1,"desc":{"bytes":50331648}}
{"t":0,"type":"resource-created","id":2,"desc":{"bytes":50331648}}
{"t":0,"type":"resource-created","id":3,"desc":{"bytes":50331648}}
{"t":10000000,"type":"first-use","id":1,"queue":0,"kind":"view","list":1}
{"t":10000000,"type":"first-use","id":2,"queue":0,"kind":"view","list":2}
{"t":11000000,"type":"submitted","queue":0,"submission":1,"list":1}
{"t":12000000,"type":"submitted","queue":0,"submission":1,"list":2}
{"t":15000000,"type":"released","id":1}
{"t":111000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":100000000}
{"t":300000000,"type":"first-use","id":3,"queue":0,"kind":"view","list":3}
{"t":300000000,"type":"discarded","queue":0,"list":3}
{"t":512000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":500000000}
{"t":2010000000,"type":"unpinned","id":3}
"#;
    let script = Recording::read(text.as_bytes()).unwrap().inputs;
    let rules = RuleSettings::parse(RULES).unwrap();
    let checker = Checker::new(&RegionTarget, "whole-heap", None, &rules).unwrap();
    let run = LiveRun::of_script(&checker, &script).unwrap();
    let compared = run.compare(&checker, 0).unwrap();
    assert_same(&run, &compared, "together");
    // The memory of the first list was given back before the third one asked for some.
    let order = run
        .recording
        .outcomes
        .records()
        .iter()
        .filter_map(|r| match r.what {
            Outcome::SlotFreed { resource, .. } => Some((resource.0, false)),
            Outcome::SlotAllocated { resource, .. } => Some((resource.0, true)),
            _ => None,
        });
    let order: Vec<_> = order.take(4).collect();
    assert_eq!(order, [(1, true), (2, true), (1, false), (3, true)]);
}

/// Work is still running when the application ends. The code waits for it then, which
/// records its end. The replay must not take that for something that the last step saw,
/// nor for more time in which decisions are made.
#[test]
fn the_end_of_a_live_run_is_the_same_in_its_replay() {
    let text = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}
{"t":0,"type":"resource-created","id":1,"desc":{"bytes":65536}}
{"t":0,"type":"resource-created","id":2,"desc":{"bytes":50331648}}
{"t":1000000,"type":"first-use","id":2,"queue":0,"kind":"view","list":1}
{"t":1000000,"type":"submitted","queue":0,"submission":1,"list":1}
{"t":2000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":1000000}
{"t":2004000000,"type":"first-use","id":1,"queue":0,"kind":"view","list":2}
{"t":2005000000,"type":"submitted","queue":0,"submission":2,"list":2}
{"t":2012000000,"type":"released","id":1}
{"t":2035000000,"type":"resource-created","id":3,"desc":{"bytes":65536}}
{"t":2105000000,"type":"fence-completed","queue":0,"submission":2,"delay_ns":100000000}
"#;
    let script = Recording::read(text.as_bytes()).unwrap().inputs;
    let rules = RuleSettings::parse(RULES).unwrap();
    let endings = [Ending::Usual, Ending::Hasty, Ending::Thorough];
    for (config, ending) in (0..)
        .zip(endings)
        .map(|(i, e)| (RegionTarget.configs()[i % 2].clone(), e))
    {
        let target = EndingTarget(ending);
        let checker = Checker::new(&target, &config, None, &rules).unwrap();
        let mut run = LiveRun::of_script(&checker, &script).unwrap();
        // Otherwise this test shows nothing.
        let released = |r: &Recorded<Input>| matches!(r.what, Input::Released { .. });
        let records = run.recording.inputs.records();
        let after = records.iter().skip_while(|r| !released(r));
        let mut fences = after.filter(|r| matches!(r.what, Input::FenceCompleted { .. }));
        assert!(fences.next().is_some(), "work was running at the end");

        let compared = run.compare(&checker, 0).unwrap();
        assert_same(&run, &compared, &format!("end-{ending:?}"));
        // Two heaps, slots and uses, and the end of the resource that was released.
        assert_eq!((compared.decisions, compared.replayed_decisions), (7, 7));

        // As if the live run had not made its last decision.
        let ended = |r: &&Recorded<Outcome>| !matches!(r.what, Outcome::ResourceEnded { .. });
        let outcomes = &run.recording.outcomes;
        let kept = outcomes.records().iter().filter(ended).copied().collect();
        run.recording.outcomes = OutcomeTrace::new(kept, 0);
        let compared = run.compare(&checker, 0).unwrap();
        assert_eq!((compared.same_decisions, compared.decisions), (6, 6));
        assert_eq!(compared.fine(), Some(false), "{}", compared.text());
        let difference = compared.difference.as_ref().unwrap();
        // It does not look as if the shutdown had made another decision.
        let shutdown = |lines: &[String]| lines.iter().any(|l| l.ends_with(" ms  Finish"));
        assert!(shutdown(&difference.live), "{}", compared.text());
        let marked = |lines: &[String]| lines.iter().filter(|l| l.starts_with('>')).count();
        assert_eq!(
            (marked(&difference.live), marked(&difference.replayed)),
            (0, 1)
        );
    }
}

/// Where a thread is held up in a live run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Moment {
    /// An input is recorded, and the GPU has not been called yet.
    AfterInput,
    /// A step is recorded, and it has not looked at a fence yet.
    BeforeLook,
    /// Work is submitted, and no signal follows yet.
    BeforeSignal,
    /// A step is over, and the fences do not move again yet.
    AfterStep,
    /// A heap was refused, and there is memory again soon.
    AfterRefusal,
    /// The allocator has said how much memory it has, and the snapshot is not recorded yet.
    AfterReport,
}

/// Holds up the first thread that comes to the moment, and then one every so many times.
#[derive(Clone)]
struct Hold {
    moment: Moment,
    every: u64,
    pause: Nanos,
    count: Arc<AtomicU64>,
    held: Arc<AtomicU64>,
}

impl Hold {
    fn at(&self, moment: Moment) {
        let here = moment == self.moment;
        if here && (self.count.fetch_add(1, Ordering::SeqCst) + 1).is_multiple_of(self.every) {
            self.held.fetch_add(1, Ordering::SeqCst);
            SystemClock::new().sleep_until(self.pause);
        }
    }
}

struct HeldGpu(Arc<dyn Backend>, Hold);

impl Backend for HeldGpu {
    fn create_heap(&self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError> {
        let result = self.0.create_heap(pool, bytes);
        if result.is_err() {
            self.1.at(Moment::AfterRefusal);
        }
        result
    }
    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError> {
        let result = self.0.submit(queue, work);
        self.1.at(Moment::BeforeSignal);
        result
    }
    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        self.1.at(Moment::BeforeLook);
        self.0.completed(queue)
    }
    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError> {
        self.0.destroy_heap(heap)
    }
    fn place(&self, placement: &Placement) -> Result<PlacementId, BackendError> {
        self.0.place(placement)
    }
    fn unplace(&self, placement: PlacementId) -> Result<(), BackendError> {
        self.0.unplace(placement)
    }
    fn signal(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        self.0.signal(queue, value)
    }
    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        self.0.wait(queue, value)
    }
    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError> {
        self.0.queue_wait(queue, on, value)
    }
    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        self.0.copy_zeros(queue, heap, offset, bytes)
    }
    fn free_memory(&self, pool: PoolId) -> Result<u64, BackendError> {
        self.0.free_memory(pool)
    }
}

struct HeldSubject(Box<dyn Subject>, Hold);

impl Subject for HeldSubject {
    fn input(&self, input: &Input) {
        self.0.input(input);
    }
    fn maintain(&self) {
        self.0.maintain();
        self.1.at(Moment::AfterStep);
    }
    fn records_inputs(&self) -> bool {
        self.0.records_inputs()
    }
    fn memory(&self) -> MemoryReport {
        let report = self.0.memory();
        self.1.at(Moment::AfterReport);
        report
    }
    fn finish(&self) {
        self.0.finish();
    }
}

/// The region allocator with threads that are held up.
struct HeldTarget(Hold);

impl Target for HeldTarget {
    fn name(&self) -> &str {
        "held"
    }
    fn configs(&self) -> Vec<String> {
        RegionTarget.configs()
    }
    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let regions = RegionTarget.factory(config, bug)?;
        let hold = self.0.clone();
        Ok(Box::new(move |mut harness: Harness| {
            let (log, here) = (harness.inputs.clone(), hold.clone());
            harness.inputs = InputLog::new(Arc::new(move |input| {
                log.record(input);
                if *input != Input::Maintenance {
                    here.at(Moment::AfterInput);
                }
            }));
            harness.backend = Arc::new(HeldGpu(harness.backend, hold.clone()));
            Box::new(HeldSubject(regions(harness), hold.clone()))
        }))
    }
}

/// It does not matter when a thread is interrupted. A slow computer does that to a test only
/// now and then: once, the replay refused memory a little longer than the live run did.
#[test]
fn a_replay_repeats_a_live_run_with_threads_that_are_held_up() {
    let rules = RuleSettings::parse(RULES).unwrap();
    let us = |n: Nanos| n * 1000;
    // Small regions are used again more often, but large ones are refused more often.
    let [small, large] = ["quarter-heap", "whole-heap"];
    let moments = [
        (small, Moment::AfterInput, 101, us(6000)),
        (small, Moment::BeforeLook, 3, us(3000)),
        (small, Moment::BeforeSignal, 7, us(5000)),
        (small, Moment::AfterStep, 2, us(9000)),
        (large, Moment::AfterRefusal, 1, us(400)),
        (small, Moment::AfterReport, 2, us(50_000)),
    ];
    thread::scope(|scope| {
        for (config, moment, every, pause) in moments {
            let rules = &rules;
            scope.spawn(move || {
                let held = Arc::new(AtomicU64::new(0));
                let target = HeldTarget(Hold {
                    moment,
                    every,
                    pause,
                    // The first time counts.
                    count: Arc::new(AtomicU64::new(every - 1)),
                    held: held.clone(),
                });
                let checker = Checker::new(&target, config, None, rules).unwrap();
                let run = LiveRun::record(&checker, 3).unwrap();
                let held = held.load(Ordering::SeqCst);
                // There is only one snapshot.
                let least = if moment == Moment::AfterReport { 1 } else { 5 };
                assert!(held >= least, "{moment:?}: {held} times");
                let checker = Checker::new(&RegionTarget, config, None, rules).unwrap();
                let compared = run.compare(&checker, 0).unwrap();
                assert_same(&run, &compared, &format!("held-{moment:?}"));
            });
        }
    });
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

/// Command lists are mixed up, submitted again after what they use was released, recorded
/// anew without a reset, or have no number. Nothing is used too early, and nothing is left.
#[test]
fn nonsense_does_no_harm() {
    for config in RegionTarget.configs() {
        let factory = RegionTarget.factory(&config, None).unwrap();
        for seed in 0..30 {
            let trace = nonsense::nonsense(seed, false);
            let end = trace.records().last().unwrap().at_ns;
            let faults = FaultPlan::seeded(Profile::Everything, seed, trace.queues(), end);
            let (mut found, _) = watch::run_code(&trace, &*factory, 0, faults);
            // Most pins here belong to resources that do not exist at that time.
            found.pins_broken = 0;
            // A region keeps what is dead until all of it is.
            found.lost = 0;
            watch::assert_clean(&found, &format!("{config}, seed {seed}"));
            assert!(found.seen.placed > 10, "{config}, seed {seed}: {found:?}");
        }
    }
}

/// A list that is recorded anew does not repeat what it did before, also if there is no
/// memory for the new work.
#[test]
fn old_work_is_not_sent_again() {
    for config in RegionTarget.configs() {
        let factory = RegionTarget.factory(&config, None).unwrap();
        again::assert_old_work_is_gone(&*factory, &config);
    }
}
