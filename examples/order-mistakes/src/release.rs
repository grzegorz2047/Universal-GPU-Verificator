//! The lists of dead resources that wait. They have a lock of their own, so that a long
//! maintenance step does not keep the others from the books.

use crate::books::{Entry, Name};
use crate::heaps::Room;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::ops::Bound;
use ugv_core::{Nanos, PlacementId};

/// The dead resources that wait for the fence of one queue.
#[derive(Default)]
struct Waiting {
    /// By the value that they wait for.
    by_value: BTreeMap<u64, Vec<Entry>>,
    /// Those that wait for this value or a lower one were taken out.
    done: u64,
}

/// A slot that nobody has any more, and which was not given back yet.
#[derive(Clone, Copy)]
pub struct Unused {
    /// Who had it.
    pub name: Name,
    /// What lies in it.
    pub placement: PlacementId,
    /// Where it is.
    pub room: Room,
}

/// Everything that waits.
pub struct Release {
    waiting: Vec<Waiting>,
    /// Those that the GPU is done with but that may still come back, the one whose time is
    /// over first on top.
    grace: BinaryHeap<Reverse<(Nanos, Entry)>>,
    /// Slots that could not be given back because a call failed.
    pub stuck: Vec<Unused>,
}

impl Release {
    pub fn new(queues: u32) -> Self {
        Self {
            waiting: (0..queues).map(|_| Waiting::default()).collect(),
            grace: BinaryHeap::new(),
            stuck: Vec::new(),
        }
    }

    /// `entry` goes on once the fence of `queue` is known to have reached `value`.
    pub fn wait(&mut self, queue: usize, value: u64, entry: Entry) {
        let waiting = &mut self.waiting[queue].by_value;
        waiting.entry(value).or_default().push(entry);
    }

    /// `entry` goes on at the time `due`.
    pub fn wait_until(&mut self, due: Nanos, entry: Entry) {
        self.grace.push(Reverse((due, entry)));
    }

    /// Takes those out that wait for a value which is new since the last time. The fence of
    /// `queue` has reached `seen`.
    pub fn reached(&mut self, queue: usize, seen: u64) -> Vec<Entry> {
        let Waiting { by_value, done } = &mut self.waiting[queue];
        if seen <= *done {
            return Vec::new();
        }
        let new = (Bound::Excluded(*done), Bound::Included(seen));
        let values: Vec<u64> = by_value.range(new).map(|(value, _)| *value).collect();
        *done = seen;
        let found = values.iter().filter_map(|value| by_value.remove(value));
        found.flatten().collect()
    }

    /// Takes one out whose time is over.
    pub fn next_due(&mut self, now: Nanos) -> Option<Entry> {
        let Reverse((due, _)) = self.grace.peek()?;
        if *due > now {
            return None;
        }
        self.grace.pop().map(|Reverse((_, entry))| entry)
    }
}
