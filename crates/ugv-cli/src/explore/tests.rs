//! The search with small programs whose orders can be counted by hand.

use super::search::{Budget, Scope, Searched, search};
use super::shrink::shrink;
use super::trial::{Code, What, decisions};
use crate::{ReferenceTarget, RuleSettings, Target};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use ugv_core::explore::{Choice, Cost, Pick, RunConfig, frames};
use ugv_core::{
    Access, AccessKind, Factory, Harness, MemoryReport, Placement, PlacementId, Subject, Work,
};
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;
use ugv_trace::{
    HeapId, Input, InputTrace, Kind, ListId, Memory, Outcome, PoolId, QueueId, Recorded,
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
        let decided = decisions(&found.ran.trail, plan);
        let case = shrink(&code, &plan.with_threads(), decided, &what).unwrap();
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
            let tried = orders.run(Box::new(chooser), false).unwrap();
            assert!(tried.findings.is_empty(), "{:?}", tried.findings);
            held += tried.cost().held;
            overlapped += tried.ran.overlaps.len();
        }
        assert!(held > 100 && overlapped > 100, "{held} {overlapped}");
    }
}
