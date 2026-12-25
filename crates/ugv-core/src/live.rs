//! Runs a workload with real threads in real time and records it.
//!
//! This is the counterpart of [`replay`](crate::replay): what it records can be
//! replayed, and the two runs compared. The GPU is still the fake one. Nothing
//! else in this crate reads the wall clock.
#![allow(clippy::disallowed_methods)] // see above

use crate::replay::{delays, refusals};
use crate::{
    BackendError, BackendOp, Call, Clock, Event, Factory, FakeBackend, FakeConfig, FaultPlan,
    Harness, Journal, Nanos, Observed, Observer, Subject, SyncPoints,
};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use ugv_trace::{
    Input, InputTrace, Outcome, QueueId, Recorder, ResourceId, Snapshot, SubmissionId,
};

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
    /// The fake GPU.
    pub fake: FakeConfig,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            step_ns: 10_000_000,
            snapshot_ns: 2_000_000_000,
            fake: FakeConfig::default(),
        }
    }
}

/// Copies what the run produces into the recording.
struct Tap<W: Write + Send + 'static>(Arc<Recorder<W>>);

impl<W: Write + Send + 'static> Observer for Tap<W> {
    fn observe(&self, event: &Event) {
        match &event.what {
            Observed::Outcome(outcome) => self.0.outcome(event.at_ns, outcome),
            Observed::Op(BackendOp::Failed {
                call: Call::CreateHeap,
                error: BackendError::OutOfMemory,
                bytes,
            }) => {
                let requested_bytes = *bytes;
                self.0
                    .input(event.at_ns, &Input::OutOfMemory { requested_bytes });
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

/// Splits the script: thread 0 for the application, one thread for each further
/// queue. What happens to one resource keeps its order across threads.
fn split(script: &InputTrace, queues: u32) -> Vec<Vec<Task>> {
    let mut threads: Vec<Vec<Task>> = (0..queues.max(1)).map(|_| Vec::new()).collect();
    // For each resource, where its last use happens. A use counts as done when
    // the submission that contains it is.
    let mut last: BTreeMap<ResourceId, (usize, u64)> = BTreeMap::new();
    let mut open: BTreeMap<QueueId, Vec<ResourceId>> = BTreeMap::new();
    for (position, r) in (0u64..).zip(script.records()) {
        let (queue, ids) = match r.what {
            Input::ResourceCreated { id, .. }
            | Input::RangeAssigned { id, .. }
            | Input::Pinned { id }
            | Input::Unpinned { id }
            | Input::Released { id } => (None, vec![id]),
            Input::Covered { id, by } | Input::Uncovered { id, by } => (None, vec![id, by]),
            Input::FirstUse { id, queue, .. } | Input::WholeUpload { id, queue } => {
                open.entry(queue).or_default().push(id);
                (Some(queue), vec![id])
            }
            Input::Submitted { queue, .. } => (Some(queue), Vec::new()),
            Input::FenceCompleted { .. } | Input::OutOfMemory { .. } => continue,
        };
        let thread = queue.map_or(0, |q| q.0 as usize);
        let after = ids.iter().filter_map(|id| last.get(id).copied());
        let after = after.filter(|(t, _)| *t != thread).collect();
        for id in ids {
            last.insert(id, (thread, position));
        }
        if let Input::Submitted { queue, .. } = r.what {
            for id in open.remove(&queue).unwrap_or_default() {
                last.insert(id, (thread, position));
            }
        }
        threads[thread].push(Task {
            at_ns: r.at_ns,
            input: r.what,
            after,
            position,
        });
    }
    threads
}

/// An application submission that the GPU has not finished.
struct Running {
    queue: QueueId,
    submission: SubmissionId,
    point: u64,
    since: Nanos,
}

/// Plays `script` in real time against the code that `factory` builds, and
/// records what really happens: one thread for the application, one for every
/// further queue, one for maintenance, one that watches the fences and the
/// recorder's own. Returns the measured duration. The caller finishes the
/// recording.
///
/// # Panics
///
/// If the code under test panics, or the script uses a queue that does not exist.
pub fn run_and_record<W: Write + Send + 'static>(
    script: &InputTrace,
    config: LiveConfig,
    factory: &Factory<'_>,
    recorder: &Arc<Recorder<W>>,
) -> Nanos {
    let clock = Arc::new(SystemClock::new());
    let tap = Arc::new(Tap(recorder.clone()));
    let journal = Arc::new(Journal::new(clock.clone(), vec![tap]));
    let backend = Arc::new(FakeBackend::new(
        clock.clone(),
        journal.clone(),
        config.fake,
        FaultPlan::default(),
    ));
    backend.refuse_memory(refusals(script));
    let subject = factory(Harness {
        clock: clock.clone(),
        backend: backend.clone(),
        outcomes: journal.clone(),
        points: SyncPoints::none(),
    });
    let threads = split(script, config.fake.queues);
    let live = Live {
        clock: &clock,
        backend: &backend,
        journal: &journal,
        subject: &*subject,
        recorder,
        delays: delays(script),
        progress: threads.iter().map(|_| AtomicU64::new(0)).collect(),
        streamed_bytes: AtomicU64::new(0),
        running: Mutex::default(),
        stop: AtomicBool::new(false),
    };
    thread::scope(|scope| {
        let live = &live;
        let workers = threads.iter().enumerate();
        let workers: Vec<_> = workers
            .map(|(index, tasks)| scope.spawn(move || live.play(index, tasks)))
            .collect();
        scope.spawn(|| live.maintain(&config));
        scope.spawn(|| live.watch_fences());
        let results: Vec<_> = workers.into_iter().map(|w| w.join()).collect();
        live.stop.store(true, Ordering::SeqCst);
        for result in results {
            result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        }
    });
    let end = clock.now();
    subject.finish();
    end
}

struct Live<'a, W: Write + Send + 'static> {
    clock: &'a SystemClock,
    backend: &'a FakeBackend,
    journal: &'a Journal,
    subject: &'a dyn Subject,
    recorder: &'a Recorder<W>,
    delays: BTreeMap<(QueueId, SubmissionId), Nanos>,
    /// How far each thread has come in the script.
    progress: Vec<AtomicU64>,
    streamed_bytes: AtomicU64,
    running: Mutex<VecDeque<Running>>,
    stop: AtomicBool,
}

/// How often waiting threads look again.
const POLL: Duration = Duration::from_micros(200);

impl<W: Write + Send + 'static> Live<'_, W> {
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
            for &(other, position) in &task.after {
                while self.progress[other].load(Ordering::SeqCst) <= position {
                    thread::sleep(POLL);
                }
            }
            self.input(&task.input);
            self.progress[thread].store(task.position + 1, Ordering::SeqCst);
        }
    }

    fn input(&self, input: &Input) {
        let now = self.clock.now();
        self.recorder.input(now, input);
        if let Input::ResourceCreated { desc, .. } = input {
            self.streamed_bytes.fetch_add(desc.bytes, Ordering::SeqCst);
        }
        let Input::Submitted { queue, submission } = *input else {
            return self.subject.input(input);
        };
        if let Some(&delay) = self.delays.get(&(queue, submission)) {
            self.backend.set_latency(queue, delay);
        }
        self.subject.input(input);
        if let Some((point, _)) = self.backend.progress(queue) {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            running.push_back(Running {
                queue,
                submission,
                point,
                since: now,
            });
        }
    }

    fn maintain(&self, config: &LiveConfig) {
        let mut step = 1;
        let mut snapshots = 1;
        while !self.stop.load(Ordering::SeqCst) {
            self.clock.sleep_until(step * config.step_ns);
            self.subject.maintain();
            let now = self.clock.now();
            if now >= snapshots * config.snapshot_ns {
                snapshots += 1;
                let memory = self.subject.memory();
                self.journal
                    .add(Observed::Outcome(Outcome::Snapshot(Snapshot {
                        streamed_bytes: self.streamed_bytes.load(Ordering::SeqCst),
                        heap_bytes: memory.heap_bytes,
                        dead_bytes: memory.dead_bytes,
                        free_bytes: memory.free_bytes,
                    })));
            }
            // A step that took too long is not made up for.
            step = (step + 1).max(now / config.step_ns);
        }
    }

    /// Measures how long submissions take.
    fn watch_fences(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            thread::sleep(POLL);
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            running.retain(|r| {
                let finished = self.backend.progress(r.queue).map_or(0, |(_, f)| f);
                if finished < r.point {
                    return true;
                }
                let now = self.clock.now();
                let completed = Input::FenceCompleted {
                    queue: r.queue,
                    submission: r.submission,
                    delay_ns: now - r.since,
                };
                self.recorder.input(now, &completed);
                false
            });
        }
    }
}
