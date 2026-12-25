//! Which resource has which slot, and when a slot may go to another resource.

use crate::heaps::{Heaps, Room};
use crate::{Bug, Config};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use ugv_core::{
    Access, AccessKind, BackendError, Harness, MemoryReport, Nanos, Placement, PlacementId,
};
use ugv_trace::{HeapId, ListId, Memory, Outcome, PoolId, QueueId, ResourceDesc, ResourceId};

/// Slots larger than a shared heap divided by this get a heap of their own.
const SHARING: u64 = 16;
/// How often a call is tried before the code does without it.
const TRIES: u32 = 4;

/// A fence value for each queue. A queue that is not mentioned has the value 0.
/// Few resources are used on more than one or two queues, however many there are.
#[derive(Clone, Default)]
struct Values(Vec<(usize, u64)>);

impl Values {
    fn get(&self, queue: usize) -> u64 {
        let found = self.0.iter().find(|(q, _)| *q == queue);
        found.map_or(0, |(_, value)| *value)
    }

    fn raise(&mut self, queue: usize, value: u64) {
        match self.0.iter_mut().find(|(q, _)| *q == queue) {
            Some((_, old)) => *old = value.max(*old),
            None => self.0.push((queue, value)),
        }
    }
}

/// One memory pool.
#[derive(Default)]
struct Pool {
    heaps: Heaps,
    /// Dead resources that the GPU is done with but that may still come back, the
    /// one whose time is over first on top.
    grace: BinaryHeap<Reverse<(Nanos, Entry)>>,
}

/// One queue and its fence.
#[derive(Default)]
pub struct Queue {
    /// The last value that the queue was successfully told to signal. The next
    /// signal carries this value plus one.
    signaled: u64,
    /// The queue has work that no signal follows yet, so one has to be made up.
    owed: bool,
    /// The last value the fence is known to have reached.
    seen: u64,
    /// The values of the other queues that this one already waits for.
    waited: Values,
    /// Command lists that were not thrown away. Those without a number share one place,
    /// and only until they are submitted.
    lists: BTreeMap<Option<ListId>, List>,
    /// Dead resources that wait for this fence, the lowest value on top.
    waiting: BinaryHeap<Reverse<(u64, Entry)>>,
}

impl Queue {
    /// The value of the next signal, which will cover all work submitted so far.
    pub fn next_value(&self) -> u64 {
        self.signaled + 1
    }

    /// Asks maintenance to signal.
    pub fn owe_signal(&mut self) {
        self.owed = true;
    }
}

/// A command list. Until it is submitted, everything that it uses keeps its slot.
#[derive(Default)]
struct List {
    uses: Vec<Use>,
    submitted: bool,
}

/// A resource. Applications can give its `id` to another one while this one is still here,
/// which gets the next `turn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    id: ResourceId,
    turn: u32,
}

/// One use in a command list, which refers to the slot from then on.
#[derive(Clone, Copy)]
struct Use {
    id: Name,
    kind: AccessKind,
    placement: PlacementId,
}

/// A place in one of the lists of dead resources. It is out of date, and skipped,
/// once the resource has another ticket or is no longer dead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    id: Name,
    ticket: u64,
}

/// A dead resource that is queued for release.
#[derive(Clone, Copy)]
struct Candidate {
    ticket: u64,
    /// When its time to come back is over.
    due: Nanos,
}

struct Slot {
    room: Room,
    bytes: u64,
    placement: PlacementId,
    /// How many bytes at the start still hold what an earlier resource wrote.
    old_bytes: u64,
    /// The fence values after the last uses.
    used: Values,
    /// The queue that wrote last, and the value after that.
    written: Option<(usize, u64)>,
}

impl Slot {
    /// Notes that `queue` is done with the slot when its fence reaches `value`.
    fn note_use(&mut self, queue: usize, value: u64, bug: Option<Bug>) {
        if bug == Some(Bug::LastQueueOnly) {
            self.used = Values::default();
        }
        self.used.raise(queue, value);
    }
}

struct Resource {
    desc: ResourceDesc,
    covered: bool,
    released: bool,
    /// Another resource has its `id` now.
    replaced: bool,
    pins: u32,
    /// Not in use by the application any more.
    dead: bool,
    slot: Option<Slot>,
    /// Uses in recorded work whose fence value is not known yet.
    open: u32,
    candidate: Option<Candidate>,
    /// Its turn came while there were open uses. Goes on when they are closed.
    parked: bool,
}

impl Resource {
    fn is(&self, entry: Entry) -> bool {
        self.dead && self.candidate.is_some_and(|c| c.ticket == entry.ticket)
    }
}

/// Work on its way to a queue.
pub struct Batch {
    queue: usize,
    uses: Vec<Use>,
    /// With [`Bug::ResubmissionForgotten`]: the fence value does not matter.
    again: bool,
    /// The same for the backend.
    pub accesses: Vec<Access>,
}

/// Everything the allocator knows. Always behind the one lock.
pub struct Books {
    config: Config,
    harness: Harness,
    /// The least alignment, and so the least size, of a slot.
    alignment: u64,
    /// The size of a shared heap.
    heap_bytes: u64,
    resources: BTreeMap<Name, Resource>,
    pools: Vec<Pool>,
    pub queues: Vec<Queue>,
    next_ticket: u64,
    /// With [`Bug::WaitsInOrder`], all dead resources, the first to die in front.
    in_order: VecDeque<Entry>,
    /// Slots that could not be freed because a call failed.
    retry: Vec<Entry>,
    /// Heaps that are to be destroyed because a call failed.
    unwanted: Vec<(HeapId, u64)>,
    memory: MemoryReport,
}

fn try_often<T>(mut call: impl FnMut() -> Result<T, BackendError>) -> Result<T, BackendError> {
    let mut result = call();
    for _ in 1..TRIES {
        if result.is_ok() {
            break;
        }
        result = call();
    }
    result
}

impl Books {
    pub fn new(config: Config, harness: Harness) -> Self {
        let settings = &harness.settings;
        let alignment = settings.alignment.max(settings.unit_bytes);
        let heap_bytes = config.heap_bytes.unwrap_or(settings.heap_bytes);
        let (pools, queues) = (settings.pools.len(), harness.queues);
        Self {
            config,
            harness,
            alignment,
            heap_bytes: heap_bytes.next_multiple_of(alignment),
            resources: BTreeMap::new(),
            pools: (0..pools).map(|_| Pool::default()).collect(),
            queues: (0..queues).map(|_| Queue::default()).collect(),
            next_ticket: 0,
            in_order: VecDeque::new(),
            retry: Vec::new(),
            unwanted: Vec::new(),
            memory: MemoryReport::default(),
        }
    }

    pub fn memory(&self) -> MemoryReport {
        self.memory
    }

    fn has(&self, bug: Bug) -> bool {
        self.config.bug == Some(bug)
    }

    /// The size and alignment of the slot for a resource, unless it is absurd.
    fn slot_shape(&self, desc: &ResourceDesc) -> Option<(u64, u64)> {
        let alignment = desc.alignment.max(self.alignment);
        let alignment = alignment.checked_next_power_of_two()?;
        let bytes = desc.bytes.max(1).checked_next_multiple_of(alignment)?;
        Some((bytes, alignment))
    }

    fn report(&self, outcome: Outcome) {
        self.harness.outcomes.report(outcome);
    }

    // ---- What the application does ----

    /// The last resource with this `id`, also if it was replaced.
    fn last(&self, id: ResourceId) -> Option<(Name, &Resource)> {
        let [first, last] = [0, u32::MAX].map(|turn| Name { id, turn });
        let mut all = self.resources.range(first..=last);
        all.next_back().map(|(name, r)| (*name, r))
    }

    fn name(&self, id: ResourceId) -> Option<Name> {
        let last = self.last(id).filter(|(_, r)| !r.replaced);
        last.map(|(name, _)| name)
    }

    /// A resource exists. It gets memory when it is used. If its `id` is still in the
    /// books, that resource is gone, and nothing brings it back. Memory that is mapped
    /// page by page, or that comes from an unknown pool, is none of our business.
    pub fn create(&mut self, id: ResourceId, desc: ResourceDesc) {
        let mut name = Name { id, turn: 0 };
        if let Some((old, _)) = self.last(id) {
            name.turn = old.turn + 1;
            self.change(old, |r| {
                r.replaced = true;
                r.released = true;
                r.pins = 0;
            });
        }
        if desc.memory == Memory::PageMapped || desc.pool.0 as usize >= self.pools.len() {
            return;
        }
        let resource = Resource {
            desc,
            covered: false,
            released: false,
            replaced: false,
            pins: 0,
            dead: false,
            slot: None,
            open: 0,
            candidate: None,
            parked: false,
        };
        self.resources.insert(name, resource);
    }

    pub fn cover(&mut self, id: ResourceId, covered: bool) {
        self.change_newest(id, |r| r.covered = covered);
    }

    pub fn release(&mut self, id: ResourceId) {
        self.change_newest(id, |r| r.released = true);
    }

    pub fn pin(&mut self, id: ResourceId) {
        self.change_newest(id, |r| r.pins = r.pins.saturating_add(1));
    }

    pub fn unpin(&mut self, id: ResourceId) {
        let all = self.has(Bug::OneUnpinEndsAll);
        self.change_newest(id, |r| {
            r.pins = if all { 0 } else { r.pins.saturating_sub(1) };
        });
    }

    fn change_newest(&mut self, id: ResourceId, change: impl FnOnce(&mut Resource)) {
        if let Some(name) = self.name(id) {
            self.change(name, change);
        }
    }

    /// Changes a resource and finds out whether that ends or revives it.
    fn change(&mut self, id: Name, change: impl FnOnce(&mut Resource)) {
        let keep_candidate = self.has(Bug::LostRevivedCandidate);
        let ignore_pins = self.has(Bug::PinsIgnored);
        let Some(r) = self.resources.get_mut(&id) else {
            return;
        };
        change(r);
        let was_dead = r.dead;
        r.dead = (r.covered || r.released) && (r.pins == 0 || ignore_pins);
        let dead = r.dead;
        let Some(slot) = &r.slot else {
            if dead && r.released {
                self.resources.remove(&id);
            }
            return;
        };
        let bytes = slot.bytes;
        match (was_dead, dead) {
            (false, true) => {
                let queued = r.candidate.is_some();
                self.memory.dead_bytes += bytes;
                self.report(Outcome::ResourceEnded { resource: id.id });
                if !queued {
                    self.add_candidate(id);
                }
            }
            (true, false) => {
                if !keep_candidate {
                    r.candidate = None;
                }
                r.parked = false;
                self.memory.dead_bytes -= bytes;
                self.report(Outcome::ResourceRevived { resource: id.id });
            }
            _ => {}
        }
    }

    /// A command list gets something. If it was submitted, it was reset before this, and
    /// what was in it is gone, also if nothing new comes in for lack of memory.
    fn begin(&mut self, queue: usize, list: Option<ListId>) {
        if let Some(list) = self.queues[queue].lists.get_mut(&list)
            && std::mem::take(&mut list.submitted)
        {
            list.uses.clear();
        }
    }

    /// A command list uses a resource. Without memory for it, the use is skipped.
    pub fn record(
        &mut self,
        id: ResourceId,
        (queue_id, list_id): (QueueId, Option<ListId>),
        kind: AccessKind,
    ) {
        let queue = queue_id.0 as usize;
        if queue >= self.queues.len() {
            return;
        }
        self.begin(queue, list_id);
        let Some(id) = self.name(id) else {
            return;
        };
        self.change(id, |r| {
            r.covered = false;
            r.released = false;
        });
        let Some(r) = self.resources.get(&id) else {
            return;
        };
        if r.slot.is_none() {
            let desc = r.desc;
            let slot = self.allocate(id, &desc);
            if let Some(r) = self.resources.get_mut(&id) {
                r.slot = slot;
            }
        }
        let trusting = self.has(Bug::UploadTrustedTooEarly);
        if let Some(r) = self.resources.get_mut(&id)
            && let Some(slot) = &mut r.slot
        {
            if trusting && kind == AccessKind::WriteAll {
                slot.old_bytes = 0;
            }
            r.open += 1;
            let list = self.queues[queue].lists.entry(list_id).or_default();
            let placement = slot.placement;
            list.uses.push(Use {
                id,
                kind,
                placement,
            });
            let Room {
                id: heap, offset, ..
            } = slot.room;
            self.report(Outcome::SlotUsed {
                resource: id.id,
                queue: queue_id,
                list: list_id,
                heap,
                offset,
            });
        }
    }

    /// A command list will not be submitted, or not again.
    pub fn throw_away(&mut self, queue: usize, list: Option<ListId>) {
        let list = self
            .queues
            .get_mut(queue)
            .and_then(|q| q.lists.remove(&list));
        for used in list
            .filter(|l| !l.submitted)
            .into_iter()
            .flat_map(|l| l.uses)
        {
            if self.has(Bug::DiscardDropsOtherHolds)
                && let Some(r) = self.resources.get_mut(&used.id)
            {
                r.open = r.open.min(1);
            }
            self.close_use(used, queue, None);
        }
    }

    // ---- Memory ----

    fn allocate(&mut self, id: Name, desc: &ResourceDesc) -> Option<Slot> {
        let (bytes, alignment) = self.slot_shape(desc)?;
        let room = self.find_room(desc, bytes, alignment)?;
        let pool = desc.pool;
        let old_bytes = self.pool(pool).heaps.take(room, bytes);
        let placed = self.harness.backend.place(&Placement {
            heap: room.id,
            offset: room.offset,
            bytes: desc.bytes.max(1),
            token: id.id.0,
        });
        self.memory.free_bytes -= bytes;
        let Ok(placement) = placed else {
            if !self.has(Bug::LeakAfterFailedPlacement) {
                self.give_back(pool, room, bytes, false);
            }
            return None;
        };
        self.report(Outcome::SlotAllocated {
            resource: id.id,
            heap: room.id,
            offset: room.offset,
            bytes,
        });
        Some(Slot {
            room,
            bytes,
            placement,
            old_bytes,
            used: Values::default(),
            written: None,
        })
    }

    fn pool(&mut self, pool: PoolId) -> &mut Pool {
        &mut self.pools[pool.0 as usize]
    }

    fn find_room(&mut self, desc: &ResourceDesc, bytes: u64, alignment: u64) -> Option<Room> {
        let pool = desc.pool;
        let strategy = self.config.strategy;
        let shared = desc.memory == Memory::Placed && bytes <= self.heap_bytes / SHARING;
        if shared && let Some(room) = self.pool(pool).heaps.find(strategy, bytes, alignment) {
            return Some(room);
        }
        let heap_bytes = if shared { self.heap_bytes } else { bytes };
        match self.add_heap(pool, heap_bytes, !shared) {
            Ok(room) => return Some(room),
            Err(BackendError::OutOfMemory) => {}
            Err(_) => return None,
        }
        // Memory is short, so nobody gets time to come back.
        while let Some(Reverse((_, entry))) = self.pool(pool).grace.pop() {
            if self.route(entry, Nanos::MAX) {
                self.free(entry.id);
            }
            if shared && let Some(room) = self.pool(pool).heaps.find(strategy, bytes, alignment) {
                return Some(room);
            }
        }
        if let Some(spare) = self.pool(pool).heaps.drop_spare() {
            self.destroy(spare);
        }
        self.add_heap(pool, heap_bytes, !shared).ok()
    }

    fn add_heap(
        &mut self,
        pool: PoolId,
        bytes: u64,
        dedicated: bool,
    ) -> Result<Room, BackendError> {
        let heap = self.harness.backend.create_heap(pool, bytes)?;
        self.memory.heap_bytes += bytes;
        self.memory.free_bytes += bytes;
        self.report(Outcome::HeapCreated { heap, pool, bytes });
        Ok(self.pool(pool).heaps.add(heap, bytes, dedicated))
    }

    fn give_back(&mut self, pool: PoolId, room: Room, bytes: u64, used: bool) {
        self.memory.free_bytes += bytes;
        if let Some(heap) = self.pool(pool).heaps.give_back(room, bytes, used) {
            self.destroy(heap);
        }
    }

    fn destroy(&mut self, (heap, bytes): (HeapId, u64)) {
        if self.harness.backend.destroy_heap(heap).is_err() {
            self.unwanted.push((heap, bytes));
            return;
        }
        self.memory.heap_bytes -= bytes;
        self.memory.free_bytes -= bytes;
        self.report(Outcome::HeapDestroyed { heap, bytes });
    }

    /// Frees the slot of a resource. The GPU must be done with it.
    fn free(&mut self, id: Name) {
        let Some(r) = self.resources.get_mut(&id) else {
            return;
        };
        let Some(slot) = &r.slot else {
            return;
        };
        if self.harness.backend.unplace(slot.placement).is_err() {
            if let Some(Candidate { ticket, .. }) = r.candidate {
                self.retry.push(Entry { id, ticket });
            }
            return;
        }
        let (pool, room, bytes) = (r.desc.pool, slot.room, slot.bytes);
        r.slot = None;
        r.candidate = None;
        if r.dead {
            self.memory.dead_bytes -= bytes;
        }
        if r.released {
            self.resources.remove(&id);
        }
        self.report(Outcome::SlotFreed {
            resource: id.id,
            heap: room.id,
            offset: room.offset,
            bytes,
        });
        self.give_back(pool, room, bytes, true);
    }

    // ---- Delayed release ----

    /// Queues a dead resource for release after the grace period.
    fn add_candidate(&mut self, id: Name) {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        let due = self
            .harness
            .clock
            .now()
            .saturating_add(self.config.grace_ns);
        if let Some(r) = self.resources.get_mut(&id) {
            r.candidate = Some(Candidate { ticket, due });
        }
        if self.has(Bug::WaitsInOrder) {
            self.in_order.push_back(Entry { id, ticket });
            return;
        }
        self.free_due(Entry { id, ticket });
    }

    /// Finds out what a candidate has to wait for next and puts it there. Returns
    /// true if there is nothing left at the time `now`, so that the slot can be freed.
    ///
    /// The fences come first and the grace period second. So a resource is looked at
    /// only when it dies, when a fence passes and when it is freed.
    fn route(&mut self, entry: Entry, now: Nanos) -> bool {
        let Some(r) = self.resources.get_mut(&entry.id).filter(|r| r.is(entry)) else {
            return false;
        };
        let (Some(slot), Some(candidate)) = (&r.slot, r.candidate) else {
            return false;
        };
        if r.open > 0 {
            r.parked = true;
            return false;
        }
        for &(queue, value) in &slot.used.0 {
            let queue = &mut self.queues[queue];
            if value > queue.seen {
                queue.waiting.push(Reverse((value, entry)));
                return false;
            }
        }
        if candidate.due > now {
            self.pools[r.desc.pool.0 as usize]
                .grace
                .push(Reverse((candidate.due, entry)));
            return false;
        }
        true
    }

    /// Takes all candidates out of the lists whose slots can be freed now. Looks at
    /// those whose turn has come and, for each list, at one more.
    pub fn take_due(&mut self, examined: &mut u64) -> Vec<Entry> {
        let now = self.harness.clock.now();
        let mut due = std::mem::take(&mut self.retry);
        *examined += due.len() as u64;
        if self.has(Bug::RebuildAndSortEveryStep) {
            due = self.rebuild(examined);
        }
        while let Some(&entry) = self.in_order.front() {
            *examined += 1;
            let waits = self.resources.get(&entry.id).is_some_and(|r| {
                let used = r.slot.iter().flat_map(|slot| &slot.used.0);
                let running = |&(q, value): &(usize, u64)| value > self.queues[q].seen;
                let early = r.candidate.is_some_and(|c| c.due > now);
                r.is(entry) && (r.open > 0 || early || used.copied().any(|u| running(&u)))
            });
            if waits {
                break;
            }
            self.in_order.pop_front();
            if self.route(entry, now) {
                due.push(entry);
            }
        }
        for i in 0..self.queues.len() {
            while let Some(&Reverse((value, entry))) = self.queues[i].waiting.peek() {
                *examined += 1;
                if value > self.queues[i].seen {
                    break;
                }
                self.queues[i].waiting.pop();
                if self.route(entry, now) {
                    due.push(entry);
                }
            }
        }
        for i in 0..self.pools.len() {
            while let Some(&Reverse((at, entry))) = self.pools[i].grace.peek() {
                *examined += 1;
                if at > now {
                    break;
                }
                self.pools[i].grace.pop();
                if self.route(entry, now) {
                    due.push(entry);
                }
            }
        }
        due
    }

    /// Frees the slot of a candidate if there is nothing left to wait for.
    /// [`take_due`](Self::take_due) said so, but the resource may have come back in
    /// the meantime.
    pub fn free_due(&mut self, entry: Entry) {
        let now = self.harness.clock.now();
        if self.route(entry, now) {
            self.free(entry.id);
        }
    }

    /// The same for one that [`take_due`](Self::take_due) returned a moment ago.
    pub fn free_decided(&mut self, entry: Entry) {
        if self.has(Bug::RevivedWhileBeingFreed) {
            self.free(entry.id);
        } else {
            self.free_due(entry);
        }
    }

    /// Fills all lists anew, in the order in which the resources died. Returns those
    /// whose slots can be freed now.
    fn rebuild(&mut self, examined: &mut u64) -> Vec<Entry> {
        for pool in &mut self.pools {
            pool.grace.clear();
        }
        for queue in &mut self.queues {
            queue.waiting.clear();
        }
        let mut all = Vec::new();
        for (&id, r) in &self.resources {
            *examined += 1;
            if let Some(Candidate { ticket, due }) = r.candidate {
                all.push((due, Entry { id, ticket }));
            }
        }
        all.sort_unstable();
        let now = self.harness.clock.now();
        let all = all.into_iter().map(|(_, entry)| entry);
        all.filter(|entry| self.route(*entry, now)).collect()
    }

    /// Tries again to destroy heaps.
    pub fn destroy_unwanted(&mut self, examined: &mut u64) {
        for heap in std::mem::take(&mut self.unwanted) {
            *examined += 1;
            self.destroy(heap);
        }
    }

    // ---- Queues and fences ----

    /// Tells a queue to signal the next value.
    pub fn signal(&mut self, queue: usize) -> Result<(), BackendError> {
        let q = &mut self.queues[queue];
        let value = q.next_value();
        let id = QueueId(queue as u32);
        self.harness.backend.signal(id, value)?;
        q.signaled = value;
        q.owed = false;
        Ok(())
    }

    /// Makes up for missing signals and learns how far the queues are.
    pub fn poll(&mut self, examined: &mut u64) {
        for i in 0..self.queues.len() {
            *examined += 1;
            if self.queues[i].owed {
                // If it fails again, the next step tries again.
                let _ = self.signal(i);
            }
            let q = &mut self.queues[i];
            if q.signaled > q.seen
                && let Ok(value) = self.harness.backend.completed(QueueId(i as u32))
            {
                q.seen = q.seen.max(value);
            }
        }
    }

    /// Lets later work on `queue` see what `on` did up to `value`.
    fn wait_for(&mut self, queue: usize, on: usize, value: u64) -> Result<(), BackendError> {
        if value <= self.queues[on].seen || value <= self.queues[queue].waited.get(on) {
            return Ok(());
        }
        if value > self.queues[on].signaled {
            try_often(|| self.signal(on))?;
        }
        let gpu = &self.harness.backend;
        let [id, on_id] = [queue, on].map(|q| QueueId(q as u32));
        if try_often(|| gpu.queue_wait(id, on_id, value)).is_ok() {
            self.queues[queue].waited.raise(on, value);
        } else {
            try_often(|| gpu.wait(on_id, value))?;
            self.queues[on].seen = self.queues[on].seen.max(value);
        }
        Ok(())
    }

    /// Whether the slot that a use refers to still belongs to its resource.
    fn holds(&self, used: &Use) -> bool {
        let slot = self.resources.get(&used.id).and_then(|r| r.slot.as_ref());
        slot.is_some_and(|slot| slot.placement == used.placement)
    }

    /// Takes the uses of a command list that is submitted. They hold their slots until
    /// they are closed.
    ///
    /// A list keeps no slots between two submissions. If the application has let go of
    /// something in the meantime, it should not have submitted the list again.
    fn take_uses(&mut self, queue: usize, list: Option<ListId>) -> (Vec<Use>, bool) {
        let lists = &mut self.queues[queue].lists;
        if list.is_none() {
            return (lists.remove(&list).unwrap_or_default().uses, false);
        }
        let Some(found) = lists.get_mut(&list) else {
            return (Vec::new(), false);
        };
        let mut uses = found.uses.clone();
        let again = std::mem::replace(&mut found.submitted, true);
        if again {
            uses.retain(|used| self.holds(used));
            for used in &uses {
                if let Some(r) = self.resources.get_mut(&used.id) {
                    r.open += 1;
                }
            }
        }
        (uses, again)
    }

    /// Turns a command list into a batch: zeroes slots with old contents and waits for
    /// other queues. Uses that cannot be made safe are left out. Until the batch is
    /// closed, all its slots stay.
    pub fn prepare(&mut self, queue: usize, list: Option<ListId>) -> Batch {
        let (recorded, again) = self.take_uses(queue, list);
        let mut batch = Batch {
            queue,
            uses: Vec::new(),
            again,
            accesses: Vec::new(),
        };
        let mut uploaded = BTreeSet::new();
        for used in recorded {
            let Use {
                id,
                kind,
                placement,
            } = used;
            if kind == AccessKind::WriteAll {
                uploaded.insert(id);
            }
            let zeroed = uploaded.contains(&id) || self.zero(id, queue).is_ok();
            if zeroed && self.wait_for_others(id, kind, queue).is_ok() {
                batch.uses.push(used);
                batch.accesses.push(Access { placement, kind });
            } else {
                uploaded.remove(&id);
                self.close_use(used, queue, None);
            }
        }
        batch
    }

    /// Overwrites old contents in the slot of a resource.
    fn zero(&mut self, id: Name, queue: usize) -> Result<(), BackendError> {
        if self.has(Bug::ReuseWithoutZeroing) {
            return Ok(());
        }
        let Some(slot) = self.resources.get_mut(&id).and_then(|r| r.slot.as_mut()) else {
            return Ok(());
        };
        if slot.old_bytes == 0 {
            return Ok(());
        }
        let (heap, offset, bytes) = (slot.room.id, slot.room.offset, slot.old_bytes);
        let gpu = &self.harness.backend;
        let queue_id = QueueId(queue as u32);
        let announce = self.config.bug != Some(Bug::ClearNotAnnounced);
        try_often(|| gpu.copy_zeros(queue_id, heap, offset, bytes))?;
        // From now on the queue uses the slot, whatever becomes of the batch.
        let q = &mut self.queues[queue];
        q.owe_signal();
        slot.old_bytes = 0;
        slot.note_use(queue, q.next_value(), self.config.bug);
        if announce {
            slot.written = Some((queue, q.next_value()));
        }
        self.report(Outcome::ZeroingIssued {
            queue: queue_id,
            heap,
            offset,
            bytes,
        });
        Ok(())
    }

    /// Reads wait for the last write, writes for every use.
    fn wait_for_others(
        &mut self,
        id: Name,
        kind: AccessKind,
        queue: usize,
    ) -> Result<(), BackendError> {
        let Some(slot) = self.resources.get(&id).and_then(|r| r.slot.as_ref()) else {
            return Ok(());
        };
        let before: Vec<(usize, u64)> = match kind {
            AccessKind::Touch | AccessKind::Read => slot.written.into_iter().collect(),
            AccessKind::WritePart | AccessKind::WriteAll if self.has(Bug::WriteIgnoresReads) => {
                slot.written.into_iter().collect()
            }
            AccessKind::WritePart | AccessKind::WriteAll if self.has(Bug::WriteIgnoresWrites) => {
                let used = slot.used.0.iter().copied();
                used.filter(|last| slot.written != Some(*last)).collect()
            }
            AccessKind::WritePart | AccessKind::WriteAll => slot.used.0.clone(),
        };
        let mut others = before.into_iter().filter(|(on, _)| *on != queue);
        others.try_for_each(|(on, value)| self.wait_for(queue, on, value))
    }

    /// Notes the fence value that a batch is finished with, or that it never ran.
    pub fn close(&mut self, batch: &Batch, value: Option<u64>) {
        let forget = batch.again && self.has(Bug::ResubmissionForgotten);
        for &used in &batch.uses {
            self.close_use(used, batch.queue, value.filter(|_| !forget));
        }
    }

    fn close_use(&mut self, used: Use, queue: usize, value: Option<u64>) {
        let Use { id, kind, .. } = used;
        let Some(r) = self.resources.get_mut(&id) else {
            return;
        };
        // Never too low without a bug.
        r.open = r.open.saturating_sub(1);
        if let (Some(value), Some(slot)) = (value, &mut r.slot) {
            slot.note_use(queue, value, self.config.bug);
            if matches!(kind, AccessKind::WritePart | AccessKind::WriteAll) {
                slot.written = Some((queue, value));
            }
            if kind == AccessKind::WriteAll {
                slot.old_bytes = 0;
            }
        } else if self.config.bug == Some(Bug::DiscardedUploadTrusted)
            && kind == AccessKind::WriteAll
            && let Some(slot) = &mut r.slot
        {
            slot.old_bytes = 0;
        }
        if r.open == 0
            && std::mem::take(&mut r.parked)
            && let Some(Candidate { ticket, .. }) = r.candidate
        {
            self.free_due(Entry { id, ticket });
        }
    }

    // ---- Shutdown ----

    /// Waits for the GPU and gives back what it can. True if nothing is left.
    pub fn give_everything_back(&mut self) -> bool {
        for i in 0..self.queues.len() {
            for list in self.queues[i].lists.keys().copied().collect::<Vec<_>>() {
                self.throw_away(i, list);
            }
            if self.queues[i].owed && self.signal(i).is_err() {
                continue;
            }
            let q = &mut self.queues[i];
            let id = QueueId(i as u32);
            if q.signaled > q.seen && self.harness.backend.wait(id, q.signaled).is_ok() {
                q.seen = q.signaled;
            }
        }
        let ids: Vec<Name> = self.resources.keys().copied().collect();
        for id in ids {
            let slot = self.resources.get(&id).and_then(|r| r.slot.as_ref());
            let finished = |&(queue, value): &(usize, u64)| value <= self.queues[queue].seen;
            if slot.is_some_and(|s| s.used.0.iter().all(finished)) {
                self.free(id);
            }
        }
        for i in 0..self.pools.len() {
            if let Some(spare) = self.pools[i].heaps.drop_spare() {
                self.destroy(spare);
            }
        }
        self.destroy_unwanted(&mut 0);
        self.memory.heap_bytes == 0
    }
}
