//! The search with small programs whose orders can be counted by hand.

use super::file::{self, Head};
use super::search::{Budget, Scope, Searched, search, windows};
use super::shrink::{Case, Limit, shrink};
use super::trial::{Chosen, Code, Decision, Log, Tried, What, decisions};
use super::{Asked, Ended, Request, keep_quiet, run};
use crate::{ReferenceTarget, RuleSettings, Target};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use ugv_core::explore::{Choice, Cost, Pick, Place, Plan, RunConfig, frames};
use ugv_core::{
    Access, AccessKind, Factory, Harness, MemoryReport, Placement, PlacementId, Profile, Subject,
    Work,
};
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;
use ugv_trace::{
    HeapId, Input, InputTrace, Kind, ListId, Memory, Outcome, PoolId, QueueId, Recorded, Recording,
    ResourceDesc, ResourceId, Settings, SubmissionId, UseKind,
};

const UNIT: u64 = 65_536;
const QUEUE: QueueId = QueueId(0);
const COPY: QueueId = QueueId(1);

fn trace(records: &[Input]) -> InputTrace {
    let records = (0..).zip(records).map(|(seq, what)| Recorded {
        seq,
        at_ns: 1_000_000 * (seq + 1),
        what: *what,
    });
    frames(&InputTrace::new(Settings::default(), records.collect(), 0))
}

fn created(id: u64) -> Input {
    let id = ResourceId(id);
    let desc = ResourceDesc {
        bytes: UNIT,
        alignment: UNIT,
        kind: Kind::Texture,
        memory: Memory::Placed,
        pool: PoolId(0),
        width: 128,
        height: 128,
        depth: 1,
        mips: 1,
        format: 0,
    };
    Input::ResourceCreated { id, desc }
}

fn search_in(code: &Code<'_>, inputs: &InputTrace, runs: u64, scope: &Scope) -> Searched {
    let orders = code.orders(inputs).unwrap();
    search(&orders, &Budget { runs, time: None }, scope).unwrap()
}

/// A finding before it is made small.
fn large(tried: &Tried, plan: &Plan) -> Case {
    Case {
        inputs: plan.with_threads(),
        decisions: decisions(&tried.ran.trail, plan),
        cost: tried.cost(),
        fewest: false,
        cut_short: true,
    }
}

/// The application and a maintenance step each report something so many times, and can be held
/// up in between.
struct Steps(u64, u64);

struct Reporter(Harness, u64, u64);

impl Reporter {
    fn go(&self, steps: u64, who: u64) {
        for step in 0..steps {
            if step > 0 {
                self.0.points.hit("in between");
            }
            let examined = 100 * who + step;
            self.0.outcomes.report(Outcome::StepDone { examined });
        }
    }
}

impl Subject for Reporter {
    fn input(&self, _: &Input) {
        self.go(self.1, 1);
    }

    fn maintain(&self) {
        self.go(self.2, 2);
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for Steps {
    fn name(&self) -> &str {
        "steps"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let (a, b) = (self.0, self.1);
        Ok(Box::new(move |harness| Box::new(Reporter(harness, a, b))))
    }
}

fn levels(searched: &Searched) -> Vec<(u32, u64, bool)> {
    let levels = searched.levels.iter();
    levels
        .map(|l| (l.cost.switches, l.orders, l.complete))
        .collect()
}

#[test]
fn each_level_has_as_many_orders_as_counted_by_hand() {
    let rules = RuleSettings::default();
    let run = RunConfig {
        settle_ns: 0,
        ..RunConfig::default()
    };
    // Three pieces of work on each of two threads, a1 a2 a3 and b1 b2 b3. The first one can be
    // a or b. Without a switch: aaabbb, bbbaaa. With one: abbbaa, aabbba, and the same with b
    // first. In all, there are 6! / (3! 3!) = 20 orders.
    let target = Steps(3, 3);
    let code = Code::new(&target, "only", None, &rules, run).unwrap();
    let inputs = trace(&[created(1), Input::Maintenance]);
    let all = search_in(&code, &inputs, 1000, &Scope::default());
    let wanted = [(0, 2), (1, 4), (2, 8), (3, 4), (4, 2)];
    assert_eq!(levels(&all), wanted.map(|(s, n)| (s, n, true)));
    assert_eq!(all.counts.orders, 20);
    // No order comes twice: all of them differ in the sequence of what is reported.
    assert_eq!(all.counts.digests.len(), 20);
    // The two calls are open at once unless one comes after the other.
    assert_eq!(all.counts.overlapped, 18);
    assert_eq!(
        all.counts.pairs,
        [(("maintenance", "resource-created"), 18)].into()
    );

    // A level that does not fit is not begun, and the ones after it are not either.
    let some = search_in(&code, &inputs, 9, &Scope::default());
    assert_eq!(levels(&some), [(0, 2, true), (1, 4, true), (2, 0, false)]);
    // The rest of the budget goes to random orders.
    let scope = Scope {
        random: Some(1),
        ..Scope::default()
    };
    let some = search_in(&code, &inputs, 50, &scope);
    assert_eq!((some.random, some.counts.orders), (30, 50));
    assert_eq!(some.counts.digests.len(), 20);
    let some = search_in(&code, &inputs, 9, &scope);
    // The second level would need more than half of it.
    assert_eq!((some.random, some.counts.orders), (7, 9));
}

/// Two frames with one call and one step in each.
fn two_frames() -> Vec<Input> {
    let step = Input::Maintenance;
    vec![created(1), step, created(2), step]
}

#[test]
fn only_the_first_search_keeps_to_one_frame() {
    let rules = RuleSettings::default();
    let run = RunConfig {
        settle_ns: 0,
        ..RunConfig::default()
    };
    let target = Steps(1, 1);
    let code = Code::new(&target, "only", None, &rules, run).unwrap();
    let inputs = trace(&two_frames());
    let level = |scope: Scope| {
        let searched = search_in(&code, &inputs, 1000, &scope);
        let level = &searched.levels[0];
        assert_eq!((level.cost, level.complete), (Cost::default(), true));
        level.orders
    };
    // In each frame, the call or the step can be first, and that is no switch. The recorded
    // order, and one for each frame.
    assert_eq!(level(Scope::default()), 3);
    // And both.
    let anywhere = Scope {
        anywhere: true,
        ..Scope::default()
    };
    assert_eq!(level(anywhere), 4);
    // Then what is unusual in one order can be in several frames, and each of them is named.
    let orders = code.orders(&inputs).unwrap();
    let last = |choice: &Choice| choice.options.len() - 1;
    let tried = orders.run(Box::new(last), Log::Nothing).unwrap();
    let frames: BTreeSet<usize> = windows(&tried).collect();
    assert_eq!(frames, [0, 1].into());
}

/// After a fix, an order can come up a second time by chance. It counts only once.
#[test]
fn random_orders_that_were_known_are_not_counted_again() {
    let rules = RuleSettings::default();
    let target = Steps(3, 3);
    let run = RunConfig {
        settle_ns: 0,
        ..RunConfig::default()
    };
    let code = Code::new(&target, "only", None, &rules, run).unwrap();
    let inputs = trace(&[created(1), Input::Maintenance]);
    let scope = Scope {
        below: Some(1),
        random: Some(1),
        known: Some(BTreeSet::new()),
        ..Scope::default()
    };
    let some = search_in(&code, &inputs, 400, &scope);
    // There are 20 in all, and 2 of them have no switch.
    assert_eq!(levels(&some), [(0, 2, true)]);
    assert_eq!(some.random + 2, some.counts.orders);
    assert!(0 < some.random && some.random <= 18, "{}", some.random);
}

/// The time that the program needed to start says nothing about how long an order takes.
#[test]
fn a_slow_start_does_not_leave_out_frames() {
    let rules = RuleSettings::default();
    let target = Steps(2, 2);
    let code = Code::new(&target, "only", None, &rules, RunConfig::default()).unwrap();
    let orders = code.orders(&trace(&two_frames())).unwrap();
    // Most of the time is over before anything has run.
    let asked = AtomicU64::new(0);
    let time = || 0.9 + 1e-7 * asked.fetch_add(1, Ordering::Relaxed) as f64;
    let budget = Budget {
        runs: u64::MAX,
        time: Some(&time),
    };
    let scope = Scope {
        below: Some(2),
        random: None,
        ..Scope::default()
    };
    let searched = search(&orders, &budget, &scope).unwrap();
    assert_eq!(searched.windows, None);
    assert!(searched.levels.iter().all(|l| l.complete));
}

/// In the second frame, it panics if the step comes in the middle of the call. It also does
/// without a switch, if the step is first in both frames.
struct InBoth;

#[derive(Default)]
struct Seen {
    steps: u32,
    early: bool,
    inside: bool,
    begun: BTreeSet<ResourceId>,
}

struct InBothCode(Harness, Mutex<Seen>);

impl Subject for InBothCode {
    fn input(&self, input: &Input) {
        let seen = || self.1.lock().unwrap_or_else(PoisonError::into_inner);
        if let Input::ResourceCreated { id, .. } = input {
            seen().begun.insert(*id);
            seen().inside = true;
            self.0.points.hit("inside");
            seen().inside = false;
        }
    }

    fn maintain(&self) {
        let mut seen = self.1.lock().unwrap_or_else(PoisonError::into_inner);
        seen.steps += 1;
        let begun = |id| seen.begun.contains(&ResourceId(id));
        let early = !begun(seen.steps.into());
        let wrong = seen.steps == 2 && begun(1) && (seen.inside || (seen.early && early));
        assert!(!wrong, "the step came too early");
        seen.early = early;
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for InBoth {
    fn name(&self) -> &str {
        "in both"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        Ok(Box::new(|harness| {
            Box::new(InBothCode(harness, Mutex::default()))
        }))
    }
}

/// With what a workload needs for `ugv replay`.
fn in_both() -> InputTrace {
    two_and_a_use_of(1)
}

fn two_and_a_use_of(id: u64) -> InputTrace {
    let list = ListId::new(1);
    let used = Input::FirstUse {
        id: ResourceId(id),
        queue: QUEUE,
        kind: UseKind::View,
        list,
    };
    let submitted = Input::Submitted {
        queue: QUEUE,
        submission: SubmissionId(1),
        list,
    };
    let mut inputs = two_frames();
    inputs.extend([used, submitted, Input::Maintenance]);
    trace(&inputs)
}

#[test]
fn not_with_less_is_only_said_after_a_look_at_several_frames() {
    keep_quiet();
    let rules = RuleSettings::default();
    let code = Code::new(&InBoth, "only", None, &rules, RunConfig::default()).unwrap();
    let orders = code.orders(&in_both()).unwrap();
    let plan = orders.runner.plan();
    // The step goes on while the second call is inside.
    let chooser = |choice: &Choice| {
        let inside = choice.spot.place == Place::Point("inside".into());
        usize::from(inside && choice.window == 1)
    };
    let tried = orders.run(Box::new(chooser), Log::Nothing).unwrap();
    assert_eq!(tried.cost().switches, 1);
    let what = tried.findings[0].what.clone();
    let case = shrink(&code, large(&tried, plan), &what, &Limit::new(None)).0;
    assert_eq!((case.cost, case.fewest), (Cost::default(), true));
}

#[test]
fn after_a_fix_the_other_orders_can_be_unusual_in_several_frames() {
    keep_quiet();
    let inputs = in_both();
    let mut head = Head::new(
        "only",
        None,
        Profile::None,
        1,
        0,
        1,
        true,
        RuleSettings::default(),
    );
    head.finding = "panic".to_owned();
    head.kind = "the step came too early".to_owned();
    let gone = Decision {
        thread: Some(1),
        seq: Some(0),
        place: Place::Point("gone".into()),
        nth: 1,
        choice: Chosen::Time,
    };
    let case = Case {
        inputs,
        decisions: vec![gone],
        cost: Cost::default(),
        fewest: true,
        cut_short: false,
    };
    let dir = std::env::temp_dir();
    let name = |what: &str| dir.join(format!("ugv-{}-{what}", std::process::id()));
    let (order, json) = (name("in-both.order"), name("in-both.json"));
    file::save(&order, &head, &case).unwrap();
    let request = Request {
        target: &InBoth,
        what: Asked::Repeat {
            file: order.clone(),
            config: None,
            bug: None,
        },
        points: true,
        runs: None,
        seconds: None,
        rules: None,
        save: None,
        json: Some(json.clone()),
    };
    let ended = run(&request).unwrap();
    let report = std::fs::read_to_string(&json).unwrap();
    let _ = (std::fs::remove_file(order), std::fs::remove_file(json));
    assert!(matches!(ended, Ended::Found), "{report}");
    assert!(report.contains("in-another-order"), "{report}");
}

/// Does something else in each run, like code that goes through a `HashMap`.
struct Changing {
    /// Comes to as many places, but not to the same ones. Otherwise to the same places, and does
    /// something else there.
    other_places: bool,
}

struct ChangingCode {
    harness: Harness,
    run: u64,
    other_places: bool,
}

impl Subject for ChangingCode {
    fn input(&self, _: &Input) {
        let other = self.run % 2;
        if self.other_places {
            self.harness.points.hit(["one", "other"][other as usize]);
        } else {
            self.harness.points.hit("entry");
            let examined = other;
            self.harness.outcomes.report(Outcome::StepDone { examined });
        }
    }

    fn maintain(&self) {}

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for Changing {
    fn name(&self) -> &str {
        "changing"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let runs = AtomicU64::new(0);
        let other_places = self.other_places;
        Ok(Box::new(move |harness| {
            Box::new(ChangingCode {
                harness,
                run: runs.fetch_add(1, Ordering::Relaxed),
                other_places,
            })
        }))
    }
}

#[test]
fn code_that_does_something_else_each_time_is_noticed() {
    for other_places in [true, false] {
        let rules = RuleSettings::default();
        let target = Changing { other_places };
        let code = Code::new(&target, "only", None, &rules, RunConfig::default()).unwrap();
        let orders = code.orders(&trace(&two_frames())).unwrap();
        let budget = Budget {
            runs: 1000,
            time: None,
        };
        let error = search(&orders, &budget, &Scope::default()).err();
        let error = error.unwrap_or_else(|| panic!("not noticed: {other_places}"));
        assert!(
            error.contains("something that is different each time"),
            "{error}"
        );
    }
}

/// Prepares what a list uses, submits it, and forgets nothing, but a maintenance step that comes
/// in between takes the resources for unused. It destroys those with an odd number, and clears
/// the others.
struct Careless;

#[derive(Default)]
struct Books {
    heap: Option<HeapId>,
    placed: BTreeMap<ResourceId, PlacementId>,
    lists: BTreeMap<Option<ListId>, Vec<ResourceId>>,
    in_submission: BTreeSet<ResourceId>,
    value: u64,
    cleared: u64,
}

struct CarelessCode(Harness, Mutex<Books>);

impl CarelessCode {
    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Subject for CarelessCode {
    fn input(&self, input: &Input) {
        let backend = &self.0.backend;
        match *input {
            Input::ResourceCreated { id, .. } => {
                let mut books = self.books();
                let heap = books
                    .heap
                    .unwrap_or_else(|| backend.create_heap(PoolId(0), 64 * UNIT).unwrap());
                books.heap = Some(heap);
                let offset = id.0 * UNIT;
                let placement = Placement {
                    heap,
                    offset,
                    bytes: UNIT,
                    token: 0,
                };
                let placement = backend.place(&placement).unwrap();
                books.placed.insert(id, placement);
            }
            Input::FirstUse { id, list, .. } => {
                self.books().lists.entry(list).or_default().push(id);
            }
            Input::Submitted { list, .. } => {
                let used = self.books().lists.remove(&list).unwrap_or_default();
                let accesses: Vec<Access> = {
                    let mut books = self.books();
                    books.in_submission.extend(&used);
                    let placed = used.iter().filter_map(|id| books.placed.get(id));
                    let access = |placement: &PlacementId| Access {
                        placement: *placement,
                        kind: AccessKind::WriteAll,
                    };
                    placed.map(access).collect()
                };
                let work = Work {
                    accesses: &accesses,
                    token: 0,
                };
                backend.submit(QUEUE, &work).unwrap();
                self.0.points.hit("submitted, not noted");
                let mut books = self.books();
                books.value += 1;
                backend.signal(QUEUE, books.value).unwrap();
                books.in_submission.clear();
            }
            _ => {}
        }
    }

    fn maintain(&self) {
        let mut books = self.books();
        for id in std::mem::take(&mut books.in_submission) {
            let heap = books.heap.unwrap();
            if id.0 % 2 == 0 {
                let backend = &self.0.backend;
                backend.copy_zeros(COPY, heap, id.0 * UNIT, UNIT).unwrap();
                books.cleared += 1;
                backend.signal(COPY, books.cleared).unwrap();
            } else if let Some(placement) = books.placed.remove(&id) {
                self.0.backend.unplace(placement).unwrap();
            }
        }
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {
        let backend = &self.0.backend;
        let books = std::mem::take(&mut *self.books());
        backend.wait(QUEUE, books.value).unwrap();
        backend.wait(COPY, books.cleared).unwrap();
        for placement in books.placed.into_values() {
            backend.unplace(placement).unwrap();
        }
        if let Some(heap) = books.heap {
            backend.destroy_heap(heap).unwrap();
        }
    }
}

impl Target for Careless {
    fn name(&self) -> &str {
        "careless"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        Ok(Box::new(|harness| {
            Box::new(CarelessCode(harness, Mutex::default()))
        }))
    }
}

/// Two frames. In the first one, a list with the resource 2 is submitted, and in the second one
/// a list with 1 and 3.
fn two_mistakes() -> InputTrace {
    let used = |id, list| Input::FirstUse {
        id: ResourceId(id),
        queue: QUEUE,
        kind: UseKind::View,
        list: ListId::new(list),
    };
    let submitted = |n| Input::Submitted {
        queue: QUEUE,
        submission: SubmissionId(n),
        list: ListId::new(n),
    };
    let mut trace = trace(&[
        created(1),
        created(2),
        created(3),
        used(2, 1),
        submitted(1),
        Input::Maintenance,
        used(1, 2),
        used(3, 2),
        submitted(2),
        Input::Maintenance,
    ]);
    let settings = Settings {
        queues: ["main", "copy"].map(str::to_owned).into(),
        ..Settings::clone(trace.settings())
    };
    trace = InputTrace::new(settings, trace.records().to_vec(), 0);
    trace
}

#[test]
fn a_finding_stays_the_same_one_when_it_is_made_small() {
    let rules = RuleSettings::default();
    let code = Code::new(&Careless, "only", None, &rules, RunConfig::default()).unwrap();
    let inputs = two_mistakes();
    let (verdict, plain) = code.replay(&inputs).unwrap();
    assert!(plain.is_none(), "{:?}", verdict.violations);
    // The same rule breaks in two ways.
    let kinds = ["destroyed while in use", "zeroed while in use"];
    for (kind, resources) in kinds.into_iter().zip([1, 2]) {
        let what = What::Rule(Rule::ReuseAfterFence, kind.to_owned());
        let scope = Scope {
            what: Some(what.clone()),
            ..Scope::default()
        };
        let orders = code.orders(&inputs).unwrap();
        let budget = Budget {
            runs: 1000,
            time: None,
        };
        let found = search(&orders, &budget, &scope).unwrap().found.unwrap();
        let plan = orders.runner.plan();
        let case = shrink(&code, large(&found, plan), &what, &Limit::new(None)).0;
        let one = Cost {
            switches: 1,
            ..Cost::default()
        };
        assert_eq!((case.cost, case.fewest), (one, true), "{kind}");
        // One resource, its use, its submission and a step: nothing of the other mistake.
        let names: Vec<_> = case
            .inputs
            .records()
            .iter()
            .map(|r| r.what.name())
            .collect();
        let mut wanted = vec!["resource-created", "first-use", "submitted", "maintenance"];
        if resources == 1 {
            // It is made one frame earlier, which ends with a step, too.
            wanted.insert(1, "maintenance");
        }
        assert_eq!(names, wanted, "{kind}");
        let Input::ResourceCreated { id, .. } = case.inputs.records()[0].what else {
            panic!("{names:?}");
        };
        assert_eq!(id.0 % 2, resources % 2, "{kind}");
        assert!(code.replay(&case.inputs).unwrap().1.is_none());
    }
}

/// A step that is still busy while the next frame records is a real case. The judge does not
/// count the time of an open call against the code, so correct code is not blamed.
#[test]
fn correct_code_is_not_blamed_for_calls_that_are_held_up() {
    let rules = RuleSettings::default();
    for (seed, scenario) in (1..=6).zip(Scenario::ALL.into_iter().cycle()) {
        let run = RunConfig::default();
        let config = "first-fit,grace-ms=1";
        let code = Code::new(&ReferenceTarget, config, None, &rules, run).unwrap();
        let orders = code.orders(&frames(&scenario.short(seed))).unwrap();
        let (mut held, mut overlapped) = (0, 0);
        for nth in 0..60 {
            let mut at = 0;
            // Each time that somebody can be held up into the next frame, it happens. Before
            // that, somebody else goes on at every nth place.
            let chooser = move |choice: &Choice| {
                at += 1;
                let time = choice.options.iter().position(|o| *o == Pick::Time);
                time.unwrap_or(usize::from(at % (nth + 2) == 0))
            };
            let tried = orders.run(Box::new(chooser), Log::Nothing).unwrap();
            assert!(tried.findings.is_empty(), "{:?}", tried.findings);
            held += tried.cost().held;
            overlapped += tried.ran.overlaps.len();
        }
        assert!(held > 100 && overlapped > 100, "{held} {overlapped}");
    }
}

/// With each input, it makes another mistake.
struct Clumsy;

struct ClumsyCode(Harness, AtomicU64);

impl Subject for ClumsyCode {
    fn input(&self, _: &Input) {
        if self.1.fetch_add(1, Ordering::Relaxed) == 0 {
            let _ = self.0.backend.destroy_heap(HeapId(99));
        } else {
            self.0.outcomes.report(Outcome::SlotFreed {
                resource: ResourceId(1),
                heap: HeapId(99),
                offset: 0,
                bytes: UNIT,
            });
        }
    }

    fn maintain(&self) {}

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for Clumsy {
    fn name(&self) -> &str {
        "clumsy"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        Ok(Box::new(|harness| {
            Box::new(ClumsyCode(harness, AtomicU64::new(0)))
        }))
    }
}

/// The step at which the report says HERE is the one of the mistake in its headline.
#[test]
fn the_step_that_is_marked_belongs_to_the_mistake_that_is_named() {
    let rules = RuleSettings::default();
    let code = Code::new(&Clumsy, "only", None, &rules, RunConfig::default()).unwrap();
    let orders = code.orders(&trace(&[created(1), created(2)])).unwrap();
    let run = |log| orders.run(Box::new(|_: &Choice| 0), log).unwrap();
    let mut known = BTreeMap::new();
    for finding in run(Log::Nothing).findings {
        let What::Rule(rule, kind) = finding.what else {
            panic!("{}", finding.message);
        };
        let at = run(Log::Until(rule, kind.clone())).known_at.unwrap();
        known.insert(kind, at);
    }
    let kinds: Vec<_> = known.keys().map(String::as_str).collect();
    assert_eq!(kinds, ["call refused", "freed twice"]);
    assert!(known["call refused"] < known["freed twice"], "{known:?}");
}

/// The limit ends the work, and the report says that it was not finished.
#[test]
fn making_a_finding_small_has_a_limit() {
    keep_quiet();
    let rules = RuleSettings::default();
    let code = Code::new(&InBoth, "only", None, &rules, RunConfig::default()).unwrap();
    let inputs = in_both();
    let orders = code.orders(&inputs).unwrap();
    let plan = orders.runner.plan();
    let chooser = |choice: &Choice| {
        let inside = choice.spot.place == Place::Point("inside".into());
        usize::from(inside && choice.window == 1)
    };
    let tried = orders.run(Box::new(chooser), Log::Nothing).unwrap();
    let what = tried.findings[0].what.clone();
    // The time is over at once.
    let time = || 1.0;
    let limit = Limit::new(Some(&time));
    let case = shrink(&code, large(&tried, plan), &what, &limit).0;
    assert!(case.cut_short && !case.fewest);
    assert_eq!(case.cost.switches, 1);
    assert_eq!(case.inputs.records().len(), inputs.records().len());
}

/// The frames that are named are those in which something was tried, and not those that were
/// planned.
#[test]
fn a_search_that_stops_early_names_the_frames_that_it_tried() {
    let rules = RuleSettings::default();
    let target = Steps(1, 1);
    let run = RunConfig {
        settle_ns: 0,
        ..RunConfig::default()
    };
    let code = Code::new(&target, "only", None, &rules, run).unwrap();
    // So many frames that the first batch does not come to the last ones.
    let step = Input::Maintenance;
    let inputs: Vec<Input> = (1..=100).flat_map(|id| [created(id), step]).collect();
    let orders = code.orders(&trace(&inputs)).unwrap();
    // The time is over when the first batch is.
    let asked = AtomicU64::new(0);
    let time = || match asked.fetch_add(1, Ordering::Relaxed) {
        0 => 1e-9,
        n if n < 4 => 2e-9,
        _ => 1.0,
    };
    let budget = Budget {
        runs: u64::MAX,
        time: Some(&time),
    };
    let scope = Scope::default();
    let searched = search(&orders, &budget, &scope).unwrap();
    let level = &searched.levels[0];
    // The recorded order, and in each frame of a batch the step first.
    assert_eq!((level.orders, level.complete), (65, false));
    assert_eq!(level.windows, (0..64).collect());
    let tries = super::Tries::new(&searched, &scope, orders.runner.plan());
    assert_eq!(tries.windows, Some((0..64).collect()));
    let text = tries.text();
    assert!(text.contains(", 63, 64 of 100."), "{text}");
}

/// It panics if a step comes while the second resource is made. Two more things make it do what cannot be
/// tried, so that the run ends with an error.
struct Breaks {
    /// If the second resource is made, but not the first one.
    without_the_first: bool,
    /// If it was built more often than this.
    after: u64,
    built: Arc<AtomicU64>,
}

impl Breaks {
    fn new(without_the_first: bool, after: u64) -> Self {
        Self {
            without_the_first,
            after,
            built: Arc::default(),
        }
    }
}

struct BreaksCode {
    harness: Harness,
    without_the_first: bool,
    broken: bool,
    /// The resources that were made, and whether one is being made.
    seen: Mutex<(BTreeSet<ResourceId>, bool)>,
}

impl Subject for BreaksCode {
    fn input(&self, input: &Input) {
        let seen = || self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Input::ResourceCreated { id, .. } = input {
            let first = seen().0.contains(&ResourceId(1));
            seen().0.insert(*id);
            if self.broken || self.without_the_first && *id == ResourceId(2) && !first {
                let harness = self.harness.clone();
                let other = std::thread::spawn(move || harness.backend.completed(QUEUE));
                let _ = other.join();
            }
            seen().1 = *id == ResourceId(2);
            self.harness.points.hit("inside");
            seen().1 = false;
        }
    }

    fn maintain(&self) {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(!seen.1, "the step came too early");
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for Breaks {
    fn name(&self) -> &str {
        "breaks"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let (without_the_first, after) = (self.without_the_first, self.after);
        let built = self.built.clone();
        Ok(Box::new(move |harness| {
            Box::new(BreaksCode {
                harness,
                without_the_first,
                broken: built.fetch_add(1, Ordering::SeqCst) >= after,
                seen: Mutex::default(),
            })
        }))
    }
}

/// What `ugv explore` does with this program, and the `result` of its report.
fn explored(target: &Breaks, name: &str, what: Asked, save: Option<PathBuf>) -> (Ended, String) {
    let json = std::env::temp_dir().join(format!("ugv-{}-{name}.json", std::process::id()));
    let request = Request {
        target,
        what,
        points: true,
        runs: Some(200),
        seconds: None,
        rules: None,
        save,
        json: Some(json.clone()),
    };
    let ended = run(&request).unwrap();
    let report = std::fs::read_to_string(&json).unwrap();
    let _ = std::fs::remove_file(json);
    (ended, report)
}

/// A mistake that was found is reported, whatever happens after that.
#[test]
fn an_error_after_a_finding_does_not_hide_it() {
    let saved = std::env::temp_dir().join(format!("ugv-{}-breaks.order", std::process::id()));
    let error = "on a thread that it has started itself";
    // Making it small leaves out the first resource.
    let search = Asked::Search {
        recording: Box::new(Recording::of_inputs(two_and_a_use_of(2))),
        config: "only".to_owned(),
        bug: None,
        faults: Profile::None,
        fault_seed: 1,
        order_seed: 1,
    };
    let target = Breaks::new(true, u64::MAX);
    let (ended, report) = explored(&target, "breaks", search, Some(saved.clone()));
    assert_eq!(ended, Ended::Found);
    for part in [
        "the step came too early",
        error,
        "\"cut_short\": true",
        "HELD UP",
    ] {
        assert!(report.contains(part), "`{part}` is missing: {report}");
    }
    let text = std::fs::read_to_string(&saved).unwrap();
    assert!(text.contains("\"cut_short\":true"), "{text}");
    // The saved order runs for the third time when it is shown, and then nothing works any more.
    let repeat = Asked::Repeat {
        file: saved.clone(),
        config: None,
        bug: None,
    };
    let (ended, report) = explored(&Breaks::new(false, 3), "breaks-again", repeat, None);
    let _ = std::fs::remove_file(saved);
    assert_eq!(ended, Ended::Found);
    for part in ["the step came too early", error, "\"steps\": []"] {
        assert!(report.contains(part), "`{part}` is missing: {report}");
    }
}

/// Whenever the time runs out, the report says either that there is nothing with less, or that it
/// was not made as small as possible.
#[test]
fn a_search_for_less_that_gives_up_is_no_end() {
    keep_quiet();
    let rules = RuleSettings::default();
    let target = Breaks::new(false, u64::MAX);
    let code = Code::new(&target, "only", None, &rules, RunConfig::default()).unwrap();
    let orders = code.orders(&in_both()).unwrap();
    let plan = orders.runner.plan();
    let chooser = |choice: &Choice| {
        let inside = choice.spot.place == Place::Point("inside".into());
        usize::from(inside && choice.window == 1)
    };
    let tried = orders.run(Box::new(chooser), Log::Nothing).unwrap();
    let what = tried.findings[0].what.clone();
    let mut gave_up = 0;
    for most in 0.. {
        // After so many looks at the clock, almost all of the time is over, but never all.
        let asked = AtomicU64::new(0);
        let time = || match asked.fetch_add(1, Ordering::Relaxed) {
            n if n < most => 0.0,
            _ => 0.999,
        };
        let limit = Limit::new(Some(&time));
        let (case, error) = shrink(&code, large(&tried, plan), &what, &limit);
        assert_eq!(error, None);
        assert_eq!(case.cost.switches, 1);
        assert_ne!(case.fewest, case.cut_short, "after {most}");
        gave_up += u64::from(case.cut_short);
        if asked.into_inner() <= most {
            break;
        }
    }
    assert!(gave_up > 0);
}
