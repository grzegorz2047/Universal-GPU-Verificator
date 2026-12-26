//! The scheduler of `explore` with very small programs: which calls may overlap, what is a
//! choice, and what is said if something is wrong.

#![cfg(feature = "sync-points")]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, mpsc};
use std::time::Duration;
use ugv_core::explore::{
    Choice, Cost, Did, End, Pick, Place, Plan, Ran, RunConfig, Runner, cost, frames,
};
use ugv_core::{Harness, MemoryReport, Nanos, Observed, PlacementId, Subject, Work, locks};
use ugv_trace::{
    Input, InputTrace, Kind, ListId, Memory, Outcome, PoolId, QueueId, Recorded, ResourceDesc,
    ResourceId, Settings, SubmissionId, UseKind,
};

const MS: Nanos = 1_000_000;

/// What a program does for an input. A maintenance step is one, too.
type Act = dyn Fn(&Harness, &Input) + Send + Sync;

struct Toy {
    harness: Harness,
    act: Arc<Act>,
    announces: bool,
    begins_with_a_lock: bool,
    /// Panics if it is asked for its memory.
    no_figures: bool,
}

impl Subject for Toy {
    fn input(&self, input: &Input) {
        (self.act)(&self.harness, input);
    }

    fn maintain(&self) {
        (self.act)(&self.harness, &Input::Maintenance);
    }

    fn announces_all_locks(&self) -> bool {
        self.announces
    }

    fn begins_with_a_lock(&self) -> bool {
        self.begins_with_a_lock
    }

    fn memory(&self) -> MemoryReport {
        assert!(!self.no_figures, "no figures");
        MemoryReport::default()
    }

    fn finish(&self) {}
}

struct Program {
    inputs: InputTrace,
    /// Makes the program anew for each run.
    act: Arc<dyn Fn() -> Arc<Act> + Send + Sync>,
    announces: bool,
    begins_with_a_lock: bool,
    no_figures: bool,
    config: RunConfig,
}

fn trace(records: &[(Nanos, Input)]) -> InputTrace {
    let records = (0..).zip(records).map(|(seq, (at, what))| Recorded {
        seq,
        at_ns: at * MS,
        what: *what,
    });
    let settings = Settings {
        queues: ["main", "copy"].map(str::to_owned).into(),
        ..Settings::default()
    };
    InputTrace::new(settings, records.collect(), 0)
}

/// A program that announces its locks. The records are used as they are.
fn program(
    records: &[(Nanos, Input)],
    act: impl Fn(&Harness, &Input) + Send + Sync + 'static,
) -> Program {
    let act: Arc<Act> = Arc::new(act);
    program_with(records, move || act.clone())
}

/// The same for one that has something to remember, which is new in each run.
fn program_with(
    records: &[(Nanos, Input)],
    act: impl Fn() -> Arc<Act> + Send + Sync + 'static,
) -> Program {
    Program {
        inputs: trace(records),
        act: Arc::new(act),
        announces: true,
        begins_with_a_lock: false,
        no_figures: false,
        config: RunConfig {
            settle_ns: 0,
            ..RunConfig::default()
        },
    }
}

impl Program {
    fn with<T>(&self, run: impl FnOnce(&Runner<'_>) -> T) -> Result<T, String> {
        let (act, announces) = (self.act.clone(), self.announces);
        let (begins_with_a_lock, no_figures) = (self.begins_with_a_lock, self.no_figures);
        let factory = move |harness: Harness| -> Box<dyn Subject> {
            Box::new(Toy {
                harness,
                act: act(),
                announces,
                begins_with_a_lock,
                no_figures,
            })
        };
        let plan = Arc::new(Plan::new(&self.inputs));
        Runner::new(plan, self.config.clone(), &factory).map(|runner| run(&runner))
    }

    /// All orders, whatever they cost. Finds them in another way than `ugv explore`: always
    /// the last decision that can still be another one.
    fn all(&self) -> Vec<Ran> {
        self.up_to(u32::MAX)
    }

    /// All with so many switches at most.
    fn up_to(&self, switches: u32) -> Vec<Ran> {
        let all = self.with(|runner| {
            let mut all = Vec::new();
            let mut path: Vec<usize> = Vec::new();
            loop {
                let follow = path.clone();
                let mut at = 0;
                let chooser = move |_: &Choice| {
                    at += 1;
                    follow.get(at - 1).copied().unwrap_or(0)
                };
                let ran = runner.run(Box::new(chooser), Vec::new(), true).unwrap();
                let trail = ran.trail.clone();
                all.push(ran);
                let next = (0..trail.len()).rev().find_map(|at| {
                    let choice = &trail[at];
                    let before = cost(&trail[..at]).switches;
                    let mut others = choice.taken + 1..choice.options.len();
                    let other = others.find(|o| before + choice.cost(*o).switches <= switches);
                    Some((at, other?))
                });
                let Some((open, option)) = next else {
                    return all;
                };
                path = trail[..open].iter().map(|c| c.taken).collect();
                path.push(option);
                assert!(all.len() < 200_000, "too many orders for a test");
            }
        });
        all.unwrap()
    }

    /// Which inputs overlap in at least one order, by their numbers.
    fn overlaps(&self) -> BTreeSet<(usize, usize)> {
        let all = self.all();
        let pairs = all.iter().flat_map(|ran| &ran.overlaps);
        pairs.map(|(a, b)| (*a.min(b), *a.max(b))).collect()
    }
}

/// How many orders there are for each number of switches, without moved fences.
fn by_switches(all: &[Ran]) -> Vec<usize> {
    let mut counts = Vec::new();
    for ran in all {
        let Cost {
            switches, fences, ..
        } = cost(&ran.trail);
        assert_eq!(fences, 0);
        let switches = switches as usize;
        if counts.len() <= switches {
            counts.resize(switches + 1, 0);
        }
        counts[switches] += 1;
    }
    counts
}

fn created(id: u64) -> Input {
    let id = ResourceId(id);
    let desc = ResourceDesc {
        bytes: 65_536,
        alignment: 65_536,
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

fn used(id: u64, kind: UseKind, queue: u32, list: u64) -> Input {
    Input::FirstUse {
        id: ResourceId(id),
        queue: QueueId(queue),
        kind,
        list: ListId::new(list),
    }
}

fn view(id: u64, queue: u32, list: u64) -> Input {
    used(id, UseKind::View, queue, list)
}

fn submitted(queue: u32, n: u64, list: u64) -> Input {
    Input::Submitted {
        queue: QueueId(queue),
        submission: SubmissionId(n),
        list: ListId::new(list),
    }
}

fn done(queue: u32, n: u64, delay: Nanos) -> Input {
    Input::FenceCompleted {
        queue: QueueId(queue),
        submission: SubmissionId(n),
        delay_ns: delay * MS,
    }
}

const STEP: Input = Input::Maintenance;

/// One place in each call, so that every call can be held up in the middle.
fn point(harness: &Harness, _: &Input) {
    harness.points.hit("middle");
}

// ---- What may overlap ----

/// All pairs of these inputs that overlap, if everything is due at once.
fn pairs(inputs: &[Input]) -> BTreeSet<(usize, usize)> {
    let records: Vec<_> = inputs.iter().map(|i| (1, *i)).collect();
    program(&records, point).overlaps()
}

#[test]
fn two_inputs_that_name_the_same_resource_do_not_overlap() {
    let (id, by) = (ResourceId(1), ResourceId(2));
    // Both change it, on different threads.
    let write = used(1, UseKind::Upload, 0, 1);
    assert_eq!(pairs(&[created(1), write]), [].into());
    assert_eq!(pairs(&[write, view(1, 1, 2)]), [].into());
    // As the one that takes over, too.
    let covered = Input::Covered { id, by };
    assert_eq!(pairs(&[view(2, 0, 1), covered]), [].into());
    assert_eq!(
        pairs(&[Input::Uncovered { id, by }, view(2, 0, 1)]),
        [].into()
    );
    // A barrier is a change.
    let barrier = used(1, UseKind::Barrier, 0, 1);
    assert_eq!(pairs(&[barrier, view(1, 1, 2)]), [].into());
    // Two that read it, and two that have nothing in common, may.
    assert_eq!(pairs(&[view(1, 0, 1), view(1, 1, 2)]), [(0, 1)].into());
    assert_eq!(pairs(&[created(2), view(1, 0, 1)]), [(0, 1)].into());
}

#[test]
fn a_submission_names_everything_that_its_list_uses() {
    let write = |list| used(1, UseKind::Upload, 0, list);
    // The second submission needs what the first one writes, on another queue.
    let inputs = [
        write(1),
        view(1, 1, 2),
        submitted(0, 1, 1),
        submitted(1, 1, 2),
    ];
    assert_eq!(pairs(&inputs), [].into());
    // Both only read.
    let inputs = [
        view(1, 0, 1),
        view(1, 1, 2),
        submitted(0, 1, 1),
        submitted(1, 1, 2),
    ];
    assert!(pairs(&inputs).contains(&(2, 3)));
    // A list that is thrown away names them, too, and the application waits with the end of a
    // resource for it.
    let thrown = Input::Discarded {
        queue: QueueId(0),
        list: ListId::new(1),
    };
    let released = Input::Released { id: ResourceId(1) };
    assert_eq!(pairs(&[view(1, 0, 1), thrown, released]), [].into());
    // A list that is submitted once more uses everything again.
    let inputs = [
        view(1, 0, 1),
        submitted(0, 1, 1),
        submitted(0, 2, 1),
        released,
    ];
    assert_eq!(pairs(&inputs), [].into());
}

#[test]
fn everything_in_one_command_list_stays_in_order() {
    assert_eq!(
        pairs(&[view(1, 0, 1), view(2, 0, 1), submitted(0, 1, 1)]),
        [].into()
    );
    // Without a list, it belongs to the next submission of the queue.
    let none = |id| Input::FirstUse {
        id: ResourceId(id),
        queue: QueueId(0),
        kind: UseKind::View,
        list: None,
    };
    let submission = Input::Submitted {
        queue: QueueId(0),
        submission: SubmissionId(1),
        list: None,
    };
    assert_eq!(pairs(&[none(1), none(2), submission]), [].into());
}

/// The reset would throw away what was just recorded.
#[test]
fn a_list_that_was_thrown_away_is_recorded_anew_only_after_that() {
    let thrown = Input::Discarded {
        queue: QueueId(0),
        list: ListId::new(1),
    };
    // Another list is open, so the new one can be on another thread than the old one.
    let inputs = [view(1, 0, 1), view(2, 0, 2), thrown, view(3, 0, 1)];
    let found = pairs(&inputs);
    assert!(!found.contains(&(2, 3)), "{found:?}");
    assert!(found.contains(&(1, 2)), "{found:?}");
    // Also if the recording names other threads for them.
    let records = [(1, view(1, 0, 1)), (1, thrown), (1, view(3, 0, 1))];
    let mut program = program(&records, point);
    let threads = [(0, 1), (1, 2), (2, 3)];
    program.inputs = program.inputs.clone().with_threads(threads.into());
    assert_eq!(program.overlaps(), [].into());
}

#[test]
fn submissions_to_one_queue_stay_in_order_but_their_lists_overlap() {
    let same = [
        view(1, 0, 1),
        view(2, 0, 2),
        submitted(0, 1, 1),
        submitted(0, 2, 2),
    ];
    let found = pairs(&same);
    assert!(!found.contains(&(2, 3)), "{found:?}");
    // Two lists of one queue that are open at once are recorded on two threads.
    assert!(found.contains(&(0, 1)), "{found:?}");
    let other = [
        view(1, 0, 1),
        view(2, 1, 2),
        submitted(0, 1, 1),
        submitted(1, 1, 2),
    ];
    assert!(pairs(&other).contains(&(2, 3)));
}

#[test]
fn two_steps_do_not_overlap_but_a_step_does_with_everything() {
    let (id, by) = (ResourceId(1), ResourceId(2));
    let inputs = [
        created(1),
        Input::RangeAssigned {
            id,
            start: ugv_trace::Offset::from_base(0, 0).unwrap(),
            bytes: 1,
        },
        created(2),
        Input::Covered { id, by },
        Input::Uncovered { id, by },
        Input::Pinned { id },
        Input::Unpinned { id },
        view(1, 0, 1),
        submitted(0, 1, 1),
        Input::WholeUpload {
            id,
            queue: QueueId(0),
            list: ListId::new(2),
        },
        Input::Discarded {
            queue: QueueId(0),
            list: ListId::new(2),
        },
        Input::Released { id },
    ];
    for input in inputs {
        assert_eq!(pairs(&[input, STEP]), [(0, 1)].into(), "{input:?}");
    }
    assert_eq!(pairs(&[STEP, STEP]), [].into());
}

#[test]
fn an_input_after_a_fence_waits_for_it() {
    // The step holds the submission up as long as it can. The application still sees the fence.
    let records = [
        (1, view(1, 0, 1)),
        (1, submitted(0, 1, 1)),
        (1, done(0, 1, 0)),
        (1, created(2)),
    ];
    let program = program(&records, |harness, input| match input {
        Input::Submitted { queue, .. } => {
            harness.points.hit("before");
            let work = Work {
                accesses: &[],
                token: 0,
            };
            harness.backend.submit(*queue, &work).unwrap();
            harness.backend.signal(*queue, 1).unwrap();
            harness.points.hit("after");
        }
        Input::ResourceCreated { .. } => {
            assert_eq!(harness.backend.completed(QueueId(0)), Ok(1));
        }
        _ => {}
    });
    let all = program.all();
    assert!(!all.is_empty());
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    assert_eq!(program.overlaps(), [].into());
}

#[test]
fn a_recording_can_name_its_threads() {
    let records = [(1, created(1)), (1, created(2)), (1, view(3, 0, 1))];
    let mut program = program(&records, point);
    // Without them, the first two are on one thread.
    assert_eq!(program.overlaps(), [(0, 2), (1, 2)].into());
    let threads = [(0, 7), (1, 9), (2, 9)];
    program.inputs = program.inputs.clone().with_threads(threads.into());
    assert_eq!(program.overlaps(), [(0, 1), (0, 2)].into());
    // A part of the workload keeps them.
    let plan = Plan::new(&program.inputs);
    assert_eq!(plan.with_threads().threads(), program.inputs.threads());
}

// ---- What is a choice ----

/// Orders of two threads with `a` and `b` steps between which they can be held up, by the number
/// of switches. One of the changes from one to the other is no switch, but the end of a thread.
/// So with k switches there are k + 2 pieces that take turns. The first thread has one half of
/// them, rounded up, and n steps make m pieces in C(n - 1, m - 1) ways.
fn by_hand(a: usize, b: usize) -> Vec<usize> {
    fn choose(n: usize, k: usize) -> usize {
        (0..k).fold(1, |all, i| if k > n { 0 } else { all * (n - i) / (i + 1) })
    }
    let mut counts = Vec::new();
    for pieces in 2..=2 * a.max(b) + 1 {
        let (more, less) = (pieces.div_ceil(2), pieces / 2);
        let begins = |a: usize, b: usize| choose(a - 1, more - 1) * choose(b - 1, less - 1);
        counts.push(begins(a, b) + begins(b, a));
    }
    while counts.last() == Some(&0) {
        counts.pop();
    }
    counts
}

#[test]
fn the_number_of_orders_is_the_one_worked_out_by_hand() {
    assert_eq!(by_hand(3, 3), [2, 4, 8, 4, 2]);
    for (a, b) in [(1, 1), (1, 4), (3, 3), (4, 3)] {
        let act = move |harness: &Harness, input: &Input| {
            let steps = if *input == STEP { b } else { a };
            (1..steps).for_each(|_| harness.points.hit("place"));
        };
        let all = program(&[(1, created(1)), (1, STEP)], act).all();
        assert_eq!(by_switches(&all), by_hand(a, b), "{a} and {b}");
        // The recorded order is the first one.
        assert_eq!(cost(&all[0].trail), Cost::default());
        // No order comes twice: each is another sequence of what the threads do.
        let sequence =
            |ran: &Ran| -> Vec<Option<usize>> { ran.trail.iter().map(|c| Some(c.taken)).collect() };
        let different: BTreeSet<_> = all.iter().map(sequence).collect();
        assert_eq!(different.len(), all.len());
    }
}

#[test]
fn a_place_where_nobody_else_can_go_on_is_no_choice() {
    // Both do everything under one lock. So only who is first can be chosen.
    let lock = Arc::new(Mutex::new(()));
    let both = lock.clone();
    let act = move |harness: &Harness, _: &Input| {
        let _held = locks::hold("all", &*both, || both.lock().unwrap());
        harness.points.hit("place");
        harness.points.hit("place");
    };
    // Each call has one place more than its beginning: before it takes the lock. None under it.
    let mut begins = program(&[(1, created(1)), (1, STEP)], act);
    begins.begins_with_a_lock = true;
    let all = begins.all();
    assert_eq!(by_switches(&all), by_hand(2, 2));
    // What was left out is counted.
    assert!(all.iter().any(|ran| ran.left_out > 0));
    // If it takes the lock twice, there are two.
    let act = move |harness: &Harness, _: &Input| {
        for _ in 0..2 {
            let _held = locks::hold("all", &*lock, || lock.lock().unwrap());
            harness.points.hit("place");
        }
    };
    let act: Arc<Act> = Arc::new(act);
    begins.act = Arc::new(move || act.clone());
    assert_eq!(by_switches(&begins.all()), by_hand(3, 3));
}

/// The next call of a thread is something that it can go on with. So another thread that is
/// chosen before it is a switch. If the thread has no further call, it is none.
#[test]
fn between_two_calls_of_one_thread_there_is_a_place_for_a_switch() {
    let act = |_: &Harness, _: &Input| {};
    // The application makes the calls a and b, and the other thread one step, s. Without a switch:
    // a b s and s a b. With one: a s b.
    let two = [(1, created(1)), (1, created(2)), (1, STEP)];
    assert_eq!(by_switches(&program(&two, act).all()), [2, 1]);
    // With a place in the middle of each call, that is four pieces and two: a1 a2 b1 b2 s1 s2.
    // The four can be cut in 3 ways into two parts and in 3 ways into three.
    // Without a switch: 2 orders. With one, two parts around s1 s2 or s1 and s2 around all four:
    // 3 + 1. With two: two parts and s1, s2 in turns, from either side: 3 + 3. With three: three
    // parts with s1 and s2 between them: 3. In all 6! / (4! 2!) = 15.
    assert_eq!(by_switches(&program(&two, point).all()), [2, 4, 6, 3]);
}

/// The step says that it is busy, and an input that sees it goes away without its work. It looks
/// before it takes any lock.
#[test]
fn a_call_can_look_at_something_before_its_first_lock() {
    let lock = Arc::new(Mutex::new(()));
    let busy = Arc::new(AtomicUsize::new(0));
    let went_away = Arc::new(AtomicUsize::new(0));
    let away = went_away.clone();
    let act = move |harness: &Harness, input: &Input| {
        if *input == STEP {
            let _held = locks::hold("books", &*lock, || lock.lock().unwrap());
            busy.store(1, Ordering::Relaxed);
            harness.points.hit("in the middle");
            busy.store(0, Ordering::Relaxed);
        } else if busy.load(Ordering::Relaxed) == 1 {
            away.fetch_add(1, Ordering::Relaxed);
        } else {
            drop(locks::hold("books", &*lock, || lock.lock().unwrap()));
        }
    };
    let mut program = program(&[(1, created(1)), (1, STEP)], act);
    let all = program.all();
    assert_eq!(went_away.load(Ordering::Relaxed), 1);
    assert!(all.iter().all(|ran| ran.left_out == 0));
    // This code must not say that it begins with a lock. Then the order is left out, and that is
    // counted.
    program.begins_with_a_lock = true;
    went_away.store(0, Ordering::Relaxed);
    let all = program.all();
    assert_eq!(went_away.load(Ordering::Relaxed), 0);
    assert!(all.iter().any(|ran| ran.left_out > 0));
}

#[test]
fn code_that_does_not_begin_with_the_lock_that_it_says_is_noticed() {
    let (one, other) = (Arc::new(Mutex::new(())), Arc::new(Mutex::new(())));
    let act = move || -> Arc<Act> {
        let (one, other) = (one.clone(), other.clone());
        let steps = AtomicUsize::new(0);
        Arc::new(move |_: &Harness, input: &Input| {
            if *input == STEP {
                steps.store(1, Ordering::Relaxed);
            } else if steps.load(Ordering::Relaxed) == 0 {
                drop(locks::hold("one", &*one, || one.lock().unwrap()));
            } else {
                drop(locks::hold("other", &*other, || other.lock().unwrap()));
            }
        })
    };
    let mut program = program_with(&[(1, created(1)), (1, STEP)], act);
    program.begins_with_a_lock = true;
    // The step goes first.
    let run = |runner: &Runner<'_>| runner.run(Box::new(|_: &Choice| 1), Vec::new(), false);
    let error = program.with(run).unwrap().unwrap_err();
    assert!(error.contains("sequence 0 began with `one`"), "{error}");
}

#[test]
fn without_announced_locks_only_points_and_calls_are_places() {
    let act = |harness: &Harness, _: &Input| {
        let _ = harness.backend.free_memory(PoolId(0));
        let _ = harness.backend.completed(QueueId(0));
    };
    let mut program = program(&[(1, created(1)), (1, STEP)], act);
    // Before each of the two calls, one can be held up.
    assert_eq!(by_switches(&program.all()), by_hand(3, 3));
    program.announces = false;
    assert_eq!(by_switches(&program.all()), by_hand(1, 1));
    program.announces = true;
    program.config.points = false;
    program.act = Arc::new(|| Arc::new(point));
    assert_eq!(by_switches(&program.all()), by_hand(1, 1));
}

#[test]
fn two_that_share_a_lock_overlap_and_a_writer_waits() {
    let lock = Arc::new(std::sync::RwLock::new(()));
    let act = move |harness: &Harness, input: &Input| {
        if matches!(input, Input::ResourceCreated { .. }) {
            let _held = locks::hold("w", &*lock, || lock.write().unwrap());
            harness.points.hit("place");
        } else {
            let _held = locks::share("w", &*lock, || lock.read().unwrap());
            harness.points.hit("place");
        }
    };
    let inside = Arc::new(act);
    let shared = inside.clone();
    let readers = program(&[(1, view(1, 0, 1)), (1, STEP)], move |h, i| shared(h, i));
    let place = |ran: &Ran| {
        // Another one is chosen while the first one is at the place under the lock.
        let point = Place::Point("place".into());
        ran.trail.iter().any(|c| c.spot.place == point)
    };
    assert!(readers.all().iter().any(place));
    let mut writer = program(&[(1, created(1)), (1, STEP)], move |h, i| inside(h, i));
    writer.begins_with_a_lock = true;
    assert!(!writer.all().iter().any(place));
}

#[test]
fn an_attempt_never_waits_and_can_fail() {
    let lock = Arc::new(Mutex::new(()));
    let results = Arc::new(Mutex::new(BTreeSet::new()));
    let seen = results.clone();
    let act = move |harness: &Harness, input: &Input| {
        if *input == STEP {
            let held = locks::try_hold("l", &*lock, || lock.try_lock().ok());
            seen.lock().unwrap().insert(held.is_some());
            if held.is_some() {
                harness.points.hit("has it");
            }
        } else {
            let _held = locks::hold("l", &*lock, || lock.lock().unwrap());
            harness.points.hit("in the middle");
        }
    };
    let mut program = program(&[(1, created(1)), (1, STEP)], act);
    program.begins_with_a_lock = true;
    let all = program.all();
    assert_eq!(*results.lock().unwrap(), [false, true].into());
    // While the attempt was successful, the other one cannot be chosen.
    let point = Place::Point("has it".into());
    assert!(all.iter().all(|r| r.end == End::Finished));
    assert!(
        !all.iter()
            .any(|r| r.trail.iter().any(|c| c.spot.place == point))
    );
    let tried = |ran: &Ran, taken| {
        let mut steps = ran.steps.iter();
        steps.any(|s| matches!(&s.what, Did::Tried(name, t) if &**name == "l" && *t == taken))
    };
    assert!(all.iter().any(|r| tried(r, true)) && all.iter().any(|r| tried(r, false)));
}

// ---- The GPU and the clock ----

#[test]
fn a_queue_that_is_found_further_is_one_moved_fence() {
    // Three signals, and the recording says that they pass only at 50 ms.
    let mut records: Vec<_> = (1..=3).map(|n| (1, submitted(0, n, n))).collect();
    records.push((1, STEP));
    records.extend((1..=3).map(|n| (50, done(0, n, 49))));
    records.push((50, STEP));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all_seen = seen.clone();
    let program = program(&records, move |harness, input| {
        let queue = QueueId(0);
        if let Input::Submitted { submission, .. } = input {
            harness
                .backend
                .submit(
                    queue,
                    &Work {
                        accesses: &[],
                        token: 0,
                    },
                )
                .unwrap();
            harness.backend.signal(queue, submission.0).unwrap();
        } else {
            let value = harness.backend.completed(queue).unwrap();
            all_seen.lock().unwrap().push(value);
        }
    });
    let after = |options: &[usize]| {
        let taken = options.to_vec();
        let mut nth = 0;
        let chooser = move |choice: &Choice| {
            if choice.spot.place == Place::Fence(QueueId(0)) {
                nth += 1;
                return taken.get(nth - 1).copied().unwrap_or(0);
            }
            0
        };
        seen.lock().unwrap().clear();
        let run = |runner: &Runner<'_>| {
            seen.lock().unwrap().clear();
            runner.run(Box::new(chooser), Vec::new(), false).unwrap()
        };
        let ran = program.with(run).unwrap();
        (seen.lock().unwrap().clone(), cost(&ran.trail))
    };
    let fences = |fences| Cost {
        fences,
        ..Cost::default()
    };
    // At the latest at the recorded time.
    assert_eq!(after(&[0]), (vec![0, 3], fences(0)));
    // Each position, and always one decision.
    assert_eq!(after(&[1]), (vec![1, 3], fences(1)));
    assert_eq!(after(&[2]), (vec![2, 3], fences(1)));
    assert_eq!(after(&[3]), (vec![3, 3], fences(1)));
}

#[test]
fn whoever_waits_for_a_fence_is_not_chosen_until_it_has_passed() {
    let records = [
        (1, submitted(0, 1, 1)),
        (1, created(1)),
        (1, STEP),
        (20, STEP),
        (31, done(0, 1, 30)),
        (40, created(2)),
    ];
    let times = Arc::new(Mutex::new(Vec::new()));
    let seen = times.clone();
    let program = program(&records, move |harness, input| {
        let queue = QueueId(0);
        match input {
            Input::Submitted { .. } => {
                harness
                    .backend
                    .submit(
                        queue,
                        &Work {
                            accesses: &[],
                            token: 0,
                        },
                    )
                    .unwrap();
                harness.backend.signal(queue, 1).unwrap();
                harness.backend.wait(queue, 1).unwrap();
                seen.lock()
                    .unwrap()
                    .push(("waited", harness.clock.now() / MS));
            }
            Input::Maintenance => {
                seen.lock()
                    .unwrap()
                    .push(("step", harness.clock.now() / MS));
            }
            _ => {}
        }
    });
    let run = |runner: &Runner<'_>| {
        times.lock().unwrap().clear();
        runner
            .run(Box::new(|_: &Choice| 0), Vec::new(), false)
            .unwrap()
    };
    assert_eq!(program.with(run).unwrap().end, End::Finished);
    // The clock does not move past the step at 20 ms.
    let wanted = [("step", 1), ("step", 20), ("waited", 31)];
    assert_eq!(*times.lock().unwrap(), wanted);
}

#[test]
fn a_call_can_be_held_up_into_the_next_frame_but_not_further() {
    let records = [
        (1, STEP),
        (10, created(1)),
        (10, STEP),
        (20, created(2)),
        (20, STEP),
    ];
    let program = program(&records, point);
    let all = program.all();
    let mut furthest = 0;
    for ran in &all {
        // Time that passes while the first step is open.
        let mut open = false;
        for step in &ran.steps {
            match &step.what {
                Did::Event(Observed::Begin(_)) if step.task == Some(0) => open = true,
                Did::Event(Observed::End(_)) if step.task == Some(0) => open = false,
                Did::Time(at) if open => furthest = furthest.max(at / MS),
                _ => {}
            }
        }
        let cost = cost(&ran.trail);
        let held = ran.trail.iter().filter(|c| c.pick() == Pick::Time).count();
        assert_eq!(cost.held as usize, held);
        assert!(cost.held <= cost.switches, "it is one switch: {cost:?}");
    }
    assert_eq!(furthest, 10);
    // The next step waits for it.
    let overlaps = program.overlaps();
    assert!(
        overlaps.contains(&(0, 1)) && !overlaps.contains(&(0, 2)),
        "{overlaps:?}"
    );
}

#[test]
fn a_prepared_workload_has_one_time_for_each_frame() {
    let records = [
        (1, created(1)),
        (2, view(1, 0, 1)),
        (3, STEP),
        (11, created(2)),
        (12, STEP),
    ];
    let prepared = frames(&trace(&records));
    let times: Vec<Nanos> = prepared.records().iter().map(|r| r.at_ns / MS).collect();
    assert_eq!(times, [1, 1, 1, 11, 11]);
}

// ---- If something is wrong ----

#[test]
fn reports_that_no_lock_keeps_in_order_are_counted() {
    let lock = Arc::new(Mutex::new(()));
    let run = |under_a_lock: bool| {
        let lock = lock.clone();
        let act = move |harness: &Harness, input: &Input| {
            let held = under_a_lock.then(|| locks::hold("l", &*lock, || lock.lock().unwrap()));
            harness.points.hit("a place");
            if let Input::ResourceCreated { id, .. } = input {
                let resource = *id;
                harness.outcomes.report(Outcome::ResourceEnded { resource });
                let _ = harness.backend.unplace(PlacementId(1));
            }
            drop(held);
        };
        let all = program(&[(1, created(1)), (1, STEP)], act).all();
        let names = all.iter().flat_map(|ran| ran.unlocked.keys());
        names.copied().collect::<BTreeSet<_>>()
    };
    assert_eq!(run(false), ["resource-ended", "unplace"].into());
    assert_eq!(run(true), [].into());
}

#[test]
fn threads_that_wait_for_each_other_are_a_finding() {
    let act = || -> Arc<Act> {
        let pair = (Mutex::new(()), Mutex::new(()));
        Arc::new(move |_: &Harness, input: &Input| {
            let first = || locks::hold("a", &pair.0, || pair.0.lock().unwrap());
            let second = || locks::hold("b", &pair.1, || pair.1.lock().unwrap());
            if *input == STEP {
                let _a = first();
                let _b = second();
            } else {
                let _b = second();
                let _a = first();
            }
        })
    };
    let all = program_with(&[(1, created(1)), (1, STEP)], act).all();
    let stuck: Vec<&Ran> = all.iter().filter(|r| r.end != End::Finished).collect();
    let switches = stuck.iter().map(|ran| cost(&ran.trail).switches);
    assert_eq!(switches.min(), Some(1));
    assert!(stuck.len() < all.len());
    for ran in stuck {
        let End::Deadlock(blocked) = &ran.end else {
            panic!("{:?}", ran.end);
        };
        let mut who: Vec<(String, Option<String>)> = Vec::new();
        for b in blocked {
            assert_eq!(b.holds.len(), 1);
            who.push((
                b.holds[0].to_string(),
                b.wants.as_ref().map(ToString::to_string),
            ));
        }
        who.sort();
        let wanted = [("a", "b"), ("b", "a")];
        assert_eq!(who, wanted.map(|(h, w)| (h.to_owned(), Some(w.to_owned()))));
    }
}

#[test]
fn a_thread_that_the_code_starts_itself_ends_the_run_with_a_message() {
    let act = |harness: &Harness, _: &Input| {
        let harness = harness.clone();
        std::thread::spawn(move || harness.points.hit("elsewhere"));
        // Comes back only when the run has ended.
        std::thread::park_timeout(Duration::from_secs(5));
    };
    let program = program(&[(1, created(1))], act);
    let error = program.with(|_| ()).unwrap_err();
    assert!(
        error.contains("a thread that it has started itself"),
        "{error}"
    );
}

#[test]
fn a_lock_that_was_forgotten_ends_in_a_message_and_not_in_a_guess() {
    let (told, forgotten) = (Arc::new(Mutex::new(())), Arc::new(Mutex::new(())));
    let act = move |harness: &Harness, _: &Input| {
        let _held = locks::hold("told", &*told, || told.lock().unwrap());
        drop(_held);
        let _other = forgotten.lock().unwrap_or_else(PoisonError::into_inner);
        harness.points.hit("in the middle");
    };
    let mut program = program(&[(1, created(1)), (1, STEP)], act);
    program.config.patience = Duration::from_millis(300);
    let mut switched = false;
    let chooser = move |choice: &Choice| {
        let middle = choice.spot.place == Place::Point("in the middle".into());
        usize::from(middle && !std::mem::replace(&mut switched, true))
    };
    let run = |runner: &Runner<'_>| runner.run(Box::new(chooser), Vec::new(), false);
    let error = program.with(run).unwrap().unwrap_err();
    for part in [
        "maintenance did not come to another place",
        "a lock that was not announced",
        "application: in the call for sequence 0, last seen at `point in the middle`",
        "holds no lock",
    ] {
        assert!(error.contains(part), "`{part}` is missing in: {error}");
    }
}

#[test]
fn a_panic_is_a_finding() {
    let act = || -> Arc<Act> {
        let calls = AtomicUsize::new(0);
        Arc::new(move |harness: &Harness, input: &Input| {
            if *input == STEP {
                assert_ne!(
                    calls.load(Ordering::Relaxed),
                    1,
                    "in the middle of something"
                );
            } else {
                calls.store(1, Ordering::Relaxed);
                harness.points.hit("place");
                calls.store(0, Ordering::Relaxed);
            }
        })
    };
    let all = program_with(&[(1, created(1)), (1, STEP)], act).all();
    let panicked = |r: &&Ran| matches!(&r.end, End::Panicked { task: Some(1), message, .. } if message.contains("in the middle"));
    assert_eq!(all.iter().filter(panicked).count(), 1);
}

/// Runs this on another thread, and fails if it takes too long.
fn in_time<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    let (tell, hear) = mpsc::channel();
    std::thread::spawn(move || tell.send(run()));
    let result = hear.recv_timeout(Duration::from_secs(30));
    result.expect("it stands still or has failed")
}

/// Something that calls the backend when it goes away, like a guard.
struct GivesBack(Harness, u64);

impl Drop for GivesBack {
    fn drop(&mut self) {
        let _ = self.0.backend.signal(QueueId(0), self.1);
    }
}

#[test]
fn after_a_panic_the_code_can_have_a_destructor_that_calls_the_backend() {
    let ends = in_time(|| {
        let act = || -> Arc<Act> {
            let kept = Mutex::new(None);
            Arc::new(move |harness: &Harness, input: &Input| {
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                kept.get_or_insert_with(|| GivesBack(harness.clone(), 1));
                assert_ne!(*input, STEP, "the step panics");
            })
        };
        let all = program_with(&[(1, created(1)), (1, STEP)], act).all();
        all.into_iter().map(|ran| ran.end).collect::<Vec<_>>()
    });
    assert!(!ends.is_empty());
    let panicked = |end: &End| matches!(end, End::Panicked { task: Some(1), .. });
    assert!(ends.iter().all(panicked), "{ends:?}");
}

thread_local! {
    static AFTER: std::cell::RefCell<Option<After>> = const { std::cell::RefCell::new(None) };
}

/// Belongs to a thread. When that ends, it takes the lock and calls the backend.
struct After(Harness, Arc<Mutex<()>>, Arc<AtomicUsize>);

impl Drop for After {
    fn drop(&mut self) {
        self.2.fetch_add(1, Ordering::SeqCst);
        let held = locks::hold("l", &*self.1, || {
            self.1.lock().unwrap_or_else(PoisonError::into_inner)
        });
        let _ = self.0.backend.signal(QueueId(0), 1);
        drop(held);
    }
}

/// On Windows, a thread that ends has a lock of the system, and without that, no thread of the next
/// order could begin. So nothing of a thread may end after a panic in it.
#[test]
fn a_thread_that_panicked_does_not_end() {
    let ended = Arc::new(AtomicUsize::new(0));
    let count = ended.clone();
    let ends = in_time(move || {
        let lock = Arc::new(Mutex::new(()));
        let act = move |harness: &Harness, input: &Input| {
            let take = || lock.lock().unwrap_or_else(PoisonError::into_inner);
            let _held = locks::hold("l", &*lock, take);
            if *input == STEP {
                let after = After(harness.clone(), lock.clone(), count.clone());
                AFTER.with(|own| *own.borrow_mut() = Some(after));
                panic!("the step panics");
            }
        };
        let all = program(&[(1, created(1)), (1, STEP)], act).all();
        all.into_iter().map(|ran| ran.end).collect::<Vec<_>>()
    });
    let panicked = |end: &End| matches!(end, End::Panicked { task: Some(1), .. });
    assert!(ends.len() > 1 && ends.iter().all(panicked), "{ends:?}");
    assert_eq!(ended.load(Ordering::SeqCst), 0);
}

thread_local! {
    /// What this thread has kept for itself.
    static OWN: std::cell::RefCell<Vec<Cached>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A slot that belongs to one thread until that ends. To give it back takes the lock and a while.
struct Cached {
    harness: Harness,
    books: Arc<Mutex<()>>,
    busy: Arc<AtomicUsize>,
}

impl Drop for Cached {
    #[allow(
        clippy::disallowed_methods,
        reason = "gives another thread time to be there, too"
    )]
    fn drop(&mut self) {
        let _held = locks::hold("books", &*self.books, || self.books.lock().unwrap());
        assert_eq!(self.busy.fetch_add(1, Ordering::SeqCst), 0);
        std::thread::sleep(Duration::from_millis(3));
        self.busy.fetch_sub(1, Ordering::SeqCst);
        let _ = self.harness.backend.signal(QueueId(0), 1);
    }
}

/// Two threads that ran at once would find that out here, and the order would depend on chance.
#[test]
fn what_a_thread_does_while_it_ends_has_its_turn_too() {
    let together = Arc::new(AtomicUsize::new(0));
    let seen = together.clone();
    let all = in_time(move || {
        let (books, busy) = (Arc::new(Mutex::new(())), Arc::new(AtomicUsize::new(0)));
        let act = move |harness: &Harness, _: &Input| {
            let _held = locks::hold("books", &*books, || books.lock().unwrap());
            seen.fetch_add(busy.load(Ordering::SeqCst), Ordering::SeqCst);
            let cached = Cached {
                harness: harness.clone(),
                books: books.clone(),
                busy: busy.clone(),
            };
            OWN.with(|own| own.borrow_mut().push(cached));
        };
        program(&[(1, created(1)), (1, STEP)], act).all()
    });
    assert_eq!(together.load(Ordering::SeqCst), 0);
    // Nobody else is chosen while a thread ends, although it takes the lock and signals. So each
    // thread has two pieces: until it wants the lock, and the rest.
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    assert_eq!(by_switches(&all), by_hand(2, 2));
    let signals = |ran: &Ran| {
        let mut steps = ran.steps.iter();
        steps.any(|s| s.thread.is_some() && matches!(&s.what, Did::Event(Observed::Op(_))))
    };
    assert!(all.iter().all(signals));
}

thread_local! {
    static LEAVING: std::cell::RefCell<Option<Leaving>> = const { std::cell::RefCell::new(None) };
}

/// Needs a lock while its thread ends.
struct Leaving {
    lock: Arc<Mutex<()>>,
    ending: Arc<AtomicUsize>,
    /// How many others were there already, and whether somebody had the lock.
    seen: Arc<Mutex<Vec<(usize, bool)>>>,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        let others = self.ending.fetch_add(1, Ordering::SeqCst);
        let has_to_wait = self.lock.try_lock().is_err();
        self.seen.lock().unwrap().push((others, has_to_wait));
        drop(locks::hold("l", &*self.lock, || self.lock.lock().unwrap()));
        self.ending.fetch_sub(1, Ordering::SeqCst);
    }
}

/// On Windows, a thread cannot end while another one is in the middle of that. So whoever has the
/// lock gives it back, but does not leave before the one that waits for it.
#[test]
fn a_thread_that_ends_can_wait_for_a_lock_but_not_for_the_end_of_another_one() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all_seen = seen.clone();
    let all = in_time(move || {
        let (lock, ending) = (Arc::new(Mutex::new(())), Arc::new(AtomicUsize::new(0)));
        let act = move |harness: &Harness, input: &Input| {
            let leaving = Leaving {
                lock: lock.clone(),
                ending: ending.clone(),
                seen: seen.clone(),
            };
            LEAVING.with(|own| *own.borrow_mut() = Some(leaving));
            if *input != STEP {
                let _held = locks::hold("l", &*lock, || lock.lock().unwrap());
                harness.points.hit("has it");
            }
        };
        program(&[(1, created(1)), (1, STEP), (1, view(2, 0, 1))], act).up_to(3)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    let seen = all_seen.lock().unwrap();
    assert!(seen.iter().any(|(_, has_to_wait)| *has_to_wait));
    assert!(seen.iter().all(|(others, _)| *others == 0));
}

/// The one that holds the lock has several places under it. So the attempts fail until it goes on.
#[test]
fn code_that_tries_a_lock_until_it_gets_it_lets_others_go_on() {
    let all = in_time(|| {
        let lock = Arc::new(Mutex::new(()));
        let act = move |harness: &Harness, input: &Input| {
            if *input == STEP {
                let _held = locks::hold("l", &*lock, || lock.lock().unwrap());
                harness.points.hit("one");
                harness.points.hit("two");
            } else {
                while locks::try_hold("l", &*lock, || lock.try_lock().ok()).is_none() {}
            }
        };
        let program = program(&[(1, created(1)), (1, STEP)], act);
        // Always the last option that is no switch.
        let free = |choice: &Choice| {
            let mut options = (0..choice.options.len()).rev();
            let free = options.find(|o| choice.cost(*o) == Cost::default());
            free.unwrap_or(0)
        };
        let run = |runner: &Runner<'_>| {
            let one = |chooser: Box<dyn ugv_core::explore::Chooser>| {
                runner.run(chooser, Vec::new(), true).unwrap()
            };
            let switch = |at: &'static str| {
                let mut done = false;
                move |choice: &Choice| {
                    let here = choice.spot.place == Place::Point(at.into());
                    usize::from(here && !std::mem::replace(&mut done, true))
                }
            };
            // The step first, and the input goes on while it has the lock.
            let mut first = true;
            let mut one_point = switch("one");
            let held = move |choice: &Choice| {
                if std::mem::take(&mut first) {
                    return 1;
                }
                one_point(choice)
            };
            // Trying again at once is a switch, too.
            let mut first = true;
            let mut one_point = switch("one");
            let mut tries = 0;
            let again = move |choice: &Choice| {
                if std::mem::take(&mut first) {
                    return 1;
                }
                if let [thread] = choice.again[..]
                    && tries < 2
                {
                    tries += 1;
                    let mut options = choice.options.iter();
                    return options.position(|o| *o == Pick::Go(thread)).unwrap();
                }
                one_point(choice)
            };
            [
                one(Box::new(free)),
                one(Box::new(held)),
                one(Box::new(again)),
            ]
        };
        program.with(run).unwrap()
    });
    let missed = |ran: &Ran| {
        let failed = |s: &&ugv_core::explore::Step| matches!(s.what, Did::Tried(_, false));
        ran.steps.iter().filter(failed).count()
    };
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    let costs = all.each_ref().map(|ran| cost(&ran.trail).switches);
    assert_eq!((costs, all.each_ref().map(missed)), ([0, 1, 3], [0, 1, 3]));
}

/// Neither of the two that fail costs less than the other. Otherwise they could take turns for ever.
#[test]
fn two_threads_that_try_the_same_lock_again_and_again_have_an_end() {
    let all = in_time(|| {
        let lock = Arc::new(Mutex::new(()));
        let act = move |harness: &Harness, input: &Input| {
            if *input == STEP {
                let _held = locks::hold("l", &*lock, || lock.lock().unwrap());
                harness.points.hit("has it");
            } else {
                while locks::try_hold("l", &*lock, || lock.try_lock().ok()).is_none() {}
            }
        };
        let records = [(1, STEP), (1, created(1)), (1, view(2, 0, 1))];
        program(&records, act).up_to(1)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    let missed = |ran: &Ran| {
        let failed = |s: &&ugv_core::explore::Step| matches!(s.what, Did::Tried(_, false));
        ran.steps.iter().filter(failed).count()
    };
    // The switch while the step has the lock. Then each of the two fails once before it goes on.
    assert_eq!(all.iter().map(missed).max(), Some(2));
}

/// The usual way to take two locks in any order without a deadlock: to let go of the first one if the
/// second one is taken.
#[test]
fn whoever_gives_a_lock_back_lets_the_one_go_first_that_tries_to_get_it() {
    let all = in_time(|| {
        let all = Arc::new([(); 2].map(Mutex::new));
        let act = move |harness: &Harness, input: &Input| {
            let (first, second) = if *input == STEP { (1, 0) } else { (0, 1) };
            let name = |i: usize| ["a", "b"][i];
            loop {
                let _one = locks::hold(name(first), &all[first], || all[first].lock().unwrap());
                let try_lock = || all[second].try_lock().ok();
                if locks::try_hold(name(second), &all[second], try_lock).is_some() {
                    harness.points.hit("has both");
                    return;
                }
            }
        };
        program(&[(1, created(1)), (1, STEP)], act).up_to(2)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    let failed = |ran: &Ran| {
        let mut steps = ran.steps.iter();
        steps.any(|s| matches!(s.what, Did::Tried(_, false)))
    };
    assert!(all.iter().any(failed));
}

/// The same, but the others take both locks in the other order without an attempt. Then they do not
/// try again: they wait. `givers` of the threads give the first lock back if they do not get the
/// second one.
fn some_give_way_to_one_that_waits(givers: u64) {
    let all = in_time(move || {
        let locks = Arc::new([(); 2].map(Mutex::new));
        let act = move |harness: &Harness, input: &Input| {
            let take = |i: usize| {
                let name = ["a", "b"][i];
                locks::hold(name, &locks[i], || locks[i].lock().unwrap())
            };
            if *input == STEP {
                let _b = take(1);
                let _a = take(0);
                harness.points.hit("has both");
                return;
            }
            loop {
                let _a = take(0);
                let try_lock = || locks[1].try_lock().ok();
                if locks::try_hold("b", &locks[1], try_lock).is_some() {
                    return;
                }
            }
        };
        let mut records = vec![(1, created(1)), (1, STEP)];
        records.extend((1..givers).map(|n| (1, view(n + 1, n as u32 - 1, n))));
        program(&records, act).up_to(2)
    });
    let ends: Vec<_> = all.iter().filter(|ran| ran.end != End::Finished).collect();
    assert!(ends.is_empty(), "{:?}", ends[0].end);
    let failed = |ran: &&Ran| {
        let mut steps = ran.steps.iter();
        steps.any(|s| matches!(s.what, Did::Tried(_, false)))
    };
    assert!(all.iter().filter(failed).count() > 1);
}

#[test]
fn whoever_gives_a_lock_back_also_lets_the_one_go_first_that_waits_for_it() {
    some_give_way_to_one_that_waits(1);
}

/// Two that give way must not let only each other go first.
#[test]
fn two_that_give_a_lock_back_both_let_the_third_one_go_first() {
    some_give_way_to_one_that_waits(2);
}

/// The attempt of a fourth one that fails must not make the two forget whom they let go first.
#[test]
fn an_attempt_that_fails_does_not_change_who_goes_first() {
    let all = in_time(|| {
        let locks = Arc::new([(); 2].map(Mutex::new));
        let act = move |harness: &Harness, input: &Input| {
            let name = |i: usize| ["a", "b"][i];
            let take = |i: usize| locks::hold(name(i), &locks[i], || locks[i].lock().unwrap());
            let attempt = |i: usize| {
                let try_lock = || locks[i].try_lock().ok();
                locks::try_hold(name(i), &locks[i], try_lock)
            };
            match input {
                Input::Maintenance => {
                    let _b = take(1);
                    let _a = take(0);
                    harness.points.hit("has both");
                }
                Input::FirstUse {
                    queue: QueueId(1), ..
                } => while attempt(0).is_none() {},
                _ => loop {
                    let _a = take(0);
                    if attempt(1).is_some() {
                        return;
                    }
                },
            }
        };
        let views = [(1, view(2, 0, 1)), (1, view(3, 1, 2))];
        program(&[&[(1, created(1)), (1, STEP)], &views[..]].concat(), act).up_to(2)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
}

/// One gives a lock back that others share and that somebody else tries to take alone. That one cannot
/// have it yet, and whoever shares it waits for what the first one has. So the first one has to go on.
#[test]
fn whoever_gives_a_shared_lock_back_is_not_kept_waiting_for_ever() {
    let all = in_time(|| {
        let (l, m) = (Arc::new(RwLock::new(())), Arc::new(Mutex::new(())));
        let act = move |_: &Harness, input: &Input| {
            let share = || locks::share("l", &*l, || l.read().unwrap());
            match input {
                Input::Maintenance => {
                    let _m = locks::hold("m", &*m, || m.lock().unwrap());
                    drop(share());
                    drop(share());
                }
                Input::ResourceCreated { .. } => {
                    while locks::try_hold("l", &*l, || l.try_write().ok()).is_none() {}
                }
                _ => {
                    let _l = share();
                    while locks::try_hold("m", &*m, || m.try_lock().ok()).is_none() {}
                }
            }
        };
        let records = [(1, view(2, 0, 1)), (1, created(1)), (1, STEP)];
        program(&records, act).up_to(2)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    assert!(all.iter().filter(|ran| misses(ran) > 1).count() > 1);
}

/// Several share a lock and give way to one that wants to have it alone. It can only go on when none
/// of them has the lock, so they must not take turns.
#[test]
fn some_that_share_a_lock_let_the_one_go_first_that_wants_it_alone() {
    let all = in_time(|| {
        let (l, m) = (Arc::new(RwLock::new(())), Arc::new(Mutex::new(())));
        let act = move |_: &Harness, input: &Input| {
            if *input == STEP {
                let _m = locks::hold("m", &*m, || m.lock().unwrap());
                let _l = locks::hold("l", &*l, || l.write().unwrap());
                return;
            }
            loop {
                let _l = locks::share("l", &*l, || l.read().unwrap());
                if locks::try_hold("m", &*m, || m.try_lock().ok()).is_some() {
                    return;
                }
            }
        };
        let others = (1..3).map(|n| (1, view(n + 1, n as u32 - 1, n)));
        let records: Vec<_> = [(1, created(1)), (1, STEP)]
            .into_iter()
            .chain(others)
            .collect();
        program(&records, act).up_to(1)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    assert!(all.iter().filter(|ran| misses(ran) > 1).count() > 1);
}

/// How often an attempt to take a lock failed.
fn misses(ran: &Ran) -> usize {
    let failed = |s: &&ugv_core::explore::Step| matches!(s.what, Did::Tried(_, false));
    ran.steps.iter().filter(failed).count()
}

thread_local! {
    static BACK_AND_FORTH: std::cell::RefCell<Option<BackAndForth>> =
        const { std::cell::RefCell::new(None) };
}

/// Needs two locks while its thread ends, and gives the first one back if it does not get the second.
struct BackAndForth(Arc<[Mutex<()>; 2]>);

impl Drop for BackAndForth {
    fn drop(&mut self) {
        let [a, b] = &*self.0;
        loop {
            let _a = locks::hold("a", a, || a.lock().unwrap());
            if locks::try_hold("b", b, || b.try_lock().ok()).is_some() {
                return;
            }
        }
    }
}

/// Nobody else is chosen while a thread ends, but here, it can only end if another one goes on.
#[test]
fn a_thread_that_ends_lets_the_one_go_first_that_waits_for_its_lock() {
    let all = in_time(|| {
        let both = Arc::new([(); 2].map(Mutex::new));
        let act = move |_: &Harness, input: &Input| {
            if *input == STEP {
                let [a, b] = &*both;
                let _b = locks::hold("b", b, || b.lock().unwrap());
                let _a = locks::hold("a", a, || a.lock().unwrap());
            } else {
                let own = BackAndForth(both.clone());
                BACK_AND_FORTH.with(|all| *all.borrow_mut() = Some(own));
            }
        };
        program(&[(1, created(1)), (1, STEP)], act).up_to(2)
    });
    assert!(all.iter().all(|ran| ran.end == End::Finished));
    assert!(all.iter().any(|ran| misses(ran) > 0));
}

/// The books are looked at after the last call of a frame, and that can be on a thread that the
/// harness has only for the end of another one.
#[test]
fn a_panic_after_the_last_call_of_a_thread_is_a_finding() {
    let ends = in_time(|| {
        let mut program = program(&[(1, created(1)), (20, STEP)], |_, _| {});
        program.no_figures = true;
        program
            .up_to(0)
            .into_iter()
            .map(|ran| ran.end)
            .collect::<Vec<_>>()
    });
    let panicked =
        |end: &End| matches!(end, End::Panicked { message, .. } if message.contains("no figures"));
    assert!(!ends.is_empty() && ends.iter().all(panicked), "{ends:?}");
}

/// What a step submits itself takes a while, also if everything that the recording knows is over.
#[test]
fn work_of_the_step_itself_can_still_be_running() {
    let records = [
        (1, submitted(0, 1, 1)),
        (1, STEP),
        (11, done(0, 1, 10)),
        (30, created(1)),
        (30, STEP),
        (36, STEP),
        (50, created(2)),
        (50, STEP),
    ];
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all_seen = seen.clone();
    let steps = AtomicUsize::new(0);
    let submit = |harness: &Harness, value| {
        let work = Work {
            accesses: &[],
            token: 0,
        };
        harness.backend.submit(QueueId(0), &work).unwrap();
        harness.backend.signal(QueueId(0), value).unwrap();
    };
    let program = program(&records, move |harness, input| match input {
        Input::Submitted { .. } => submit(harness, 1),
        Input::Maintenance => {
            let nth = steps.fetch_add(1, Ordering::Relaxed) % 4;
            if nth == 1 {
                submit(harness, 2);
            }
            let value = harness.backend.completed(QueueId(0)).unwrap();
            all_seen.lock().unwrap().push(value);
        }
        _ => {}
    });
    let run = |runner: &Runner<'_>| {
        seen.lock().unwrap().clear();
        runner
            .run(Box::new(|_: &Choice| 0), Vec::new(), false)
            .unwrap()
    };
    let ran = program.with(run).unwrap();
    // At 30 ms, it has just been submitted, and it takes 10 ms, as the recorded one did. So it still
    // runs at 36 ms, and at 50 ms it is over.
    assert_eq!(*seen.lock().unwrap(), [0, 1, 1, 2]);
    // That it is over at once can still be chosen.
    let fence = |c: &&Choice| c.spot.place == Place::Fence(QueueId(0));
    assert_eq!(ran.trail.iter().filter(fence).count(), 3);
}

#[test]
fn whoever_only_waits_behind_a_deadlock_is_no_part_of_it() {
    let act = || -> Arc<Act> {
        let all = [(); 3].map(Mutex::new);
        Arc::new(move |_: &Harness, input: &Input| {
            let take =
                |i: usize| locks::hold(["a", "b", "c"][i], &all[i], || all[i].lock().unwrap());
            match input {
                Input::Maintenance => {
                    let _a = take(0);
                    let _b = take(1);
                }
                Input::ResourceCreated { .. } => {
                    let _b = take(1);
                    let _a = take(0);
                }
                // Has something, and wants what the others have. Nobody wants what it has.
                _ => {
                    let _c = take(2);
                    let _a = take(0);
                }
            }
        })
    };
    let all = program_with(&[(1, created(1)), (1, view(2, 0, 1)), (1, STEP)], act).all();
    let stuck = all.iter().filter_map(|ran| match &ran.end {
        End::Deadlock(blocked) => Some((ran.places, blocked)),
        _ => None,
    });
    let stuck: Vec<_> = stuck.collect();
    assert!(!stuck.is_empty());
    for (_, blocked) in stuck {
        let holds: BTreeSet<&str> = blocked.iter().map(|b| &*b.holds[0]).collect();
        assert_eq!(holds, ["a", "b"].into());
    }
}

#[test]
fn a_thread_that_the_code_starts_itself_and_that_reads_the_clock_is_noticed() {
    let act = |harness: &Harness, _: &Input| {
        let harness = harness.clone();
        std::thread::spawn(move || harness.clock.now());
        // Comes back only when the run has ended.
        std::thread::park_timeout(Duration::from_secs(5));
    };
    let error = program(&[(1, created(1))], act).with(|_| ()).unwrap_err();
    assert!(error.contains("called the clock on a thread"), "{error}");
}

#[test]
fn every_thread_has_a_number_of_its_own() {
    let records = [
        (1, created(1)),
        (2, view(1, 0, 1)),
        (3, view(1, 0, 2)),
        (4, created(2)),
        (5, STEP),
    ];
    for named in [1, 7, 65_531, 65_534, u16::MAX] {
        let threads = [(3, named)];
        let plan = Plan::new(&trace(&records).with_threads(threads.into()));
        let numbers: BTreeSet<u16> = plan.numbers().iter().copied().collect();
        assert_eq!(
            numbers.len(),
            plan.threads().count(),
            "{:?}",
            plan.numbers()
        );
        assert!(
            numbers.contains(&named) && numbers.len() >= 3,
            "{numbers:?}"
        );
    }
}
