//! Lifetime code that keeps all rules, in a few designs, with bugs on request.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::{
    Access, AccessKind, BackendError, Harness, MemoryReport, Placement, PlacementId, Subject, Work,
};
use ugv_trace::{
    HeapId, Input, ListId, Outcome, PoolId, QueueId, ResourceDesc, ResourceId, UseKind,
};

/// Dead resources are kept this long in case they come back.
const GRACE: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bug {
    None,
    /// Memory is given back although the copy queue may still use it.
    ForgetsCopyQueue,
    /// Goes by the time since the death instead of by the fences.
    TrustsLuck,
    /// Old contents are not erased.
    NeverZeroes,
    /// Queues do not wait for each other.
    NeverWaits,
    /// The zeroing of free memory is not waited for.
    ForgetsZeroing,
    /// A heap goes although the zeroing in it may still run.
    DropsHeapEarly,
    /// A resource that comes back and dies again is never reclaimed.
    LosesSecondDeath,
    /// Shutdown forgets one resource.
    Leaks,
    /// A freed block is recorded with a page too many.
    FreesTooMuch,
    /// The figure for dead memory is not reduced when a resource comes back.
    MiscountsDead,
    /// The heap goes before the resource in it.
    WrongOrder,
    /// Covered and released resources die although they are pinned.
    IgnoresPins,
    /// Chooses under the lock what to free, and frees it later without another look.
    LooksOnce,
    /// Every n-th step looks at 1 of m waiting resources.
    Scans(u64, u64),
}

#[derive(Clone, Copy, Debug)]
pub struct Design {
    /// Every resource gets its own heap.
    pub dedicated: bool,
    /// Slots are rounded up to this many units.
    pub round: u64,
    /// Outcomes are reported before the operation instead of after it.
    pub report_first: bool,
    /// Memory is zeroed on the copy queue as soon as it is free.
    pub zero_when_freed: bool,
    /// How many heaps make up one of the usual size.
    pub heaps_per_usual: u64,
    /// Reports which slot a command list uses.
    pub names_slots: bool,
    pub bug: Bug,
}

pub const PLAIN: Design = Design {
    dedicated: false,
    round: 1,
    report_first: false,
    zero_when_freed: false,
    heaps_per_usual: 1,
    names_slots: true,
    bug: Bug::None,
};

struct Place {
    heap: HeapId,
    offset: u64,
    bytes: u64,
    placement: PlacementId,
    /// The last work on each queue that uses it.
    last: Vec<u64>,
    /// Holds contents of others.
    dirty: bool,
}

#[derive(Default)]
struct Resource {
    desc: Option<ResourceDesc>,
    place: Option<Place>,
    /// Uses in command lists that wait for their first submission.
    pending: u32,
    pins: u32,
    covered: bool,
    released: bool,
    dead: bool,
    deaths: u64,
}

#[derive(Clone, Copy)]
struct Block {
    bytes: u64,
    dirty: bool,
    /// The zeroing copy that has to be waited for.
    zeroed: u64,
}

struct Heap {
    pool: PoolId,
    bytes: u64,
    free: BTreeMap<u64, Block>,
}

#[derive(Default)]
struct Queue {
    count: u64,
    signaled: u64,
    done: u64,
    /// How far this queue waits for the others.
    waited: Vec<u64>,
}

/// A command list, or what a queue gets without one.
type ListKey = (QueueId, Option<ListId>);

#[derive(Default)]
struct List {
    uses: Vec<(ResourceId, AccessKind)>,
    /// It can be submitted again. Until then, it does not hold its resources.
    submitted: bool,
}

#[derive(Default)]
struct State {
    resources: BTreeMap<ResourceId, Resource>,
    heaps: BTreeMap<HeapId, Heap>,
    queues: Vec<Queue>,
    lists: BTreeMap<ListKey, List>,
    grace: VecDeque<(u64, ResourceId, u64)>,
    waiting: Vec<BTreeSet<(u64, ResourceId, u64)>>,
    /// About to be freed.
    chosen: Vec<(ResourceId, u64)>,
    empty: Vec<HeapId>,
    memory: MemoryReport,
    dead: u64,
    steps: u64,
}

pub struct Sample {
    harness: Harness,
    design: Design,
    state: Mutex<State>,
}

/// Repeats a call that fails for no reason.
fn again<T>(call: impl Fn() -> Result<T, BackendError>) -> Result<T, BackendError> {
    let mut result = call();
    for _ in 0..50 {
        if !matches!(result, Err(BackendError::Failed)) {
            break;
        }
        result = call();
    }
    result
}

fn queue(index: usize) -> QueueId {
    QueueId(index as u32)
}

impl Sample {
    pub fn new(harness: Harness, design: Design) -> Self {
        let queues = harness.queues as usize;
        let mut state = State::default();
        state.queues.resize_with(queues, || Queue {
            waited: vec![0; queues],
            ..Queue::default()
        });
        state.waiting.resize_with(queues, BTreeSet::new);
        Self {
            harness,
            design,
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The queue that zeroes free memory.
    fn copy(&self) -> usize {
        1.min(self.harness.queues as usize - 1)
    }

    fn has(&self, bug: Bug) -> bool {
        self.design.bug == bug
    }

    /// Runs an operation and reports its outcome, in the order of the design.
    fn both(&self, outcome: Outcome, run: impl FnOnce()) {
        if self.design.report_first {
            self.harness.outcomes.report(outcome);
            run();
        } else {
            run();
            self.harness.outcomes.report(outcome);
        }
    }

    fn signal(&self, s: &mut State, q: usize) {
        let count = s.queues[q].count;
        if s.queues[q].signaled < count && self.harness.backend.signal(queue(q), count).is_ok() {
            s.queues[q].signaled = count;
        }
    }

    /// Lets later work on `q` start after the work up to `value` on `other`.
    fn sync(&self, s: &mut State, q: usize, other: usize, value: u64) {
        if other == q || value <= s.queues[other].done || value <= s.queues[q].waited[other] {
            return;
        }
        if self.has(Bug::NeverWaits) {
            return;
        }
        while s.queues[other].signaled < value {
            self.signal(s, other);
        }
        let backend = &self.harness.backend;
        let waited = again(|| backend.queue_wait(queue(q), queue(other), value));
        assert_eq!(waited, Ok(()));
        s.queues[q].waited[other] = value;
    }

    fn zero(&self, s: &mut State, q: usize, heap: HeapId, offset: u64, bytes: u64) -> u64 {
        let backend = &self.harness.backend;
        let copied = again(|| backend.copy_zeros(queue(q), heap, offset, bytes));
        assert_eq!(copied, Ok(()));
        s.queues[q].count += 1;
        s.queues[q].count
    }

    fn create_heap(&self, s: &mut State, pool: PoolId, bytes: u64) -> Option<HeapId> {
        let heap = again(|| self.harness.backend.create_heap(pool, bytes)).ok()?;
        self.harness
            .outcomes
            .report(Outcome::HeapCreated { heap, pool, bytes });
        let block = Block {
            bytes,
            dirty: false,
            zeroed: 0,
        };
        let free = BTreeMap::from([(0, block)]);
        s.heaps.insert(heap, Heap { pool, bytes, free });
        s.memory.heap_bytes += bytes;
        s.memory.free_bytes += bytes;
        Some(heap)
    }

    fn destroy_heap(&self, s: &mut State, heap: HeapId) {
        let Some(gone) = s.heaps.remove(&heap) else {
            return;
        };
        let bytes = gone.bytes;
        s.memory.heap_bytes -= bytes;
        s.memory.free_bytes = s.memory.free_bytes.saturating_sub(bytes);
        self.both(Outcome::HeapDestroyed { heap, bytes }, || {
            let _ = self.harness.backend.destroy_heap(heap);
        });
    }

    /// Takes a block out of the free memory.
    fn take(
        &self,
        s: &mut State,
        pool: PoolId,
        bytes: u64,
        align: u64,
    ) -> Option<(HeapId, u64, Block)> {
        let mut heaps = s.heaps.iter().filter(|(_, h)| h.pool == pool);
        let found = heaps.find_map(|(id, heap)| {
            heap.free.iter().find_map(|(start, block)| {
                let offset = start.next_multiple_of(align);
                (offset + bytes <= start + block.bytes).then_some((*id, *start, offset))
            })
        });
        let (id, start, offset) = match found {
            Some(found) if !self.design.dedicated => found,
            _ => {
                let size = if self.design.dedicated {
                    bytes
                } else {
                    (self.harness.settings.heap_bytes / self.design.heaps_per_usual).max(bytes)
                };
                (self.create_heap(s, pool, size)?, 0, 0)
            }
        };
        let heap = s.heaps.get_mut(&id)?;
        let block = heap.free.remove(&start)?;
        if offset > start {
            let bytes = offset - start;
            heap.free.insert(start, Block { bytes, ..block });
        }
        let (end, block_end) = (offset + bytes, start + block.bytes);
        if block_end > end {
            let bytes = block_end - end;
            heap.free.insert(end, Block { bytes, ..block });
        }
        s.memory.free_bytes = s.memory.free_bytes.saturating_sub(bytes);
        Some((id, offset, block))
    }

    fn put_back(&self, s: &mut State, id: HeapId, mut start: u64, mut block: Block) {
        s.memory.free_bytes += block.bytes;
        if self.has(Bug::FreesTooMuch) {
            block.bytes += self.harness.settings.unit_bytes;
        }
        let Some(heap) = s.heaps.get_mut(&id) else {
            return;
        };
        let before = heap.free.range(..start).next_back().map(|(o, b)| (*o, *b));
        let after = heap.free.range(start..).next().map(|(o, b)| (*o, *b));
        if let Some((offset, other)) = before.filter(|(o, b)| o + b.bytes == start) {
            heap.free.remove(&offset);
            start = offset;
            block = join(block, other);
        }
        if let Some((offset, other)) = after.filter(|(o, _)| start + block.bytes == *o) {
            heap.free.remove(&offset);
            block = join(block, other);
        }
        heap.free.insert(start, block);
        if block.bytes == heap.bytes {
            s.empty.push(id);
        }
    }

    /// Gives a resource memory unless it has some. False if there is none.
    fn ensure(&self, s: &mut State, id: ResourceId) -> bool {
        let Some(resource) = s.resources.get(&id) else {
            return false;
        };
        if resource.place.is_some() {
            return true;
        }
        let Some(desc) = resource.desc else {
            return false;
        };
        let round = self.design.round * self.harness.settings.unit_bytes;
        let align = desc.alignment.max(round);
        let bytes = desc.bytes.next_multiple_of(round);
        let Some((heap, offset, block)) = self.take(s, desc.pool, bytes, align) else {
            return false;
        };
        let wanted = Placement {
            heap,
            offset,
            bytes: desc.bytes,
            token: id.0,
        };
        let report = |_: &()| {
            self.harness.outcomes.report(Outcome::SlotAllocated {
                resource: id,
                heap,
                offset,
                bytes,
            });
        };
        if self.design.report_first {
            report(&());
        }
        let Ok(placement) = again(|| self.harness.backend.place(&wanted)) else {
            return false;
        };
        if !self.design.report_first {
            report(&());
        }
        let mut last = vec![0; s.queues.len()];
        last[self.copy()] = if self.has(Bug::ForgetsZeroing) {
            0
        } else {
            block.zeroed
        };
        if let Some(resource) = s.resources.get_mut(&id) {
            resource.place = Some(Place {
                heap,
                offset,
                bytes,
                placement,
                last,
                dirty: block.dirty,
            });
        }
        true
    }

    fn give_back(&self, s: &mut State, id: ResourceId) {
        let Some(resource) = s.resources.get_mut(&id) else {
            return;
        };
        let was_dead = std::mem::take(&mut resource.dead);
        if resource.released {
            let Some(gone) = s.resources.remove(&id) else {
                return;
            };
            self.free_place(s, id, gone.place, was_dead);
        } else {
            let place = resource.place.take();
            self.free_place(s, id, place, was_dead);
        }
    }

    fn free_place(&self, s: &mut State, id: ResourceId, place: Option<Place>, was_dead: bool) {
        let Some(place) = place else {
            return;
        };
        if was_dead {
            s.memory.dead_bytes -= place.bytes;
            s.dead -= 1;
        }
        let freed = Outcome::SlotFreed {
            resource: id,
            heap: place.heap,
            offset: place.offset,
            bytes: place.bytes,
        };
        self.both(freed, || {
            let _ = self.harness.backend.unplace(place.placement);
        });
        let mut block = Block {
            bytes: place.bytes,
            dirty: true,
            zeroed: place.last[self.copy()],
        };
        if self.design.zero_when_freed && !self.design.dedicated {
            block.zeroed = self.zero(s, self.copy(), place.heap, place.offset, place.bytes);
            block.dirty = false;
        }
        self.put_back(s, place.heap, place.offset, block);
    }

    fn record(&self, id: ResourceId, key: ListKey, kind: AccessKind) {
        self.harness.points.hit("use");
        let mut s = self.lock();
        let list = s.lists.entry(key).or_default();
        if list.submitted {
            *list = List::default();
        }
        if self.ensure(&mut s, id) {
            s.lists.entry(key).or_default().uses.push((id, kind));
            if let Some(resource) = s.resources.get_mut(&id) {
                resource.pending += 1;
                if let Some(place) = resource.place.as_ref().filter(|_| self.design.names_slots) {
                    self.harness.outcomes.report(Outcome::SlotUsed {
                        resource: id,
                        queue: key.0,
                        list: key.1,
                        heap: place.heap,
                        offset: place.offset,
                    });
                }
            }
        }
    }

    fn discard(&self, key: ListKey) {
        let mut s = self.lock();
        let list = s.lists.remove(&key).filter(|list| !list.submitted);
        for (id, _) in list.unwrap_or_default().uses {
            if let Some(resource) = s.resources.get_mut(&id) {
                resource.pending -= 1;
            }
        }
    }

    fn submit(&self, key: ListKey) {
        let mut s = self.lock();
        let s = &mut *s;
        let q = key.0.0 as usize;
        let List { uses, submitted } = s.lists.remove(&key).unwrap_or_default();
        let mut accesses = Vec::new();
        for (id, kind) in &uses {
            let Some(place) = s.resources.get(id).and_then(|r| r.place.as_ref()) else {
                continue;
            };
            let placement = place.placement;
            let (heap, offset, bytes) = (place.heap, place.offset, place.bytes);
            let (before, dirty) = (place.last.clone(), place.dirty);
            for (other, value) in before.into_iter().enumerate() {
                self.sync(s, q, other, value);
            }
            let zeroes = dirty && matches!(kind, AccessKind::Read | AccessKind::WritePart);
            let clean = zeroes || !dirty || *kind == AccessKind::WriteAll;
            let mut last = s.queues[q].count;
            if zeroes && !self.has(Bug::NeverZeroes) {
                last = self.zero(s, q, heap, offset, bytes);
            }
            if let Some(place) = s.resources.get_mut(id).and_then(|r| r.place.as_mut()) {
                place.dirty = !clean;
                place.last[q] = last;
            }
            let kind = *kind;
            accesses.push(Access { placement, kind });
        }
        let work = Work {
            accesses: &accesses,
            token: 0,
        };
        let accepted = again(|| self.harness.backend.submit(queue(q), &work));
        if accepted.is_ok() {
            s.queues[q].count += 1;
        }
        let count = s.queues[q].count;
        for (id, _) in &uses {
            if let Some(resource) = s.resources.get_mut(id) {
                resource.pending -= u32::from(!submitted);
                if let Some(place) = &mut resource.place {
                    place.last[q] = count;
                }
            }
        }
        if key.1.is_some() {
            let submitted = true;
            s.lists.insert(key, List { uses, submitted });
        }
    }

    /// Ends or revives a resource, depending on what is known about it.
    fn update(&self, id: ResourceId, change: impl FnOnce(&mut Resource)) {
        let mut s = self.lock();
        let s = &mut *s;
        let Some(resource) = s.resources.get_mut(&id) else {
            return;
        };
        change(resource);
        let pinned = resource.pins > 0 && !self.has(Bug::IgnoresPins);
        let dead = !pinned && (resource.covered || resource.released);
        let Some(place) = &resource.place else {
            if resource.released {
                s.resources.remove(&id);
            }
            return;
        };
        if dead == resource.dead {
            return;
        }
        resource.dead = dead;
        if dead {
            resource.deaths += 1;
            if resource.deaths == 1 || !self.has(Bug::LosesSecondDeath) {
                let until = self.harness.clock.now() + GRACE;
                s.grace.push_back((until, id, resource.deaths));
            }
            s.memory.dead_bytes += place.bytes;
            s.dead += 1;
            let ended = Outcome::ResourceEnded { resource: id };
            self.harness.outcomes.report(ended);
        } else {
            if !self.has(Bug::MiscountsDead) {
                s.memory.dead_bytes -= place.bytes;
            }
            s.dead -= 1;
            let revived = Outcome::ResourceRevived { resource: id };
            self.harness.outcomes.report(revived);
        }
    }

    /// Reclaims a dead resource or files it under the queue it has to wait for.
    fn reclaim(&self, s: &mut State, id: ResourceId, death: u64) {
        let Some(resource) = s.resources.get(&id) else {
            return;
        };
        if !resource.dead || resource.deaths != death {
            return;
        }
        if resource.pending > 0 {
            let until = self.harness.clock.now() + GRACE;
            s.grace.push_back((until, id, death));
            return;
        }
        let last = resource
            .place
            .as_ref()
            .map_or(Vec::new(), |p| p.last.clone());
        for (q, &last) in last.iter().enumerate() {
            let ignored =
                self.has(Bug::TrustsLuck) || q == self.copy() && self.has(Bug::ForgetsCopyQueue);
            if last > s.queues[q].done && !ignored {
                s.waiting[q].insert((last, id, death));
                return;
            }
        }
        s.chosen.push((id, death));
    }

    /// Frees what was chosen, unless it is wanted again.
    fn free_chosen(&self, s: &mut State, chosen: Vec<(ResourceId, u64)>) {
        for (id, death) in chosen {
            let Some(resource) = s.resources.get(&id) else {
                continue;
            };
            let same = resource.dead && resource.deaths == death;
            if self.has(Bug::LooksOnce) || same && resource.pending == 0 {
                self.give_back(s, id);
            } else if same {
                s.grace.push_back((self.harness.clock.now(), id, death));
            }
        }
    }
}

fn join(a: Block, b: Block) -> Block {
    Block {
        bytes: a.bytes + b.bytes,
        dirty: a.dirty || b.dirty,
        zeroed: a.zeroed.max(b.zeroed),
    }
}

impl Subject for Sample {
    fn input(&self, input: &Input) {
        match *input {
            Input::ResourceCreated { id, desc } => {
                let resource = Resource {
                    desc: Some(desc),
                    ..Resource::default()
                };
                self.lock().resources.insert(id, resource);
            }
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                self.record(id, (queue, list), kind);
            }
            Input::WholeUpload { id, queue, list } => {
                self.record(id, (queue, list), AccessKind::WriteAll);
            }
            Input::Discarded { queue, list } => self.discard((queue, list)),
            Input::Submitted { queue, list, .. } => {
                let q = queue.0 as usize;
                self.submit((queue, list));
                self.harness.points.hit("submitted");
                self.signal(&mut self.lock(), q);
                self.harness.points.hit("signaled");
            }
            Input::Covered { id, .. } => self.update(id, |r| r.covered = true),
            Input::Uncovered { id, .. } => self.update(id, |r| r.covered = false),
            Input::Pinned { id } => self.update(id, |r| r.pins += 1),
            Input::Unpinned { id } => self.update(id, |r| r.pins -= 1),
            Input::Released { id } => {
                self.update(id, |r| r.released = true);
                self.harness.points.hit("released");
            }
            _ => {}
        }
    }

    fn maintain(&self) {
        let mut lock = self.lock();
        let s = &mut *lock;
        let mut examined = 0;
        s.steps += 1;
        if let Bug::Scans(every, part) = self.design.bug
            && s.steps.is_multiple_of(every)
        {
            examined += s.dead / part;
        }
        for q in 0..s.queues.len() {
            self.signal(s, q);
            if let Ok(value) = self.harness.backend.completed(queue(q)) {
                s.queues[q].done = value;
            }
        }
        let now = self.harness.clock.now();
        while s.grace.front().is_some_and(|(until, _, _)| *until <= now) {
            examined += 1;
            if let Some((_, id, death)) = s.grace.pop_front() {
                self.reclaim(s, id, death);
            }
        }
        for q in 0..s.queues.len() {
            let done = s.queues[q].done;
            while s.waiting[q].first().is_some_and(|(v, _, _)| *v <= done) {
                examined += 1;
                if let Some((_, id, death)) = s.waiting[q].pop_first() {
                    self.reclaim(s, id, death);
                }
            }
        }
        let chosen = std::mem::take(&mut s.chosen);
        if !chosen.is_empty() {
            drop(lock);
            self.harness.points.hit("chosen");
            lock = self.lock();
        }
        let s = &mut *lock;
        self.free_chosen(s, chosen);
        for id in std::mem::take(&mut s.empty) {
            examined += 1;
            let Some(heap) = s.heaps.get(&id) else {
                continue;
            };
            let block = heap.free.get(&0).filter(|b| b.bytes == heap.bytes);
            let Some(block) = block else {
                continue;
            };
            if block.zeroed <= s.queues[self.copy()].done || self.has(Bug::DropsHeapEarly) {
                self.destroy_heap(s, id);
            } else {
                s.empty.push(id);
            }
        }
        self.harness.outcomes.report(Outcome::StepDone { examined });
    }

    fn memory(&self) -> MemoryReport {
        self.lock().memory
    }

    fn finish(&self) {
        let mut s = self.lock();
        let s = &mut *s;
        let placed = s.resources.iter().filter(|(_, r)| r.place.is_some());
        let ids: Vec<ResourceId> = placed.map(|(id, _)| *id).collect();
        self.wait_idle(s);
        for id in ids.into_iter().skip(usize::from(self.has(Bug::Leaks))) {
            if self.has(Bug::WrongOrder)
                && let Some(place) = s.resources.get(&id).and_then(|r| r.place.as_ref())
            {
                let _ = self.harness.backend.destroy_heap(place.heap);
            }
            self.give_back(s, id);
        }
        self.wait_idle(s);
        let heaps: Vec<HeapId> = s.heaps.keys().copied().collect();
        for heap in heaps {
            self.destroy_heap(s, heap);
        }
    }
}

impl Sample {
    fn wait_idle(&self, s: &mut State) {
        for q in 0..s.queues.len() {
            let count = s.queues[q].count;
            while s.queues[q].signaled < count {
                self.signal(s, q);
            }
            if count > 0 && self.harness.backend.wait(queue(q), count).is_ok() {
                s.queues[q].done = count;
            }
        }
    }
}
