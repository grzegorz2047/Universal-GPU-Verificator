use crate::{
    Access, AccessKind, Backend, BackendError, BackendOp, Call, Clock, FaultPlan, Journal,
    MemoryRefusal, Nanos, Observed, Placement, PlacementId, QueuePoints, StaleCause, Work,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use ugv_trace::{HeapId, QueueId};

/// The most queues a [`FakeBackend`] can have.
pub const MAX_QUEUES: usize = 8;

/// Settings of a [`FakeBackend`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FakeConfig {
    /// Number of queues, at most [`MAX_QUEUES`]. Their ids start at 0.
    pub queues: u32,
    /// The size for which memory contents are tracked. Placements start at
    /// multiples of it. A power of two.
    pub unit_bytes: u64,
    /// Total size of all heaps that can exist at once.
    pub budget_bytes: u64,
    /// How long work takes until [`FakeBackend::set_latency`] says otherwise.
    pub latency_ns: Nanos,
}

impl Default for FakeConfig {
    fn default() -> Self {
        Self {
            queues: 2,
            unit_bytes: 4096,
            budget_bytes: 4 << 30,
            latency_ns: 4_000_000,
        }
    }
}

/// A GPU that only keeps books.
///
/// * Every queue does its work in order. A piece of work is finished `latency`
///   after it was submitted, but not before the work ahead of it.
/// * Every unit of memory carries a tag: who wrote it last, on which queue and at
///   which position. A read of memory that somebody else wrote, or whose last
///   write the reading queue does not wait for, is reported as
///   [`BackendOp::StaleRead`].
/// * A queue sees a write if it made the write itself, waited for the writing
///   queue, or was given the work after the CPU had learned that the write is
///   finished.
///
/// Barriers within one queue are not modelled. A unit that is only partly
/// overwritten counts as overwritten.
pub struct FakeBackend {
    clock: Arc<dyn Clock>,
    journal: Arc<Journal>,
    config: FakeConfig,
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

#[derive(Clone, Copy)]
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
    /// Work that is not finished: position and finishing time.
    running: VecDeque<(u64, Nanos)>,
    signals: VecDeque<Signal>,
    reached: Option<Signal>,
}

struct State {
    queues: Vec<Queue>,
    heaps: BTreeMap<HeapId, Heap>,
    placements: BTreeMap<PlacementId, Placed>,
    next_heap: u64,
    next_placement: u64,
    heap_bytes: u64,
    /// All work that the CPU knows to be finished.
    known: QueuePoints,
    calls: BTreeMap<Call, u64>,
    failures: BTreeMap<(Call, u64), BackendError>,
    refusals: Vec<MemoryRefusal>,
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
        candidates.copied().find(|s| s.value >= value)
    }

    fn value(&self) -> u64 {
        self.reached.map_or(0, |s| s.value)
    }

    /// Adds work that takes `cost` and returns its position.
    fn push(&mut self, now: Nanos, cost: Nanos) -> u64 {
        self.last_point += 1;
        self.done_at = self.done_at.max(now.saturating_add(cost));
        self.running.push_back((self.last_point, self.done_at));
        self.last_point
    }
}

impl FakeBackend {
    /// A GPU without any memory in use.
    ///
    /// # Panics
    ///
    /// If the number of queues or the unit size is not supported.
    pub fn new(
        clock: Arc<dyn Clock>,
        journal: Arc<Journal>,
        config: FakeConfig,
        faults: FaultPlan,
    ) -> Self {
        assert!(config.queues as usize <= MAX_QUEUES, "too many queues");
        assert!(config.unit_bytes.is_power_of_two(), "bad unit size");
        let queue = |_| Queue {
            latency: config.latency_ns,
            ..Queue::default()
        };
        let failures = faults.failing_calls.iter();
        let state = State {
            queues: (0..config.queues).map(queue).collect(),
            heaps: BTreeMap::new(),
            placements: BTreeMap::new(),
            next_heap: 1,
            next_placement: 1,
            heap_bytes: 0,
            known: [0; MAX_QUEUES],
            calls: BTreeMap::new(),
            failures: failures.map(|f| ((f.call, f.nth), f.error)).collect(),
            refusals: faults.refusals.clone(),
            faults,
        };
        Self {
            clock,
            journal,
            config,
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

    /// Adds periods without memory.
    pub fn refuse_memory(&self, periods: impl IntoIterator<Item = MemoryRefusal>) {
        self.lock().refusals.extend(periods);
    }

    /// Lets the GPU work until `now`.
    pub fn run_until(&self, now: Nanos) {
        self.lock().run_until(now, &self.journal);
    }

    /// The position of the last work given to `queue` and of the last finished
    /// one. For the harness; the code under test has to use fences.
    pub fn progress(&self, queue: QueueId) -> Option<(u64, u64)> {
        let mut state = self.lock();
        state.run_until(self.clock.now(), &self.journal);
        let q = state.queues.get(queue.0 as usize)?;
        let finished = q.running.front().map_or(q.last_point, |(p, _)| p - 1);
        Some((q.last_point, finished))
    }

    /// Runs a call: lets the GPU catch up, injects a planned failure or does the
    /// work, and reports an error.
    fn call<T>(
        &self,
        call: Call,
        bytes: u64,
        run: impl FnOnce(&mut State, Nanos) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let mut state = self.lock();
        let now = self.clock.now();
        state.run_until(now, &self.journal);
        let count = state.calls.entry(call).or_default();
        let nth = *count;
        *count += 1;
        let result = match state.failures.remove(&(call, nth)) {
            Some(error) => Err(error),
            None => run(&mut state, now),
        };
        if let Err(error) = result {
            self.op(BackendOp::Failed { call, error, bytes });
        }
        result
    }

    fn op(&self, op: BackendOp) {
        self.journal.add(Observed::Op(op));
    }

    /// The CPU learns what `queue` has finished.
    fn observe(&self, state: &mut State, queue: QueueId) -> Result<u64, BackendError> {
        let q = state.queue(queue)?;
        let value = q.value();
        if let Some(signal) = q.reached
            && !covers(&state.known, &signal.finished)
        {
            join(&mut state.known, &signal.finished);
            let finished = state.known;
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
    fn queue(&mut self, queue: QueueId) -> Result<&mut Queue, BackendError> {
        let q = self.queues.get_mut(queue.0 as usize);
        q.ok_or(BackendError::Invalid("unknown queue"))
    }

    fn run_until(&mut self, now: Nanos, journal: &Journal) {
        loop {
            let next = (0u32..).zip(&self.queues);
            let next = next.filter_map(|(i, q)| Some((q.signals.front()?.at, i)));
            let Some((_, i)) = next.min().filter(|(at, _)| *at <= now) else {
                break;
            };
            let q = &mut self.queues[i as usize];
            if let Some(signal) = q.signals.pop_front() {
                q.reached = Some(signal);
                let op = BackendOp::FenceReached {
                    queue: QueueId(i),
                    value: signal.value,
                    point: signal.point,
                };
                journal.add_at(signal.at, Observed::Op(op));
            }
        }
        for q in &mut self.queues {
            while q.running.front().is_some_and(|(_, at)| *at <= now) {
                q.running.pop_front();
            }
        }
    }

    fn refuses(&self, now: Nanos, bytes: u64) -> bool {
        let mut refusals = self.refusals.iter();
        refusals.any(|r| (r.from..r.until).contains(&now) && bytes >= r.at_least)
    }

    /// Lets new work on `queue` start after everything the CPU knows to be
    /// finished, and adds it. Returns its position and what precedes it.
    fn push(
        &mut self,
        queue: QueueId,
        now: Nanos,
        cost: Nanos,
    ) -> Result<(u64, QueuePoints), BackendError> {
        let known = self.known;
        let late = self.faults.late_fences.iter();
        let late = late.filter(|l| l.queue == queue && (l.from..l.until).contains(&now));
        let extra: Nanos = late.map(|l| l.extra).sum();
        let q = self.queue(queue)?;
        join(&mut q.after, &known);
        let after = q.after;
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
    fn create_heap(&self, bytes: u64) -> Result<HeapId, BackendError> {
        self.call(Call::CreateHeap, bytes, |s, now| {
            if bytes == 0 {
                return Err(BackendError::Invalid("empty heap"));
            }
            if s.refuses(now, bytes) || bytes > self.config.budget_bytes - s.heap_bytes {
                return Err(BackendError::OutOfMemory);
            }
            let heap = HeapId(s.next_heap);
            s.next_heap += 1;
            s.heap_bytes += bytes;
            let zeros = Tag {
                owner: ZEROS,
                queue: 0,
                point: 0,
            };
            let units = bytes.div_ceil(self.config.unit_bytes) as usize;
            s.heaps.insert(
                heap,
                Heap {
                    bytes,
                    placements: 0,
                    units: vec![zeros; units],
                },
            );
            self.op(BackendOp::HeapCreated { heap, bytes });
            Ok(heap)
        })
    }

    fn destroy_heap(&self, heap: HeapId) -> Result<(), BackendError> {
        self.call(Call::DestroyHeap, 0, |s, _| {
            let found = s.heaps.get(&heap);
            let found = found.ok_or(BackendError::Invalid("unknown heap"))?;
            if found.placements > 0 {
                return Err(BackendError::Invalid("the heap still holds resources"));
            }
            let bytes = found.bytes;
            s.heaps.remove(&heap);
            s.heap_bytes -= bytes;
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
        self.call(Call::Place, bytes, |s, _| {
            let unit = self.config.unit_bytes;
            let found = s.heaps.get_mut(&heap);
            let found = found.ok_or(BackendError::Invalid("unknown heap"))?;
            if bytes == 0 || !offset.is_multiple_of(unit) {
                return Err(BackendError::Invalid("empty or misaligned placement"));
            }
            let end = offset.checked_add(bytes).filter(|end| *end <= found.bytes);
            let end = end.ok_or(BackendError::Invalid("placement outside the heap"))?;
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
        self.call(Call::Unplace, 0, |s, _| {
            let placed = s.placements.remove(&placement);
            let placed = placed.ok_or(BackendError::Invalid("unknown placement"))?;
            if let Some(heap) = s.heaps.get_mut(&placed.heap) {
                heap.placements -= 1;
            }
            self.op(BackendOp::Unplaced { placement });
            Ok(())
        })
    }

    fn submit(&self, queue: QueueId, work: &Work<'_>) -> Result<(), BackendError> {
        self.call(Call::Submit, 0, |s, now| {
            if work
                .accesses
                .iter()
                .any(|a| !s.placements.contains_key(&a.placement))
            {
                return Err(BackendError::Invalid("work uses an unknown placement"));
            }
            let latency = s.queue(queue)?.latency;
            let (point, after) = s.push(queue, now, latency)?;
            self.op(BackendOp::Submitted {
                queue,
                point,
                accesses: work.accesses.to_vec(),
                after,
            });
            // Within the submission, its own writes are visible, too.
            let mut sees = after;
            sees[queue.0 as usize] = point;
            for &Access { placement, kind } in work.accesses {
                let placed = s.placements[&placement];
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
                                offset: placed.offset + unit as u64 * self.config.unit_bytes,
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
        self.call(Call::Signal, 0, |s, now| {
            let q = s.queue(queue)?;
            let signal = Signal {
                value,
                point: q.last_point,
                at: q.done_at.max(now),
                finished: q.after,
            };
            q.signals.push_back(signal);
            self.op(BackendOp::Signaled {
                queue,
                value,
                point: signal.point,
            });
            Ok(())
        })
    }

    fn wait(&self, queue: QueueId, value: u64) -> Result<(), BackendError> {
        let until = self.call(Call::Wait, 0, |s, now| {
            let q = s.queue(queue)?;
            if q.value() >= value {
                return Ok(now);
            }
            let signal = q.signal_for(value).ok_or(BackendError::NotSignaled)?;
            Ok(signal.at)
        })?;
        self.clock.sleep_until(until);
        let mut state = self.lock();
        state.run_until(self.clock.now(), &self.journal);
        self.observe(&mut state, queue).map(drop)
    }

    fn queue_wait(&self, queue: QueueId, on: QueueId, value: u64) -> Result<(), BackendError> {
        self.call(Call::QueueWait, 0, |s, _| {
            s.queue(queue)?;
            let other = s.queue(on)?;
            if value > 0 {
                let signal = other.signal_for(value).ok_or(BackendError::NotSignaled)?;
                let q = s.queue(queue)?;
                join(&mut q.after, &signal.finished);
                q.done_at = q.done_at.max(signal.at);
            }
            self.op(BackendOp::QueueWaited { queue, on, value });
            Ok(())
        })
    }

    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        self.call(Call::Completed, 0, |s, _| self.observe(s, queue))
    }

    fn copy_zeros(
        &self,
        queue: QueueId,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        self.call(Call::CopyZeros, bytes, |s, now| {
            let unit = self.config.unit_bytes;
            let found = s.heaps.get(&heap);
            let found = found.ok_or(BackendError::Invalid("unknown heap"))?;
            if bytes == 0 || !offset.is_multiple_of(unit) {
                return Err(BackendError::Invalid("empty or misaligned range"));
            }
            let end = offset.checked_add(bytes).filter(|end| *end <= found.bytes);
            let end = end.ok_or(BackendError::Invalid("range outside the heap"))?;
            // A start-up cost, then 16 GB/s.
            let (point, after) = s.push(queue, now, 20_000 + bytes / 16)?;
            let mut sees = after;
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

    fn free_memory(&self) -> Result<u64, BackendError> {
        self.call(Call::FreeMemory, 0, |s, now| {
            if s.refuses(now, u64::MAX) {
                return Ok(0);
            }
            Ok(self.config.budget_bytes - s.heap_bytes)
        })
    }
}
