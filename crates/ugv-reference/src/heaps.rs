//! Packs slots into heaps. Pure bookkeeping, without any call to the GPU.

use crate::Strategy;
use std::collections::BTreeMap;
use ugv_trace::HeapId;

/// A place in a heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The number under which [`Heaps`] knows the heap. Older heaps have lower ones.
    heap: u64,
    /// The heap at the backend.
    pub id: HeapId,
    /// Start in the heap.
    pub offset: u64,
}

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
}

impl Heap {
    fn find(&self, bytes: u64, alignment: u64) -> Option<u64> {
        if self.free_bytes < bytes {
            return None;
        }
        self.free.iter().find_map(|(&start, &length)| {
            let offset = start.checked_next_multiple_of(alignment)?;
            (offset.checked_add(bytes)? <= start + length).then_some(offset)
        })
    }

    fn is_empty(&self) -> bool {
        self.free_bytes == self.bytes
    }
}

/// The heaps of one memory pool that can hold slots.
#[derive(Default)]
pub struct Heaps {
    heaps: BTreeMap<u64, Heap>,
    next: u64,
    /// The one empty shared heap that is kept for the next burst.
    spare: Option<u64>,
}

impl Heaps {
    /// Adds an empty heap. Returns the room at its start.
    pub fn add(&mut self, id: HeapId, bytes: u64, dedicated: bool) -> Room {
        let heap = self.next;
        self.next += 1;
        let entry = Heap {
            id,
            bytes,
            dedicated,
            free: BTreeMap::from([(0, bytes)]),
            free_bytes: bytes,
            used_end: 0,
        };
        self.heaps.insert(heap, entry);
        let offset = 0;
        Room { heap, id, offset }
    }

    /// Looks for room in the existing heaps.
    pub fn find(&self, strategy: Strategy, bytes: u64, alignment: u64) -> Option<Room> {
        let mut fitting = self.heaps.iter().filter_map(|(&heap, h)| {
            let offset = h.find(bytes, alignment)?;
            let id = h.id;
            Some((h.free_bytes, Room { heap, id, offset }))
        });
        let found = match strategy {
            Strategy::FirstFit => fitting.next(),
            Strategy::FullestHeap => fitting.min_by_key(|(free_bytes, _)| *free_bytes),
        };
        found.map(|(_, room)| room)
    }

    /// Occupies a range that [`find`](Self::find) or [`add`](Self::add) returned.
    /// Returns how many bytes at its start hold old contents. The rest is zeros.
    pub fn take(&mut self, room: Room, bytes: u64) -> u64 {
        if self.spare == Some(room.heap) {
            self.spare = None;
        }
        let Some(heap) = self.heaps.get_mut(&room.heap) else {
            return 0;
        };
        let end = room.offset + bytes;
        if let Some((&start, &length)) = heap.free.range(..=room.offset).next_back() {
            heap.free.remove(&start);
            if start < room.offset {
                heap.free.insert(start, room.offset - start);
            }
            if end < start + length {
                heap.free.insert(end, start + length - end);
            }
        }
        heap.free_bytes -= bytes;
        heap.used_end.saturating_sub(room.offset).min(bytes)
    }

    /// Frees a range. `used` tells whether the GPU may have written to it.
    /// Returns the heap if it is of no use any more; it is then forgotten here.
    pub fn give_back(&mut self, room: Room, bytes: u64, used: bool) -> Option<(HeapId, u64)> {
        let heap = self.heaps.get_mut(&room.heap)?;
        let (mut start, mut end) = (room.offset, room.offset + bytes);
        if used {
            heap.used_end = heap.used_end.max(end);
        }
        heap.free_bytes += bytes;
        if let Some((&before, &length)) = heap.free.range(..start).next_back()
            && before + length == start
        {
            start = before;
        }
        if let Some(length) = heap.free.remove(&end) {
            end += length;
        }
        heap.free.insert(start, end - start);
        if !heap.is_empty() {
            return None;
        }
        if !heap.dedicated && self.spare.is_none() {
            self.spare = Some(room.heap);
            return None;
        }
        self.remove(room.heap)
    }

    /// Gives up the spare heap, if there is one.
    pub fn drop_spare(&mut self) -> Option<(HeapId, u64)> {
        let spare = self.spare.take()?;
        self.remove(spare)
    }

    fn remove(&mut self, heap: u64) -> Option<(HeapId, u64)> {
        self.heaps.remove(&heap).map(|h| (h.id, h.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1 << 10;

    #[test]
    fn neighbours_merge_and_old_contents_are_known() {
        let mut heaps = Heaps::default();
        let room = heaps.add(HeapId(7), 64 * KIB, false);
        assert_eq!(heaps.take(room, 8 * KIB), 0);
        let find = |heaps: &mut Heaps, bytes, alignment| {
            let room = heaps.find(Strategy::FirstFit, bytes, alignment).unwrap();
            (room, heaps.take(room, bytes))
        };
        let (second, old) = find(&mut heaps, 16 * KIB, 16 * KIB);
        assert_eq!((second.offset, old), (16 * KIB, 0));
        // The gap in front of the aligned slot is used, too.
        let (third, _) = find(&mut heaps, 8 * KIB, 4 * KIB);
        assert_eq!(third.offset, 8 * KIB);

        assert_eq!(heaps.give_back(third, 8 * KIB, true), None);
        assert_eq!(heaps.give_back(second, 16 * KIB, true), None);
        assert_eq!(heaps.give_back(room, 8 * KIB, true), None);
        // One range again, half of it with old contents.
        let (all, old) = find(&mut heaps, 64 * KIB, 4 * KIB);
        assert_eq!((all.offset, old), (0, 32 * KIB));
    }

    #[test]
    fn one_empty_heap_is_kept() {
        let mut heaps = Heaps::default();
        let a = heaps.add(HeapId(1), 64 * KIB, false);
        heaps.take(a, 64 * KIB);
        let b = heaps.add(HeapId(2), 64 * KIB, false);
        heaps.take(b, 64 * KIB);
        let own = heaps.add(HeapId(3), 4 * KIB, true);
        heaps.take(own, 4 * KIB);
        assert_eq!(heaps.give_back(a, 64 * KIB, true), None);
        assert_eq!(
            heaps.give_back(own, 4 * KIB, true),
            Some((HeapId(3), 4 * KIB))
        );
        assert_eq!(
            heaps.give_back(b, 64 * KIB, true),
            Some((HeapId(2), 64 * KIB))
        );
        assert_eq!(heaps.drop_spare(), Some((HeapId(1), 64 * KIB)));
        assert_eq!(heaps.drop_spare(), None);
    }

    #[test]
    fn strategies_differ() {
        let mut heaps = Heaps::default();
        let a = heaps.add(HeapId(1), 64 * KIB, false);
        heaps.take(a, 4 * KIB);
        let b = heaps.add(HeapId(2), 64 * KIB, false);
        heaps.take(b, 32 * KIB);
        let find = |strategy| heaps.find(strategy, 4 * KIB, 4 * KIB).unwrap().id;
        assert_eq!(find(Strategy::FirstFit), HeapId(1));
        assert_eq!(find(Strategy::FullestHeap), HeapId(2));
    }
}
