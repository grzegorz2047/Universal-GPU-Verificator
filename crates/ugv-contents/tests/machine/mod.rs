//! A simulated application, program and GPU with real bytes, so that the truth is known.
//!
//! Each call writes a line of a recording and does what the line says. Memory is divided into
//! cells of 256 bytes, and one number stands for the content of a cell. New content is always a
//! number that nothing else has.

#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use ugv_contents::{Outcome, ReadOf, Recording, Report, Rule, check_each};

/// The size of a cell.
pub const CELL: u64 = 256;

/// SplitMix64.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `end`.
    pub fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() % end as u64).unwrap()
    }

    pub fn one_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }

    /// From and to, inside `0..end`, and not empty.
    pub fn range(&mut self, end: usize) -> (usize, usize) {
        let from = self.below(end);
        (from, from + 1 + self.below(end - from))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    All,
    Some,
    Cells(usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Work {
    Read {
        possible: bool,
    },
    FillMemory,
    FillWhenRun,
    FillStage(u64),
    FillZeros,
    FillNothing,
    /// Texture, level, first cell in it.
    FillCopy(usize, usize, usize, bool),
    GpuWrite,
    /// The same record, but the bytes stay what they should be.
    GpuSame,
    GpuZeros,
    GpuCopy(usize, usize, usize, bool),
    ReadBack(u64),
    /// From, to, zeros, possible.
    MemoryWrite(usize, usize, bool, bool),
}

/// How much the program knows about the application's writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Each write is recorded as it was.
    Exact,
    /// Only the blocks that were written are known, and there is a hash of everything that is sent.
    HashWhenSent,
    /// There is also a hash of everything that is read.
    HashWhenRead,
}

/// The size of a block, as a program without exact writes knows it: 4096 bytes.
pub const BLOCK: usize = 16;

/// The whole blocks around a range.
pub fn blocks((from, to): (usize, usize)) -> (usize, usize) {
    (from - from % BLOCK, to.next_multiple_of(BLOCK))
}

/// What a `hash` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Says {
    Hash,
    Both,
    /// Only whether all is zero.
    Zeros,
}

/// The line of a read, that of its submission, and the level.
type Key = (u32, u32, u32);

/// What was in the memory, and the line of the write.
type Cells = Vec<(u64, u32)>;

pub struct Texture {
    pub id: u64,
    /// From and to in cells.
    pub levels: Vec<(usize, usize)>,
    /// The cells that really belong to each level, from the beginning of its range.
    real: Vec<(usize, usize)>,
    pub held: Vec<Vec<u64>>,
    pub live: bool,
}

#[derive(Clone)]
struct Op {
    work: Work,
    texture: usize,
    level: usize,
    levels: usize,
    part: Part,
    line: u32,
    /// The line that counts for the application's memory.
    at: u32,
    /// What the application's memory held then, for each level.
    snaps: Vec<Cells>,
    staged: Vec<Vec<u64>>,
    /// The first cell that a copy reads in its source, and how many.
    source: (usize, usize),
}

#[derive(Default)]
struct List {
    ops: Vec<Op>,
    submitted: bool,
}

struct Unit {
    submission: u64,
    line: u32,
    ops: VecDeque<Op>,
    waits: Vec<(usize, u64)>,
}

#[derive(Default)]
struct Queue {
    lists: HashMap<Option<u64>, List>,
    units: VecDeque<Unit>,
    waits: Vec<(usize, u64)>,
    /// How many units each submission has, and how many of them are done.
    submissions: HashMap<u64, [usize; 2]>,
    /// Submissions without a fence, and how many fences they had.
    unfenced: Vec<(u64, usize, bool)>,
}

pub struct Machine {
    pub rng: Rng,
    pub lines: Vec<String>,
    /// What the processor wrote.
    processor: Cells,
    /// What the application's memory really holds.
    pub real: Vec<u64>,
    /// What work on the GPU wrote for the application.
    gpu: Cells,
    pub textures: Vec<Texture>,
    queues: Vec<Queue>,
    stages: HashMap<u64, (usize, Vec<u64>)>,
    /// Copies of a level that the GPU has made: the range and the content.
    copies: HashMap<u64, Option<(usize, Vec<u64>)>>,
    pub moment_submitted: bool,
    pub notice: Notice,
    /// Whether each read got the right bytes, by line, line of the submission and level.
    pub truth: HashMap<Key, bool>,
    /// Wrong reads whose level holds only what the application wrote later.
    pub newer: HashSet<Key>,
    /// For wrong reads, the rules that the bytes say were broken, one or more.
    pub reasons: HashMap<Key, BTreeSet<Rule>>,
    /// All that each cell of the application's memory ever held, or should have held.
    was: HashSet<(usize, u64)>,
    /// Bytes that work on the GPU wrote once more. Then they are as old as that work.
    again: HashSet<(usize, u64)>,
    /// What was in the memory before the recording.
    first: Vec<u64>,
    /// All content that was in the application's memory anywhere.
    known: HashSet<u64>,
    /// The cells of levels that the application itself copied there.
    copied: HashSet<(usize, usize, usize)>,
    /// All that each cell of a level ever held.
    had: HashSet<(usize, usize, usize, u64)>,
    /// The first line in which the processor wrote something to a cell that was never there before.
    wrote: HashMap<(usize, u64), u32>,
    /// Bytes from before the recording that were written to another place, too.
    lent: HashSet<u64>,
    /// Whether a write-back brought something else than the newest state.
    pub is_older_back: bool,
    /// How many writes are missing in the recording.
    pub hidden: usize,
}

impl Machine {
    pub fn new(seed: u64, cells: usize, queues: usize, moment_submitted: bool) -> Self {
        let mut rng = Rng(seed);
        let real: Vec<u64> = (0..cells).map(|_| rng.next()).collect();
        let moment = if moment_submitted {
            ",\"moment\":\"submitted\""
        } else {
            ""
        };
        let head = format!(
            "{{\"ugv_contents\":1,\"name\":\"seed {seed}\",\"contains\":[\"textures\",\"writes\",\
             \"fills\",\"gpu-writes\",\"write-backs\",\"reads\",\"submissions\",\"waits\",\
             \"fences\"]{moment}}}"
        );
        Self {
            rng,
            lines: vec![head],
            processor: real.iter().map(|val| (*val, 0)).collect(),
            gpu: vec![(0, 0); cells],
            textures: Vec::new(),
            queues: (0..queues).map(|_| Queue::default()).collect(),
            stages: HashMap::new(),
            copies: HashMap::new(),
            moment_submitted,
            notice: Notice::Exact,
            truth: HashMap::new(),
            newer: HashSet::new(),
            reasons: HashMap::new(),
            was: HashSet::new(),
            again: HashSet::new(),
            first: real.clone(),
            real,
            known: HashSet::new(),
            copied: HashSet::new(),
            had: HashSet::new(),
            wrote: HashMap::new(),
            lent: HashSet::new(),
            is_older_back: false,
            hidden: 0,
        }
    }

    fn say(&mut self, text: String) -> u32 {
        self.lines.push(format!("{{{text}}}"));
        u32::try_from(self.lines.len()).unwrap()
    }

    pub fn line(&self) -> u32 {
        u32::try_from(self.lines.len()).unwrap()
    }

    /// `real` says for each level which cells of its range really belong to it.
    pub fn texture(
        &mut self,
        id: u64,
        levels: &[(usize, usize)],
        real: Option<Vec<(usize, usize)>>,
        older: bool,
    ) -> usize {
        let ranges: Vec<String> = levels
            .iter()
            .map(|(a, b)| format!("[{},{}]", *a as u64 * CELL, (b - a) as u64 * CELL))
            .collect();
        let loose = if real.is_some() {
            ",\"loose\":true"
        } else {
            ""
        };
        let is_older = if older { ",\"older\":true" } else { "" };
        self.say(format!(
            "\"type\":\"texture\",\"id\":{id},\"levels\":[{}]{loose}{is_older}",
            ranges.join(",")
        ));
        let mut held = Vec::new();
        for (a, b) in levels {
            let new: Vec<u64> = (*a..*b)
                .map(|cell| {
                    if older && !self.rng.one_in(3) {
                        self.real[cell]
                    } else {
                        self.rng.next()
                    }
                })
                .collect();
            held.push(new);
        }
        let real = real.unwrap_or_else(|| levels.iter().map(|(a, b)| (0, b - a)).collect());
        self.textures.push(Texture {
            id,
            levels: levels.to_vec(),
            real,
            held,
            live: true,
        });
        self.textures.len() - 1
    }

    pub fn released(&mut self, texture: usize) {
        self.textures[texture].live = false;
        let id = self.textures[texture].id;
        self.say(format!("\"type\":\"released\",\"id\":{id}"));
    }

    /// The processor writes new bytes, zeros, or the same bytes again.
    pub fn written(&mut self, (from, to): (usize, usize), zeros: bool, same: bool, possible: bool) {
        let (first, end) = match self.notice {
            Notice::Exact => (from, to),
            _ => blocks((from, to)),
        };
        let mut text = format!(
            "\"type\":\"written\",\"start\":{},\"bytes\":{}",
            first as u64 * CELL,
            (end - first) as u64 * CELL
        );
        if possible || self.notice != Notice::Exact {
            text += ",\"possible\":true";
        }
        if zeros {
            text += ",\"zeros\":true";
        }
        let line = self.say(text);
        let some = possible.then(|| self.rng.range(to - from));
        let none = possible && self.rng.one_in(3);
        // Zeros are the only bytes that such a write brings twice, and nobody has to notice.
        let quiet = possible && !zeros && !same && self.rng.one_in(3);
        for cell in from..to {
            let inside = some.is_none_or(|(a, b)| (a..b).contains(&(cell - from)));
            if none || !inside {
                continue;
            }
            let val = if same {
                self.real[cell]
            } else if zeros || (quiet && self.rng.one_in(2)) {
                0
            } else {
                self.rng.next()
            };
            self.set(cell, val, line);
        }
    }

    fn set(&mut self, cell: usize, val: u64, line: u32) {
        self.real[cell] = val;
        self.processor[cell] = (val, line);
        self.known.insert(val);
        // Bytes that were there before, also those from before the recording, are not newer.
        if self.was.insert((cell, val)) && self.first[cell] != val {
            self.wrote.insert((cell, val), line);
        }
    }

    /// The processor writes these bytes, and the recording does not tell that they are not new.
    pub fn written_bytes(&mut self, from: usize, bytes: &[u64]) {
        let line = self.say(format!(
            "\"type\":\"written\",\"start\":{},\"bytes\":{}",
            from as u64 * CELL,
            bytes.len() as u64 * CELL
        ));
        for (cell, val) in (from..).zip(bytes) {
            self.set(cell, *val, line);
        }
    }

    /// The processor writes what is at `source` since before the recording. Returns false if
    /// something else is there, or if these bytes are in a third place already.
    pub fn written_from_before(&mut self, (from, to): (usize, usize), source: usize) -> bool {
        let end = source + (to - from);
        if end > self.real.len() || (source < to && from < end) {
            return false;
        }
        let is_old = |cell: usize| {
            let untouched = self.processor[cell].1 == 0 && self.gpu[cell].1 == 0;
            let val = self.processor[cell].0;
            untouched && self.real[cell] == val && !self.lent.contains(&val)
        };
        if !(source..end).all(is_old) {
            return false;
        }
        let bytes = self.real[source..end].to_vec();
        if self.was_here(from, &bytes) {
            return false;
        }
        self.lent.extend(&bytes);
        self.written_bytes(from, &bytes);
        true
    }

    /// The processor writes, and nobody records it. Only the hashes before and after it show it.
    pub fn hidden_write(&mut self, (from, to): (usize, usize)) {
        self.hash((from, to), false);
        let line = self.line();
        let (a, b) = self.rng.range(to - from);
        for cell in from + a..from + b {
            let val = self.rng.next();
            self.set(cell, val, line);
        }
        self.hash((from, to), false);
        self.hidden += 1;
    }

    /// Whether the application's memory holds what it should in a range, so that nothing is
    /// waiting for a write-back.
    pub fn is_written_back(&self, (from, to): (usize, usize)) -> bool {
        let should = self.should(from, &self.processor[from..to].to_vec());
        should == self.real[from..to]
    }

    /// Whether one of these bytes was in the memory at the same place before.
    pub fn was_here(&self, from: usize, bytes: &[u64]) -> bool {
        let mut cells = (from..).zip(bytes);
        cells.any(|(cell, val)| self.was.contains(&(cell, *val)) || self.first[cell] == *val)
    }

    /// Whether all submitted work has run.
    pub fn is_idle(&self) -> bool {
        self.queues.iter().all(|queue| queue.units.is_empty())
    }

    pub fn hash(&mut self, range: (usize, usize), with_zeros: bool) {
        self.hash_says(range, if with_zeros { Says::Both } else { Says::Hash });
    }

    pub fn hash_says(&mut self, (from, to): (usize, usize), says: Says) {
        let mut hash: u64 = 7;
        for val in &self.real[from..to] {
            hash = Rng(hash ^ val).next();
        }
        let zeros = self.real[from..to].iter().all(|val| *val == 0);
        let mut text = String::new();
        if says != Says::Zeros {
            text += &format!(",\"hash\":\"{hash:x}\"");
        }
        if says != Says::Hash {
            text += &format!(",\"zeros\":{zeros}");
        }
        self.say(format!(
            "\"type\":\"hash\",\"start\":{},\"bytes\":{}{text}",
            from as u64 * CELL,
            (to - from) as u64 * CELL
        ));
    }

    pub fn staged(&mut self, stage: u64, (from, to): (usize, usize)) {
        if self.notice != Notice::Exact {
            self.hash((from, to), false);
        }
        self.say(format!(
            "\"type\":\"staged\",\"stage\":{stage},\"start\":{},\"bytes\":{}",
            from as u64 * CELL,
            (to - from) as u64 * CELL
        ));
        self.stages
            .insert(stage, (from, self.real[from..to].to_vec()));
        self.copies.remove(&stage);
    }

    fn snaps(&self, op: &Op) -> Vec<Cells> {
        let source = match op.work {
            Work::GpuCopy(texture, level, _, _) => (texture, level),
            _ => (op.texture, op.level),
        };
        let levels = &self.textures.get(source.0).map(|texture| &texture.levels);
        let Some(levels) = levels else {
            return Vec::new();
        };
        let levels = &levels[source.1..source.1 + op.levels];
        levels
            .iter()
            .map(|(a, b)| self.processor[*a..*b].to_vec())
            .collect()
    }

    /// Records work. `levels` is the first one and how many.
    pub fn work(
        &mut self,
        (queue, list): (usize, Option<u64>),
        work: Work,
        texture: usize,
        (level, levels): (usize, usize),
        part: Part,
    ) {
        let is_hashed = match work {
            Work::FillMemory => self.notice != Notice::Exact,
            Work::Read { .. } => self.notice == Notice::HashWhenRead,
            _ => false,
        };
        if is_hashed {
            for level in level..level + levels {
                self.hash(self.textures[texture].levels[level], false);
            }
        }
        let id = |texture: usize| self.textures[texture].id;
        let mut text = match work {
            Work::Read { .. } => "\"type\":\"read\"",
            Work::GpuWrite | Work::GpuSame | Work::GpuZeros | Work::GpuCopy(..) => {
                "\"type\":\"gpu-written\""
            }
            Work::ReadBack(_) => "\"type\":\"read-back\"",
            Work::MemoryWrite(..) => "\"type\":\"written\"",
            _ => "\"type\":\"filled\"",
        }
        .to_owned();
        match work {
            Work::MemoryWrite(from, to, zeros, possible) => {
                text += &format!(
                    ",\"start\":{},\"bytes\":{}",
                    from as u64 * CELL,
                    (to - from) as u64 * CELL
                );
                if zeros {
                    text += ",\"zeros\":true";
                }
                if possible {
                    text += ",\"possible\":true";
                }
            }
            Work::ReadBack(stage) => {
                text += &format!(
                    ",\"texture\":{},\"level\":{level},\"stage\":{stage}",
                    id(texture)
                );
            }
            _ => {
                let last = level + levels - 1;
                text += &format!(",\"texture\":{},\"levels\":[{level},{last}]", id(texture));
            }
        }
        let size = |texture: usize, level: usize| {
            let (a, b) = self.textures[texture].levels[level];
            b - a
        };
        let cells = match part {
            Part::All => None,
            Part::Some => {
                text += ",\"part\":\"some\"";
                None
            }
            Part::Cells(a, b) => {
                text += &format!(",\"part\":[{},{}]", a as u64 * CELL, (b - a) as u64 * CELL);
                Some(b - a)
            }
        };
        let mut copied = (0, usize::MAX);
        let from = match work {
            Work::FillMemory => "\"memory\"".to_owned(),
            Work::FillWhenRun => "\"memory-when-run\"".to_owned(),
            Work::FillZeros | Work::GpuZeros => "\"zeros\"".to_owned(),
            Work::FillNothing => "\"nothing\"".to_owned(),
            Work::FillStage(stage) => format!("{{\"stage\":{stage}}}"),
            Work::FillCopy(source, from_level, at, _)
            | Work::GpuCopy(source, from_level, at, _) => {
                let whole = size(source, from_level);
                let count = cells
                    .unwrap_or_else(|| size(texture, level))
                    .min(whole - at);
                let mut from = format!("{{\"texture\":{},\"level\":{from_level}", id(source));
                if levels == 1 && (at, count) != (0, whole) {
                    let [at, count] = [at, count].map(|cells| cells as u64 * CELL);
                    from += &format!(",\"part\":[{at},{count}]");
                }
                if levels == 1 {
                    copied = (at, count);
                }
                from + "}"
            }
            _ => String::new(),
        };
        if !from.is_empty() {
            text += &format!(",\"from\":{from}");
        }
        if matches!(
            work,
            Work::FillCopy(_, _, _, true) | Work::GpuCopy(_, _, _, true)
        ) {
            text += ",\"converts\":true";
        }
        if work == (Work::Read { possible: true }) {
            text += ",\"possible\":true";
        }
        text += &format!(",\"queue\":{queue}");
        if let Some(list) = list {
            text += &format!(",\"list\":{list}");
        }
        let line = self.say(text);
        let mut op = Op {
            work,
            texture,
            level,
            levels,
            part,
            line,
            at: line,
            snaps: Vec::new(),
            staged: Vec::new(),
            source: copied,
        };
        op.snaps = self.snaps(&op);
        if let Work::MemoryWrite(from, to, _, _) = work {
            op.snaps = vec![self.processor[from..to].to_vec()];
        }
        let ranges = |op: &Op| {
            let levels = &self.textures[op.texture].levels;
            levels[op.level..op.level + op.levels].to_vec()
        };
        match work {
            Work::FillMemory => {
                let all = ranges(&op).into_iter();
                op.staged = all.map(|(a, b)| self.real[a..b].to_vec()).collect();
            }
            Work::FillStage(stage) => {
                let (from, content) = self.stages[&stage].clone();
                let garbage = self.rng.next();
                let get = |cell: usize| {
                    let at = cell.checked_sub(from).and_then(|at| content.get(at));
                    at.copied().unwrap_or(garbage ^ cell as u64)
                };
                let all = ranges(&op).into_iter();
                op.staged = all.map(|(a, b)| (a..b).map(get).collect()).collect();
            }
            Work::ReadBack(stage) => {
                self.copies.insert(stage, None);
                self.stages.remove(&stage);
            }
            _ => {}
        }
        let list = self.queues[queue].lists.entry(list).or_default();
        if list.submitted {
            *list = List::default();
        }
        list.ops.push(op);
    }

    pub fn wait(&mut self, queue: usize, awaited: usize, submission: u64) {
        self.say(format!(
            "\"type\":\"queue-waits\",\"queue\":{queue},\"for\":{awaited},\"submission\":{submission}"
        ));
        self.queues[queue].waits.push((awaited, submission));
    }

    /// Submits lists together. With `each`, every one of them gets its own fence.
    pub fn submit(&mut self, queue: usize, submission: u64, lists: &[Option<u64>], each: bool) {
        for list in lists {
            let number = list
                .map(|list| format!(",\"list\":{list}"))
                .unwrap_or_default();
            let line = self.say(format!(
                "\"type\":\"submitted\",\"queue\":{queue},\"submission\":{submission}{number}"
            ));
            let entry = self.queues[queue].lists.entry(*list).or_default();
            let again = std::mem::replace(&mut entry.submitted, true);
            let mut ops = entry.ops.clone();
            if list.is_none() {
                *entry = List::default();
            }
            for op in &mut ops {
                let asks = matches!(
                    op.work,
                    Work::Read { .. }
                        | Work::GpuWrite
                        | Work::GpuSame
                        | Work::GpuZeros
                        | Work::GpuCopy(..)
                        | Work::MemoryWrite(..)
                );
                if asks && (again || self.moment_submitted) {
                    op.at = line;
                    op.snaps = match op.work {
                        Work::MemoryWrite(from, to, _, _) => {
                            vec![self.processor[from..to].to_vec()]
                        }
                        _ => self.snaps(op),
                    };
                }
            }
            let waits = std::mem::take(&mut self.queues[queue].waits);
            let queue = &mut self.queues[queue];
            queue.units.push_back(Unit {
                submission,
                line,
                ops: ops.into(),
                waits,
            });
            queue.submissions.entry(submission).or_default()[0] += 1;
        }
        self.queues[queue].unfenced.push((submission, 0, each));
    }

    pub fn discard(&mut self, queue: usize, list: Option<u64>) {
        let number = list
            .map(|list| format!(",\"list\":{list}"))
            .unwrap_or_default();
        self.say(format!("\"type\":\"discarded\",\"queue\":{queue}{number}"));
        self.queues[queue].lists.remove(&list);
    }

    pub fn is_done(&self, queue: usize, submission: u64) -> bool {
        let found = self.queues[queue].submissions.get(&submission);
        found.is_some_and(|[all, done]| all == done)
    }

    /// The GPU does the next piece of work of a queue. Returns false if there is none, or if it has
    /// to wait.
    pub fn step(&mut self, queue: usize) -> bool {
        let Some(unit) = self.queues[queue].units.front() else {
            return false;
        };
        let ready = |(awaited, submission): &(usize, u64)| self.is_done(*awaited, *submission);
        if !unit.waits.iter().all(ready) {
            return false;
        }
        let line = unit.line;
        let unit = self.queues[queue].units.front_mut().unwrap();
        if let Some(op) = unit.ops.pop_front() {
            self.run(&op, line);
            return true;
        }
        let submission = unit.submission;
        self.queues[queue].units.pop_front();
        self.queues[queue].submissions.get_mut(&submission).unwrap()[1] += 1;
        true
    }

    /// Lets the GPU finish all that it can.
    pub fn finish(&mut self) {
        while (0..self.queues.len()).any(|queue| self.step(queue)) {}
    }

    /// The program learns that something is finished, if anything is.
    pub fn fence(&mut self, queue: usize) -> bool {
        let submissions = &self.queues[queue].submissions;
        let found = self.queues[queue]
            .unfenced
            .iter()
            .position(|(submission, had, each)| {
                let [all, done] = submissions[submission];
                if *each { *had < done } else { all == done }
            });
        let Some(found) = found else { return false };
        let (submission, had, each) = self.queues[queue].unfenced[found];
        let all = self.queues[queue].submissions[&submission][0];
        if each && had + 1 < all {
            self.queues[queue].unfenced[found].1 += 1;
        } else {
            self.queues[queue].unfenced.remove(found);
        }
        self.say(format!(
            "\"type\":\"fence-completed\",\"queue\":{queue},\"submission\":{submission}"
        ));
        true
    }

    /// Writes a finished copy of a level into the application's memory.
    pub fn write_back(&mut self, stage: u64) {
        self.say(format!("\"type\":\"written-back\",\"stage\":{stage}"));
        let Some(Some((from, content))) = self.copies.get(&stage) else {
            panic!("the copy is not finished");
        };
        let (from, to) = (*from, *from + content.len());
        let should = self.should(from, &self.processor[from..to].to_vec());
        self.is_older_back |= *content != should;
        self.again.extend((from..to).zip(content.iter().copied()));
        self.real[from..to].copy_from_slice(content);
    }

    pub fn is_copied(&self, stage: u64) -> bool {
        matches!(self.copies.get(&stage), Some(Some(_)))
    }

    pub fn decided(&mut self, texture: usize, levels: (usize, usize), what: &str, why: &str) {
        let id = self.textures[texture].id;
        let (first, last) = levels;
        self.say(format!(
            "\"type\":\"decided\",\"texture\":{id},\"levels\":[{first},{last}],\"what\":\"{what}\",\
             \"why\":\"{why}\""
        ));
    }

    pub fn frame(&mut self, frame: usize) {
        self.say(format!("\"type\":\"frame\",\"frame\":{frame}"));
    }

    /// What a range should hold for work with this snapshot, if it ran now.
    fn should(&self, from: usize, snap: &Cells) -> Vec<u64> {
        let cells = snap.iter().zip(&self.gpu[from..]);
        let later = |((val, line), (gpu, at)): (&(u64, u32), &(u64, u32))| {
            if *at > 0 && at > line { *gpu } else { *val }
        };
        cells.map(later).collect()
    }

    /// Whether work uses cells that belong to its levels. The range of a loose level has others,
    /// too, but nobody records work that is only about those, or a copy that brings them.
    pub fn is_meant(&self, work: Work, texture: usize, level: usize, part: Part) -> bool {
        let of = |texture: usize, level: usize| self.textures[texture].real[level];
        let (from, to) = self.textures[texture].levels[level];
        let (a, b) = match part {
            Part::Cells(a, b) => (a, b),
            _ => (0, to - from),
        };
        let real = of(texture, level);
        let used = (a.max(real.0), b.min(real.1));
        let is_empty = used.0 >= used.1;
        match work {
            Work::Read { .. } | Work::GpuWrite | Work::GpuSame | Work::GpuZeros => !is_empty,
            Work::GpuCopy(..) if is_empty => false,
            Work::GpuCopy(source, from, at, converts)
            | Work::FillCopy(source, from, at, converts) => {
                let (first, last) = of(source, from);
                let used = (at + used.0 - a, at + used.1.max(used.0) - a);
                if converts {
                    at < last && first < at + b - a
                } else {
                    is_empty || first <= used.0 && used.1 <= last
                }
            }
            _ => true,
        }
    }

    /// Notes whether a read of these cells of a level gets the right bytes, and if not, why.
    fn note(
        &mut self,
        (key, line): (Key, u32),
        (texture, level): (usize, usize),
        (a, b): (usize, usize),
        should: &[u64],
    ) {
        let held = &self.textures[texture].held[level];
        let from = self.textures[texture].levels[level].0;
        let (first, last) = self.textures[texture].real[level];
        let cells = a.max(first)..b.min(last);
        let wrong: Vec<usize> = cells.filter(|at| held[*at] != should[*at]).collect();
        self.truth.insert(key, wrong.is_empty());
        if wrong.is_empty() {
            return;
        }
        let is_later = |at: &usize| {
            let wrote = self.wrote.get(&(from + *at, held[*at]));
            let is_again = self.again.contains(&(from + *at, held[*at]));
            held[*at] != 0 && !is_again && wrote.is_some_and(|wrote| *wrote > line)
        };
        if wrong.iter().all(is_later) {
            self.newer.insert(key);
        }
        let rule = |at: usize| {
            if self.had.contains(&(texture, level, at, should[at])) {
                Rule::NotOverwritten
            } else if self.was.contains(&(from + at, held[at]))
                || (self.copied.contains(&(texture, level, at)) && self.known.contains(&held[at]))
            {
                // If a copy brought an old state here, that is still what it is.
                Rule::UpToDate
            } else {
                Rule::Arrived
            }
        };
        let rules = wrong.into_iter().map(rule).collect();
        self.reasons.insert(key, rules);
    }

    fn run(&mut self, op: &Op, submitted: u32) {
        if let Work::MemoryWrite(from, to, zeros, possible) = op.work {
            let some = possible.then(|| self.rng.range(to - from));
            let none = possible && self.rng.one_in(3);
            for cell in from..to {
                if none || some.is_some_and(|(a, b)| !(a..b).contains(&(cell - from))) {
                    continue;
                }
                let quiet = possible && self.rng.one_in(4);
                let val = if zeros || quiet { 0 } else { self.rng.next() };
                self.real[cell] = val;
                self.gpu[cell] = (val, op.at);
                self.was.insert((cell, val));
                self.known.insert(val);
            }
            return;
        }
        for i in 0..op.levels {
            let level = op.level + i;
            let (from, to) = self.textures[op.texture].levels[level];
            let size = to - from;
            let (a, b) = match op.part {
                Part::All => (0, size),
                Part::Some => {
                    let (a, b) = self.rng.range(size);
                    let (first, last) = self.textures[op.texture].real[level];
                    // Work on an unknown part of a level is work on the level.
                    if b <= first || last <= a {
                        (first, last)
                    } else {
                        (a, b)
                    }
                }
                Part::Cells(a, b) => (a, b),
            };
            // What it should hold, and what it holds, for each cell of the part.
            let mut news: Vec<(u64, u64)> = Vec::with_capacity(b - a);
            match op.work {
                Work::Read { .. } => {
                    let should = self.should(from, &op.snaps[i]);
                    let key = (op.line, submitted, u32::try_from(level).unwrap());
                    self.note((key, op.at), (op.texture, level), (a, b), &should);
                    continue;
                }
                Work::ReadBack(stage) => {
                    let held = self.textures[op.texture].held[level].clone();
                    if self.copies.contains_key(&stage) {
                        // Only what really belongs to the level comes back.
                        let (first, last) = self.textures[op.texture].real[level];
                        let held = held[first..last].to_vec();
                        self.copies.insert(stage, Some((from + first, held)));
                    }
                    continue;
                }
                Work::FillMemory | Work::FillStage(_) => {
                    news.extend(op.staged[i][a..b].iter().map(|val| (0, *val)));
                }
                Work::FillWhenRun => {
                    news.extend(self.real[from + a..from + b].iter().map(|val| (0, *val)));
                }
                Work::FillZeros | Work::GpuZeros => news = vec![(0, 0); b - a],
                Work::FillNothing | Work::GpuWrite => {
                    for _ in a..b {
                        let val = self.rng.next();
                        news.push((val, val));
                    }
                }
                Work::GpuSame => {
                    let should = self.should(from, &op.snaps[i]);
                    news.extend(should[a..b].iter().map(|val| (*val, *val)));
                    self.again
                        .extend((from + a..).zip(should[a..b].iter().copied()));
                }
                Work::FillCopy(texture, level, at, converts)
                | Work::GpuCopy(texture, level, at, converts) => {
                    let level = level + i;
                    let source = self.textures[texture].levels[level].0;
                    let held = self.textures[texture].held[level].clone();
                    let real = self.textures[texture].real[level];
                    let should = match op.work {
                        Work::GpuCopy(..) => self.should(source, &op.snaps[i]),
                        _ => held.clone(),
                    };
                    if matches!(op.work, Work::GpuCopy(..)) {
                        // The copy reads its source for the application.
                        let (first, count) = op.source;
                        let end = first.saturating_add(count).min(held.len());
                        let key = (op.line, submitted, u32::try_from(level).unwrap());
                        self.note((key, op.at), (texture, level), (first, end), &should);
                    }
                    let salt = if converts { u64::from(op.at) << 32 } else { 0 };
                    let change = |val: u64, cell: usize| {
                        if converts {
                            // A larger level gets no bytes twice.
                            Rng(val ^ salt ^ (cell as u64) << 20).next()
                        } else {
                            val
                        }
                    };
                    for cell in 0..b - a {
                        let skipped = if op.part == Part::Some { a } else { 0 };
                        let source = (at + skipped + cell).min(held.len() - 1);
                        // A copy that converts reads the level, and nothing else in its range.
                        let source = if converts {
                            source.clamp(real.0, real.1 - 1)
                        } else {
                            source
                        };
                        news.push((change(should[source], cell), change(held[source], cell)));
                    }
                }
                Work::MemoryWrite(..) => {}
            }
            let is_gpu = matches!(
                op.work,
                Work::GpuWrite | Work::GpuSame | Work::GpuZeros | Work::GpuCopy(..)
            );
            let (first, last) = self.textures[op.texture].real[level];
            for (at, (should, holds)) in (a..b).zip(news) {
                // The rest of the range belongs to others.
                if is_gpu && !(first..last).contains(&at) {
                    continue;
                }
                self.textures[op.texture].held[level][at] = holds;
                self.had.insert((op.texture, level, at, holds));
                if matches!(op.work, Work::GpuCopy(..)) {
                    self.copied.insert((op.texture, level, at));
                } else {
                    self.copied.remove(&(op.texture, level, at));
                }
                if is_gpu {
                    self.gpu[from + at] = (should, op.at);
                    self.was.insert((from + at, should));
                    self.known.insert(should);
                }
            }
        }
    }

    /// The whole recording.
    pub fn text(&self) -> String {
        let end = format!(
            "{{\"type\":\"end\",\"records\":{},\"dropped\":0}}\n",
            self.lines.len() - 1
        );
        self.lines.join("\n") + "\n" + &end
    }
}

/// What the checker said about each read, together with the truth.
pub struct Verdicts {
    pub report: Report,
    /// The read, and whether it really got the right bytes.
    pub reads: Vec<(ReadOf, bool)>,
    /// Reads that never happened.
    pub invented: Vec<ReadOf>,
}

/// Checks a recording and looks up the truth about each read. `line_of` gives the original number
/// of a line, if some were removed.
pub fn try_verdicts(
    text: &str,
    truth: &HashMap<Key, bool>,
    line_of: &dyn Fn(u32) -> u32,
) -> Result<Verdicts, String> {
    let recording = Recording::read("test", text.as_bytes())?;
    let mut reads = Vec::new();
    let mut invented = Vec::new();
    let report = check_each(recording, &mut |read| {
        let key = (line_of(read.line), line_of(read.submitted), read.level);
        match truth.get(&key) {
            Some(is_right) => reads.push((read, *is_right)),
            None => invented.push(read),
        }
    });
    Ok(Verdicts {
        report,
        reads,
        invented,
    })
}

/// The same for a whole recording, which has to be accepted.
pub fn verdicts(m: &Machine) -> Verdicts {
    let text = m.text();
    let found = try_verdicts(&text, &m.truth, &|line| line);
    let found = found.unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert!(found.invented.is_empty(), "{:?}\n{text}", found.invented);
    let count = found.reads.len();
    assert_eq!(count, m.truth.len(), "every read has a verdict\n{text}");
    found
}

/// Whether the checker contradicts the truth.
pub fn is_mistake((read, is_right): &(ReadOf, bool)) -> bool {
    match read.outcome {
        Outcome::Right => !is_right,
        Outcome::Wrong(_) => *is_right,
        Outcome::Open(_) => false,
    }
}
