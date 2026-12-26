use crate::{
    Access, AccessKind, Backend, BackendError, BackendOp, Call, Clock, Earlier, FaultPlan, Journal,
    MemoryRefusal, Nanos, Observed, Placement, PlacementId, QueuePoints, StaleCause, Work,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use ugv_trace::{HeapId, PoolId, QueueId, Settings};

/// A GPU that only keeps books.
///
/// * Every queue does its work in order. A piece of work is finished `latency`
///   after it was submitted, but not before the work ahead of it.
/// * Every unit of memory carries a tag: who wrote it last, on which queue and at
///   which position. A read of memory that somebody else wrote, or whose last
///   write the reading queue does not wait for, is reported as
///   [`BackendOp::StaleRead`].
/// * A write has to wait for the last write to the same memory, and for the reads of the
///   same placement on other queues since then. If the writing queue does not, that is
///   reported as [`BackendOp::UnorderedWrite`], even if the earlier work happens to be
///   over by then: the code cannot know that.
/// * A queue sees a write if it made the write itself, waited for the writing
///   queue, or was given the work after the CPU had learned that the write is
///   finished.
///
/// Barriers within one queue are not modelled. A unit that is only partly
/// overwritten counts as overwritten.
pub struct FakeBackend {
    clock: Arc<dyn Clock>,
    journal: Arc<Journal>,
    settings: Arc<Settings>,
    state: Mutex<State>,
}

/// Marks memory that contains zeros.
const ZEROS: u64 = 0;

/// Who wrote a unit last.
#[derive(Clone, Copy)]
struct Tag {
    /// The placement, or [`ZEROS`].
    owner: u64,
    queue: u32,
    /// Position on the queue. 0 is visible everywhere.
    point: u64,
}

struct Heap {
    pool: PoolId,
    bytes: u64,
    placements: u64,
    units: Vec<Tag>,
}

#[derive(Clone, Copy)]
struct Placed {
    heap: HeapId,
    offset: u64,
    first: usize,
    end: usize,
}

#[derive(Clone)]
struct Signal {
    value: u64,
    point: u64,
    at: Nanos,
    /// All work that is finished once this signal is reached.
    finished: QueuePoints,
}

#[derive(Default)]
struct Queue {
    last_point: u64,
    /// All work that is finished before the next work here starts.
    after: QueuePoints,
    /// When the last work is finished.
    done_at: Nanos,
    latency: Nanos,
    /// Instead of `latency`: submitted work is over at this time.
    done_by: Option<Nanos>,
    signals: VecDeque<Signal>,
    reached: Option<Signal>,
}

/// Why a call failed, with more than its caller learns.
struct Problem {
    error: BackendError,
    why: &'static str,
}

impl From<BackendError> for Problem {
    fn from(error: BackendError) -> Self {
        Self { error, why: "" }
    }
}

fn invalid(why: &'static str) -> Problem {
    let error = BackendError::Invalid;
    Problem { error, why }
}

/// Queues and positions on them.
type QueuePlaces = Vec<(QueueId, u64)>;

/// Which fences a call sees.
#[derive(Clone, Copy)]
enum Sight {
    /// All until now.
    Now,
    /// Those until then.
    Fixed(Nanos),
}

/// So often may code ask for the fences while it shuts down and no signal is left.
const VAIN_LOOKS: u64 = 100_000;

struct State {
    sight: Sight,
    /// How often the code has asked for a fence since the last one was reached. Only while
    /// code shuts down in a replay.
    vain_looks: Option<u64>,
    queues: Vec<Queue>,
    heaps: BTreeMap<HeapId, Heap>,
    placements: BTreeMap<PlacementId, Placed>,
    /// For each placement, the queues that read it, each with the position of its last
    /// read. Without those that a later write has waited for: whoever waits for that
    /// write waits for them, too.
    reads: BTreeMap<PlacementId, QueuePlaces>,
    /// The same for writes.
    writes: BTreeMap<PlacementId, QueuePlaces>,
    next_heap: u64,
    next_placement: u64,
    /// Bytes of all heaps in each pool.
    used: Vec<u64>,
    /// All work that the CPU knows to be finished.
    known: QueuePoints,
    calls: BTreeMap<Call, u64>,
    failures: BTreeMap<(Call, u64), BackendError>,
    refusals: Vec<MemoryRefusal>,
    /// The next requests for heaps and whether they are refused. Instead of `refusals`.
    answers: Option<Vec<(PoolId, u64, bool)>>,
    faults: FaultPlan,
}

fn join(into: &mut QueuePoints, other: &QueuePoints) {
    for (a, b) in into.iter_mut().zip(other) {
        *a = (*a).max(*b);
    }
}

fn covers(all: &QueuePoints, some: &QueuePoints) -> bool {
    all.iter().zip(some).all(|(a, b)| a >= b)
}

impl Queue {
    /// The first signal, reached or not, that satisfies a wait for `value`.
    fn signal_for(&self, value: u64) -> Option<Signal> {
        let candidates = self.reached.iter().chain(&self.signals);
        candidates.into_iter().find(|s| s.value >= value).cloned()
    }

    fn value(&self) -> u64 {
        self.reached.as_ref().map_or(0, |s| s.value)
    }

    /// Adds work that takes `cost` and returns its position.
    fn push(&mut self, now: Nanos, cost: Nanos) -> u64 {
        self.last_point += 1;
        self.done_at = self.done_at.max(now.saturating_add(cost));
        self.last_point
    }
}

impl FakeBackend {
    /// A GPU with this many queues, and pools and units as in the settings. Work
    /// takes `latency` until [`set_latency`](Self::set_latency) says otherwise.
    pub fn new(
        clock: Arc<dyn Clock>,
        journal: Arc<Journal>,
        settings: Arc<Settings>,
        queues: u32,
        latency: Nanos,
        faults: FaultPlan,
    ) -> Self {
        let nothing = vec![0; queues as usize];
        let queue = |_| Queue {
            latency,
            after: nothing.clone(),
            ..Queue::default()
        };
        let failures = faults.failing_calls.iter();
        let state = State {
            sight: Sight::Now,
            vain_looks: None,
            queues: (0..queues).map(queue).collect(),
            heaps: BTreeMap::new(),
            placements: BTreeMap::new(),
            reads: BTreeMap::new(),
            writes: BTreeMap::new(),
            next_heap: 1,
            next_placement: 1,
            used: vec![0; settings.pools.len()],
            known: nothing,
            calls: BTreeMap::new(),
            failures: failures.map(|f| ((f.call, f.nth), f.error)).collect(),
            refusals: faults.refusals.clone(),
            answers: None,
            faults,
        };
        Self {
            clock,
            journal,
            settings,
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Work submitted to `queue` from now on takes this long.
    pub fn set_latency(&self, queue: QueueId, latency: Nanos) {
        if let Some(q) = self.lock().queues.get_mut(queue.0 as usize) {
            q.latency = latency;
        }
    }

    /// Work submitted to `queue` from now on is over at this time, however late it is
    /// submitted. Without a time, it takes the latency.
    pub(crate) fn set_done_by(&self, queue: QueueId, at: Option<Nanos>) {
        if let Some(q) = self.lock().queues.get_mut(queue.0 as usize) {
            q.done_by = at;
        }
    }

    /// The last work that `queue` was given.
    pub(crate) fn last_point(&self, queue: QueueId) -> u64 {
        let state = self.lock();
        state
            .queues
            .get(queue.0 as usize)
            .map_or(0, |q| q.last_point)
    }

    /// The values of the signals on `queue` that are still to come at the present time, in
    /// order.
    pub(crate) fn pending(&self, queue: QueueId) -> Vec<u64> {
        let mut state = self.lock();
        state.run_until(self.clock.now(), &self.journal);
        let q = state.queues.get(queue.0 as usize);
        q.map_or(Vec::new(), |q| q.signals.iter().map(|s| s.value).collect())
    }

    /// When a wait for `value` ends. None if it does not have to wait, or fails.
    pub(crate) fn wait_ends(&self, queue: QueueId, value: u64) -> Option<Nanos> {
        let mut state = self.lock();
        state.run_until(self.clock.now(), &self.journal);
        let q = state.queues.get(queue.0 as usize)?;
        let still = q.signals.iter().find(|s| s.value >= value);
        still.filter(|_| q.value() < value).map(|s| s.at)
    }

    /// All signals have come, whether anybody has looked or not.
    pub(crate) fn is_idle(&self) -> bool {
        let state = self.lock();
        let now = self.clock.now();
        let mut signals = state.queues.iter().flat_map(|q| &q.signals);
        signals.all(|signal| signal.at <= now)
    }

    /// Lets the next `count` signals on `queue` pass now, and before them whatever their work
    /// had to wait for on other queues.
    pub(crate) fn pass(&self, queue: QueueId, count: usize) {
        let mut state = self.lock();
        let now = self.clock.now();
        let q = &state.queues[queue.0 as usize];
        if let Some(signal) = count.checked_sub(1).and_then(|i| q.signals.get(i)) {
            let finished = signal.finished.clone();
            state.finish(now, &finished, &self.journal);
        }
    }

    /// Lets everything on `queue` up to this work pass now, as far as it was signalled.
    pub(crate) fn pass_until(&self, queue: QueueId, point: u64) {
        let signals = {
            let state = self.lock();
            let q = &state.queues[queue.0 as usize];
            q.signals.iter().take_while(|s| s.point <= point).count()
        };
        self.pass(queue, signals);
    }

    /// Adds periods without memory.
    pub fn refuse_memory(&self, periods: impl IntoIterator<Item = MemoryRefusal>) {
        self.lock().refusals.extend(periods);
    }

    /// Until the next call of this, requests for heaps are answered like the first one of
    /// the same size in this list that is left. Others are granted if there is room.
    pub(crate) fn answer_requests(&self, answers: Vec<(PoolId, u64, bool)>) {
        self.lock().answers = Some(answers);
    }

    /// Lets the GPU work until `now`.
    pub fn run_until(&self, now: Nanos) {
        self.lock().run_until(now, &self.journal);
    }

    /// From now on, no further fence is reached until [`free_fences`](Self::free_fences) or
    /// until the code waits for one. In a run in real time, a maintenance step then sees the
    /// same fences at each of its looks, as in a replay, where a step takes no time. Returns
    /// the time of the last fence that it can see, which has to be the recorded beginning of
    /// the step: the replay lets it see all fences until then.
    pub(crate) fn fix_fences(&self) -> Nanos {
        let mut state = self.lock();
        let now = self.clock.now();
        state.sight = Sight::Fixed(now);
        now
    }

    /// Time goes on for the fences.
    pub(crate) fn free_fences(&self) {
        self.lock().sight = Sight::Now;
    }

    /// From now on, time goes on while the code asks for fences without news. In a replay
    /// it stands still otherwise, and a shutdown that asks in a loop would never end.
    pub(crate) fn shut_down(&self) {
        self.lock().vain_looks = Some(0);
    }

    /// The code asks for a fence. If it has asked for all of them since the last one was
    /// reached, it waits for the next one: the clock moves there.
    ///
    /// # Panics
    ///
    /// If it asks on and on, although no signal is left.
    fn look(&self) {
        let mut state = self.lock();
        let queues = state.queues.len() as u64;
        let next = state.queues.iter().filter_map(|q| q.signals.front());
        let next = next.map(|signal| signal.at).min();
        let Some(looks) = &mut state.vain_looks else {
            return;
        };
        *looks += 1;
        let looks = *looks;
        drop(state);
        if looks > queues {
            assert!(
                looks < VAIN_LOOKS,
                "it asks for the fence values again and again while it shuts down, \
                 but no signal is left that could change them"
            );
            // It may also give up after some time.
            self.clock
                .sleep_until(next.unwrap_or(self.clock.now() + 1_000_000));
        }
    }

    /// Runs a call: lets the GPU catch up, injects a planned failure or does the
    /// work, and reports an error.
    fn call<T>(
        &self,
        call: Call,
        pool: Option<PoolId>,
        bytes: u64,
        run: impl FnOnce(&mut State, Nanos) -> Result<T, Problem>,
    ) -> Result<T, BackendError> {
        let mut state = self.lock();
        let now = self.clock.now();
        let seen = state.sight(now);
        state.run_until(seen, &self.journal);
        let count = state.calls.entry(call).or_default();
        let nth = *count;
        *count += 1;
        let result = match state.failures.remove(&(call, nth)) {
            Some(error) => Err(error.into()),
            None => run(&mut state, now),
        };
        result.map_err(|Problem { error, why }| {
            self.op(BackendOp::Failed {
                call,
                error,
                why,
                pool,
                bytes,
            });
            error
        })
    }

    /// What is left of a pool.
    fn left(&self, state: &State, pool: PoolId) -> Result<u64, Problem> {
        let found = self.settings.pools.get(pool.0 as usize);
        let found = found.ok_or(invalid("unknown pool"))?;
        Ok(found.bytes - state.used[pool.0 as usize])
    }

    fn op(&self, op: BackendOp) {
        self.journal.add(Observed::Op(op));
    }

    /// The CPU learns what `queue` has finished.
    fn observe(&self, state: &mut State, queue: QueueId) -> Result<u64, Problem> {
        let q = state.queue(queue)?;
        let value = q.value();
        if let Some(signal) = q.reached.clone()
            && !covers(&state.known, &signal.finished)
        {
            join(&mut state.known, &signal.finished);
            let finished = state.known.clone();
            self.op(BackendOp::FenceObserved {
                queue,
                value,
                finished,
            });
        }
        Ok(value)
    }
}

impl State {
    fn queue(&mut self, queue: QueueId) -> Result<&mut Queue, Problem> {
        let q = self.queues.get_mut(queue.0 as usize);
        q.ok_or(invalid("unknown queue"))
    }

    fn sight(&self, now: Nanos) -> Nanos {
        match self.sight {
            Sight::Fixed(seen) => seen,
            _ => now,
        }
    }

    fn run_until(&mut self, now: Nanos, journal: &Journal) {
        loop {
            let next = (0u32..).zip(&self.queues);
            let next = next.filter_map(|(i, q)| Some((q.signals.front()?.at, i)));
            let Some((_, i)) = next.min().filter(|(at, _)| *at <= now) else {
                break;
            };
            self.reach(i, journal);
        }
    }

    /// Everything in `finished` is over at `now`. No signal later than those is reached.
    fn finish(&mut self, now: Nanos, finished: &QueuePoints, journal: &Journal) {
        // In the order in which they would have passed.
        loop {
            let next = (0u32..).zip(&self.queues).filter_map(|(i, q)| {
                let signal = q.signals.front()?;
                covers(finished, &signal.finished).then_some((signal.at, i))
            });
            let Some((_, i)) = next.min() else {
                break;
            };
            let q = &mut self.queues[i as usize];
            if let Some(mut signal) = q.signals.pop_front() {
                signal.at = now;
                if q.signals.is_empty() && q.last_point == signal.point {
                    q.done_at = now;
                }
                q.signals.push_front(signal);
            }
            self.reach(i, journal);
        }
    }

    /// The next signal of a queue passes.
    fn reach(&mut self, queue: u32, journal: &Journal) {
        let q = &mut self.queues[queue as usize];
        if let Some(signal) = q.signals.pop_front() {
            let op = BackendOp::FenceReached {
                queue: QueueId(queue),
                value: signal.value,
                point: signal.point,
                at_ns: signal.at,
            };
            journal.add_at(signal.at, Observed::Op(op));
            q.reached = Some(signal);
            self.vain_looks = self.vain_looks.map(|_| 0);
        }
    }

    fn refuses_heap(&mut self, now: Nanos, pool: PoolId, bytes: u64) -> bool {
        let Some(answers) = &mut self.answers else {
            return self.refuses(now, pool, bytes);
        };
        let same = answers
            .iter()
            .position(|(p, b, _)| (*p, *b) == (pool, bytes));
        same.is_some_and(|i| answers.remove(i).2)
    }

    fn refuses(&self, now: Nanos, pool: PoolId, bytes: u64) -> bool {
        self.refusals.iter().any(|r| {
            let here = r.pool.is_none_or(|p| p == pool);
            here && (r.from..r.until).contains(&now) && bytes >= r.at_least
        })
    }

    /// Lets new work on `queue` start after everything the CPU knows to be
    /// finished, and adds it. Returns its position and what precedes it.
    fn push(
        &mut self,
        queue: QueueId,
        now: Nanos,
        cost: Nanos,
    ) -> Result<(u64, QueuePoints), Problem> {
        let known = self.known.clone();
        let late = self.faults.late_fences.iter();
        let late = late.filter(|l| l.queue == queue && (l.from..l.until).contains(&now));
        let extra: Nanos = late.map(|l| l.extra).sum();
        let q = self.queue(queue)?;
        join(&mut q.after, &known);
        let after = q.after.clone();
        let point = q.push(now, cost.saturating_add(extra));
        q.after[queue.0 as usize] = point;
        Ok((point, after))
    }
}

/// Writes a range of units, unless the last write is not certain to be over: the
/// older write could land later, so its tag has to stay.
fn overwrite(units: &mut [Tag], new: Tag, after: &QueuePoints) {
    for tag in units {
        if after[tag.queue as usize] >= tag.point {
            *tag = new;
        }
    }
}

/// Adds the queues whose last write to some of the units is not certain to be over, each
/// with the position of the latest one.
fn add_running_writes(found: &mut QueuePlaces, units: &[Tag], after: &QueuePoints) {
    for tag in units {
        if after[tag.queue as usize] < tag.point {
            let queue = QueueId(tag.queue);
            match found.iter_mut().find(|(q, _)| *q == queue) {
                Some((_, last)) => *last = tag.point.max(*last),
                None => found.push((queue, tag.point)),
            }
        }
    }
}

/// Checks a read, or a partial write, which leaves the rest of a unit as it was.
/// Returns the first unit with wrong contents.
fn wrong_contents(
    units: &[Tag],
    reader: PlacementId,
    after: &QueuePoints,
) -> Option<(usize, StaleCause)> {
    units.iter().enumerate().find_map(|(i, tag)| {
        if tag.owner != ZEROS && tag.owner != reader.0 {
            let written_by = PlacementId(tag.owner);
            return Some((i, StaleCause::OldContents { written_by }));
        }
        if after[tag.queue as usize] < tag.point {
            let queue = QueueId(tag.queue);
            let point = tag.point;
            return Some((i, StaleCause::NotVisible { queue, point }));
        }
        None
    })
}

impl Backend for FakeBackend {
    fn create_heap(&self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError> {
        self.call(Call::CreateHeap, Some(pool), bytes, |s, now| {
            if bytes == 0 {
                return Err(invalid("empty heap"));
            }
            let left = self.left(s, pool)?;
            if s.refuses_heap(now, pool, bytes) || bytes > left {
                return Err(BackendError::OutOfMemory.into());
            }
            let heap = HeapId(s.next_heap);
            s.next_heap += 1;
            s.used[pool.0 as usize] += bytes;
            let zeros = Tag {
                owner: ZEROS,
                queue: 0,
                point: 0,
            };
            let units = bytes.div_ceil(self.settings.unit_bytes) as usize;
            s.heaps.insert(
                heap,
                Heap {
                    pool,
                    bytes,
                    placements: 0,
                    units: vec![zeros; units],
                },
            );
            self.op(BackendOp::HeapCreated { heap, pool, bytes });
            Ok(heap)
        })
    }

    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError> {
        self.call(Call::DestroyHeap, None, 0, |s, _| {
            let found = s.heaps.get(&heap);
            let found = found.ok_or(invalid("unknown heap"))?;
            if found.placements > 0 {
                return Err(invalid("the heap still holds resources"));
            }
            let (pool, bytes) = (found.pool, found.bytes);
            s.heaps.remove(&heap);
            s.used[pool.0 as usize] -= bytes;
            self.op(BackendOp::HeapDestroyed { heap, bytes });
            Ok(())
        })
    }

    fn place(&self, placement: &Placement) -> Result<PlacementId, BackendError> {
        let Placement {
            heap,
            offset,
            bytes,
            ..
        } = *placement;
        self.call(Call::Place, None, bytes, |s, _| {
            let unit = self.settings.unit_bytes;
            let found = s.heaps.get_mut(&heap);
            let found = found.ok_or(invalid("unknown heap"))?;
            if bytes == 0 || !offset.is_multiple_of(unit) {
                return Err(invalid("empty or misaligned placement"));
            }
            let end = offset.checked_add(bytes).filter(|end| *end <= found.bytes);
            let end = end.ok_or(invalid("placement outside the heap"))?;
            found.placements += 1;
            let id = PlacementId(s.next_placement);
            s.next_placement += 1;
            let placed = Placed {
                heap,
                offset,
                first: (offset / unit) as usize,
                end: end.div_ceil(unit) as usize,
            };
            s.placements.insert(id, placed);
            self.op(BackendOp::Placed {
                placement: id,
                heap,
                offset,
                bytes,
            });
            Ok(id)
        })
    }

    fn unplace(&self, placement: PlacementId) -> Result<(), BackendError> {
        self.call(Call::Unplace, None, 0, |s, _| {
            let placed = s.placements.remove(&placement);
            let placed = placed.ok_or(invalid("unknown placement"))?;
            s.reads.remove(&placement);
            s.writes.remove(&placement);
            if let Some(heap) = s.heaps.get_mut(&placed.heap) {
                heap.placements -= 1;
            }
            self.op(BackendOp::Unplaced { placement });
            Ok(())
        })
    }

    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError> {
        self.call(Call::Submit, None, 0, |s, now| {
            if work
                .accesses
                .iter()
                .any(|a| !s.placements.contains_key(&a.placement))
            {
                return Err(invalid("work uses an unknown placement"));
            }
            let q = s.queue(queue)?;
            let latency = q.done_by.map_or(q.latency, |at| at.saturating_sub(now));
            let (point, after) = s.push(queue, now, latency)?;
            self.op(BackendOp::Submitted {
                queue,
                point,
                accesses: work.accesses.to_vec(),
                after: after.clone(),
            });
            // Within the submission, its own writes are visible, too.
            let mut sees = after;
            sees[queue.0 as usize] = point;
            for &Access { placement, kind } in work.accesses {
                let placed = s.placements[&placement];
                match kind {
                    AccessKind::Touch => {}
                    AccessKind::WriteAll | AccessKind::WritePart => {
                        let mut early = s.reads.remove(&placement).unwrap_or_default();
                        early.retain(|(reader, at)| sees[reader.0 as usize] < *at);
                        let reads = early.iter().map(|early| (*early, Earlier::Reads));
                        let mut written = s.writes.remove(&placement).unwrap_or_default();
                        written.retain(|(writer, at)| sees[writer.0 as usize] < *at);
                        // Zeros and what was here before count, too.
                        let mut writes = written.clone();
                        if let Some(heap) = s.heaps.get(&placed.heap) {
                            add_running_writes(
                                &mut writes,
                                &heap.units[placed.first..placed.end],
                                &sees,
                            );
                        }
                        written.push((queue, point));
                        s.writes.insert(placement, written);
                        let writes = writes.into_iter().map(|early| (early, Earlier::Writes));
                        for ((other, other_at), earlier) in reads.chain(writes) {
                            self.op(BackendOp::UnorderedWrite {
                                queue,
                                point,
                                placement,
                                other,
                                other_at,
                                earlier,
                            });
                        }
                        // Later writes have to wait for these as well.
                        if !early.is_empty() {
                            s.reads.insert(placement, early);
                        }
                    }
                    AccessKind::Read => {
                        let reads = s.reads.entry(placement).or_default();
                        match reads.iter_mut().find(|(q, _)| *q == queue) {
                            Some((_, last)) => *last = point,
                            None => reads.push((queue, point)),
                        }
                    }
                }
                let Some(heap) = s.heaps.get_mut(&placed.heap) else {
                    continue;
                };
                let units = &mut heap.units[placed.first..placed.end];
                let new = Tag {
                    owner: placement.0,
                    queue: queue.0,
                    point,
                };
                match kind {
                    AccessKind::Touch => {}
                    AccessKind::WriteAll => overwrite(units, new, &sees),
                    AccessKind::WritePart => {
                        // Old contents next to the written part stay old.
                        for tag in units {
                            let one = std::slice::from_mut(tag);
                            if wrong_contents(one, placement, &sees).is_none() {
                                one[0] = new;
                            }
                        }
                    }
                    AccessKind::Read => {
                        if let Some((unit, cause)) = wrong_contents(units, placement, &sees) {
                            self.op(BackendOp::StaleRead {
                                queue,
                                point,
                                placement,
                                heap: placed.heap,
                                offset: placed.offset + unit as u64 * self.settings.unit_bytes,
                                cause,
                            });
                        }
                    }
                }
            }
            Ok(())
        })
    }

    fn signal(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        self.call(Call::Signal, None, 0, |s, now| {
            let q = s.queue(queue)?;
            let signal = Signal {
                value,
                point: q.last_point,
                at: q.done_at.max(now),
                finished: q.after.clone(),
            };
            let point = signal.point;
            q.signals.push_back(signal);
            self.op(BackendOp::Signaled {
                queue,
                value,
                point,
            });
            Ok(())
        })
    }

    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        let until = self.call(Call::Wait, None, 0, |s, _| {
            let q = s.queue(queue)?;
            if q.value() >= value {
                return Ok(0);
            }
            let signal = q
                .signal_for(value)
                .ok_or(Problem::from(BackendError::NotSignaled))?;
            Ok(signal.at)
        })?;
        self.clock.sleep_until(until);
        let mut state = self.lock();
        if let Sight::Fixed(seen) = &mut state.sight {
            *seen = until.max(*seen);
        }
        let seen = state.sight(self.clock.now());
        state.run_until(seen, &self.journal);
        self.observe(&mut state, queue)
            .map(drop)
            .map_err(|p| p.error)
    }

    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError> {
        self.call(Call::QueueWait, None, 0, |s, _| {
            s.queue(queue)?;
            let other = s.queue(on)?;
            if value > 0 {
                let signal = other
                    .signal_for(value)
                    .ok_or(Problem::from(BackendError::NotSignaled))?;
                let q = s.queue(queue)?;
                join(&mut q.after, &signal.finished);
                q.done_at = q.done_at.max(signal.at);
            }
            self.op(BackendOp::QueueWaited { queue, on, value });
            Ok(())
        })
    }

    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        self.look();
        self.call(Call::Completed, None, 0, |s, _| self.observe(s, queue))
    }

    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        self.call(Call::CopyZeros, None, bytes, |s, now| {
            let unit = self.settings.unit_bytes;
            let found = s.heaps.get(&heap);
            let found = found.ok_or(invalid("unknown heap"))?;
            if bytes == 0 || !offset.is_multiple_of(unit) {
                return Err(invalid("empty or misaligned range"));
            }
            let end = offset.checked_add(bytes).filter(|end| *end <= found.bytes);
            let end = end.ok_or(invalid("range outside the heap"))?;
            // A start-up cost, then 16 GB/s.
            let (point, after) = s.push(queue, now, 20_000 + bytes / 16)?;
            let mut sees = after.clone();
            sees[queue.0 as usize] = point;
            let new = Tag {
                owner: ZEROS,
                queue: queue.0,
                point,
            };
            if let Some(heap) = s.heaps.get_mut(&heap) {
                let range = (offset / unit) as usize..end.div_ceil(unit) as usize;
                overwrite(&mut heap.units[range], new, &sees);
            }
            self.op(BackendOp::ZerosCopied {
                queue,
                point,
                heap,
                offset,
                bytes,
                after,
            });
            Ok(())
        })
    }

    fn free_memory(&self, pool: PoolId) -> Result<u64, BackendError> {
        self.call(Call::FreeMemory, None, 0, |s, now| {
            let left = self.left(s, pool)?;
            Ok(if s.refuses(now, pool, u64::MAX) {
                0
            } else {
                left
            })
        })
    }
}
