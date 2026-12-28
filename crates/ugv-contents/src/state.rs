//! What each piece of a level holds, and what it should hold.

use crate::names::{NOTHING, Named, Names, Val, Why, ZEROS, unknown};
use crate::order::{Order, View};
use crate::record::{Does, Kind, Recording, Run, Source};
use crate::space::{Cell, Overlaps, Piece};
use std::cell::{Cell as Counter, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// For each piece of a range all names that it may have, without repetition.
pub(crate) type Sets = Vec<Piece<Vec<Named>>>;

/// So many writes may be the last one before nobody can follow them any more.
const MANY: usize = 8;
/// So deep a chain of copies is followed if its beginning is not known yet.
const DEEP: usize = 24;
/// So much work is spent on one question.
const LONG: u32 = 20_000;

/// A piece of work that writes to a level or to the application's memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Item {
    pub queue: u32,
    pub run: u32,
    /// The level it writes to, or `MEMORY`.
    pub level: u32,
}

const MEMORY: u32 = u32::MAX;

/// Lists of work, one for each level or each range.
pub(crate) struct Lists {
    starts: Vec<usize>,
    all: Vec<Item>,
}

impl Lists {
    fn new(count: usize, mut found: Vec<(u32, Item)>) -> Self {
        found.sort_unstable();
        let mut starts = Vec::with_capacity(count + 1);
        let mut at = 0;
        for key in 0..count {
            starts.push(at);
            while found.get(at).is_some_and(|(k, _)| *k as usize == key) {
                at += 1;
            }
        }
        starts.push(at);
        let all = found.into_iter().map(|(_, item)| item).collect();
        Self { starts, all }
    }

    pub fn of(&self, key: u32) -> &[Item] {
        &self.all[self.starts[key as usize]..self.starts[key as usize + 1]]
    }

    fn on_queue(&self, key: u32, queue: usize) -> &[Item] {
        let all = self.of(key);
        let begin = all.partition_point(|item| (item.queue as usize) < queue);
        let end = all.partition_point(|item| (item.queue as usize) <= queue);
        &all[begin..end]
    }

    /// Adds to `key` how much of a list a view has seen. Equal numbers mean equal answers.
    pub fn seen(&self, list: u32, view: &View, key: &mut Vec<u32>) {
        if self.of(list).is_empty() {
            return;
        }
        for (queue, (before, until)) in view.before.iter().zip(&view.until).enumerate() {
            let all = self.on_queue(list, queue);
            for bound in [before, until] {
                let count = all.partition_point(|item| item.run < *bound);
                key.push(u32::try_from(count).unwrap_or(u32::MAX));
            }
        }
    }
}

/// A piece of a range, and the writes that may be the last one there.
struct Seen {
    from: u64,
    to: u64,
    items: Vec<Item>,
    /// Those of them that were surely finished. Without any, what was there before may be left.
    sure: Vec<u32>,
}

/// Follows names through all work.
pub(crate) struct State {
    pub recording: Recording,
    pub order: Order,
    pub names: RefCell<Names>,
    /// What fills or changes each level.
    pub content: Lists,
    /// What the application's work on the GPU wrote into each range, through any texture.
    pub written: Lists,
    range_numbers: HashMap<(u64, u64), u32>,
    /// Whether the lines and the queues disagree about the order in one of these lists.
    tangled: Vec<bool>,
    /// The writes of the processor by their range.
    writes: Overlaps,
    /// Which run made a copy for a `written-back`.
    read_backs: HashMap<u32, Vec<u32>>,
    /// Which run gave a name, and in which level.
    pub runs: HashMap<Val, (u32, u32)>,
    /// What work has left in a level, and what it should have left there, if that depends on what
    /// was there before.
    left: HashMap<(u32, u32), [Rc<Sets>; 2]>,
    /// What each `written-back` brought.
    brought: HashMap<u32, Rc<Sets>>,
    spent: Counter<u32>,
}

fn one(from: u64, to: u64, name: Named) -> Sets {
    let what = vec![name];
    vec![Piece { from, to, what }]
}

/// Brings several answers about one range together: each of them may be the right one.
fn union(mut all: Vec<Sets>) -> Sets {
    if all.len() < 2 {
        return all.pop().unwrap_or_default();
    }
    let mut cuts: Vec<u64> = all.iter().flatten().map(|piece| piece.to).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut at = vec![0; all.len()];
    let mut from = all
        .iter()
        .flatten()
        .map(|piece| piece.from)
        .min()
        .unwrap_or(0);
    let mut result = Vec::with_capacity(cuts.len());
    for to in cuts {
        let mut what: Vec<Named> = Vec::new();
        for (at, sets) in at.iter_mut().zip(&all) {
            let Some(piece) = sets.get(*at) else { continue };
            for name in &piece.what {
                if !what.contains(name) {
                    what.push(*name);
                }
            }
            *at += usize::from(piece.to == to);
        }
        if what.len() > MANY {
            what = vec![(unknown(Why::TooMany), 0)];
        }
        result.push(Piece { from, to, what });
        from = to;
    }
    result
}

/// The pieces of `sets` in a range.
fn within(sets: &Sets, from: u64, to: u64) -> Sets {
    let first = sets.partition_point(|piece| piece.to <= from);
    let inside = sets[first..].iter().take_while(|piece| piece.from < to);
    let cut = inside.map(|piece| Piece {
        from: piece.from.max(from),
        to: piece.to.min(to),
        what: piece.what.clone(),
    });
    cut.collect()
}

/// Moves the answer about the source of a copy to where the copy went. `shift` leads from there to
/// the source.
fn moved(sets: Sets, shift: i64) -> Sets {
    let mut sets = sets;
    for piece in &mut sets {
        piece.from = piece.from.wrapping_add_signed(-shift);
        piece.to = piece.to.wrapping_add_signed(-shift);
        for name in &mut piece.what {
            // Zeros belong everywhere.
            if name.0 != ZEROS {
                name.1 += shift;
            }
        }
    }
    sets
}

impl State {
    pub fn new(mut recording: Recording) -> Self {
        let order = Order::new(&recording);
        let names = std::mem::replace(&mut recording.names, Names::new());
        let mut content = Vec::new();
        let mut written = Vec::new();
        let mut read_backs: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut runs = HashMap::new();
        let ranges = Overlaps::new(recording.ranges.iter().copied());
        let mut place = vec![0_usize; recording.units.len()];
        for (i, unit) in order.sorted.iter().enumerate() {
            place[*unit as usize] = i;
        }
        for unit in &order.sorted {
            let queue = u32::try_from(recording.units[*unit as usize].queue).unwrap_or(0);
            for number in recording.runs_of(*unit) {
                let run = recording.runs[number as usize];
                let op = recording.ops[run.op as usize];
                if run.val != NOTHING {
                    for i in 0..op.levels.max(1) {
                        runs.insert(run.val.later(i), (number, op.level + i));
                    }
                }
                let mut add = |from: u64, to: u64, level: u32| {
                    let run = number;
                    let item = Item { queue, run, level };
                    ranges.each(from, to, &mut |range| written.push((range, item)));
                };
                match op.does {
                    Does::Read | Does::PossibleRead => continue,
                    Does::ReadBack => {
                        read_backs.entry(run.op).or_default().push(number);
                        continue;
                    }
                    Does::MemoryWrite(i) => {
                        let write = &recording.memory_writes[i as usize];
                        add(write.from, write.to, MEMORY);
                        continue;
                    }
                    _ => {}
                }
                for level in op.level..op.level + op.levels {
                    if op.does.is_gpu_write() {
                        let (from, to, _) = recording.extent(&op, level);
                        add(from, to, level);
                    }
                    let run = number;
                    content.push((level, Item { queue, run, level }));
                }
            }
        }
        let content = Lists::new(recording.levels.len(), content);
        let written = Lists::new(recording.ranges.len(), written);
        let tangled = (0..recording.ranges.len()).map(|range| {
            let mut all: Vec<_> = written.of(u32::try_from(range).unwrap_or(0)).to_vec();
            let run = |item: &Item| recording.runs[item.run as usize];
            all.sort_by_key(|item| (place[run(item).unit as usize], item.run));
            !all.is_sorted_by_key(|item| run(item).line)
        });
        let tangled = tangled.collect();
        let writes = Overlaps::new(recording.writes.iter().map(|(_, from, to)| (*from, *to)));
        let range_numbers = recording.ranges.iter().copied().zip(0..).collect();
        let mut state = Self {
            range_numbers,
            recording,
            order,
            names: RefCell::new(names),
            content,
            written,
            tangled,
            writes,
            read_backs,
            runs,
            left: HashMap::new(),
            brought: HashMap::new(),
            spent: Counter::new(0),
        };
        state.follow();
        state
    }

    /// Goes through all work in the order in which it ran, and keeps what depends on earlier work.
    fn follow(&mut self) {
        let sorted = std::mem::take(&mut self.order.sorted);
        for unit in &sorted {
            self.follow_backs(self.recording.units[*unit as usize].line);
            for number in self.recording.runs_of(*unit) {
                let run = self.recording.runs[number as usize];
                let op = self.recording.ops[run.op as usize];
                let is_copy = matches!(op.does, Does::FillCopy(_) | Does::GpuCopy(_));
                let write = match op.does {
                    Does::MemoryWrite(i) => Some(&self.recording.memory_writes[i as usize]),
                    _ => None,
                };
                if let Some(write) = write.filter(|write| write.possible) {
                    let (from, to) = (write.from, write.to);
                    let level = MEMORY;
                    let item = Item {
                        queue: 0,
                        run: number,
                        level,
                    };
                    let real = self.after_memory(item, run, from, to, true, 0);
                    let should = self.after_memory(item, run, from, to, false, 0);
                    let both = [Rc::new(real), Rc::new(should)];
                    self.left.insert((number, level), both);
                }
                for level in op.level..op.level + op.levels {
                    let (from, to, some) = self.recording.extent(&op, level);
                    if !(is_copy || some && (op.does.is_gpu_write() || op.does.is_fill())) {
                        continue;
                    }
                    self.spent.set(0);
                    let item = Item {
                        queue: 0,
                        run: number,
                        level,
                    };
                    let holds = self.put(item, from, to, 0);
                    let should = if op.does.is_gpu_write() {
                        self.wrote(item, from, to, 0)
                    } else {
                        Vec::new()
                    };
                    let both = [Rc::new(holds), Rc::new(should)];
                    self.left.insert((number, level), both);
                }
            }
        }
        self.follow_backs(u32::MAX);
        self.order.sorted = sorted;
    }

    /// Keeps what all write-backs before a line brought. What they copied ran before that line.
    fn follow_backs(&mut self, line: u32) {
        while let Some(back) = self.recording.backs.get(self.brought.len()) {
            if back.line >= line {
                return;
            }
            let level = self.recording.ops[back.op as usize].level;
            let level = self.recording.levels[level as usize];
            let number = u32::try_from(self.brought.len()).unwrap_or(u32::MAX);
            self.spent.set(0);
            let sets = self.read_back(number, level.from, level.to, 0);
            self.brought.insert(number, Rc::new(sets));
        }
    }

    /// Stops a question that takes too long.
    fn is_too_long(&self, depth: usize) -> bool {
        self.spent.set(self.spent.get() + 1);
        depth > DEEP || self.spent.get() > LONG
    }

    pub fn begin(&self) {
        self.spent.set(0);
    }

    fn extent_of(&self, item: Item) -> (u64, u64) {
        let run = self.recording.runs[item.run as usize];
        let op = &self.recording.ops[run.op as usize];
        if let Does::MemoryWrite(i) = op.does {
            let write = &self.recording.memory_writes[i as usize];
            return (write.from, write.to);
        }
        let (from, to, _) = self.recording.extent(op, item.level);
        (from, to)
    }

    /// Finds the writes that may be the last one in each piece of a range.
    fn visible(
        &self,
        lists: &Lists,
        list: u32,
        view: &View,
        (from, to): (u64, u64),
        wanted: &dyn Fn(Item) -> bool,
    ) -> Vec<Seen> {
        let mut pieces = vec![Seen {
            from,
            to,
            items: Vec::new(),
            sure: Vec::new(),
        }];
        if lists.of(list).is_empty() {
            return pieces;
        }
        for (queue, (before, until)) in view.before.iter().zip(&view.until).enumerate() {
            let all = lists.on_queue(list, queue);
            let end = all.partition_point(|item| item.run < *until);
            for item in all[..end].iter().rev().filter(|item| wanted(**item)) {
                let is_hidden = |by: &Vec<u32>| {
                    let mut by = by.iter();
                    by.any(|by| self.order.is_before(&self.recording, item.run, *by))
                };
                // Whatever comes earlier on this queue is hidden, too.
                if pieces.iter().all(|piece| is_hidden(&piece.sure)) {
                    break;
                }
                let (a, b) = self.extent_of(*item);
                if b <= from || to <= a {
                    continue;
                }
                for at in [a, b] {
                    let found = pieces.iter().position(|p| p.from < at && at < p.to);
                    if let Some(i) = found {
                        let piece = &mut pieces[i];
                        let rest = Seen {
                            from: at,
                            to: piece.to,
                            items: piece.items.clone(),
                            sure: piece.sure.clone(),
                        };
                        piece.to = at;
                        pieces.insert(i + 1, rest);
                    }
                }
                let inside = pieces.iter_mut().filter(|p| a <= p.from && p.to <= b);
                for piece in inside {
                    if is_hidden(&piece.sure) {
                        continue;
                    }
                    if item.run < *before {
                        let stays =
                            |run: u32| !self.order.is_before(&self.recording, run, item.run);
                        piece.items.retain(|other| stays(other.run));
                        piece.sure.retain(|other| stays(*other));
                        piece.sure.push(item.run);
                    }
                    piece.items.push(*item);
                }
            }
        }
        pieces
    }

    /// The names behind a cell of the application's memory.
    pub fn cell(&self, val: Val, from: u64, to: u64, depth: usize) -> Sets {
        let mut found = Vec::with_capacity(1);
        self.add_cell(val, from, to, depth, &mut found);
        found
    }

    fn add_cell(&self, val: Val, from: u64, to: u64, depth: usize, all: &mut Sets) {
        let is_back = {
            let names = self.names.borrow();
            names.back_number(names.base((val, 0)).0).is_some()
        };
        if is_back || self.recording.aliases.contains_key(&val) {
            all.extend(self.resolve(val, from, to, depth));
        } else {
            let what = vec![(val, 0)];
            all.push(Piece { from, to, what });
        }
    }

    /// The same for a name that stands for others.
    fn resolve(&self, val: Val, from: u64, to: u64, depth: usize) -> Sets {
        let mut open = vec![(from, to, val)];
        let mut found: Sets = Vec::new();
        while let Some((from, to, val)) = open.pop() {
            let mut aliases = self.recording.aliases.get(&val).into_iter().flatten();
            if let Some((a, b, other)) = aliases.find(|(a, b, _)| *a < to && from < *b) {
                if from < *a {
                    open.push((from, *a, val));
                }
                if *b < to {
                    open.push((*b, to, val));
                }
                open.push((from.max(*a), to.min(*b), *other));
                continue;
            }
            let base = self.names.borrow().base((val, 0)).0;
            let back = self.names.borrow().back_number(base);
            let Some(back) = back else {
                found.extend(one(from, to, (val, 0)));
                continue;
            };
            let mut writes: Vec<Val> = self.names.borrow().writes(val).collect();
            writes.reverse();
            let mut names = self.read_back(back, from, to, depth);
            self.apply(&mut names, &writes);
            found.extend(names);
        }
        found.sort_unstable_by_key(|piece| piece.from);
        found
    }

    /// Lets writes that perhaps changed something happen to all names.
    fn apply(&self, sets: &mut Sets, writes: &[Val]) {
        let mut names = self.names.borrow_mut();
        for name in sets.iter_mut().flat_map(|piece| &mut piece.what) {
            for by in writes {
                *name = (names.after(*name, *by), 0);
            }
        }
    }

    /// What the program wrote back into the application's memory.
    fn read_back(&self, number: u32, from: u64, to: u64, depth: usize) -> Sets {
        if let Some(sets) = self.brought.get(&number) {
            return within(sets, from, to);
        }
        let not_known = one(from, to, (unknown(Why::Order), 0));
        let back = &self.recording.backs[number as usize];
        let mut runs = self.read_backs.get(&back.op).into_iter().flatten();
        let line =
            |run: &u32| self.recording.units[self.recording.runs[*run as usize].unit as usize].line;
        let last = runs.rfind(|run| line(run) < back.line);
        let Some(run) = last.filter(|run| self.order.finished(&self.recording, **run) < back.line)
        else {
            return not_known;
        };
        if self.is_too_long(depth) {
            return one(from, to, (unknown(Why::TooMany), 0));
        }
        let level = self.recording.ops[back.op as usize].level;
        let view = self.order.view(&self.recording, *run);
        self.holds(level, (from, to), &view, depth + 1)
    }

    /// Brings together what the processor wrote and what the GPU wrote into a range. Their lines
    /// tell which one came later.
    fn merge(
        &self,
        range: u32,
        (from, to): (u64, u64),
        snap: u32,
        view: &View,
        real: bool,
        depth: usize,
    ) -> Sets {
        let wanted = |item: Item| !real || item.level == MEMORY;
        let seen = self.visible(&self.written, range, view, (from, to), &wanted);
        let cells = &self.recording.snaps[snap as usize];
        let mut result = Vec::new();
        for seen in seen {
            for cell in cells.within(seen.from, seen.to) {
                let (from, to) = (cell.from.max(seen.from), cell.to.min(seen.to));
                self.merge_piece(&seen, cell.what, (from, to), real, depth, &mut result);
                if self.tangled[range as usize] && !seen.sure.is_empty() {
                    let hidden = |item: &Item| {
                        let (a, b) = self.extent_of(*item);
                        let line = self.recording.runs[item.run as usize].line;
                        let queue = item.queue as usize;
                        item.run < view.before[queue]
                            && a < to
                            && from < b
                            && cell.what.line.max(cell.what.maybe) > 0
                            && line > cell.what.line
                            && !seen.items.contains(item)
                    };
                    let line = |item: &Item| self.recording.runs[item.run as usize].line;
                    let last = cell.what.line.max(cell.what.maybe);
                    let newer = seen.items.iter().any(|item| line(item) < last);
                    let mut others = self.written.of(range).iter();
                    if newer && others.any(|item| wanted(*item) && hidden(item)) {
                        for piece in result.iter_mut().filter(|piece| piece.from >= from) {
                            piece.what.push((unknown(Why::Order), 0));
                        }
                    }
                }
            }
        }
        result
    }

    fn merge_piece(
        &self,
        seen: &Seen,
        cell: Cell,
        (from, to): (u64, u64),
        real: bool,
        depth: usize,
        result: &mut Sets,
    ) {
        if seen.items.is_empty() {
            self.add_cell(cell.val, from, to, depth, result);
            return;
        }
        let mut all = Vec::with_capacity(1);
        let mut processor = seen.sure.is_empty();
        let mut items = Vec::with_capacity(seen.items.len());
        for item in &seen.items {
            let line = self.recording.runs[item.run as usize].line;
            // Work that writes into the memory itself can still do so after the processor.
            let races = item.level == MEMORY
                && self.first_after(cell, line) < self.order.finished(&self.recording, item.run);
            if cell.line > line && !races {
                processor = true;
            } else {
                items.push((item, line, races));
            }
        }
        if items.len() > MANY {
            result.extend(one(from, to, (unknown(Why::TooMany), 0)));
            return;
        }
        let last = cell.line.max(cell.maybe);
        for (item, line, races) in items {
            let mut sets = if real {
                self.wrote_memory(*item, from, to, true, depth)
            } else {
                self.wrote(*item, from, to, depth)
            };
            if self.saw_newer(*item, (from, to), last, real) {
                sets = union(vec![sets, one(from, to, (unknown(Why::Newer), 0))]);
            }
            if races {
                processor = true;
                let name = (unknown(Why::Order), 0);
                sets = union(vec![sets, one(from, to, name)]);
            } else if cell.maybe > line {
                let names = self.names.borrow();
                let later = names.writes(cell.val).filter(|by| names.line(*by) > line);
                let mut later: Vec<Val> = later.collect();
                drop(names);
                later.reverse();
                processor |= later.is_empty() || cell.undone > line;
                self.apply(&mut sets, &later);
            }
            all.push(sets);
        }
        if processor {
            all.push(self.cell(cell.val, from, to, depth));
        }
        result.extend(union(all));
    }

    /// The first line after this one in which the processor surely or perhaps wrote to a cell, as
    /// far as the cell still shows it.
    fn first_after(&self, cell: Cell, line: u32) -> u32 {
        let names = self.names.borrow();
        let possible = names.writes(cell.val).map(|by| names.line(by));
        let all = possible.chain([cell.line, cell.maybe, cell.undone]);
        all.filter(|at| *at > line).min().unwrap_or(u32::MAX)
    }

    /// Whether work that leaves a part as it was began with a newer state of the processor than
    /// the one that is asked for. Then what it left is newer, too. `last` is the line of that one.
    fn saw_newer(&self, item: Item, (from, to): (u64, u64), last: u32, real: bool) -> bool {
        let run = self.recording.runs[item.run as usize];
        let op = &self.recording.ops[run.op as usize];
        let number = match op.does {
            Does::MemoryWrite(i) if self.recording.memory_writes[i as usize].possible => {
                u32::from(real)
            }
            Does::MemoryWrite(_) => return false,
            _ if !self.recording.extent(op, item.level).2 => return false,
            Does::GpuCopy(_) => op.levels + item.level - op.level,
            _ => item.level - op.level,
        };
        let snap = self.recording.level_snaps[(run.snaps + number) as usize];
        let mut cells = self.recording.snaps[snap as usize].within(from, to);
        cells.any(|cell| cell.what.line.max(cell.what.maybe) > last)
    }

    /// What work on the GPU wrote into a piece of the application's memory, seen from the
    /// application: what every texture there should hold.
    fn wrote(&self, item: Item, from: u64, to: u64, depth: usize) -> Sets {
        if item.level == MEMORY {
            return self.wrote_memory(item, from, to, false, depth);
        }
        if let Some([_, should]) = self.left.get(&(item.run, item.level)) {
            return within(should, from, to);
        }
        if self.is_too_long(depth) {
            return one(from, to, (unknown(Why::TooMany), 0));
        }
        let run = self.recording.runs[item.run as usize];
        let op = &self.recording.ops[run.op as usize];
        let snap = |level: u32| self.recording.level_snaps[(run.snaps + level) as usize];
        let (_, _, some) = self.recording.extent(op, item.level);
        let number = item.level - op.level;
        let val = run.val.later(number);
        let view = || self.order.view(&self.recording, item.run);
        if some {
            let range = self.recording.levels[item.level as usize].range;
            let number = match op.does {
                Does::GpuCopy(_) => op.levels + number,
                _ => number,
            };
            let mut sets = self.merge(range, (from, to), snap(number), &view(), false, depth + 1);
            self.apply(&mut sets, &[val]);
            return sets;
        }
        match op.does {
            Does::GpuZeros => one(from, to, (ZEROS, 0)),
            Does::GpuCopy(source) => {
                let source = self.recording.sources[source as usize];
                if source.converts {
                    return one(from, to, (val, 0));
                }
                let (level, shift) = self.shift(source, item, op.level);
                let range = self.recording.levels[level as usize].range;
                let [a, b] = [from, to].map(|at| at.wrapping_add_signed(shift));
                let sets = self.merge(range, (a, b), snap(number), &view(), false, depth + 1);
                moved(sets, shift)
            }
            _ => one(from, to, (val, 0)),
        }
    }

    /// The level that a copy reads, and the way from each address to its source.
    fn shift(&self, source: Source, item: Item, first: u32) -> (u32, i64) {
        let level = source.level + (item.level - first);
        let begin = self.recording.levels[level as usize].from + source.from;
        let (from, _) = self.extent_of(item);
        (level, begin.wrapping_sub(from).cast_signed())
    }

    /// The application's memory after work on the GPU wrote into it: what it really holds, or
    /// what it should hold.
    fn wrote_memory(&self, item: Item, from: u64, to: u64, real: bool, depth: usize) -> Sets {
        let run = self.recording.runs[item.run as usize];
        if let Some([holds, should]) = self.left.get(&(item.run, MEMORY)) {
            return within(if real { holds } else { should }, from, to);
        }
        let Does::MemoryWrite(i) = self.recording.ops[run.op as usize].does else {
            return one(from, to, (run.val, 0));
        };
        let write = &self.recording.memory_writes[i as usize];
        match (write.possible, write.zeros) {
            (true, _) if self.is_too_long(depth) => one(from, to, (unknown(Why::TooMany), 0)),
            (true, _) => self.after_memory(item, run, from, to, real, depth),
            (_, true) => one(from, to, (ZEROS, 0)),
            _ => one(from, to, (run.val, 0)),
        }
    }

    fn after_memory(
        &self,
        item: Item,
        run: Run,
        from: u64,
        to: u64,
        real: bool,
        depth: usize,
    ) -> Sets {
        let (a, b) = self.extent_of(item);
        let range = self.range_numbers[&(a, b)];
        let snap = self.recording.level_snaps[run.snaps as usize + usize::from(real)];
        let view = self.order.view(&self.recording, item.run);
        let mut sets = self.merge(range, (from, to), snap, &view, real, depth + 1);
        self.apply(&mut sets, &[run.val]);
        sets
    }

    /// What a level holds.
    pub fn holds(&self, level: u32, (from, to): (u64, u64), view: &View, depth: usize) -> Sets {
        let mut result = Vec::with_capacity(1);
        for seen in self.visible(&self.content, level, view, (from, to), &|_| true) {
            if seen.items.len() > MANY {
                result.extend(one(seen.from, seen.to, (unknown(Why::TooMany), 0)));
                continue;
            }
            let puts = seen.items.iter();
            let mut all: Vec<Sets> = puts
                .map(|i| self.put(*i, seen.from, seen.to, depth))
                .collect();
            if seen.sure.is_empty() {
                let texture = self.recording.levels[level as usize].texture;
                let older = self.recording.textures[texture as usize].older;
                let name = if older { unknown(Why::Older) } else { NOTHING };
                all.push(one(seen.from, seen.to, (name, 0)));
            }
            result.extend(union(all));
        }
        result
    }

    /// The writes that may be the last one at an address of a level.
    pub fn last_items(&self, level: u32, at: u64, view: &View) -> Vec<Item> {
        let seen = self.visible(&self.content, level, view, (at, at + 1), &|_| true);
        seen.into_iter().flat_map(|seen| seen.items).collect()
    }

    /// What work puts into a piece of a level.
    pub fn put(&self, item: Item, from: u64, to: u64, depth: usize) -> Sets {
        if let Some([holds, _]) = self.left.get(&(item.run, item.level)) {
            return within(holds, from, to);
        }
        if self.is_too_long(depth) {
            return one(from, to, (unknown(Why::TooMany), 0));
        }
        let run = self.recording.runs[item.run as usize];
        let op = self.recording.ops[run.op as usize];
        let (_, _, some) = self.recording.extent(&op, item.level);
        let val = run.val.later(item.level - op.level);
        let before = || {
            let view = self.order.view(&self.recording, item.run);
            self.holds(item.level, (from, to), &view, depth + 1)
        };
        if op.does.is_gpu_write() && some {
            let mut sets = before();
            self.apply(&mut sets, &[val]);
            if matches!(op.does, Does::GpuCopy(_)) {
                let view = self.order.view(&self.recording, item.run);
                if !self.is_right(run, item, op.level, &view, depth) {
                    let name = (unknown(Why::SomePart), 0);
                    sets = union(vec![sets, one(from, to, name)]);
                }
            }
            return sets;
        }
        let snap = || self.recording.level_snaps[(run.snaps + item.level - op.level) as usize];
        let sets = match op.does {
            Does::FillMemory => {
                let view = self.order.view_of_line(run.line);
                self.memory(item.level, (from, to), snap(), &view, depth)
            }
            Does::FillStage(stage) => self.staged(item, stage, from, to, depth),
            Does::FillWhenRun => {
                let view = self.order.view(&self.recording, item.run);
                let mut sets = self.memory(item.level, (from, to), snap(), &view, depth);
                self.while_read(&mut sets, item.run);
                sets
            }
            Does::FillZeros | Does::GpuZeros => one(from, to, (ZEROS, 0)),
            Does::FillNothing => one(from, to, (NOTHING, 0)),
            Does::FillCopy(source) | Does::GpuCopy(source) => {
                let source = self.recording.sources[source as usize];
                let (level, shift) = self.shift(source, item, op.level);
                let [a, b] = [from, to].map(|at| at.wrapping_add_signed(shift));
                let view = self.order.view(&self.recording, item.run);
                if !source.converts {
                    moved(self.holds(level, (a, b), &view, depth + 1), shift)
                } else if op.does.is_gpu_write() && self.is_right(run, item, op.level, &view, depth)
                {
                    one(from, to, (val, 0))
                } else {
                    one(from, to, (unknown(Why::Converts), 0))
                }
            }
            Does::FillUnknown => one(from, to, (unknown(Why::Incomplete), 0)),
            _ => one(from, to, (val, 0)),
        };
        if some {
            // It filled a part, and the rest is what it was.
            let mut both = union(vec![before(), sets]);
            for piece in both.iter_mut().filter(|piece| piece.what.len() > 1) {
                piece.what.push((unknown(Why::SomePart), 0));
            }
            return both;
        }
        sets
    }

    /// Whether the source of a copy that converts for the application is surely right.
    fn is_right(&self, run: Run, item: Item, first: u32, view: &View, depth: usize) -> bool {
        let op = &self.recording.ops[run.op as usize];
        let Does::GpuCopy(source) = op.does else {
            return false;
        };
        let source = self.recording.sources[source as usize];
        let level = source.level + (item.level - first);
        let part = self.recording.levels[level as usize];
        // Which part of it is not known, since the sizes can differ.
        let range = (part.from, part.to);
        let snap = self.recording.level_snaps[(run.snaps + item.level - first) as usize];
        let holds = self.holds(level, range, view, depth + 1);
        let should = self.merge(part.range, range, snap, view, false, depth + 1);
        let certain = |sets: &Sets| {
            let mut names = sets.iter().flat_map(|piece| &piece.what);
            sets.iter().all(|piece| piece.what.len() == 1)
                && names.all(|(val, _)| *val != NOTHING && self.names.borrow().why(*val).is_none())
        };
        let cuts = |sets: &Sets| {
            let mut all: Vec<(u64, Named)> = Vec::new();
            for piece in sets {
                if all.last().is_none_or(|(_, name)| *name != piece.what[0]) {
                    all.push((piece.from, piece.what[0]));
                }
            }
            all
        };
        certain(&holds) && certain(&should) && cuts(&holds) == cuts(&should)
    }

    fn staged(&self, item: Item, stage: u32, from: u64, to: u64, depth: usize) -> Sets {
        let stage = &self.recording.stages[stage as usize];
        let mut sets = Vec::new();
        let (a, b) = (from.max(stage.from), to.min(stage.to));
        if a >= b {
            return one(from, to, (NOTHING, 0));
        }
        if from < a {
            sets.extend(one(from, a, (NOTHING, 0)));
        }
        let view = self.order.view_of_line(stage.line);
        sets.extend(self.memory(item.level, (a, b), stage.snap, &view, depth));
        if b < to {
            sets.extend(one(b, to, (NOTHING, 0)));
        }
        sets
    }

    /// What the application's memory really holds in a part of the range of a level.
    fn memory(
        &self,
        level: u32,
        (from, to): (u64, u64),
        snap: u32,
        view: &View,
        depth: usize,
    ) -> Sets {
        let range = self.recording.levels[level as usize].range;
        let mut sets = self.merge(range, (from, to), snap, view, true, depth);
        if !self.recording.has(Kind::WriteBacks) {
            let seen = self.visible(&self.written, range, view, (from, to), &|_| true);
            for seen in seen {
                if seen.items.iter().any(|item| item.level != MEMORY) {
                    let name = (unknown(Why::WriteBacks), 0);
                    sets = union(vec![sets, one(seen.from, seen.to, name)]);
                }
            }
        }
        sets
    }

    /// The names that the memory in a range had in a line, if they are certain.
    pub fn names_in(&self, range: (u64, u64), snap: u32, line: u32) -> Option<Sets> {
        let number = *self.range_numbers.get(&range)?;
        let view = self.order.view_of_line(line);
        let sets = self.merge(number, range, snap, &view, true, 0);
        let certain = |piece: &Piece<Vec<Named>>| {
            piece.what.len() == 1 && self.names.borrow().why(piece.what[0].0).is_none()
        };
        sets.iter().all(certain).then_some(sets)
    }

    /// Notes which pieces were written while the GPU could read them.
    fn while_read(&self, sets: &mut Sets, run: u32) {
        let unit = self.recording.runs[run as usize].unit;
        let begin = self.recording.units[unit as usize].line;
        let end = self.order.finished(&self.recording, run);
        let name = (unknown(Why::WhileRead), 0);
        let mut mark = |from: u64, to: u64| {
            for piece in sets.iter_mut() {
                if piece.from < to && from < piece.to && !piece.what.contains(&name) {
                    piece.what.push(name);
                }
            }
        };
        let all = self.recording.op_ranges(run);
        for (from, to) in all {
            self.writes.each(from, to, &mut |i| {
                let (line, from, to) = self.recording.writes[i as usize];
                if begin < line && line < end {
                    mark(from, to);
                }
            });
        }
        let backs = &self.recording.backs;
        let first = backs.partition_point(|back| back.line <= begin);
        for back in backs[first..].iter().take_while(|back| back.line < end) {
            let level = self.recording.ops[back.op as usize].level;
            let level = self.recording.levels[level as usize];
            mark(level.from, level.to);
        }
    }

    /// What a level should hold.
    pub fn should(&self, level: u32, (from, to): (u64, u64), snap: u32, view: &View) -> Sets {
        let range = self.recording.levels[level as usize].range;
        self.merge(range, (from, to), snap, view, false, 0)
    }

    /// The first line after `line` in which something was written to an address.
    pub fn next_write(&self, range: u32, at: u64, line: u32, view: &View) -> Option<u32> {
        let mut first = u32::MAX;
        self.writes.each(at, at + 1, &mut |i| {
            let (written, _, _) = self.recording.writes[i as usize];
            if written > line {
                first = first.min(written);
            }
        });
        for item in self.written.of(range) {
            let (from, to) = self.extent_of(*item);
            let written = self.recording.runs[item.run as usize].line;
            let seen = item.run < view.until[item.queue as usize];
            if seen && from <= at && at < to && written > line {
                first = first.min(written);
            }
        }
        (first < u32::MAX).then_some(first)
    }
}
