//! Ranges of addresses, and what is known about each piece of them.

use crate::names::{NEVER, Val};
use std::collections::BTreeMap;

/// A range with one thing in all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece<T> {
    pub from: u64,
    pub to: u64,
    pub what: T,
}

/// What the application's memory holds in one place, as its processor left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub val: Val,
    /// The line of the last certain write, or 0. If a hash shows that this write changed nothing,
    /// `val` is an older name and this stays.
    pub line: u32,
    /// The line of the last write that is only possible, if it is newer than `line`, or 0.
    pub maybe: u32,
    /// The line of the last such write that a hash has undone. It can have written the same bytes
    /// again, and they are newer than what the GPU had written before.
    pub undone: u32,
}

impl Cell {
    /// What a certain write in this line leaves.
    pub fn new(val: Val, line: u32) -> Self {
        Self {
            val,
            line,
            maybe: 0,
            undone: 0,
        }
    }
}

const EMPTY: Cell = Cell {
    val: NEVER,
    line: 0,
    maybe: 0,
    undone: 0,
};

/// The application's memory.
#[derive(Clone, Default)]
pub(crate) struct Space {
    /// The end and the content of each piece, by its beginning.
    map: BTreeMap<u64, (u64, Cell)>,
}

impl Space {
    /// All pieces of a range, without gaps. Equal neighbours are one piece.
    pub fn get(&self, from: u64, to: u64) -> Vec<Piece<Cell>> {
        let mut all: Vec<Piece<Cell>> = Vec::with_capacity(1);
        let mut add = |from: u64, to: u64, what: Cell| match all.last_mut() {
            _ if from >= to => {}
            Some(last) if last.what == what => last.to = to,
            _ => all.push(Piece { from, to, what }),
        };
        let before = self.map.range(..=from).next_back();
        let first = before.filter(|(_, (end, _))| *end > from);
        let inside = self
            .map
            .range(from.saturating_add(1)..to.max(from.saturating_add(1)));
        let mut at = from;
        for (start, (end, cell)) in first.into_iter().chain(inside) {
            let start = (*start).max(from);
            add(at, start, EMPTY);
            at = (*end).min(to);
            add(start, at, *cell);
        }
        add(at, to, EMPTY);
        all
    }

    /// Cuts the piece at this address in two.
    fn cut(&mut self, at: u64) {
        if let Some((_, (end, cell))) = self.map.range_mut(..at).next_back()
            && *end > at
        {
            let rest = (*end, *cell);
            *end = at;
            self.map.insert(at, rest);
        }
    }

    pub fn set(&mut self, from: u64, to: u64, cell: Cell) {
        self.cut(from);
        self.cut(to);
        while let Some(start) = self.map.range(from..to).next().map(|(start, _)| *start) {
            self.map.remove(&start);
        }
        self.map.insert(from, (to, cell));
    }
}

/// Finds all ranges that overlap another one.
pub(crate) struct Overlaps {
    /// Start, end and number, sorted.
    all: Vec<(u64, u64, u32)>,
    /// The largest end in each part of a binary tree over `all`.
    ends: Vec<u64>,
}

impl Overlaps {
    pub fn new(ranges: impl Iterator<Item = (u64, u64)>) -> Self {
        let mut all: Vec<_> = ranges
            .zip(0..)
            .map(|((from, to), i)| (from, to, i))
            .collect();
        all.sort_unstable();
        let size = all.len().next_power_of_two();
        let mut ends = vec![0; 2 * size];
        for (i, (_, to, _)) in all.iter().enumerate() {
            ends[size + i] = *to;
        }
        for i in (1..size).rev() {
            ends[i] = ends[2 * i].max(ends[2 * i + 1]);
        }
        Self { all, ends }
    }

    /// Calls `found` with the number of each range that overlaps this one, ordered by their starts.
    pub fn each(&self, from: u64, to: u64, found: &mut dyn FnMut(u32)) {
        let count = self.all.partition_point(|(start, _, _)| *start < to);
        self.visit(1, 0, self.ends.len() / 2, count, from, found);
    }

    fn visit(
        &self,
        node: usize,
        first: usize,
        size: usize,
        count: usize,
        from: u64,
        found: &mut dyn FnMut(u32),
    ) {
        if first >= count || self.ends[node] <= from {
            return;
        }
        if size == 1 {
            found(self.all[first].2);
            return;
        }
        let half = size / 2;
        self.visit(2 * node, first, half, count, from, found);
        self.visit(2 * node + 1, first + half, half, count, from, found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{NOTHING, ZEROS};

    fn cell(val: Val, line: u32) -> Cell {
        Cell {
            val,
            line,
            maybe: 0,
            undone: 0,
        }
    }

    #[test]
    fn a_write_replaces_only_its_own_range() {
        let mut space = Space::default();
        space.set(10, 50, cell(ZEROS, 1));
        space.set(20, 30, cell(NOTHING, 2));
        let found = space
            .get(0, 60)
            .into_iter()
            .map(|p| (p.from, p.to, p.what.line));
        let found: Vec<_> = found.collect();
        assert_eq!(
            found,
            [
                (0, 10, 0),
                (10, 20, 1),
                (20, 30, 2),
                (30, 50, 1),
                (50, 60, 0)
            ]
        );
        assert_eq!(space.get(22, 25).len(), 1);
        space.set(15, 35, cell(ZEROS, 1));
        assert_eq!(space.get(10, 50).len(), 1);
    }

    #[test]
    fn all_ranges_that_overlap_are_found() {
        let ranges = [(0, 10), (5, 6), (10, 20), (2, 30), (40, 50)];
        let index = Overlaps::new(ranges.into_iter());
        for from in 0..55 {
            for to in from + 1..56 {
                let mut found = Vec::new();
                index.each(from, to, &mut |i| found.push(i as usize));
                found.sort_unstable();
                let all = (0..5).filter(|i| ranges[*i].0 < to && from < ranges[*i].1);
                assert_eq!(found, all.collect::<Vec<_>>());
            }
        }
        Overlaps::new([].into_iter()).each(0, 9, &mut |_| panic!("nothing is there"));
    }
}
