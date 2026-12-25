//! Values attached to byte ranges that do not overlap.

use std::collections::BTreeMap;

/// A map from ranges to values. Ranges in it never overlap: whoever adds one has
/// to make room first, with [`evict`](Self::evict) or [`cut`](Self::cut).
pub(crate) struct RangeMap<T> {
    /// Start to end and value.
    ranges: BTreeMap<u64, (u64, T)>,
}

impl<T> Default for RangeMap<T> {
    fn default() -> Self {
        Self {
            ranges: BTreeMap::new(),
        }
    }
}

/// The end of a range. An empty one is treated as one byte, so that it can be
/// found again.
pub(crate) fn end_of(offset: u64, bytes: u64) -> u64 {
    offset.saturating_add(bytes.max(1))
}

impl<T> RangeMap<T> {
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn clear(&mut self) {
        self.ranges.clear();
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (u64, u64, &T)> {
        self.ranges.iter().map(|(s, (e, v))| (*s, *e, v))
    }

    /// The start of the first range that reaches beyond `start`, or `start`.
    fn first(&self, start: u64) -> u64 {
        let before = self.ranges.range(..start).next_back();
        before
            .filter(|(_, (e, _))| *e > start)
            .map_or(start, |(s, _)| *s)
    }

    /// Everything that shares at least one byte with `start..end`, in order.
    pub fn overlapping(
        &self,
        start: u64,
        end: u64,
    ) -> impl DoubleEndedIterator<Item = (u64, u64, &T)> {
        let first = self.first(start);
        let hits = self.ranges.range(first..end.max(first));
        hits.map(|(s, (e, v))| (*s, *e, v))
    }

    pub fn overlapping_mut(&mut self, start: u64, end: u64) -> impl Iterator<Item = &mut T> {
        let first = self.first(start);
        let hits = self.ranges.range_mut(first..end.max(first));
        hits.map(|(_, (_, v))| v)
    }

    /// The value whose range starts at `start`, with its end.
    pub fn get(&self, start: u64) -> Option<(u64, &T)> {
        self.ranges.get(&start).map(|(e, v)| (*e, v))
    }

    pub fn get_mut(&mut self, start: u64) -> Option<&mut T> {
        self.ranges.get_mut(&start).map(|(_, v)| v)
    }

    pub fn remove(&mut self, start: u64) -> Option<(u64, T)> {
        self.ranges.remove(&start)
    }

    /// Removes everything that shares a byte with `start..end`, as a whole.
    pub fn evict(&mut self, start: u64, end: u64) -> Vec<(u64, u64, T)> {
        let hits: Vec<u64> = self.overlapping(start, end).map(|(s, _, _)| s).collect();
        hits.into_iter()
            .filter_map(|s| self.ranges.remove(&s).map(|(e, v)| (s, e, v)))
            .collect()
    }

    /// Adds a range for which there is room.
    pub fn insert(&mut self, start: u64, end: u64, value: T) {
        self.ranges.insert(start, (end, value));
    }
}

impl<T: Clone> RangeMap<T> {
    /// Makes room at `start..end`. Ranges that reach beyond it keep the rest.
    /// Returns what was there.
    pub fn cut(&mut self, start: u64, end: u64) -> Vec<(u64, u64, T)> {
        let mut inside = self.evict(start, end);
        for (s, e, value) in &mut inside {
            if *s < start {
                self.insert(*s, start, value.clone());
                *s = start;
            }
            if *e > end {
                self.insert(end, *e, value.clone());
                *e = end;
            }
        }
        inside
    }
}

impl<T: Clone> RangeMap<T> {
    /// Adds `more` to `start..end`, to whatever is there already.
    pub fn join(&mut self, start: u64, end: u64, more: &T, add: impl Fn(&mut T, &T)) {
        let mut at = start;
        for (s, e, mut both) in self.cut(start, end) {
            if at < s {
                self.insert(at, s, more.clone());
            }
            add(&mut both, more);
            self.insert(s, e, both);
            at = e;
        }
        if at < end {
            self.insert(at, end, more.clone());
        }
    }
}

impl RangeMap<()> {
    /// Adds a range to a set, joined with what it touches.
    pub fn cover(&mut self, mut start: u64, mut end: u64) {
        for (s, e, ()) in self.evict(start.saturating_sub(1), end.saturating_add(1)) {
            start = start.min(s);
            end = end.max(e);
        }
        self.insert(start, end, ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::points::Points;
    use ugv_trace::QueueId;

    fn all<T: Copy>(map: &RangeMap<T>) -> Vec<(u64, u64, T)> {
        map.iter().map(|(s, e, v)| (s, e, *v)).collect()
    }

    #[test]
    fn neighbours_do_not_overlap() {
        let mut map = RangeMap::default();
        map.insert(0, 10, 'a');
        map.insert(10, 20, 'b');
        let hit = |s, e| {
            let hits = map.overlapping(s, e);
            hits.map(|(_, _, v)| *v).collect::<String>()
        };
        assert_eq!(hit(0, 10), "a");
        assert_eq!(hit(9, 11), "ab");
        assert_eq!(hit(10, 11), "b");
        assert_eq!(hit(20, 30), "");
    }

    #[test]
    fn work_is_added_to_what_is_there() {
        let work = |point| {
            let mut work = Points::default();
            work.raise(QueueId(0), point);
            work
        };
        let mut map = RangeMap::default();
        map.join(10, 20, &work(5), Points::join);
        map.join(15, 30, &work(3), Points::join);
        map.join(0, 12, &work(7), Points::join);
        let all = map.iter();
        let all: Vec<_> = all.map(|(s, e, w)| (s, e, w.get(QueueId(0)))).collect();
        assert_eq!(
            all,
            [
                (0, 10, 7),
                (10, 12, 7),
                (12, 15, 5),
                (15, 20, 5),
                (20, 30, 3)
            ]
        );
    }

    #[test]
    fn cutting_keeps_what_sticks_out() {
        let mut map = RangeMap::default();
        map.insert(0, 100, 'a');
        map.cut(40, 60);
        assert_eq!(all(&map), [(0, 40, 'a'), (60, 100, 'a')]);
    }

    #[test]
    fn covering_joins_neighbours() {
        let mut set = RangeMap::default();
        set.cover(0, 10);
        set.cover(20, 30);
        assert_eq!(all(&set), [(0, 10, ()), (20, 30, ())]);
        set.cover(10, 20);
        assert_eq!(all(&set), [(0, 30, ())]);
    }
}
