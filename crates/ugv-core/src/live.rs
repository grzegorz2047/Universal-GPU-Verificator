//! Runs a workload with real threads in real time and records it.
//!
//! This is the counterpart of [`replay`](crate::replay): what it records can be
//! replayed, and the two runs compared. The GPU is still the fake one. Nothing
//! else in this crate reads the wall clock.
#![allow(clippy::disallowed_methods)] // see above

use crate::replay::{Delays, delays, refusals};
use crate::{
    BackendError, BackendOp, Call, Clock, Event, Factory, FakeBackend, FaultPlan, Harness,
    InputLog, Journal, Nanos, Observed, Observer, Stage, Subject, SyncPoints,
};
use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use ugv_trace::{
    Content, DEFAULT_MEMORY_BYTES, Input, InputTrace, ListId, Outcome, QueueId, Recorder,
    ResourceId, Settings, Snapshot, SubmissionId, UseKind,
};

/// What a live run did, besides the recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveSummary {
    /// The measured duration.
    pub duration_ns: Nanos,
    /// The code under test recorded its inputs itself, so their order is the one in
    /// which it handled them.
    pub records_inputs: bool,
    /// The sequence number with which the shutdown began. The application did nothing any
    /// more, and the last maintenance step was over.
    pub shutdown_seq: u64,
    /// Every fence that was reached. A recording only has those that end a submission of the
    /// application. The sequence number is the one of the record that came next.
    pub fences: Vec<Event>,
}

/// The time since this clock was made.
#[derive(Debug)]
pub struct SystemClock(Instant);

impl SystemClock {
    /// A clock that shows 0 now.
    #[allow(clippy::new_without_default)] // a default that depends on the time surprises
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Nanos {
        self.0.elapsed().as_nanos() as Nanos
    }

    fn sleep_until(&self, deadline: Nanos) {
        let left = deadline.saturating_sub(self.now());
        if left > 0 {
            thread::sleep(Duration::from_nanos(left));
        }
    }
}

/// Settings of a live run.
#[derive(Clone, Copy, Debug)]
pub struct LiveConfig {
    /// Time between maintenance steps.
    pub step_ns: Nanos,
    /// Time between memory snapshots.
    pub snapshot_ns: Nanos,
    /// Maintenance goes on until all queues are empty, and so much longer. If it is not given, it
    /// ends with the last input. Then a slot can be left that had to be freed in time.
    pub settle_ns: Option<Nanos>,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            step_ns: 10_000_000,
            snapshot_ns: 2_000_000_000,
            settle_ns: None,
        }
    }
}

/// The settings for a recording of a live run of `script`.
pub fn settings(script: &InputTrace) -> Settings {
    Settings {
        producer: concat!("ugv live run ", env!("CARGO_PKG_VERSION")).to_owned(),
        contains: Some(Content::ALL.map(|c| c.name().to_owned()).into()),
        ..Settings::clone(script.settings())
    }
}

/// Copies what the run produces into the recording. It works inside the journal,
/// so the end of a submission is recorded before the code can learn of it.
struct Tap<W: Write + Send + 'static> {
    recorder: Arc<Recorder<W>>,
    /// The application's submissions of each queue.
    queues: Vec<Mutex<Submissions>>,
    /// When the last maintenance step began, as recorded.
    last_step: AtomicU64,
    /// What the code under test recorded itself.
    logged: Count,
    /// Held while the code records an input, and while a snapshot is recorded.
    logging: Mutex<()>,
    fences: Mutex<Vec<Event>>,
}

#[derive(Default)]
struct Count {
    inputs: AtomicU64,
    steps: AtomicU64,
}

impl Count {
    fn add(&self, input: &Input) {
        let step = *input == Input::Maintenance;
        let count = if step { &self.steps } else { &self.inputs };
        count.fetch_add(1, Ordering::SeqCst);
    }

    fn get(&self) -> (u64, u64) {
        let load = |count: &AtomicU64| count.load(Ordering::SeqCst);
        (load(&self.inputs), load(&self.steps))
    }
}

/// The code under test did not use its [`InputLog`] as it says in
/// [`Subject::records_inputs`], so the recording is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrongInputLog {
    /// What `records_inputs` returned.
    announced: bool,
    /// Inputs and maintenance steps that the code recorded.
    logged: (u64, u64),
    /// Inputs and maintenance steps that it was called with.
    handed: (u64, u64),
}

impl fmt::Display for WrongInputLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ((inputs, steps), (all_inputs, all_steps)) = (self.logged, self.handed);
        if self.announced {
            write!(
                f,
                "the code under test says that it records its inputs, but it recorded {inputs} \
                 of {all_inputs} inputs, {steps} of {all_steps} maintenance steps"
            )
        } else {
            write!(
                f,
                "the code under test recorded {inputs} inputs and {steps} maintenance steps, \
                 but its `records_inputs` returns false, so they are recorded twice"
            )
        }
    }
}

impl std::error::Error for WrongInputLog {}

#[derive(Default)]
struct Submissions {
    /// Being handed to the code under test.
    current: Option<(SubmissionId, Nanos)>,
    /// Not finished: position, name and time of submission.
    running: VecDeque<(u64, SubmissionId, Nanos)>,
}

impl<W: Write + Send + 'static> Tap<W> {
    /// Records what the application does, or that a maintenance step begins.
    fn record(&self, now: Nanos, input: &Input) {
        self.recorder.input(now, input);
        if let Input::Submitted {
            queue, submission, ..
        } = *input
        {
            self.submissions(queue).current = Some((submission, now));
        }
        if *input == Input::Maintenance {
            self.last_step.store(now, Ordering::SeqCst);
        }
    }

    fn logging(&self) -> MutexGuard<'_, ()> {
        self.logging.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submissions(&self, queue: QueueId) -> MutexGuard<'_, Submissions> {
        let queue = &self.queues[queue.0 as usize];
        queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<W: Write + Send + 'static> Observer for Tap<W> {
    fn observe(&self, event: &Event) {
        match event.what {
            Observed::Outcome(outcome) => self.recorder.outcome(event.at_ns, &outcome),
            Observed::Op(BackendOp::Failed {
                call: Call::CreateHeap,
                error: BackendError::OutOfMemory,
                pool: Some(pool),
                bytes: requested_bytes,
                ..
            }) => {
                let refused = Input::OutOfMemory {
                    pool,
                    requested_bytes,
                };
                self.recorder.input(event.at_ns, &refused);
            }
            Observed::Op(BackendOp::Submitted { queue, point, .. }) => {
                let mut list = self.submissions(queue);
                if let Some((submission, since)) = list.current.take() {
                    list.running.push_back((point, submission, since));
                }
            }
            Observed::Op(BackendOp::FenceReached {
                queue,
                point,
                at_ns,
                ..
            }) => {
                let mut fences = self.fences.lock().unwrap_or_else(PoisonError::into_inner);
                fences.push(Event {
                    seq: self.recorder.next_seq(),
                    ..event.clone()
                });
                drop(fences);
                let mut list = self.submissions(queue);
                while list.running.front().is_some_and(|(p, ..)| *p <= point) {
                    let Some((_, submission, since)) = list.running.pop_front() else {
                        break;
                    };
                    let completed = Input::FenceCompleted {
                        queue,
                        submission,
                        delay_ns: at_ns.saturating_sub(since),
                    };
                    self.recorder.input(at_ns, &completed);
                }
            }
            _ => {}
        }
    }
}

/// An input of the script, and how far the other threads must have come first.
struct Task {
    at_ns: Nanos,
    input: Input,
    /// Thread and position in the script.
    after: Vec<(usize, u64)>,
    position: u64,
}

/// Whether an input changes the resource that it names, or only reads it.
fn changes(input: &Input) -> bool {
    !matches!(
        input,
        Input::FirstUse {
            kind: UseKind::View | UseKind::Copy,
            ..
        }
    )
}

/// Splits the script: thread 0 for the application, one thread for each further
/// queue. What happens to one resource keeps its order across threads.
///
/// A submission waits for no other thread, unless `submissions_wait`. Then it waits for whoever
/// used the same resources before, unless both only read them. An application that hands over a
/// read before the write that it needs makes a mistake of its own, and a judge would blame the
/// code under test for it.
fn split(script: &InputTrace, queues: u32, submissions_wait: bool) -> Vec<Vec<Task>> {
    let mut threads: Vec<Vec<Task>> = (0..queues.max(1)).map(|_| Vec::new()).collect();
    // For each resource and thread, the last thing that happens to it there. A use counts
    // as done when the submission that contains it is.
    let mut last: BTreeMap<ResourceId, BTreeMap<usize, u64>> = BTreeMap::new();
    // The same, without what only reads it.
    let mut changed = last.clone();
    // What each command list uses, and whether it was submitted.
    type List = (Vec<(ResourceId, bool)>, bool);
    let mut lists: BTreeMap<(QueueId, Option<ListId>), List> = BTreeMap::new();
    for (position, r) in (0u64..).zip(script.records()) {
        let (queue, ids) = match r.what {
            Input::ResourceCreated { id, .. }
            | Input::RangeAssigned { id, .. }
            | Input::Pinned { id }
            | Input::Unpinned { id }
            | Input::Released { id } => (None, vec![id]),
            Input::Covered { id, by } | Input::Uncovered { id, by } => (None, vec![id, by]),
            Input::FirstUse {
                id, queue, list, ..
            }
            | Input::WholeUpload { id, queue, list } => {
                let (uses, submitted) = lists.entry((queue, list)).or_default();
                if std::mem::take(submitted) {
                    uses.clear();
                }
                uses.push((id, changes(&r.what)));
                (Some(queue), vec![id])
            }
            Input::Submitted { queue, .. } | Input::Discarded { queue, .. } => {
                (Some(queue), Vec::new())
            }
            // Fences, memory and maintenance are up to the live run.
            _ => continue,
        };
        let thread = queue.map_or(0, |q| q.0 as usize);
        let mut after: BTreeMap<usize, u64> = BTreeMap::new();
        for id in ids {
            let last = last.entry(id).or_default();
            for (&other, &position) in last.iter().filter(|(t, _)| **t != thread) {
                let latest = after.entry(other).or_default();
                *latest = position.max(*latest);
            }
            last.insert(thread, position);
            if changes(&r.what) {
                changed.entry(id).or_default().insert(thread, position);
            }
        }
        let used = match r.what {
            Input::Submitted { queue, list, .. } => lists.get_mut(&(queue, list)).map(|list| {
                list.1 = true;
                list.0.clone()
            }),
            Input::Discarded { queue, list } => lists.remove(&(queue, list)).map(|list| list.0),
            _ => None,
        };
        for (id, changes) in used.unwrap_or_default() {
            let before = if changes { &last } else { &changed };
            let before = before.get(&id).into_iter().flatten();
            for (&other, &position) in before.filter(|(t, _)| submissions_wait && **t != thread) {
                let latest = after.entry(other).or_default();
                *latest = position.max(*latest);
            }
            last.entry(id).or_default().insert(thread, position);
            if changes {
                changed.entry(id).or_default().insert(thread, position);
            }
        }
        threads[thread].push(Task {
            at_ns: r.at_ns,
            input: r.what,
            after: after.into_iter().collect(),
            position,
        });
    }
    threads
}

/// Plays `script` in real time against the code that `factory` builds, and
/// records what really happens: one thread for the application, one for every
/// further queue, one for maintenance and the recorder's own. Fails if the code
/// records its inputs in a wrong way. The caller makes the recorder with [`settings`]
/// and finishes it.
///
/// # Panics
///
/// If the code under test panics, with what it said first. The other threads then stop at
/// their next input or step.
pub fn run_and_record<W: Write + Send + 'static>(
    script: &InputTrace,
    config: LiveConfig,
    factory: &Factory<'_>,
    recorder: &Arc<Recorder<W>>,
) -> Result<LiveSummary, WrongInputLog> {
    run(script, config, factory, recorder, Vec::new())
}

/// Plays `script` in the same way, but `observers` watch the run itself, as in a replay. They see
/// more than a recording can hold, for example what waits for what. So a submission waits for those
/// before it that use the same resources, as an application makes sure of that. There is one
/// snapshot, at the end, when no other call can change what it says.
///
/// # Panics
///
/// As [`run_and_record`].
pub fn run_and_watch(
    script: &InputTrace,
    config: LiveConfig,
    factory: &Factory<'_>,
    observers: Vec<Arc<dyn Observer>>,
) -> Result<LiveSummary, Box<dyn std::error::Error>> {
    let recorder = Recorder::new(io::sink(), &settings(script), DEFAULT_MEMORY_BYTES)?;
    Ok(run(
        script,
        config,
        factory,
        &Arc::new(recorder),
        observers,
    )?)
}

fn run<W: Write + Send + 'static>(
    script: &InputTrace,
    config: LiveConfig,
    factory: &Factory<'_>,
    recorder: &Arc<Recorder<W>>,
    observers: Vec<Arc<dyn Observer>>,
) -> Result<LiveSummary, WrongInputLog> {
    let watched = !observers.is_empty();
    let clock = Arc::new(SystemClock::new());
    let queues = script.queues();
    let tap = Arc::new(Tap {
        recorder: recorder.clone(),
        queues: (0..queues).map(|_| Mutex::default()).collect(),
        last_step: AtomicU64::new(0),
        logged: Count::default(),
        logging: Mutex::default(),
        fences: Mutex::default(),
    });
    let mut all: Vec<Arc<dyn Observer>> = vec![tap.clone()];
    all.extend(observers);
    let journal = Arc::new(Journal::new(clock.clone(), all));
    let backend = Arc::new(FakeBackend::new(
        clock.clone(),
        journal.clone(),
        script.settings().clone(),
        queues,
        4_000_000,
        FaultPlan::default(),
    ));
    backend.refuse_memory(refusals(script));
    let subject = factory(Harness {
        settings: script.settings().clone(),
        queues,
        clock: clock.clone(),
        backend: backend.clone(),
        outcomes: journal.clone(),
        points: SyncPoints::none(),
        inputs: InputLog::new({
            let (tap, clock, backend) = (tap.clone(), clock.clone(), backend.clone());
            Arc::new(move |input| {
                let _logging = tap.logging();
                tap.logged.add(input);
                let step = *input == Input::Maintenance;
                let now = if step {
                    backend.fix_fences()
                } else {
                    clock.now()
                };
                tap.record(now, input);
            })
        }),
    });
    let threads = split(script, queues, watched);
    let live = Live {
        clock: &clock,
        backend: &backend,
        journal: &journal,
        subject: &*subject,
        tap: &tap,
        delays: delays(script),
        progress: threads.iter().map(|_| AtomicU64::new(0)).collect(),
        streamed_bytes: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        failure: Mutex::default(),
        handed: Count::default(),
        watched,
    };
    thread::scope(|scope| {
        let live = &live;
        let workers = threads.iter().enumerate();
        let workers: Vec<_> = workers
            .map(|(index, tasks)| scope.spawn(move || live.guard(|| live.play(index, tasks))))
            .collect();
        let maintenance = scope.spawn(|| live.guard(|| live.maintain(&config)));
        for worker in workers {
            // It cannot fail: `guard` keeps every panic.
            let _ = worker.join();
        }
        if let Some(settle_ns) = config.settle_ns {
            live.settle(settle_ns);
        }
        live.stop.store(true, Ordering::SeqCst);
        // The end of the scope does not wait for the destructors of what belongs to a thread, and
        // they can still give something back.
        let _ = maintenance.join();
    });
    if let Some(panic) = live.failure().take() {
        resume_unwind(panic);
    }
    let end = clock.now();
    let shutdown_seq = recorder.next_seq();
    let (announced, logged) = (subject.records_inputs(), tap.logged.get());
    let handed = live.handed.get();
    if watched {
        live.snapshot();
    }
    live.staged(Stage::Finish, || subject.finish());
    // Code that does not wait for everything must not leave the replay to guess how long the
    // rest took.
    backend.run_until(Nanos::MAX);
    if logged == if announced { handed } else { (0, 0) } {
        Ok(LiveSummary {
            duration_ns: end,
            records_inputs: announced,
            shutdown_seq,
            fences: std::mem::take(&mut *tap.fences.lock().unwrap_or_else(PoisonError::into_inner)),
        })
    } else {
        Err(WrongInputLog {
            announced,
            logged,
            handed,
        })
    }
}

struct Live<'a, W: Write + Send + 'static> {
    clock: &'a SystemClock,
    backend: &'a FakeBackend,
    journal: &'a Journal,
    subject: &'a dyn Subject,
    tap: &'a Tap<W>,
    delays: Delays,
    /// How far each thread has come in the script.
    progress: Vec<AtomicU64>,
    streamed_bytes: AtomicU64,
    stop: AtomicBool,
    /// The first panic of the code under test.
    failure: Mutex<Option<Box<dyn Any + Send>>>,
    /// What the code under test was called with.
    handed: Count,
    /// Somebody wants to know when each call begins and returns.
    watched: bool,
}

/// How often waiting threads look again.
const POLL: Duration = Duration::from_micros(200);

/// How often a snapshot is tried until no input comes in between.
const SNAPSHOT_TRIES: u32 = 1000;

impl<W: Write + Send + 'static> Live<'_, W> {
    fn failure(&self) -> MutexGuard<'_, Option<Box<dyn Any + Send>>> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs what one thread does. If the code under test panics, all threads stop.
    fn guard(&self, run: impl FnOnce()) {
        if let Err(panic) = catch_unwind(AssertUnwindSafe(run)) {
            self.failure().get_or_insert(panic);
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Calls the code under test.
    fn staged(&self, stage: Stage, call: impl FnOnce()) {
        if self.watched {
            self.journal.add(Observed::Begin(stage));
        }
        call();
        if self.watched {
            self.journal.add(Observed::End(stage));
        }
    }

    fn play(&self, thread: usize, tasks: &[Task]) {
        // Even if this thread panics, the others must not wait for it forever.
        struct Release<'a>(&'a AtomicU64);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(u64::MAX, Ordering::SeqCst);
            }
        }
        let _release = Release(&self.progress[thread]);
        for task in tasks {
            self.clock.sleep_until(task.at_ns);
            // Only set this early if another thread has failed.
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            for &(other, position) in &task.after {
                while self.progress[other].load(Ordering::SeqCst) <= position {
                    thread::sleep(POLL);
                }
            }
            self.input(task.at_ns, &task.input);
            self.progress[thread].store(task.position + 1, Ordering::SeqCst);
        }
    }

    /// `at_ns` is its time in the script.
    fn input(&self, at_ns: Nanos, input: &Input) {
        if let Input::ResourceCreated { desc, .. } = input {
            self.streamed_bytes.fetch_add(desc.bytes, Ordering::SeqCst);
        }
        if let Input::Submitted {
            queue, submission, ..
        } = *input
            && let Some(&delay) = self.delays.get(&(queue, submission, at_ns))
        {
            self.backend.set_latency(queue, delay);
        }
        self.handed.add(input);
        if !self.subject.records_inputs() {
            self.tap.record(self.clock.now(), input);
        }
        self.staged(Stage::Input, || {
            if self.watched {
                self.journal.add(Observed::Input(*input));
            }
            self.subject.input(input);
        });
    }

    fn maintain(&self, config: &LiveConfig) {
        let mut step = 1;
        let mut snapshots = 1;
        while !self.stop.load(Ordering::SeqCst) {
            self.clock.sleep_until(step * config.step_ns);
            self.handed.add(&Input::Maintenance);
            if !self.subject.records_inputs() {
                self.tap
                    .record(self.backend.fix_fences(), &Input::Maintenance);
            }
            self.staged(Stage::Maintain, || self.subject.maintain());
            self.backend.free_fences();
            // A replay decides by the recorded beginning of the step, too. The end
            // can be past the mark in a step that began before it.
            let due = snapshots * config.snapshot_ns;
            if !self.watched && self.tap.last_step.load(Ordering::SeqCst) >= due {
                snapshots += 1;
                self.snapshot();
            }
            // A step that took too long is not made up for.
            step = (step + 1).max(self.clock.now() / config.step_ns);
        }
    }

    /// Waits until the GPU has nothing to do any more, and so much longer.
    fn settle(&self, settle_ns: Nanos) {
        let mut over = None;
        while !self.stop.load(Ordering::SeqCst) {
            let now = self.clock.now();
            if over.is_none() && self.backend.is_idle() {
                over = Some(now.saturating_add(settle_ns));
            }
            if over.is_some_and(|over| over <= now) {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// If the code recorded an input since it was asked, the answer is from before that
    /// input, and the snapshot would come after it. Then this asks again.
    fn snapshot(&self) {
        for tries in 1.. {
            let before = self.tap.logged.get();
            let memory = self.subject.memory();
            let logging = self.tap.logging();
            if self.tap.logged.get() != before && tries < SNAPSHOT_TRIES {
                continue;
            }
            self.journal
                .add(Observed::Outcome(Outcome::Snapshot(Snapshot {
                    streamed_bytes: self.streamed_bytes.load(Ordering::SeqCst),
                    heap_bytes: memory.heap_bytes,
                    dead_bytes: memory.dead_bytes,
                    free_bytes: memory.free_bytes,
                })));
            drop(logging);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ugv_trace::synth::Scenario;

    /// Whoever lets go of a resource waits for all threads that used it before, and for
    /// what they submitted.
    #[test]
    fn what_happens_to_a_resource_keeps_its_order() {
        for (seed, scenario) in (0..6).flat_map(|s| Scenario::ALL.map(|w| (s, w))) {
            let script = scenario.quick(seed);
            let threads = split(&script, script.queues(), false);
            let mut tasks: Vec<(usize, &Task)> = Vec::new();
            for (thread, own) in threads.iter().enumerate() {
                tasks.extend(own.iter().map(|task| (thread, task)));
            }
            tasks.sort_by_key(|(_, task)| task.position);
            let mut uses: BTreeMap<ResourceId, Vec<(usize, u64)>> = BTreeMap::new();
            let mut lists: BTreeMap<Option<ListId>, Vec<ResourceId>> = BTreeMap::new();
            let mut across = 0;
            for (thread, task) in tasks {
                match task.input {
                    Input::FirstUse { id, list, .. } | Input::WholeUpload { id, list, .. } => {
                        uses.entry(id).or_default().push((thread, task.position));
                        lists.entry(list).or_default().push(id);
                    }
                    Input::Submitted { list, .. } => {
                        for id in lists.get(&list).into_iter().flatten() {
                            uses.entry(*id).or_default().push((thread, task.position));
                        }
                    }
                    Input::Covered { id, .. } | Input::Released { id } => {
                        for (other, position) in uses.get(&id).into_iter().flatten() {
                            let waits = |(t, p): &(usize, u64)| t == other && p >= position;
                            let fine = *other == thread || task.after.iter().any(waits);
                            assert!(fine, "{scenario:?}, seed {seed}, {:?}", task.input);
                            across += u32::from(*other != thread);
                        }
                    }
                    _ => {}
                }
            }
            assert!(across > 50 || script.queues() == 1, "{across}");
        }
    }
}
