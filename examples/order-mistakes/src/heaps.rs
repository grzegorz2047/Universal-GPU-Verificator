//! Packs slots into heaps. Everything here is behind the lock of the heaps.

use crate::{Choice, Config, Place};
use std::collections::BTreeMap;
use ugv_core::{BackendError, Harness};
use ugv_trace::{HeapId, Memory, Outcome, PoolId, ResourceDesc, ResourceId};

/// Slots larger than a shared heap divided by this get a heap of their own.
const SHARING: u64 = 16;

/// Which heap receives a new resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Strategy {
    /// The oldest heap with enough room.
    FirstFit,
    /// The heap with the least free memory that still has enough room.
    FullestHeap,
}

impl Strategy {
    /// All strategies.
    pub const ALL: [Self; 2] = [Self::FirstFit, Self::FullestHeap];

    /// The name used in a configuration.
    pub const fn name(self) -> &'static str {
        match self {
            Self::FirstFit => "first-fit",
            Self::FullestHeap => "fullest-heap",
        }
    }
}

/// A place in a heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The pool of the heap.
    pub pool: PoolId,
    /// The number under which [`Heaps`] knows the heap. Older heaps have lower ones.
    heap: u64,
    /// The heap at the backend.
    pub id: HeapId,
    /// Start in the heap.
    pub offset: u64,
    /// Its size.
    pub bytes: u64,
}

#[derive(Clone)]
struct Heap {
    id: HeapId,
    bytes: u64,
    /// Made for a single slot.
    dedicated: bool,
    /// Free ranges: start to length. Neighbours are always merged.
    free: BTreeMap<u64, u64>,
    free_bytes: u64,
    /// Everything from here on has never been used and still contains zeros.
    used_end: u64,
    /// Ranges that nobody gets for now, also if they are free: start to end.
    blocked: BTreeMap<u64, u64>,
}

impl Heap {
    /// The first place at or after `from` that is aligned and not blocked.
    fn unblocked(&self, from: u64, bytes: u64, alignment: u64) -> Option<u64> {
        let mut offset = from.checked_next_multiple_of(alignment)?;
        for (&start, &end) in &self.blocked {
            if start < offset.checked_add(bytes)? && offset < end {
                offset = end.checked_next_multiple_of(alignment)?;
            }
        }
        Some(offset)
    }

    fn find(&self, bytes: u64, alignment: u64) -> Option<u64> {
        if self.free_bytes < bytes {
            return None;
        }
        self.free.iter().find_map(|(&start, &length)| {
            let offset = self.unblocked(start, bytes, alignment)?;
            (offset.checked_add(bytes)? <= start + length).then_some(offset)
        })
    }
}

/// The heaps of one memory pool.
#[derive(Clone, Default)]
struct Pool {
    heaps: BTreeMap<u64, Heap>,
    next: u64,
    /// The one empty shared heap that is kept for the next burst.
    spare: Option<u64>,
}

impl Pool {
    /// Looks for a place in the existing heaps: the heap's number, its id and the offset.
    fn find(&self, strategy: Strategy, bytes: u64, alignment: u64) -> Option<(u64, HeapId, u64)> {
        let mut fitting = self.heaps.iter().filter_map(|(&heap, h)| {
            let offset = h.find(bytes, alignment)?;
            Some((h.free_bytes, (heap, h.id, offset)))
        });
        let found = match strategy {
            Strategy::FirstFit => fitting.next(),
            Strategy::FullestHeap => fitting.min_by_key(|(free_bytes, _)| *free_bytes),
        };
        found.map(|(_, place)| place)
    }

    /// Occupies a free range. Returns how many bytes at its start hold old contents. The rest
    /// is zeros.
    fn take(&mut self, room: Room) -> u64 {
        if self.spare == Some(room.heap) {
            self.spare = None;
        }
        let Some(heap) = self.heaps.get_mut(&room.heap) else {
            return 0;
        };
        let end = room.offset + room.bytes;
        if let Some((&start, &length)) = heap.free.range(..=room.offset).next_back() {
            heap.free.remove(&start);
            if start < room.offset {
                heap.free.insert(start, room.offset - start);
            }
            if end < start + length {
                heap.free.insert(end, start + length - end);
            }
        }
        heap.free_bytes -= room.bytes;
        heap.used_end.saturating_sub(room.offset).min(room.bytes)
    }

    /// Frees a range. `used` tells whether the GPU may have written to it. Returns the heap if
    /// it is of no use any more; it is then forgotten here.
    fn give_back(&mut self, room: Room, used: bool) -> Option<(HeapId, u64)> {
        let heap = self.heaps.get_mut(&room.heap)?;
        let (mut start, mut end) = (room.offset, room.offset + room.bytes);
        if used {
            heap.used_end = heap.used_end.max(end);
        }
        heap.free_bytes += room.bytes;
        if let Some((&before, &length)) = heap.free.range(..start).next_back()
            && before + length == start
        {
            start = before;
        }
        if let Some(length) = heap.free.remove(&end) {
            end += length;
        }
        heap.free.insert(start, end - start);
        if heap.free_bytes < heap.bytes {
            return None;
        }
        if !heap.dedicated && self.spare.is_none() {
            self.spare = Some(room.heap);
            return None;
        }
        self.remove(room.heap)
    }

    /// Gives up the spare heap, if there is one.
    fn drop_spare(&mut self) -> Option<(HeapId, u64)> {
        let spare = self.spare.take()?;
        self.remove(spare)
    }

    fn remove(&mut self, heap: u64) -> Option<(HeapId, u64)> {
        self.heaps.remove(&heap).map(|h| (h.id, h.bytes))
    }
}

/// What a slot for a resource needs.
#[derive(Clone, Copy)]
struct Size {
    bytes: u64,
    alignment: u64,
    /// It goes to a heap with others.
    shared: bool,
}

/// A copy of the heaps of one pool, to look for room for one resource without the lock.
pub struct View {
    pool: Pool,
    id: PoolId,
    strategy: Strategy,
    size: Size,
    /// What all heaps had free, and how often they had changed, when it was made.
    free_bytes: u64,
    changes: u64,
}

impl View {
    /// Room for the resource, if a heap has some.
    pub fn find(&self) -> Option<Room> {
        let Size {
            bytes, alignment, ..
        } = self.size;
        let found = self.pool.find(self.strategy, bytes, alignment);
        let (heap, id, offset) = found.filter(|_| self.size.shared)?;
        Some(Room {
            pool: self.id,
            heap,
            id,
            offset,
            bytes,
        })
    }
}

/// All heaps.
pub struct Heaps {
    choice: Choice,
    harness: Harness,
    strategy: Strategy,
    /// The size of a shared heap.
    shared_bytes: u64,
    /// The least alignment, and so the least size, of a slot.
    alignment: u64,
    pools: Vec<Pool>,
    /// Heaps that are to be destroyed because a call failed.
    unwanted: Vec<(HeapId, u64)>,
    /// Bytes of all heaps.
    pub heap_bytes: u64,
    /// Bytes in them that belong to no slot.
    pub free_bytes: u64,
    /// How often anything in them was taken, given back, made or destroyed.
    changes: u64,
}

impl Heaps {
    pub fn new(config: Config, harness: Harness) -> Self {
        let settings = &harness.settings;
        let alignment = settings.alignment.max(settings.unit_bytes);
        Self {
            choice: config.choice,
            strategy: config.strategy,
            shared_bytes: settings.heap_bytes.next_multiple_of(alignment),
            alignment,
            pools: settings.pools.iter().map(|_| Pool::default()).collect(),
            unwanted: Vec::new(),
            heap_bytes: 0,
            free_bytes: 0,
            changes: 0,
            harness,
        }
    }

    fn pool(&mut self, pool: PoolId) -> &mut Pool {
        &mut self.pools[pool.0 as usize]
    }

    fn size(&self, desc: &ResourceDesc) -> Option<Size> {
        let alignment = desc.alignment.max(self.alignment);
        let alignment = alignment.checked_next_power_of_two()?;
        let bytes = desc.bytes.max(1).checked_next_multiple_of(alignment)?;
        let shared = desc.memory == Memory::Placed && bytes <= self.shared_bytes / SHARING;
        Some(Size {
            bytes,
            alignment,
            shared,
        })
    }

    /// Finds room for a resource and occupies it. Returns it and how many bytes at its start
    /// hold old contents.
    pub fn reserve(&mut self, desc: &ResourceDesc) -> Option<(Room, u64)> {
        let Size {
            bytes,
            alignment,
            shared,
        } = self.size(desc)?;
        let pool = desc.pool;
        let strategy = self.strategy;
        let found = self.pool(pool).find(strategy, bytes, alignment);
        let (heap, id, offset) = match found.filter(|_| shared) {
            Some(found) => found,
            None => self.add_heap(
                pool,
                if shared { self.shared_bytes } else { bytes },
                !shared,
            )?,
        };
        let room = Room {
            pool,
            heap,
            id,
            offset,
            bytes,
        };
        Some(self.occupy(room))
    }

    /// Occupies a room that is free.
    pub fn occupy(&mut self, room: Room) -> (Room, u64) {
        self.free_bytes -= room.bytes;
        self.changes += 1;
        (room, self.pool(room.pool).take(room))
    }

    /// A copy of the heaps in which a resource can be.
    pub fn view(&self, desc: &ResourceDesc) -> Option<View> {
        Some(View {
            pool: self.pools[desc.pool.0 as usize].clone(),
            id: desc.pool,
            strategy: self.strategy,
            size: self.size(desc)?,
            free_bytes: self.free_bytes,
            changes: self.changes,
        })
    }

    /// Whether the heaps are as they were when the copy was made.
    pub fn is_unchanged(&self, view: &View) -> bool {
        if self.choice.mistake(Place::Stamp) {
            return self.free_bytes == view.free_bytes;
        }
        self.changes == view.changes
    }

    /// Whether nobody has any part of this room.
    pub fn is_free(&self, room: Room) -> bool {
        let heap = self.pools[room.pool.0 as usize].heaps.get(&room.heap);
        let range = heap.and_then(|h| h.free.range(..=room.offset).next_back());
        range.is_some_and(|(start, length)| room.offset + room.bytes <= start + length)
    }

    /// Creates an empty heap. If memory is short, the spare one goes first.
    fn add_heap(
        &mut self,
        pool: PoolId,
        bytes: u64,
        dedicated: bool,
    ) -> Option<(u64, HeapId, u64)> {
        let gpu = self.harness.backend.clone();
        let id = match gpu.create_heap(pool, bytes) {
            Err(BackendError::OutOfMemory) => {
                let spare = self.pool(pool).drop_spare()?;
                self.destroy(spare);
                gpu.create_heap(pool, bytes).ok()?
            }
            other => other.ok()?,
        };
        self.heap_bytes += bytes;
        self.free_bytes += bytes;
        self.changes += 1;
        let created = Outcome::HeapCreated {
            heap: id,
            pool,
            bytes,
        };
        self.harness.outcomes.report(created);
        let pool = self.pool(pool);
        let heap = pool.next;
        pool.next += 1;
        let entry = Heap {
            id,
            bytes,
            dedicated,
            free: BTreeMap::from([(0, bytes)]),
            free_bytes: bytes,
            used_end: 0,
            blocked: BTreeMap::new(),
        };
        pool.heaps.insert(heap, entry);
        Some((heap, id, 0))
    }

    /// Others can have the room from now on. `resource` is the one that had it, if anybody
    /// was told.
    pub fn give_back(&mut self, room: Room, resource: Option<ResourceId>) {
        if let Some(resource) = resource {
            self.harness.outcomes.report(Outcome::SlotFreed {
                resource,
                heap: room.id,
                offset: room.offset,
                bytes: room.bytes,
            });
        }
        self.free_bytes += room.bytes;
        self.changes += 1;
        if let Some(heap) = self.pool(room.pool).give_back(room, resource.is_some()) {
            self.destroy(heap);
        }
    }

    /// Nobody gets this room until [`unblock`](Self::unblock), also if it is free.
    pub fn block(&mut self, room: Room) {
        if let Some(heap) = self.pool(room.pool).heaps.get_mut(&room.heap) {
            heap.blocked.insert(room.offset, room.offset + room.bytes);
        }
    }

    pub fn unblock(&mut self, room: Room) {
        if let Some(heap) = self.pool(room.pool).heaps.get_mut(&room.heap) {
            heap.blocked.remove(&room.offset);
        }
    }

    fn destroy(&mut self, (heap, bytes): (HeapId, u64)) {
        if self.harness.backend.destroy_heap(heap).is_err() {
            self.unwanted.push((heap, bytes));
            return;
        }
        self.heap_bytes -= bytes;
        self.free_bytes -= bytes;
        self.changes += 1;
        let destroyed = Outcome::HeapDestroyed { heap, bytes };
        self.harness.outcomes.report(destroyed);
    }

    /// Tries again to destroy heaps.
    pub fn destroy_unwanted(&mut self, examined: &mut u64) {
        for heap in std::mem::take(&mut self.unwanted) {
            *examined += 1;
            self.destroy(heap);
        }
    }

    /// Gives up the heaps that are kept for later.
    pub fn drop_spares(&mut self) {
        for i in 0..self.pools.len() {
            if let Some(spare) = self.pools[i].drop_spare() {
                self.destroy(spare);
            }
        }
    }
}
