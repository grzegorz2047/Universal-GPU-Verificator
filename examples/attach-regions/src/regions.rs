//! An allocator that fills regions from front to back.
//!
//! A region is a heap. New resources go to its end; nothing in it is ever reused
//! on its own. Once everything in a region is dead and the GPU is done with it, the
//! region is emptied in one go, and cleared in one go before it is used again. A
//! dead resource can come back at any time until then.
//!
//! Queues wait for each other by region: whoever uses a region waits for the last
//! work of all other queues in it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use ugv_core::{
    Access, AccessKind, Backend, BackendError, OutcomeSink, Placement, PlacementId, Work,
};
use ugv_trace::{HeapId, ListId, Outcome, PoolId, QueueId, ResourceId, Settings};

/// Empty regions that are kept for each pool.
const SPARE: usize = 2;

struct Slot {
    offset: u64,
    bytes: u64,
    dead: bool,
    resource: ResourceId,
}

struct Region {
    pool: PoolId,
    bytes: u64,
    /// Everything before this has been given out.
    used: u64,
    slots: BTreeMap<PlacementId, Slot>,
    live: usize,
    /// Uses in command lists that are not submitted yet.
    pending: usize,
    /// For each queue, the fence value after the last work here.
    last: Vec<u64>,
    /// In the list of empty regions, or waiting for a queue.
    listed: bool,
}

/// A command list, with everything that it uses and where that is.
#[derive(Default)]
struct List {
    uses: Vec<(HeapId, Access)>,
    submitted: bool,
}

struct Queue {
    /// By the number that the application gave them, or none if it has only one. A list
    /// stays here until it is thrown away, because it can be submitted again.
    lists: BTreeMap<Option<ListId>, List>,
    /// The last value that was signalled.
    signaled: u64,
    /// Work was submitted that no signal covers yet. The next one will.
    owes_signal: bool,
    /// For each queue, the value that work here comes after.
    waited: Vec<u64>,
    /// Regions without anything alive, by the value that they wait for.
    waiting: BTreeMap<u64, Vec<HeapId>>,
}

/// The allocator. Callers put it behind a lock.
pub struct Regions {
    gpu: Arc<dyn Backend>,
    outcomes: Arc<dyn OutcomeSink>,
    unit: u64,
    region_bytes: u64,
    queues: Vec<Queue>,
    regions: BTreeMap<HeapId, Region>,
    /// Where each resource is. Another one that had the same name before is not here.
    homes: BTreeMap<ResourceId, (HeapId, PlacementId)>,
    /// For each pool, the region that is being filled.
    open: Vec<Option<HeapId>>,
    /// For each pool, regions with nothing in them.
    spare: Vec<Vec<HeapId>>,
    /// Regions to look at, because everything in them died.
    empty: VecDeque<HeapId>,
}

/// Repeats a call that failed for no lasting reason.
fn retry<T>(mut call: impl FnMut() -> Result<T, BackendError>) -> Result<T, BackendError> {
    for _ in 0..8 {
        match call() {
            Err(BackendError::Failed) => {}
            result => return result,
        }
    }
    call()
}

impl Regions {
    /// An allocator without any memory yet. Regions have the size of a heap,
    /// divided by `divisor`.
    pub fn new(
        settings: &Settings,
        queues: u32,
        divisor: u64,
        gpu: Arc<dyn Backend>,
        outcomes: Arc<dyn OutcomeSink>,
    ) -> Self {
        let unit = settings.unit_bytes.max(settings.alignment);
        let queue = |_| Queue {
            lists: BTreeMap::new(),
            signaled: 0,
            owes_signal: false,
            waited: vec![0; queues as usize],
            waiting: BTreeMap::new(),
        };
        Self {
            gpu,
            outcomes,
            unit,
            region_bytes: (settings.heap_bytes / divisor).next_multiple_of(unit),
            queues: (0..queues).map(queue).collect(),
            regions: BTreeMap::new(),
            homes: BTreeMap::new(),
            open: vec![None; settings.pools.len()],
            spare: vec![Vec::new(); settings.pools.len()],
            empty: VecDeque::new(),
        }
    }

    /// Notes that something is recorded into a command list. If it was submitted, it was
    /// reset before this, and what was in it is gone.
    pub fn begin(&mut self, queue: usize, list: Option<ListId>) {
        if let Some(entry) = self.queues[queue].lists.get_mut(&list)
            && std::mem::take(&mut entry.submitted)
        {
            entry.uses.clear();
        }
    }

    /// Notes that a command list for `queue` uses a resource, which gets memory if it has
    /// none. If there is no memory, the use is left out.
    pub fn use_resource(
        &mut self,
        id: ResourceId,
        (bytes, align, pool): (u64, u64, PoolId),
        (queue, list): (usize, Option<ListId>),
        kind: AccessKind,
    ) {
        // Before anything can go wrong: the list must not be sent with its old contents.
        self.begin(queue, list);
        if !self.homes.contains_key(&id) && self.allocate(id, bytes, align, pool).is_err() {
            return;
        }
        self.revive(id);
        let (home, placement) = self.homes[&id];
        if let Some(region) = self.regions.get_mut(&home) {
            region.pending += 1;
            let access = Access { placement, kind };
            let entry = self.queues[queue].lists.entry(list).or_default();
            entry.uses.push((home, access));
            self.outcomes.report(Outcome::SlotUsed {
                resource: id,
                queue: QueueId(queue as u32),
                list,
                heap: home,
                offset: region.slots[&placement].offset,
            });
        }
    }

    fn allocate(
        &mut self,
        id: ResourceId,
        bytes: u64,
        align: u64,
        pool: PoolId,
    ) -> Result<(), BackendError> {
        let bytes = bytes.next_multiple_of(self.unit);
        let align = align.max(self.unit);
        let index = pool.0 as usize;
        let heap = if bytes > self.region_bytes / 2 {
            // A region of its own, never opened for others.
            self.create(pool, bytes)?
        } else {
            let fits =
                |region: &Region| region.used.next_multiple_of(align) + bytes <= region.bytes;
            let open = self.open[index].filter(|heap| fits(&self.regions[heap]));
            match open {
                Some(heap) => heap,
                None => {
                    let heap = self.empty_region(pool)?;
                    self.open[index] = Some(heap);
                    heap
                }
            }
        };
        let region = self.regions.get_mut(&heap).ok_or(BackendError::Invalid)?;
        let offset = region.used.next_multiple_of(align);
        let place = Placement {
            heap,
            offset,
            bytes,
            token: id.0,
        };
        let placement = match retry(|| self.gpu.place(&place)) {
            Ok(placement) => placement,
            Err(error) => {
                self.list_if_empty(heap);
                return Err(error);
            }
        };
        region.used = offset + bytes;
        region.live += 1;
        let slot = Slot {
            offset,
            bytes,
            dead: false,
            resource: id,
        };
        region.slots.insert(placement, slot);
        self.homes.insert(id, (heap, placement));
        self.outcomes.report(Outcome::SlotAllocated {
            resource: id,
            heap,
            offset,
            bytes,
        });
        Ok(())
    }

    fn create(&mut self, pool: PoolId, bytes: u64) -> Result<HeapId, BackendError> {
        let heap = retry(|| self.gpu.create_heap(pool, bytes))?;
        let region = Region {
            pool,
            bytes,
            used: 0,
            slots: BTreeMap::new(),
            live: 0,
            pending: 0,
            last: vec![0; self.queues.len()],
            listed: false,
        };
        self.regions.insert(heap, region);
        self.outcomes
            .report(Outcome::HeapCreated { heap, pool, bytes });
        Ok(heap)
    }

    /// A region full of zeros: one that was used before, or a new one.
    fn empty_region(&mut self, pool: PoolId) -> Result<HeapId, BackendError> {
        let index = pool.0 as usize;
        let Some(&heap) = self.spare[index].last() else {
            return self.create(pool, self.region_bytes);
        };
        let (offset, bytes) = (0, self.region_bytes);
        let queue = QueueId(0);
        retry(|| self.gpu.copy_zeros(queue, heap, offset, bytes))?;
        self.spare[index].pop();
        if let Some(region) = self.regions.get_mut(&heap) {
            region.last[0] = self.queues[0].signaled + 1;
        }
        self.queues[0].owes_signal = true;
        self.signal(0);
        self.outcomes.report(Outcome::ZeroingIssued {
            queue,
            heap,
            offset,
            bytes,
        });
        Ok(heap)
    }

    /// The resource is not wanted any more.
    pub fn discard(&mut self, id: ResourceId) {
        let Some(&(heap, placement)) = self.homes.get(&id) else {
            return;
        };
        let region = self.regions.get_mut(&heap);
        if let Some(region) = region
            && let Some(slot) = region.slots.get_mut(&placement)
            && !slot.dead
        {
            slot.dead = true;
            region.live -= 1;
            self.outcomes
                .report(Outcome::ResourceEnded { resource: id });
            self.list_if_empty(heap);
        }
    }

    /// The name belongs to another resource from now on, which gets memory of its own.
    pub fn forget(&mut self, id: ResourceId) {
        self.discard(id);
        self.homes.remove(&id);
    }

    /// The resource is wanted again. Nothing happens if its memory is gone.
    pub fn revive(&mut self, id: ResourceId) {
        if let Some((heap, placement)) = self.homes.get(&id)
            && let Some(region) = self.regions.get_mut(heap)
            && let Some(slot) = region.slots.get_mut(placement)
            && slot.dead
        {
            slot.dead = false;
            region.live += 1;
            self.outcomes
                .report(Outcome::ResourceRevived { resource: id });
        }
    }

    fn list_if_empty(&mut self, heap: HeapId) {
        if let Some(region) = self.regions.get_mut(&heap)
            && region.live == 0
            && region.pending == 0
            && !region.listed
        {
            region.listed = true;
            self.empty.push_back(heap);
        }
    }

    /// A command list was reset. It will not be submitted, or not again.
    pub fn throw_away(&mut self, queue: usize, list: Option<ListId>) {
        let list = self.queues[queue].lists.remove(&list);
        let waiting = list.filter(|list| !list.submitted);
        for (heap, _) in waiting.into_iter().flat_map(|list| list.uses) {
            if let Some(region) = self.regions.get_mut(&heap) {
                region.pending -= 1;
            }
            self.list_if_empty(heap);
        }
    }

    /// Submits a command list, for the first time or once more.
    pub fn submit(&mut self, queue: usize, list: Option<ListId>) {
        let entry = self.queues[queue].lists.entry(list).or_default();
        let again = std::mem::replace(&mut entry.submitted, true);
        let mut uses = entry.uses.clone();
        if again {
            // Between two submissions, a list keeps nothing.
            uses.retain(|(heap, access)| {
                let region = self.regions.get(heap);
                region.is_some_and(|region| region.slots.contains_key(&access.placement))
            });
        }
        let mut heaps: Vec<HeapId> = uses.iter().map(|(heap, _)| *heap).collect();
        for heap in heaps.iter().filter(|_| !again) {
            if let Some(region) = self.regions.get_mut(heap) {
                region.pending -= 1;
            }
        }
        heaps.sort_unstable();
        heaps.dedup();
        for other in (0..self.queues.len()).filter(|q| *q != queue) {
            let last = heaps.iter().map(|heap| self.regions[heap].last[other]);
            let value = last.max().unwrap_or(0);
            if value > self.queues[queue].waited[other] {
                self.signal(other);
                let (id, on) = (QueueId(queue as u32), QueueId(other as u32));
                if retry(|| self.gpu.queue_wait(id, on, value)).is_err() {
                    let _ = retry(|| self.gpu.wait(on, value));
                }
                self.queues[queue].waited[other] = value;
            }
        }
        let accesses: Vec<Access> = uses.into_iter().map(|(_, access)| access).collect();
        let work = Work {
            accesses: &accesses,
            token: 0,
        };
        if retry(|| self.gpu.submit(QueueId(queue as u32), &work)).is_ok() {
            let value = self.queues[queue].signaled + 1;
            for heap in &heaps {
                if let Some(region) = self.regions.get_mut(heap) {
                    region.last[queue] = value;
                }
            }
            self.queues[queue].owes_signal = true;
            self.signal(queue);
        }
        for heap in heaps {
            self.list_if_empty(heap);
        }
    }

    fn signal(&mut self, queue: usize) {
        let q = &mut self.queues[queue];
        let value = q.signaled + 1;
        if q.owes_signal && retry(|| self.gpu.signal(QueueId(queue as u32), value)).is_ok() {
            q.signaled = value;
            q.owes_signal = false;
        }
    }

    /// Empties the regions that the GPU is done with. Returns how many regions it
    /// looked at.
    ///
    /// A region waits for one queue after the other, so one that takes long holds back
    /// only what it uses itself.
    pub fn maintain(&mut self) -> u64 {
        let mut reached = Vec::new();
        for queue in 0..self.queues.len() {
            self.signal(queue);
            let value = retry(|| self.gpu.completed(QueueId(queue as u32))).unwrap_or(0);
            let waiting = &mut self.queues[queue].waiting;
            let still = waiting.split_off(&(value + 1));
            let done = std::mem::replace(waiting, still);
            self.empty.extend(done.into_values().flatten());
            reached.push(value);
        }
        let mut examined = 0;
        while let Some(heap) = self.empty.pop_front() {
            examined += 1;
            let Some(region) = self.regions.get_mut(&heap) else {
                continue;
            };
            region.listed = false;
            if region.live > 0 || region.pending > 0 {
                continue;
            }
            match (0..reached.len()).find(|q| region.last[*q] > reached[*q]) {
                Some(queue) => {
                    region.listed = true;
                    let waiting = &mut self.queues[queue].waiting;
                    waiting.entry(region.last[queue]).or_default().push(heap);
                }
                None => self.recycle(heap),
            }
        }
        examined
    }

    /// Takes everything out of a region. Nobody uses it any more.
    fn recycle(&mut self, heap: HeapId) {
        let Some(region) = self.regions.get_mut(&heap) else {
            return;
        };
        for (placement, slot) in std::mem::take(&mut region.slots) {
            let _ = retry(|| self.gpu.unplace(placement));
            if self.homes.get(&slot.resource) == Some(&(heap, placement)) {
                self.homes.remove(&slot.resource);
            }
            self.outcomes.report(Outcome::SlotFreed {
                resource: slot.resource,
                heap,
                offset: slot.offset,
                bytes: slot.bytes,
            });
        }
        region.used = 0;
        let index = region.pool.0 as usize;
        let usual = region.bytes == self.region_bytes;
        if self.open[index] == Some(heap) {
            self.open[index] = None;
        }
        if usual && self.spare[index].len() < SPARE {
            self.spare[index].push(heap);
        } else {
            self.destroy(heap);
        }
    }

    fn destroy(&mut self, heap: HeapId) {
        if retry(|| self.gpu.destroy_heap(heap)).is_ok()
            && let Some(region) = self.regions.remove(&heap)
        {
            let bytes = region.bytes;
            self.outcomes.report(Outcome::HeapDestroyed { heap, bytes });
        }
    }

    /// Bytes in regions, in dead resources and unused.
    pub fn memory(&self) -> (u64, u64, u64) {
        let (mut heaps, mut dead, mut live) = (0, 0, 0);
        for region in self.regions.values() {
            heaps += region.bytes;
            for slot in region.slots.values() {
                *(if slot.dead { &mut dead } else { &mut live }) += slot.bytes;
            }
        }
        (heaps, dead, heaps - dead - live)
    }

    /// Waits for the GPU and destroys everything.
    pub fn shut_down(&mut self) {
        for id in self.homes.keys().copied().collect::<Vec<_>>() {
            self.discard(id);
        }
        for queue in 0..self.queues.len() {
            for list in self.queues[queue].lists.keys().copied().collect::<Vec<_>>() {
                self.throw_away(queue, list);
            }
            self.signal(queue);
            let value = self.queues[queue].signaled;
            let _ = retry(|| self.gpu.wait(QueueId(queue as u32), value));
        }
        for heap in self.regions.keys().copied().collect::<Vec<_>>() {
            self.recycle(heap);
        }
        for heap in self.regions.keys().copied().collect::<Vec<_>>() {
            self.destroy(heap);
        }
        self.empty.clear();
        for queue in &mut self.queues {
            queue.waiting.clear();
        }
    }
}
