//! Runs in real time: code that fails, and fences that pass at a bad moment.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::sleep;
use std::time::Duration;
use ugv_cli::{Checker, LiveRun, ReferenceTarget, RuleSettings, Target, Watched};
use ugv_core::live::{LiveConfig, run_and_watch};
use ugv_core::{Event, Factory, Harness, MemoryReport, Observer, Subject, Work};
use ugv_judge::{Rule, Status};
use ugv_trace::synth::{Scenario, Streaming, streaming};
use ugv_trace::{
    HeapId, Input, InputTrace, Kind, Memory, Outcome, PoolId, QueueId, Recorded, ResourceDesc,
    ResourceId, Settings, SubmissionId, UseKind,
};

/// The function of the subject that panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Create,
    Input,
    Maintain,
    Finish,
}

impl In {
    fn reached(self, here: Self) {
        if self == here {
            panic!("the books are wrong in {here:?}");
        }
    }
}

impl Subject for In {
    fn input(&self, _: &Input) {
        self.reached(Self::Input);
    }
    fn maintain(&self) {
        self.reached(Self::Maintain);
    }
    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }
    fn finish(&self) {
        self.reached(Self::Finish);
    }
}

struct Panics(In);

impl Target for Panics {
    fn name(&self) -> &str {
        "panics"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let place = self.0;
        Ok(Box::new(move |_: Harness| {
            place.reached(In::Create);
            Box::new(place)
        }))
    }
}

#[test]
fn a_panic_in_a_live_run_is_an_error_with_its_message() {
    let script = streaming(Streaming {
        duration_ms: 100,
        ..Streaming::quick(1)
    });
    let rules = RuleSettings::default();
    for place in [In::Create, In::Input, In::Maintain, In::Finish] {
        let target = Panics(place);
        let checker = Checker::new(&target, "default", None, &rules).unwrap();
        let error = LiveRun::of_script(&checker, &script).unwrap_err();
        let expected = format!("the code under test panicked: the books are wrong in {place:?}");
        assert_eq!(error.to_string(), expected);
    }
}

const MS: u64 = 1_000_000;

thread_local! {
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
}

/// What a maintenance step keeps for its thread. It is given back when the thread ends, and that takes
/// a while.
struct Kept(Arc<AtomicBool>);

impl Drop for Kept {
    #[allow(
        clippy::disallowed_methods,
        reason = "gives the harness time to go on too early"
    )]
    fn drop(&mut self) {
        sleep(Duration::from_millis(100));
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct Keeps {
    given_back: Arc<AtomicBool>,
}

impl Subject for Keeps {
    fn input(&self, _: &Input) {}
    fn maintain(&self) {
        KEPT.with(|kept| {
            let mut kept = kept.borrow_mut();
            kept.get_or_insert_with(|| Kept(self.given_back.clone()));
        });
    }
    fn memory(&self) -> MemoryReport {
        // The harness asks for the last time after all of its threads.
        assert!(self.given_back.load(Ordering::SeqCst), "asked too early");
        MemoryReport::default()
    }
    fn finish(&self) {
        assert!(self.given_back.load(Ordering::SeqCst), "ended too early");
    }
}

#[test]
fn what_the_maintenance_thread_keeps_is_given_back_before_the_run_ends() {
    let config = LiveConfig {
        settle_ns: Some(0),
        ..LiveConfig::default()
    };
    let script = Scenario::Sharing.short(1);
    run_and_watch(
        &script,
        config,
        &|_: Harness| Box::new(Keeps::default()),
        vec![Arc::new(Nobody)],
    )
    .unwrap();
}

/// Sees nothing. There has to be somebody, or the harness does not ask for the memory.
struct Nobody;

impl Observer for Nobody {
    fn observe(&self, _: &Event) {}
}

/// It clears memory with a copy of its own for each use, and "frees" the resource in the
/// first step that sees the end of that copy. No submission of the application tells a
/// recording when this work was over.
struct Clears {
    harness: Harness,
    heap: HeapId,
    records: bool,
    /// Each resource whose copy may still run. The fence value after it is its number.
    running: Mutex<VecDeque<ResourceId>>,
}

impl Clears {
    fn record(&self, input: &Input) {
        if self.records {
            self.harness.inputs.record(input);
        }
    }
}

impl Subject for Clears {
    fn input(&self, input: &Input) {
        let mut running = self.running.lock().unwrap();
        self.record(input);
        if let Input::FirstUse { id, .. } = *input {
            let backend = &self.harness.backend;
            // Takes 7 ms, so it ends 2 ms after the next step has begun.
            backend
                .copy_zeros(QueueId(0), self.heap, 0, 111 << 20)
                .unwrap();
            backend.signal(QueueId(0), id.0).unwrap();
            running.push_back(id);
        }
    }

    fn maintain(&self) {
        let mut running = self.running.lock().unwrap();
        self.record(&Input::Maintenance);
        // Busy with something else, which the clock of a replay does not know. The fence passes
        // now.
        #[allow(clippy::disallowed_methods)]
        sleep(Duration::from_millis(4));
        let reached = self.harness.backend.completed(QueueId(0)).unwrap();
        while running.front().is_some_and(|id| id.0 <= reached) {
            let resource = running.pop_front().unwrap();
            self.harness
                .outcomes
                .report(Outcome::ResourceEnded { resource });
        }
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}

    fn records_inputs(&self) -> bool {
        self.records
    }
}

struct ClearsTarget {
    records: bool,
}

impl Target for ClearsTarget {
    fn name(&self) -> &str {
        "clears"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let records = self.records;
        Ok(Box::new(move |harness: Harness| {
            let heap = harness.backend.create_heap(PoolId(0), 128 << 20).unwrap();
            Box::new(Clears {
                harness,
                heap,
                records,
                running: Mutex::default(),
            })
        }))
    }
}

/// A step begins every 10 ms. A resource is made and used in the middle between two of them. The
/// only submission comes at the end.
fn one_use_between_two_steps() -> InputTrace {
    let mut records = Vec::new();
    let mut add = |at_ns, what| {
        let seq = records.len() as u64;
        records.push(Recorded { seq, at_ns, what });
    };
    let (queue, list) = (QueueId(0), None);
    for n in 1..40 {
        let (id, at_ns) = (ResourceId(n), n * 10 * MS + 5 * MS);
        let desc = small_buffer();
        add(at_ns, Input::ResourceCreated { id, desc });
        let kind = UseKind::View;
        add(
            at_ns,
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            },
        );
    }
    let submission = SubmissionId(1);
    add(
        405 * MS,
        Input::Submitted {
            queue,
            submission,
            list,
        },
    );
    InputTrace::new(Settings::default(), records, 0)
}

/// A replay begins a step at its recorded time. So the live step must not see a fence that
/// passed after this time, also if the code looks later.
#[test]
fn a_fence_that_passes_before_the_first_look_of_a_step_is_not_seen_by_the_step() {
    let rules = RuleSettings::default();
    for records in [true, false] {
        let target = ClearsTarget { records };
        let checker = Checker::new(&target, "default", None, &rules).unwrap();
        let run = LiveRun::of_script(&checker, &one_use_between_two_steps()).unwrap();
        let compared = run.compare(&checker, 0).unwrap();
        assert!(compared.decisions > 20, "{compared:?}");
        assert_eq!(
            [compared.same_decisions, compared.replayed_decisions],
            [compared.decisions; 2],
            "records its inputs: {records}{}",
            compared.text()
        );
    }
}

/// Whoever reads a difference has to see which fences each run had seen.
#[test]
fn a_difference_shows_the_fences_around_it() {
    let rules = RuleSettings::default();
    let target = ClearsTarget { records: true };
    let checker = Checker::new(&target, "default", None, &rules).unwrap();
    let mut run = LiveRun::of_script(&checker, &one_use_between_two_steps()).unwrap();
    // Without one of the uses, the replay leaves a resource out.
    let inputs = &run.recording.inputs;
    let mut records = inputs.records().to_vec();
    let is_use = |i: &usize| matches!(records[*i].what, Input::FirstUse { .. });
    let middle = (0..records.len()).filter(is_use).nth(20).unwrap();
    records.remove(middle);
    run.recording.inputs = InputTrace::new(inputs.settings().clone(), records, 0);
    let compared = run.compare(&checker, 0).unwrap();
    let difference = compared.difference.expect("a use is missing");
    for fences in [&difference.live_fences, &difference.replayed_fences] {
        // Two that were seen before it, and the next one.
        assert_eq!(fences.len(), 3, "{difference}");
        assert!(
            fences.iter().all(|f| f.contains("FenceReached")),
            "{difference}"
        );
        assert!(fences[2].starts_with('+'), "{difference}");
    }
    assert!(
        difference
            .to_string()
            .contains("the fences around it in the live run")
    );
}

/// The last value signalled on each queue, and what waits for a fence: resource, queue, value.
#[derive(Default)]
struct Books {
    signaled: [u64; 2],
    /// Submissions to queue 0.
    submitted: u64,
    waiting: Vec<(ResourceId, QueueId, u64)>,
}

/// Each submission waits for all that is signalled on the other queue, and gives its lock back
/// between the submission and its signal. In real time, each one to queue 1 comes exactly there
/// in the one to queue 0.
struct Overlaps {
    harness: Harness,
    replayed: Arc<AtomicBool>,
    books: Mutex<Books>,
    changed: Condvar,
}

impl Subject for Overlaps {
    fn input(&self, input: &Input) {
        let live = !self.replayed.load(Ordering::SeqCst);
        let mut books = self.books.lock().unwrap();
        if live
            && matches!(
                input,
                Input::Submitted {
                    queue: QueueId(1),
                    ..
                }
            )
        {
            let first = |b: &mut Books| b.submitted <= b.signaled[1];
            books = self.changed.wait_while(books, first).unwrap();
        }
        self.harness.inputs.record(input);
        let Input::Submitted {
            queue, submission, ..
        } = *input
        else {
            return;
        };
        let backend = &self.harness.backend;
        let (own, other) = (queue.0 as usize, QueueId(1 - queue.0));
        backend
            .queue_wait(queue, other, books.signaled[1 - own])
            .unwrap();
        backend.submit(queue, &Work::default()).unwrap();
        if live && own == 0 {
            books.submitted += 1;
            self.changed.notify_all();
            let other = |b: &mut Books| b.signaled[1] < b.submitted;
            books = self.changed.wait_while(books, other).unwrap();
        }
        books.signaled[own] += 1;
        let value = books.signaled[own];
        backend.signal(queue, value).unwrap();
        books.waiting.push((ResourceId(submission.0), queue, value));
        self.changed.notify_all();
    }

    fn maintain(&self) {
        let mut books = self.books.lock().unwrap();
        self.harness.inputs.record(&Input::Maintenance);
        let reached = [0, 1].map(|q| self.harness.backend.completed(QueueId(q)).unwrap());
        books.waiting.retain(|&(resource, queue, value)| {
            let waits = value > reached[queue.0 as usize];
            if !waits {
                self.harness
                    .outcomes
                    .report(Outcome::ResourceEnded { resource });
            }
            waits
        });
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}

    fn records_inputs(&self) -> bool {
        true
    }
}

struct OverlapsTarget(Arc<AtomicBool>);

impl Target for OverlapsTarget {
    fn name(&self) -> &str {
        "overlaps"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let replayed = self.0.clone();
        Ok(Box::new(move |harness: Harness| {
            Box::new(Overlaps {
                harness,
                replayed: replayed.clone(),
                books: Mutex::default(),
                changed: Condvar::new(),
            })
        }))
    }
}

/// The limit that `docs/CALIBRATION.md` names: the replay makes one call after the other, so in
/// it the second submission waits for the first, and its fence comes later.
#[test]
fn a_replay_does_not_repeat_submissions_that_overlap() {
    let replayed = Arc::new(AtomicBool::new(false));
    let target = OverlapsTarget(replayed.clone());
    let rules = RuleSettings::default();
    let checker = Checker::new(&target, "default", None, &rules).unwrap();
    let run = LiveRun::of_script(&checker, &two_submissions_at_a_time()).unwrap();
    replayed.store(true, Ordering::SeqCst);
    let compared = run.compare(&checker, 0).unwrap();
    let least = compared.decisions.min(compared.replayed_decisions);
    assert!(compared.same_decisions < least, "{}", compared.text());
    let text = compared.text();
    assert!(
        text.contains("the fences around it in the live run"),
        "{text}"
    );
}

/// Every 30 ms, a submission to queue 0 that takes 15 ms, and then one to queue 1 that takes 1 ms.
fn two_submissions_at_a_time() -> InputTrace {
    let list = None;
    let id = ResourceId(1);
    let mut all = vec![
        (
            0,
            Input::ResourceCreated {
                id,
                desc: small_buffer(),
            },
        ),
        (
            0,
            Input::FirstUse {
                id,
                queue: QueueId(0),
                kind: UseKind::View,
                list,
            },
        ),
    ];
    for n in 0..5 {
        for (queue, length) in [(QueueId(0), 15), (QueueId(1), 1)] {
            let submission = SubmissionId(2 * n + u64::from(queue.0) + 1);
            let at = (30 * n + 5) * MS + u64::from(queue.0) * MS;
            all.push((
                at,
                Input::Submitted {
                    queue,
                    submission,
                    list,
                },
            ));
            let delay_ns = length * MS;
            all.push((
                at + delay_ns,
                Input::FenceCompleted {
                    queue,
                    submission,
                    delay_ns,
                },
            ));
        }
    }
    all.sort_by_key(|(at, _)| *at);
    let records = (0..)
        .zip(all)
        .map(|(seq, (at_ns, what))| Recorded { seq, at_ns, what });
    InputTrace::new(Settings::default(), records.collect(), 0)
}

fn small_buffer() -> ResourceDesc {
    ResourceDesc {
        bytes: 1 << 16,
        alignment: 1 << 16,
        kind: Kind::Buffer,
        memory: Memory::Placed,
        pool: PoolId(0),
        width: 0,
        height: 0,
        depth: 0,
        mips: 0,
        format: 0,
    }
}

/// A run of a short workload with several queues. Maintenance goes on for so long after it.
fn watched(bug: Option<&str>, seed: u64, settle_ms: u64) -> Watched {
    let rules = RuleSettings::default();
    let config = "first-fit,grace-ms=1";
    let checker = Checker::new(&ReferenceTarget, config, bug, &rules).unwrap();
    let script = Scenario::Sharing.short(seed);
    checker.live(&script, settle_ms * 1_000_000).unwrap()
}

/// A recording does not say what waits for what, nor what a queue reads. Whoever watches the run
/// itself sees it.
#[test]
fn whoever_watches_a_run_sees_what_a_recording_does_not_contain() {
    for (bug, rule) in [
        ("reuse-without-zeroing", Rule::CleanBeforeRead),
        ("clear-not-announced", Rule::CleanBeforeRead),
        ("write-ignores-reads", Rule::ReuseAfterFence),
    ] {
        let shows = |seed: &u64| {
            let all = watched(Some(bug), *seed, 0).verdict.violations;
            all.iter().any(|v| v.rule == rule)
        };
        let found = (1..=12).find(shows);
        assert!(found.is_some(), "{bug}");
    }
}

/// The inputs of several threads overlap, and correct code is not blamed for that. After the limit
/// of rule 3, everything has to be freed, so that rule is checked, too.
#[test]
fn correct_code_breaks_nothing_in_real_time() {
    let run = |seed: u64| move || (seed, watched(None, seed, 2_500));
    let runs: Vec<_> = (1..=16).map(|seed| std::thread::spawn(run(seed))).collect();
    let mut checked = [0; 4];
    for run in runs {
        let (seed, Watched { verdict, panic }) = run.join().unwrap();
        assert_eq!(panic, None, "seed {seed}");
        assert_eq!(verdict.violations, [], "seed {seed}");
        for (nth, (_, status)) in verdict.rules.iter().take(4).enumerate() {
            checked[nth] += u32::from(matches!(status, Status::Passed { .. }));
        }
    }
    assert!(checked.iter().all(|n| *n > 8), "{checked:?}");
}
