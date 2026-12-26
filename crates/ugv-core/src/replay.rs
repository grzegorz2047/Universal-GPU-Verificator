use crate::{
    Event, Factory, FakeBackend, FaultPlan, Harness, InputLog, Journal, MemoryRefusal, Nanos,
    Observed, Observer, OutcomeSink, Stage, Subject, Switch, SyncHook, SyncPoints, VirtualClock,
};
use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::Duration;
use ugv_trace::{
    Content, Input, InputTrace, Outcome, PoolId, QueueId, Recorded, Snapshot, SubmissionId,
};

const MS: Nanos = 1_000_000;

/// The longest recording that is accepted: one day.
pub(crate) const MAX_LENGTH: Nanos = 24 * 60 * 60 * 1000 * MS;

/// Numbers of queues above this are taken for damage.
pub(crate) const MAX_QUEUES: u32 = 1024;

/// How to replay a recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayConfig {
    /// Time between maintenance steps. Not used while the recording says itself
    /// when maintenance ran.
    pub step_ns: Nanos,
    /// Time between memory snapshots.
    pub snapshot_ns: Nanos,
    /// Takes the snapshots here instead: after all inputs up to these sequence
    /// numbers, which have to be in order. With the places of the snapshots in the
    /// recording, both see the same moment, however late the recorded one was.
    pub snapshots_after: Vec<u64>,
    /// A fence that is recorded right after the beginning of a maintenance step, and
    /// is not later than this, was seen by the step.
    pub step_sees_ns: Nanos,
    /// How long maintenance goes on after the last input, before shutdown.
    pub settle_ns: Nanos,
    /// The sequence number with which the recorded program began to shut down. The replay
    /// then shuts down at the same place, without `settle_ns`. The records from there on
    /// only say how long work took: no maintenance step has seen those fences.
    pub shutdown_seq: Option<u64>,
    /// How long work takes if the recording does not say it.
    pub latency_ns: Nanos,
    /// How every request for a heap was answered in the recording, in order. For a
    /// replay of the same code with the same settings: a request gets the answer that it
    /// got while the same input was handled.
    ///
    /// Without this, the recorded refusals make periods in which memory is refused, since
    /// other code asks at other times. Their ends are only known to about a millisecond.
    pub heap_requests: Option<Vec<HeapRequest>>,
    /// What goes wrong, in addition to what the recording contains.
    pub faults: FaultPlan,
}

/// A request for a heap in a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapRequest {
    /// The sequence number of the record that tells of it.
    pub seq: u64,
    /// Where the heap should have been.
    pub pool: PoolId,
    /// Its size.
    pub bytes: u64,
    /// The system had no memory.
    pub refused: bool,
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            step_ns: 10 * MS,
            snapshot_ns: 2000 * MS,
            snapshots_after: Vec::new(),
            step_sees_ns: MS,
            settle_ns: 3000 * MS,
            shutdown_seq: None,
            latency_ns: 4 * MS,
            heap_requests: None,
            faults: FaultPlan::default(),
        }
    }
}

/// What a replay did. The same input gives the same summary on every platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaySummary {
    /// The memory snapshots with their times.
    pub snapshots: Vec<(Nanos, Snapshot)>,
    /// Number of inputs.
    pub inputs: u64,
    /// Number of maintenance steps, without those of forced thread switches.
    pub steps: u64,
    /// Number of events seen by observers.
    pub events: u64,
    /// A checksum of all events. Differs if anything at all went differently.
    pub digest: u64,
    /// Virtual time from start to end.
    pub duration_ns: Nanos,
}

/// Why a replay did not reach its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    /// The recording claims to be longer than one day.
    TooLong,
    /// The recording uses a queue with an absurdly high number.
    TooManyQueues,
    /// The recording lacks something without which there is nothing to replay. It
    /// can still be judged as it is.
    Missing(Content),
    /// The code under test panicked.
    Panicked {
        /// The sequence number of the input that was handed over last.
        seq: u64,
        /// The message of the panic.
        message: String,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "the recording is longer than one day"),
            Self::TooManyQueues => write!(f, "the recording has more than {MAX_QUEUES} queues"),
            Self::Missing(content) => write!(
                f,
                "the recording contains no {}, so there is nothing to replay; \
                 it can only be judged as it is",
                content.name()
            ),
            Self::Panicked { seq, message } => {
                write!(
                    f,
                    "the code under test panicked at sequence {seq}: {message}"
                )
            }
        }
    }
}

impl std::error::Error for ReplayError {}

pub(crate) type Delays = BTreeMap<(QueueId, SubmissionId, Nanos), Nanos>;

/// How long each submission took in the recording, by the time of its `submitted`.
///
/// Several lists can go to a queue in one submission. A completion that is measured from an
/// earlier one of them does not count for the later ones.
pub(crate) fn delays(inputs: &InputTrace) -> Delays {
    let mut finished: BTreeMap<_, Vec<(Nanos, Nanos)>> = BTreeMap::new();
    for r in inputs.records() {
        if let Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        } = r.what
        {
            let since = r.at_ns.saturating_sub(delay_ns);
            let finished = finished.entry((queue, submission)).or_default();
            finished.push((since, delay_ns.min(MAX_LENGTH)));
        }
    }
    let delay = |r: &Recorded<Input>| match r.what {
        Input::Submitted {
            queue, submission, ..
        } => {
            let finished = finished.get(&(queue, submission))?;
            let own = finished.iter().find(|(since, _)| *since >= r.at_ns);
            // Recorded times can be a little off.
            let (_, delay) = own.or(finished.last())?;
            Some(((queue, submission, r.at_ns), *delay))
        }
        _ => None,
    };
    inputs.records().iter().filter_map(delay).collect()
}

/// When the system refused memory in the recording. A record marks one moment;
/// records of a pool that are less than 40 ms apart mark one period. It extends
/// 1 ms to both sides, and requests as large as the smallest refused one fail.
pub(crate) fn refusals(inputs: &InputTrace) -> Vec<MemoryRefusal> {
    let mut periods: Vec<MemoryRefusal> = Vec::new();
    for r in inputs.records() {
        let Input::OutOfMemory {
            pool,
            requested_bytes,
        } = r.what
        else {
            continue;
        };
        let (from, until) = (r.at_ns.saturating_sub(MS), r.at_ns + MS);
        let mut last = periods.iter_mut().rev();
        match last.find(|p| p.pool == Some(pool)) {
            Some(last) if r.at_ns < last.until + 40 * MS => {
                last.until = last.until.max(until);
                last.at_least = last.at_least.min(requested_bytes);
            }
            _ => periods.push(MemoryRefusal {
                pool: Some(pool),
                from,
                until,
                at_least: requested_bytes,
            }),
        }
    }
    periods
}

/// Replays `inputs` against the code that `factory` builds.
///
/// Time is virtual and moves with the recording. The observers see everything
/// that happens, in an order that is the same every time.
pub fn replay(
    inputs: &InputTrace,
    config: &ReplayConfig,
    factory: &Factory<'_>,
    observers: &[Arc<dyn Observer>],
) -> Result<ReplaySummary, ReplayError> {
    if inputs.records().iter().any(|r| r.at_ns > MAX_LENGTH) {
        return Err(ReplayError::TooLong);
    }
    let queues = inputs.queues();
    if queues > MAX_QUEUES {
        return Err(ReplayError::TooManyQueues);
    }
    let has = |f: fn(&Input) -> bool| inputs.records().iter().any(|r| f(&r.what));
    for (content, found) in [
        (
            Content::Resources,
            has(|i| matches!(i, Input::ResourceCreated { .. })),
        ),
        (
            Content::Uses,
            has(|i| matches!(i, Input::FirstUse { .. } | Input::WholeUpload { .. })),
        ),
        (
            Content::Submissions,
            has(|i| matches!(i, Input::Submitted { .. })),
        ),
    ] {
        if !found {
            return Err(ReplayError::Missing(content));
        }
    }
    let clock = Arc::new(VirtualClock::new());
    let digest = Arc::new(Digest::default());
    let mut all: Vec<Arc<dyn Observer>> = observers.to_vec();
    all.push(digest.clone());
    let journal = Arc::new(Journal::new(clock.clone(), all));
    let backend = Arc::new(FakeBackend::new(
        clock.clone(),
        journal.clone(),
        inputs.settings().clone(),
        queues,
        config.latency_ns,
        config.faults.clone(),
    ));
    backend.refuse_memory(refusals(inputs));

    let recorded_steps = has(|i| matches!(i, Input::Maintenance));
    let shutdown = config.shutdown_seq.unwrap_or(u64::MAX);
    let handled = inputs.records().partition_point(|r| r.seq < shutdown);
    let feed = Arc::new(Feed {
        inputs: inputs.clone(),
        handled,
        next: AtomicUsize::new(0),
        delays: delays(inputs),
        clock: clock.clone(),
        backend: backend.clone(),
        journal: journal.clone(),
        seq: AtomicU64::new(0),
        streamed_bytes: AtomicU64::new(0),
        maintaining: AtomicBool::new(false),
        next_step: AtomicU64::new(if recorded_steps {
            Nanos::MAX
        } else {
            config.step_ns.max(1)
        }),
        given_up: AtomicBool::new(false),
        heap_requests: config.heap_requests.clone(),
    });
    let run = AssertUnwindSafe(|| {
        let switcher = Arc::new(Switcher {
            feed: feed.clone(),
            switches: config.faults.switches.clone(),
            hits: Mutex::default(),
            subject: OnceLock::new(),
            busy: AtomicBool::new(false),
            helper: Mutex::default(),
        });
        let points = if config.faults.switches.is_empty() {
            SyncPoints::none()
        } else {
            SyncPoints::new(switcher.clone())
        };
        let subject: Arc<dyn Subject> = Arc::from(factory(Harness {
            settings: inputs.settings().clone(),
            queues,
            clock: clock.clone(),
            backend: backend.clone(),
            outcomes: journal.clone(),
            points,
            inputs: InputLog::none(),
        }));
        let _ = switcher.subject.set(Arc::downgrade(&subject));
        let mut driver = Driver {
            config,
            feed: &feed,
            subject: &*subject,
            steps: 0,
            snapshots: Vec::new(),
        };
        while let Some((index, r)) = feed.peek() {
            driver.run_until(r.at_ns);
            driver.recorded_snapshots(r.seq);
            // A forced switch during one of the steps may have delivered it.
            if feed.peek().is_some_and(|(now, _)| now == index) {
                if r.what == Input::Maintenance {
                    feed.advance(r);
                    let began = crate::Clock::now(&*clock);
                    feed.move_clock(
                        feed.fences_seen_from(r.at_ns, config.step_sees_ns)
                            .max(began),
                    );
                    driver.step(began);
                } else {
                    feed.deliver(r, &*subject);
                }
            }
        }
        let end = inputs.records()[..handled].last().map_or(0, |r| r.at_ns);
        if recorded_steps {
            let first = end + config.step_ns.max(1);
            feed.next_step.store(first, Ordering::SeqCst);
        }
        driver.recorded_snapshots(u64::MAX);
        if config.shutdown_seq.is_none() {
            driver.run_until(end + config.settle_ns);
        }
        backend.shut_down();
        staged(&journal, Stage::Finish, || subject.finish());
        (driver.steps, driver.snapshots)
    });
    let (steps, snapshots) = catch_unwind(run).map_err(|panic| ReplayError::Panicked {
        seq: feed.seq.load(Ordering::SeqCst),
        message: panic_message(&*panic),
    })?;
    Ok(ReplaySummary {
        snapshots,
        inputs: inputs.records().len() as u64,
        steps,
        events: journal.len(),
        digest: digest.0.lock().unwrap_or_else(PoisonError::into_inner).0,
        duration_ns: crate::Clock::now(&*clock),
    })
}

fn staged(journal: &Journal, stage: Stage, run: impl FnOnce()) {
    journal.add(Observed::Begin(stage));
    run();
    journal.add(Observed::End(stage));
}

/// What a panic of the code under test said.
pub fn panic_message(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<&str>().map(|s| (*s).to_owned());
    text.or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_owned())
}

/// The code under test is called for this, unlike for what the GPU or the system does.
fn is_handled(input: &Input) -> bool {
    !matches!(
        input,
        Input::FenceCompleted { .. } | Input::OutOfMemory { .. }
    )
}

/// The inputs and how they reach the code under test. The thread of the replay and
/// the one for forced switches share it, but only one of them runs at a time.
struct Feed {
    inputs: InputTrace,
    /// So many of them come before the shutdown.
    handled: usize,
    /// The position of the next input.
    next: AtomicUsize,
    delays: Delays,
    clock: Arc<VirtualClock>,
    backend: Arc<FakeBackend>,
    journal: Arc<Journal>,
    /// The sequence number of the last input.
    seq: AtomicU64,
    streamed_bytes: AtomicU64,
    /// The thread of the replay is inside a maintenance step.
    maintaining: AtomicBool,
    /// When the next step is due that the recording does not contain.
    next_step: AtomicU64,
    /// The other thread did not come back in time, and the replay has ended.
    given_up: AtomicBool,
    heap_requests: Option<Vec<HeapRequest>>,
}

impl Feed {
    /// The next input and its position.
    fn peek(&self) -> Option<(usize, &Recorded<Input>)> {
        let index = self.next.load(Ordering::SeqCst);
        Some((index, self.records().get(index)?))
    }

    fn records(&self) -> &[Recorded<Input>] {
        &self.inputs.records()[..self.handled]
    }

    fn move_clock(&self, to: Nanos) {
        // The GPU first, so that its events carry their own times.
        self.backend.run_until(to);
        self.clock.advance_to(to);
    }

    /// The time of the last fence that the step beginning at `begin` saw. The next
    /// input is the one after that step.
    ///
    /// A real step takes time. If a fence finishes between its beginning and the
    /// moment when the code looks, it is recorded before anything else happens.
    fn fences_seen_from(&self, begin: Nanos, for_ns: Nanos) -> Nanos {
        let next = self.next.load(Ordering::SeqCst);
        let records = self.records().get(next..).unwrap_or_default();
        let fences = records
            .iter()
            .take_while(|r| matches!(r.what, Input::FenceCompleted { .. }));
        let times = fences.map(|r| r.at_ns);
        let seen = times.filter(|at| *at <= begin.saturating_add(for_ns));
        seen.max().unwrap_or(begin).max(begin)
    }

    /// Goes on to the input after `r`, which is the next one.
    fn advance(&self, r: &Recorded<Input>) {
        let next = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.seq.store(r.seq, Ordering::SeqCst);
        self.journal.set_seq(r.seq);
        if let Some(requests) = &self.heap_requests
            && is_handled(&r.what)
        {
            // What was recorded before the next input was handled belongs to this one.
            let mut later = self.records()[next..].iter();
            let end = later.find(|r| is_handled(&r.what));
            let end = end.map_or(u64::MAX, |r| r.seq);
            let from = requests.partition_point(|q| q.seq < r.seq);
            let own = requests[from..].iter().take_while(|q| q.seq < end);
            let own = own.map(|q| (q.pool, q.bytes, q.refused)).collect();
            self.backend.answer_requests(own);
        }
    }

    /// Hands over the next input, `r`. Returns false if it is not one that the code
    /// under test hears of.
    fn deliver(&self, r: &Recorded<Input>, subject: &dyn Subject) -> bool {
        self.advance(r);
        match r.what {
            Input::FenceCompleted { .. } | Input::OutOfMemory { .. } | Input::Maintenance => {
                return false;
            }
            Input::ResourceCreated { desc, .. } => {
                let sum = self.streamed_bytes.load(Ordering::SeqCst);
                let sum = sum.saturating_add(desc.bytes);
                self.streamed_bytes.store(sum, Ordering::SeqCst);
            }
            Input::Submitted {
                queue, submission, ..
            } => {
                if let Some(&delay) = self.delays.get(&(queue, submission, r.at_ns)) {
                    self.backend.set_latency(queue, delay);
                }
            }
            _ => {}
        }
        staged(&self.journal, Stage::Input, || {
            self.journal.add(Observed::Input(r.what));
            subject.input(&r.what);
        });
        true
    }

    /// The next input, if it comes before the next maintenance step.
    fn before_next_step(&self) -> Option<&Recorded<Input>> {
        let (_, r) = self.peek()?;
        let limit = self.next_step.load(Ordering::SeqCst);
        (r.at_ns < limit && r.what != Input::Maintenance).then_some(r)
    }

    /// Delivers up to `count` inputs in the middle of a maintenance step. They come
    /// at their own times.
    fn deliver_during_step(&self, count: u64, subject: &dyn Subject) {
        let mut delivered = 0;
        while delivered < count
            && !self.given_up.load(Ordering::SeqCst)
            && let Some(r) = self.before_next_step()
        {
            self.move_clock(r.at_ns);
            delivered += u64::from(self.deliver(r, subject));
        }
    }
}

struct Driver<'a> {
    config: &'a ReplayConfig,
    feed: &'a Feed,
    subject: &'a dyn Subject,
    steps: u64,
    snapshots: Vec<(Nanos, Snapshot)>,
}

impl Driver<'_> {
    /// Moves time to `to`, with all maintenance steps on the way.
    fn run_until(&mut self, to: Nanos) {
        let next_step = &self.feed.next_step;
        loop {
            let now = next_step.load(Ordering::SeqCst);
            if now > to {
                break;
            }
            next_step.store(now + self.config.step_ns.max(1), Ordering::SeqCst);
            self.feed.move_clock(now);
            self.step(now);
        }
        self.feed.move_clock(to);
    }

    /// A maintenance step, and a snapshot if one is due.
    fn step(&mut self, now: Nanos) {
        let maintaining = &self.feed.maintaining;
        maintaining.store(true, Ordering::SeqCst);
        staged(&self.feed.journal, Stage::Maintain, || {
            self.subject.maintain();
        });
        maintaining.store(false, Ordering::SeqCst);
        self.steps += 1;
        let taken = self.snapshots.len() as u64;
        if self.config.snapshots_after.is_empty()
            && now >= (taken + 1) * self.config.snapshot_ns.max(1)
        {
            self.snapshot(now);
        }
    }

    /// Takes the snapshots that come before the input `seq`.
    fn recorded_snapshots(&mut self, seq: u64) {
        let marks = &self.config.snapshots_after;
        while marks.get(self.snapshots.len()).is_some_and(|m| *m < seq) {
            self.snapshot(crate::Clock::now(&*self.feed.clock));
        }
    }

    fn snapshot(&mut self, at: Nanos) {
        let memory = self.subject.memory();
        let snapshot = Snapshot {
            streamed_bytes: self.feed.streamed_bytes.load(Ordering::SeqCst),
            heap_bytes: memory.heap_bytes,
            dead_bytes: memory.dead_bytes,
            free_bytes: memory.free_bytes,
        };
        self.snapshots.push((at, snapshot));
        self.feed.journal.report(Outcome::Snapshot(snapshot));
    }
}

/// Lets another thread run at chosen points: a maintenance step while an input is
/// handled, and the next inputs during a maintenance step.
struct Switcher {
    feed: Arc<Feed>,
    switches: Vec<Switch>,
    hits: Mutex<BTreeMap<&'static str, u64>>,
    subject: OnceLock<Weak<dyn Subject>>,
    /// Set during a switch. Points that the other thread reaches do nothing.
    busy: AtomicBool,
    /// The other thread, once it is needed. It ends with the switcher.
    helper: Mutex<Option<Helper>>,
}

/// What the other thread does.
#[derive(Clone, Copy)]
enum Job {
    Maintain,
    /// Delivers up to so many inputs.
    Inputs(u64),
}

struct Helper {
    jobs: Sender<(Job, Arc<dyn Subject>)>,
    results: Receiver<thread::Result<()>>,
}

impl Helper {
    fn start(feed: Arc<Feed>) -> Self {
        let (jobs, requests) = channel::<(Job, Arc<dyn Subject>)>();
        let (done, results) = channel();
        thread::spawn(move || {
            for (job, subject) in requests {
                let run = AssertUnwindSafe(|| match job {
                    Job::Maintain => {
                        staged(&feed.journal, Stage::Maintain, || subject.maintain());
                    }
                    Job::Inputs(count) => feed.deliver_during_step(count, &*subject),
                });
                let result = catch_unwind(run);
                drop(subject);
                if done.send(result).is_err() {
                    break;
                }
            }
        });
        Self { jobs, results }
    }
}

impl Switcher {
    /// Counts the hit and returns the switch that applies, if any.
    fn wanted(&self, name: &'static str) -> Option<&Switch> {
        let mut hits = self.hits.lock().unwrap_or_else(PoisonError::into_inner);
        *hits.entry(name).or_default() += 1;
        let here = hits[name];
        let all: u64 = hits.values().sum();
        self.switches.iter().find(|s| {
            let count = match s.point {
                Some(point) if point == name => here,
                Some(_) => return false,
                None => all,
            };
            count > s.first && (count - s.first - 1).is_multiple_of(s.every.max(1))
        })
    }
}

impl SyncHook for Switcher {
    fn reached(&self, name: &'static str) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(switch) = self.wanted(name) else {
            return;
        };
        let (job, what) = if !self.feed.maintaining.load(Ordering::SeqCst) {
            (Job::Maintain, "a maintenance step")
        } else if switch.inputs > 0 && self.feed.before_next_step().is_some() {
            (Job::Inputs(switch.inputs), "an input")
        } else {
            return;
        };
        let Some(subject) = self.subject.get().and_then(Weak::upgrade) else {
            return;
        };
        self.busy.store(true, Ordering::SeqCst);
        let mut helper = self.helper.lock().unwrap_or_else(PoisonError::into_inner);
        let helper = helper.get_or_insert_with(|| Helper::start(self.feed.clone()));
        let _ = helper.jobs.send((job, subject));
        // The limit only turns a deadlock into a message. It cannot change the
        // result of a run that completes.
        let result = helper.results.recv_timeout(Duration::from_secs(20));
        self.busy.store(false, Ordering::SeqCst);
        match result {
            Ok(Ok(())) => {}
            Ok(Err(panic)) => resume_unwind(panic),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                self.feed.given_up.store(true, Ordering::SeqCst);
                panic!(
                    "{what} that another thread began at the point `{name}` did not return \
                     within 20 s; a lock that it needs is probably held at that point"
                )
            }
        }
    }
}

/// FNV-1a over everything that happened.
struct Fnv(u64);

#[derive(Default)]
struct Digest(Mutex<Fnv>);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    // Whole words at a time, and independent of the platform's pointer size.
    fn write_u64(&mut self, word: u64) {
        self.0 = (self.0 ^ word).wrapping_mul(0x100_0000_01b3);
        self.0 ^= self.0 >> 29;
    }

    fn write_u32(&mut self, word: u32) {
        self.write_u64(u64::from(word));
    }

    fn write_usize(&mut self, word: usize) {
        self.write_u64(word as u64);
    }

    fn write_isize(&mut self, word: isize) {
        self.write_u64(word as u64);
    }
}

impl Observer for Digest {
    fn observe(&self, event: &Event) {
        // Not the number of the call, which is only a name.
        let Event {
            index,
            at_ns,
            seq,
            call: _,
            what,
        } = event;
        let mut sum = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (index, at_ns, seq, what).hash(&mut *sum);
    }
}
