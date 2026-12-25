//! Positions on queues.

use ugv_core::QueuePoints;
use ugv_trace::QueueId;

/// Reads a position from a list with one entry per queue. Missing means 0.
pub(crate) fn at(points: &[u64], queue: QueueId) -> u64 {
    points.get(queue.0 as usize).copied().unwrap_or(0)
}

/// The latest position on each of a few queues, sorted by queue. Sparse, so
/// neither the number of queues nor a strange queue id matters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Points(Vec<(QueueId, u64)>);

impl Points {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (QueueId, u64)> {
        self.0.iter().copied()
    }

    pub fn get(&self, queue: QueueId) -> u64 {
        let found = self.0.binary_search_by_key(&queue, |(q, _)| *q);
        found.map_or(0, |i| self.0[i].1)
    }

    /// Makes the position on `queue` at least `point`.
    pub fn raise(&mut self, queue: QueueId, point: u64) {
        match self.0.binary_search_by_key(&queue, |(q, _)| *q) {
            Ok(i) => self.0[i].1 = self.0[i].1.max(point),
            Err(i) => self.0.insert(i, (queue, point)),
        }
    }

    pub fn join(&mut self, other: &Self) {
        for (queue, point) in other.iter() {
            self.raise(queue, point);
        }
    }

    pub fn join_all(&mut self, other: &QueuePoints) {
        for (queue, &point) in (0..).zip(other.iter()) {
            if point > 0 {
                self.raise(QueueId(queue), point);
            }
        }
    }

    /// The positions here that `known` does not cover.
    pub fn beyond(&self, known: &Self) -> Vec<(QueueId, u64)> {
        self.iter().filter(|(q, p)| known.get(*q) < *p).collect()
    }
}
