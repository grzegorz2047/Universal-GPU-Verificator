//! Reads a recording.

use crate::line::{
    From, Head, Levels, Line, LooseLine, Moment, PartLine, SourceLine, Type, one_line,
};
use crate::names::{NOTHING, Names, Val, Why, ZEROS, unknown};
use crate::record::{
    Back, Decision, Does, Fact, Fate, Kind, Level, Loop, MemoryWrite, Op, Part, Recording, Run,
    Source, Stage, Texture, Unit, Wait,
};
use crate::space::{Cell, Piece, Snap, Space, Touched};
use serde_json::error::Category;
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;

/// More queues than this are refused.
const QUEUES: usize = 64;

/// Work that was recorded and not submitted yet, or that can be submitted again.
#[derive(Default)]
struct List {
    ops: Vec<u32>,
    submitted: bool,
}

/// Which numbers of submissions a queue has used.
#[derive(Default)]
struct Submissions {
    last: Option<u64>,
    /// How many lists each one has.
    lists: HashMap<u64, u32>,
}

struct Reader {
    out: Recording,
    line: u32,
    /// What the memory should hold, as far as the processor wrote it, and what it really holds.
    /// The second one is missing as long as both are the same.
    should: Space,
    real: Option<Space>,
    /// Counts the changes of both.
    changes: u64,
    /// The last snapshots of each range, and how many changes there were: should, real.
    last: Vec<[(u64, u32); 2]>,
    textures: HashMap<u64, u32>,
    ranges: HashMap<(u64, u64), u32>,
    parts: HashMap<Part, u32>,
    queues: HashMap<u32, usize>,
    lists: HashMap<(usize, Option<u64>), List>,
    submissions: Vec<Submissions>,
    /// The next submission of a queue has to wait for these.
    waits: Vec<Vec<(usize, u64)>>,
    stages: HashMap<u64, StageNow>,
    hashes: HashMap<String, u32>,
    /// The latest fact of each range with each hash, and the line of the first one.
    same: HashMap<(u64, u64, u32), (u32, u32)>,
    /// Where an equal hash made a loop already: from, to, after, the name.
    loops: HashMap<(u64, u64, u32, Val), usize>,
    /// The hash of so many zeros.
    zero_hashes: HashMap<u64, u32>,
    /// Where the memory was known to be all zeros, and the first line that said so.
    zeros: Space,
    /// Where the GPU writes into memory, as far as it is recorded.
    gpu_ranges: Touched,
    /// How many hashes show that a write is missing, and the lines of the first two that do.
    contradictions: (u64, u32, u32),
    /// The first record that names something that is not there.
    missing: Option<String>,
    /// The first line that submits a list again, although it could be a new one: any list, and one
    /// that changes something.
    perhaps_again: [Option<u32>; 2],
    records: u64,
    end: Option<(u64, u64)>,
}

/// What a stage holds.
#[derive(Clone, Copy)]
enum StageNow {
    Memory(u32),
    /// The work that copies a level into it.
    ReadBack(u32),
    /// Something from a texture that the file does not describe.
    Unknown,
}

/// What a line without a needed key gets.
fn need<T>(value: Option<T>, key: &str) -> Result<T, String> {
    value.ok_or_else(|| format!("`{key}` is missing"))
}

fn count(length: usize) -> u32 {
    u32::try_from(length).expect("fewer than 2^32 of anything")
}

fn range(start: u64, bytes: u64) -> Result<(u64, u64), String> {
    if bytes == 0 {
        return Err("a range has to have more than 0 bytes".to_owned());
    }
    let end = start.checked_add(bytes);
    // Shifts between two addresses are signed numbers.
    let end = end.filter(|end| i64::try_from(*end).is_ok());
    Ok((start, end.ok_or("a range ends after 2^63")?))
}

impl Reader {
    fn new(name: String, has: [bool; 9], moment: Moment) -> Self {
        let out = Recording {
            name,
            notes: Vec::new(),
            has,
            dropped: 0,
            ended: false,
            moment,
            names: Names::new(),
            textures: Vec::new(),
            levels: Vec::new(),
            ranges: Vec::new(),
            ops: Vec::new(),
            parts: vec![Part::All],
            snaps: Vec::new(),
            level_snaps: Vec::new(),
            sources: Vec::new(),
            stages: Vec::new(),
            backs: Vec::new(),
            memory_writes: Vec::new(),
            queues: Vec::new(),
            units: Vec::new(),
            runs: Vec::new(),
            waits: Vec::new(),
            fences: Vec::new(),
            writes: Vec::new(),
            facts: BTreeMap::new(),
            aliases: HashMap::new(),
            loops: Vec::new(),
            decisions: Vec::new(),
            frames: Vec::new(),
            unknown: 0,
            unknown_write: false,
        };
        Self {
            out,
            line: 1,
            should: Space::default(),
            real: None,
            changes: 1,
            last: Vec::new(),
            textures: HashMap::new(),
            ranges: HashMap::new(),
            parts: HashMap::from([(Part::All, 0)]),
            queues: HashMap::new(),
            lists: HashMap::new(),
            submissions: Vec::new(),
            waits: Vec::new(),
            stages: HashMap::new(),
            hashes: HashMap::new(),
            same: HashMap::new(),
            loops: HashMap::new(),
            zero_hashes: HashMap::new(),
            zeros: Space::default(),
            gpu_ranges: Touched::default(),
            contradictions: (0, 0, 0),
            missing: None,
            perhaps_again: [None; 2],
            records: 0,
            end: None,
        }
    }

    /// Notes that something is not there. That is an error, unless records were dropped, which
    /// only the last line tells.
    fn is_missing(&mut self, kind: Kind, what: &str) {
        if self.out.has[kind as usize] {
            let line = self.line;
            self.missing
                .get_or_insert_with(|| format!("line {line}: {what}"));
        }
    }

    fn texture(&mut self, id: u64) -> Option<u32> {
        let found = self.textures.get(&id).copied();
        if found.is_none() {
            self.is_not_described(&format!("there is no texture {id} at this point"));
        }
        found
    }

    /// Counts a record that does not fit to what is known about its texture.
    fn is_not_described(&mut self, what: &str) {
        self.out.unknown += 1;
        self.is_missing(Kind::Textures, what);
    }

    fn queue(&mut self, number: u32) -> Result<usize, String> {
        if let Some(queue) = self.queues.get(&number) {
            return Ok(*queue);
        }
        let queue = self.out.queues.len();
        if queue == QUEUES {
            return Err(format!("there are more than {QUEUES} queues"));
        }
        self.queues.insert(number, queue);
        self.out.queues.push(number);
        self.submissions.push(Submissions::default());
        self.waits.push(Vec::new());
        Ok(queue)
    }

    fn range_number(&mut self, from: u64, to: u64) -> u32 {
        let next = count(self.out.ranges.len());
        let number = *self.ranges.entry((from, to)).or_insert(next);
        if number == next {
            self.out.ranges.push((from, to));
            self.last.push([(0, 0); 2]);
        }
        number
    }

    /// The state of a range. Work that sees the same state gets the same number.
    fn snap(&mut self, range: u32, real: bool) -> u32 {
        let real = real && self.real.is_some();
        let (changes, snap) = self.last[range as usize][usize::from(real)];
        if changes == self.changes {
            return snap;
        }
        let (from, to) = self.out.ranges[range as usize];
        let mut snap = snap;
        let space = self.real.as_ref().filter(|_| real).unwrap_or(&self.should);
        let pieces = space.get(from, to);
        let last = (changes > 0).then(|| &self.out.snaps[snap as usize]);
        if last.is_none_or(|last| !last.is(&pieces)) {
            let new = Snap::new(&pieces, last);
            snap = count(self.out.snaps.len());
            self.out.snaps.push(new);
        }
        self.last[range as usize][usize::from(real)] = (self.changes, snap);
        snap
    }

    fn level_snap(&mut self, level: u32, real: bool) -> u32 {
        self.snap(self.out.levels[level as usize].range, real)
    }

    fn part(&mut self, part: Part) -> u32 {
        let next = count(self.out.parts.len());
        let number = *self.parts.entry(part).or_insert(next);
        if number == next {
            self.out.parts.push(part);
        }
        number
    }

    /// Takes the snapshots that this work needs.
    fn take_snaps(&mut self, does: Does, level: u32, levels: u32) -> u32 {
        let first = count(self.out.level_snaps.len());
        match does {
            Does::Read | Does::PossibleRead | Does::GpuWrite | Does::GpuZeros => {
                for level in level..level + levels {
                    let snap = self.level_snap(level, false);
                    self.out.level_snaps.push(snap);
                }
            }
            // What the source should hold, and then what is there before the copy.
            Does::GpuCopy(source) => {
                let source = self.out.sources[source as usize].level;
                for level in (source..source + levels).chain(level..level + levels) {
                    let snap = self.level_snap(level, false);
                    self.out.level_snaps.push(snap);
                }
            }
            Does::FillMemory | Does::FillWhenRun => {
                for level in level..level + levels {
                    let snap = self.level_snap(level, true);
                    self.out.level_snaps.push(snap);
                }
            }
            Does::MemoryWrite(number) => {
                let MemoryWrite { from, to, .. } = self.out.memory_writes[number as usize];
                let range = self.range_number(from, to);
                for real in [false, true] {
                    let snap = self.snap(range, real);
                    self.out.level_snaps.push(snap);
                }
            }
            _ => {}
        }
        first
    }

    fn work(
        &mut self,
        does: Does,
        level: u32,
        levels: u32,
        part: u32,
        line: &Line,
    ) -> Result<u32, String> {
        let list = self.list(line)?;
        let snaps = self.take_snaps(does, level, levels);
        let op = count(self.out.ops.len());
        self.out.ops.push(Op {
            does,
            fate: Fate::Open,
            line: self.line,
            level,
            levels,
            part,
            snaps,
        });
        self.lists.entry(list).or_default().ops.push(op);
        Ok(op)
    }

    /// The list that a piece of work belongs to. If that one was submitted, a new one begins, also
    /// if nothing else is known about the work.
    fn list(&mut self, line: &Line) -> Result<(usize, Option<u64>), String> {
        let queue = self.queue(need(line.queue, "queue")?)?;
        if line.list == Some(0) {
            return Err("0 is not a number for a list".to_owned());
        }
        let key = (queue, line.list);
        let list = self.lists.entry(key).or_default();
        if list.submitted {
            *list = List::default();
        }
        Ok(key)
    }

    /// The first level, how many there are, and the part. Nothing, if the file does not describe
    /// such a level.
    fn levels(&mut self, line: &Line) -> Result<Option<(u32, u32, u32)>, String> {
        let Some(Levels::Some([first, last])) = line.levels else {
            return Err("`levels` has to be `[first,last]`".to_owned());
        };
        if first > last {
            return Err(format!("`levels` goes back from {first} to {last}"));
        }
        let Some(texture) = self.texture(need(line.texture, "texture")?) else {
            return Ok(None);
        };
        let Some(end) = self.level(texture, last) else {
            return Ok(None);
        };
        let begin = end - u32::try_from(last - first).unwrap_or(0);
        let levels = u32::try_from(last - first + 1).unwrap_or(1);
        let part = match line.part {
            None => 0,
            Some(PartLine::Some) => self.part(Part::Some),
            Some(PartLine::Range(_)) if levels > 1 => {
                return Err("a `part` is for one level only".to_owned());
            }
            Some(PartLine::Range([start, bytes])) => {
                let Some(part) = self.level_part(begin, start, bytes)? else {
                    return Ok(None);
                };
                part
            }
        };
        Ok(Some((begin, levels, part)))
    }

    fn level_part(&mut self, level: u32, start: u64, bytes: u64) -> Result<Option<u32>, String> {
        let (from, to) = range(start, bytes)?;
        let level = self.out.levels[level as usize];
        let size = level.to - level.from;
        if to > size {
            self.is_not_described(&format!(
                "the part ends at {to}, but the level has {size} bytes"
            ));
            return Ok(None);
        }
        if from == 0 && to == size {
            return Ok(Some(0));
        }
        Ok(Some(self.part(Part::Range(from, to))))
    }

    /// Finds a level in the list of all levels.
    fn level(&mut self, texture: u32, level: u64) -> Option<u32> {
        let first = self.out.textures[texture as usize].first;
        let next = self.out.textures.get(texture as usize + 1);
        let end = next.map_or(self.out.levels.len(), |next| next.first as usize);
        let levels = end as u64 - u64::from(first);
        if level >= levels {
            let id = self.out.textures[texture as usize].id;
            self.is_not_described(&format!(
                "texture {id} has {levels} levels, and no level {level}"
            ));
            return None;
        }
        Some(first + u32::try_from(level).unwrap_or(0))
    }

    /// The source of a copy into `levels` levels, and a read of it if the application asked for it.
    fn source(
        &mut self,
        from: SourceLine,
        (level, levels, part): (u32, u32, u32),
        line: &Line,
        is_read: bool,
    ) -> Result<Option<u32>, String> {
        let Some(texture) = self.texture(from.texture) else {
            return Ok(None);
        };
        if from.part.is_some() && levels > 1 {
            return Err("a `part` is for one level only".to_owned());
        }
        let last = u64::from(from.level) + u64::from(levels) - 1;
        let Some(last) = self.level(texture, last) else {
            return Ok(None);
        };
        let first = last - (levels - 1);
        let mut start = 0;
        let mut source_part = 0;
        if let Some([at, bytes]) = from.part {
            let Some(part) = self.level_part(first, at, bytes)? else {
                return Ok(None);
            };
            source_part = part;
            start = at;
        }
        let converts = line.converts == Some(true);
        let known = self.out.parts[part as usize] != Part::Some;
        for i in 0..levels {
            let size = |part: u32, level: u32| match self.out.parts[part as usize] {
                Part::Range(from, to) => to - from,
                _ => {
                    let level = self.out.levels[level as usize];
                    level.to - level.from
                }
            };
            let sizes = [size(source_part, first + i), size(part, level + i)];
            if known && !converts && sizes[0] != sizes[1] {
                self.is_not_described(&format!(
                    "a copy of {} bytes does not fit into {} bytes; if it converts, say so",
                    sizes[0], sizes[1]
                ));
                return Ok(None);
            }
        }
        if is_read {
            self.work(Does::Read, first, levels, source_part, line)?;
        }
        self.out.sources.push(Source {
            level: first,
            from: start,
            converts,
        });
        Ok(Some(count(self.out.sources.len() - 1)))
    }

    fn new_texture(&mut self, line: Line) -> Result<(), String> {
        let id = need(line.id, "id")?;
        let Some(Levels::All(levels)) = line.levels else {
            return Err("`levels` has to be a list with `[start,bytes]` for each level".to_owned());
        };
        if levels.is_empty() {
            return Err("a texture needs a level".to_owned());
        }
        let loose = match line.loose {
            None => 0..0,
            Some(LooseLine::All(all)) => 0..if all { levels.len() as u64 } else { 0 },
            Some(LooseLine::Some([first, last])) if first <= last && last < levels.len() as u64 => {
                first..last + 1
            }
            Some(_) => return Err("`loose` is `true`, or `[first,last]`".to_owned()),
        };
        if self.textures.contains_key(&id) {
            // Without the record that is missing, the old one would live on.
            let what = format!("there is a texture {id} already; write `released` first");
            self.is_missing(Kind::Textures, &what);
        }
        let texture = count(self.out.textures.len());
        let first = count(self.out.levels.len());
        for (number, [start, bytes]) in (0..).zip(levels) {
            let (from, to) = range(start, bytes)?;
            let range = self.range_number(from, to);
            self.out.levels.push(Level {
                from,
                to,
                texture,
                range,
                loose: loose.contains(&number),
            });
        }
        self.textures.insert(id, texture);
        self.out.textures.push(Texture {
            id,
            name: line.name.map(one_line),
            first,
            older: line.older == Some(true),
        });
        Ok(())
    }

    fn written(&mut self, line: &Line) -> Result<(), String> {
        let (from, to) = range(need(line.start, "start")?, need(line.bytes, "bytes")?)?;
        let [possible, zeros] = [line.possible, line.zeros].map(|flag| flag == Some(true));
        if line.queue.is_some() {
            self.out.memory_writes.push(MemoryWrite {
                from,
                to,
                possible,
                zeros,
            });
            self.gpu_ranges.add(from, to);
            self.range_number(from, to);
            let number = count(self.out.memory_writes.len() - 1);
            self.work(Does::MemoryWrite(number), 0, 0, 0, line)?;
            return Ok(());
        }
        if line.list.is_some() {
            return Err("`list` needs a `queue`".to_owned());
        }
        let at = self.line;
        self.out.writes.push((at, from, to));
        let val = if zeros && !possible {
            self.are_zeros(from, to);
            ZEROS
        } else {
            self.out.names.write(at)
        };
        self.changes += 1;
        for space in [Some(&mut self.should), self.real.as_mut()]
            .into_iter()
            .flatten()
        {
            if !possible {
                space.set(from, to, Cell::new(val, at));
                continue;
            }
            for Piece { from, to, what } in space.get(from, to) {
                let val = self.out.names.after((what.val, 0), val);
                let maybe = at;
                space.set(from, to, Cell { val, maybe, ..what });
            }
        }
        Ok(())
    }

    /// Notes since when a range is known to be zeros. Returns what was known before.
    fn are_zeros(&mut self, from: u64, to: u64) -> Vec<(Piece<Val>, u32)> {
        let mut known = Vec::new();
        for Piece { from, to, what } in self.zeros.get(from, to) {
            if what.val == ZEROS {
                let since = what.line;
                let what = ZEROS;
                known.push((Piece { from, to, what }, since));
            } else {
                self.zeros.set(from, to, Cell::new(ZEROS, self.line));
            }
        }
        known
    }

    /// Notes what is known about a range. If it holds the bytes that it had before, it gets back
    /// the names that it had.
    fn hash(&mut self, mut line: Line) -> Result<(), String> {
        let (from, to) = range(need(line.start, "start")?, need(line.bytes, "bytes")?)?;
        if line.hash.is_none() && line.zeros.is_none() {
            return Err("`hash` is missing".to_owned());
        }
        let next = count(self.hashes.len());
        let hash = line
            .hash
            .map(|hash| *self.hashes.entry(hash).or_insert(next));
        let number = self.range_number(from, to);
        let gpu = self.gpu_ranges.overlaps(from, to);
        // Zeros have the same hash everywhere.
        let of_zeros = self.zero_hashes.get(&(to - from));
        let is_zeros = hash.zip(of_zeros).map(|(hash, zeros)| hash == *zeros);
        line.zeros = line.zeros.or(is_zeros);
        if !gpu {
            self.contradicts(number, hash, line.zeros);
        }
        let real = self.real.as_ref().unwrap_or(&self.should).get(from, to);
        // The names of all earlier states that had the same bytes, and since when.
        let mut same: Vec<(Piece<Val>, u32)> = Vec::new();
        let earlier = hash.and_then(|hash| self.same.get(&(from, to, hash)).copied());
        if let Some((latest, first)) = earlier {
            let snap = self.out.facts[&(from, to)][latest as usize].snap;
            let old = self.out.snaps[snap as usize].pieces();
            same.extend(old.map(|piece| {
                let Piece { from, to, what } = *piece;
                let what = what.val;
                (Piece { from, to, what }, first)
            }));
        }
        if !gpu && real.iter().all(|piece| piece.what.val == ZEROS) {
            line.zeros = Some(true);
        }
        if let (Some(hash), Some(true)) = (hash, line.zeros) {
            self.zero_hashes.entry(to - from).or_insert(hash);
        }
        let zeros = line.zeros == Some(true);
        if zeros {
            let known = self.are_zeros(from, to);
            if !gpu {
                let what = ZEROS;
                self.come_back(&real, &[Piece { from, to, what }]);
            }
            same.extend(known);
        } else if !gpu && !same.is_empty() {
            let old: Vec<_> = same.iter().map(|(piece, _)| piece.clone()).collect();
            self.come_back(&real, &old);
        }
        for (piece, after) in &same {
            let mut now = real.iter();
            let is_other = |now: &Piece<Cell>| {
                now.from < piece.to && piece.from < now.to && now.what.val != piece.what
            };
            // Without the write-backs, work on the GPU can have brought the same bytes unseen.
            let is_unseen = !self.out.has[Kind::WriteBacks as usize];
            if gpu || is_unseen || now.any(is_other) {
                self.add_loop(piece, *after, gpu);
            }
        }
        let snap = self.snap(number, true);
        let facts = self.out.facts.entry((from, to)).or_default();
        if let Some(hash) = hash {
            let first = earlier.map_or(self.line, |(_, first)| first);
            let latest = count(facts.len());
            self.same.insert((from, to, hash), (latest, first));
        }
        facts.push(Fact {
            line: self.line,
            hash,
            zeros: line.zeros,
            snap,
        });
        Ok(())
    }

    /// Two different hashes without a write in between show that one is missing. Then nobody knows
    /// what an upload in between got, and from here on something new is in the range.
    fn contradicts(&mut self, number: u32, hash: Option<u32>, zeros: Option<bool>) {
        let (from, to) = self.out.ranges[number as usize];
        let real = self.real.as_ref().unwrap_or(&self.should).get(from, to);
        let last = |piece: &Piece<Cell>| piece.what.line.max(piece.what.maybe);
        let last = real.iter().map(last).max().unwrap_or(0);
        let facts = self.out.facts.get(&(from, to)).into_iter().flatten();
        let mut facts = facts.rev().take_while(|fact| fact.line >= last);
        let differs = |fact: &&Fact| {
            fact.hash.zip(hash).is_some_and(|(a, b)| a != b)
                || fact.zeros.zip(zeros).is_some_and(|(a, b)| a != b)
        };
        let mut first = facts.find(differs).map(|fact| fact.line);
        if zeros == Some(false) && real.iter().all(|piece| piece.what.val == ZEROS) {
            first = first.or(Some(last));
        }
        let Some(first) = first else { return };
        let line = self.line;
        if self.contradictions.0 == 0 {
            (self.contradictions.1, self.contradictions.2) = (first, line);
        }
        self.contradictions.0 += 1;
        for piece in &real {
            for (from, to, val) in self.oldest(piece.from, piece.to, piece.what.val) {
                if self.out.names.why(val).is_none() {
                    let aliases = self.out.aliases.entry(val).or_default();
                    aliases.push((from, to, unknown(Why::Contradiction)));
                }
            }
        }
        let val = self.out.names.write(line);
        let what = ZEROS;
        // The new state can be any earlier one, too.
        self.add_loop(&Piece { from, to, what }, line - 1, true);
        self.changes += 1;
        for space in [Some(&mut self.should), self.real.as_mut()]
            .into_iter()
            .flatten()
        {
            // Nobody knows which part it changed.
            for Piece { from, to, what } in space.get(from, to) {
                let val = self.out.names.after((what.val, 0), val);
                let maybe = line;
                space.set(from, to, Cell { val, maybe, ..what });
            }
        }
    }

    /// Notes that a range has the bytes again that it had in the line `after`.
    fn add_loop(&mut self, piece: &Piece<Val>, after: u32, all: bool) {
        let Piece { from, to, what } = *piece;
        let next = self.out.loops.len();
        let number = *self.loops.entry((from, to, after, what)).or_insert(next);
        if number == next {
            self.out.loops.push(Loop {
                from,
                to,
                after,
                until: self.line,
                val: what,
                all,
            });
        }
        // If it came back before, the longer time contains the shorter one.
        let found = &mut self.out.loops[number];
        found.until = self.line;
        found.all |= all;
    }

    /// Gives all pieces of a range the names `old` instead of the names in `now`.
    fn come_back(&mut self, now: &[Piece<Cell>], old: &[Piece<Val>]) {
        self.changes += 1;
        let mut first = 0;
        for piece in now {
            while old.get(first).is_some_and(|before| before.to <= piece.from) {
                first += 1;
            }
            for before in old[first..].iter().take_while(|old| old.from < piece.to) {
                let (from, to) = (piece.from.max(before.from), piece.to.min(before.to));
                // Both can have an older name already. Without that, two names could point at each
                // other.
                for (from, to, new) in self.oldest(from, to, piece.what.val) {
                    for (from, to, val) in self.oldest(from, to, before.what) {
                        let names = &self.out.names;
                        if new == val || names.why(new).or(names.why(val)).is_some() {
                            continue;
                        }
                        let aliases = self.out.aliases.entry(new).or_default();
                        aliases.push((from, to, val));
                        self.rename(from, to, piece.what, val);
                    }
                }
            }
        }
    }

    /// The oldest name of the bytes that have this name, for each piece of a range.
    fn oldest(&self, from: u64, to: u64, val: Val) -> Vec<(u64, u64, Val)> {
        let mut open = vec![(from, to, val)];
        let mut found = Vec::new();
        while let Some((from, to, val)) = open.pop() {
            let mut aliases = self.out.aliases.get(&val).into_iter().flatten();
            let Some((a, b, other)) = aliases.find(|(a, b, _)| *a < to && from < *b) else {
                found.push((from, to, val));
                continue;
            };
            if from < *a {
                open.push((from, *a, val));
            }
            if *b < to {
                open.push((*b, to, val));
            }
            open.push((from.max(*a), to.min(*b), *other));
        }
        found
    }

    /// Gives a content another name where it is still in memory.
    fn rename(&mut self, from: u64, to: u64, now: Cell, val: Val) {
        for space in [Some(&mut self.should), self.real.as_mut()]
            .into_iter()
            .flatten()
        {
            for found in space.get(from, to) {
                if found.what == now {
                    let undone = now.maybe;
                    space.set(found.from, found.to, Cell { val, undone, ..now });
                }
            }
        }
    }

    fn filled(&mut self, line: &Line) -> Result<(), String> {
        let from = need(line.from, "from")?;
        let is_copy = matches!(from, From::Texture(_));
        if line.converts.is_some() && !is_copy {
            return Err("only a copy from a texture `converts`".to_owned());
        }
        let Some((level, levels, part)) = self.levels(line)? else {
            self.list(line)?;
            return Ok(());
        };
        let does = match from {
            From::Memory => Does::FillMemory,
            From::MemoryWhenRun => Does::FillWhenRun,
            From::Zeros => Does::FillZeros,
            From::Nothing => Does::FillNothing,
            From::Stage(stage) => match self.stages.get(&stage) {
                Some(StageNow::Memory(stage)) => Does::FillStage(*stage),
                Some(StageNow::ReadBack(_)) => {
                    let what = format!(
                        "stage {stage} holds what a `read-back` left there; write a copy between \
                         the textures instead"
                    );
                    self.is_missing(Kind::Fills, &what);
                    Does::FillUnknown
                }
                Some(StageNow::Unknown) => Does::FillUnknown,
                None => {
                    let what = format!("nothing was `staged` as {stage} yet");
                    self.is_missing(Kind::Fills, &what);
                    Does::FillUnknown
                }
            },
            From::Texture(source) => {
                match self.source(source, (level, levels, part), line, false)? {
                    Some(source) => Does::FillCopy(source),
                    None => Does::FillUnknown,
                }
            }
        };
        self.work(does, level, levels, part, line)?;
        Ok(())
    }

    fn gpu_written(&mut self, line: &Line) -> Result<(), String> {
        let Some((level, levels, part)) = self.levels(line)? else {
            self.out.unknown_write = true;
            self.list(line)?;
            return Ok(());
        };
        let does = match line.from {
            None => Does::GpuWrite,
            Some(From::Zeros) => Does::GpuZeros,
            Some(From::Texture(source)) => {
                match self.source(source, (level, levels, part), line, true)? {
                    Some(source) => Does::GpuCopy(source),
                    // New bytes, as far as anybody knows.
                    None => Does::GpuWrite,
                }
            }
            Some(_) => {
                return Err("`from` of a `gpu-written` is `\"zeros\"` or a texture".to_owned());
            }
        };
        if line.converts.is_some() && !matches!(line.from, Some(From::Texture(_))) {
            return Err("only a copy from a texture `converts`".to_owned());
        }
        self.work(does, level, levels, part, line)?;
        Ok(())
    }

    fn read_back(&mut self, line: &Line) -> Result<(), String> {
        let stage = need(line.stage, "stage")?;
        let level = u64::from(need(line.level, "level")?);
        let texture = self.texture(need(line.texture, "texture")?);
        let Some(level) = texture.and_then(|texture| self.level(texture, level)) else {
            self.stages.insert(stage, StageNow::Unknown);
            self.list(line)?;
            return Ok(());
        };
        let op = self.work(Does::ReadBack, level, 1, 0, line)?;
        self.stages.insert(stage, StageNow::ReadBack(op));
        Ok(())
    }

    fn written_back(&mut self, line: &Line) -> Result<(), String> {
        let stage = need(line.stage, "stage")?;
        let op = match self.stages.get(&stage) {
            Some(StageNow::ReadBack(op)) => *op,
            Some(StageNow::Memory(_)) => {
                let what = format!("stage {stage} was not filled by a `read-back`");
                self.is_missing(Kind::WriteBacks, &what);
                self.out.has[Kind::WriteBacks as usize] = false;
                return Ok(());
            }
            // Nobody knows where this went.
            Some(StageNow::Unknown) => {
                self.out.has[Kind::WriteBacks as usize] = false;
                return Ok(());
            }
            None => {
                let what = format!("there was no `read-back` into stage {stage} yet");
                self.is_missing(Kind::WriteBacks, &what);
                return Ok(());
            }
        };
        let level = self.out.levels[self.out.ops[op as usize].level as usize];
        let number = count(self.out.backs.len());
        let at = self.line;
        self.out.backs.push(Back { op, line: at });
        let val = self.out.names.back(number, at);
        let real = self.real.get_or_insert_with(|| self.should.clone());
        real.set(level.from, level.to, Cell::new(val, at));
        self.changes += 1;
        // Until now, both states of a level were the same.
        for last in &mut self.last {
            if last[1].0 == 0 {
                last[1] = last[0];
            }
        }
        Ok(())
    }

    fn submitted(&mut self, line: &Line) -> Result<(), String> {
        let queue = self.queue(need(line.queue, "queue")?)?;
        let submission = need(line.submission, "submission")?;
        let used = &mut self.submissions[queue];
        let lists = used.lists.entry(submission).or_insert(0);
        if *lists > 0 && used.last != Some(submission) {
            return Err(format!(
                "submission {submission} was used before on this queue, and others came in between"
            ));
        }
        *lists += 1;
        used.last = Some(submission);
        let unit = count(self.out.units.len());
        self.out.units.push(Unit {
            queue,
            line: self.line,
            submission,
            first: count(self.out.runs.len()),
        });
        for (awaited, submission) in std::mem::take(&mut self.waits[queue]) {
            self.out.waits.push(Wait {
                unit,
                awaited,
                submission,
            });
        }
        let list = self.lists.entry((queue, line.list)).or_default();
        let again = std::mem::replace(&mut list.submitted, true);
        let ops = std::mem::take(&mut list.ops);
        let changes = |number: &u32| {
            let does = self.out.ops[*number as usize].does;
            !does.is_read() && does != Does::ReadBack
        };
        if again && !ops.is_empty() {
            self.perhaps_again[0].get_or_insert(self.line);
        }
        if again && ops.iter().any(changes) {
            self.perhaps_again[1].get_or_insert(self.line);
        }
        for number in &ops {
            self.out.ops[*number as usize].fate = Fate::Submitted;
            let op = self.out.ops[*number as usize];
            let later = again || self.out.moment == Moment::Submitted;
            let asks = !op.does.is_fill() && op.does != Does::ReadBack;
            let now = (later && asks) || op.does == Does::FillWhenRun;
            let snaps = if now {
                self.take_snaps(op.does, op.level, op.levels)
            } else {
                op.snaps
            };
            let at = if now { self.line } else { op.line };
            let some = self.out.parts[op.part as usize] == Part::Some;
            let val = match op.does {
                // A copy or zeros can leave the bytes as they were.
                Does::GpuWrite | Does::GpuZeros | Does::GpuCopy(_) | Does::MemoryWrite(_) => {
                    // Levels can overlap, so each gets a name of its own.
                    let names = &mut self.out.names;
                    let is_somewhere = some && op.does == Does::GpuWrite;
                    let is_moving = some && matches!(op.does, Does::GpuCopy(_));
                    let mut new = || match (is_somewhere, is_moving) {
                        (true, _) => names.somewhere(at),
                        (_, true) => names.moving(at),
                        _ => names.write(at),
                    };
                    let first = new();
                    for _ in 1..op.levels {
                        new();
                    }
                    first
                }
                _ => NOTHING,
            };
            self.out.runs.push(Run {
                op: *number,
                unit,
                snaps,
                val,
                line: at,
            });
        }
        let list = self.lists.entry((queue, line.list)).or_default();
        if line.list.is_some() {
            list.ops = ops;
        } else {
            // Without a number, a list cannot be submitted again.
            *list = List::default();
        }
        Ok(())
    }

    fn discarded(&mut self, line: &Line) -> Result<(), String> {
        let queue = self.queue(need(line.queue, "queue")?)?;
        if let Some(list) = self.lists.remove(&(queue, line.list))
            && !list.submitted
        {
            for op in list.ops {
                self.out.ops[op as usize].fate = Fate::Discarded;
            }
        }
        Ok(())
    }

    fn fence(&mut self, line: &Line) -> Result<(), String> {
        let queue = self.queue(need(line.queue, "queue")?)?;
        let submission = need(line.submission, "submission")?;
        if self.submissions[queue].lists.contains_key(&submission) {
            self.out.fences.push((self.line, queue, submission));
        } else {
            let number = self.out.queues[queue];
            let what = format!("queue {number} has no submission {submission} yet");
            self.is_missing(Kind::Submissions, &what);
        }
        Ok(())
    }

    fn decided(&mut self, line: Line) -> Result<(), String> {
        let Some((level, levels, _)) = self.levels(&line)? else {
            return Ok(());
        };
        let other = line
            .other
            .and_then(|other| self.textures.get(&other).copied());
        self.out.decisions.push(Decision {
            line: self.line,
            levels: [level, level + levels - 1],
            what: one_line(need(line.what, "what")?),
            why: line.why.map(one_line),
            other,
        });
        Ok(())
    }

    fn line(&mut self, line: Line) -> Result<(), String> {
        const WORK: [&str; 7] = [
            "texture", "levels", "part", "from", "converts", "queue", "list",
        ];
        let allowed: &[&str] = match line.kind {
            Type::Texture => &["id", "name", "levels", "loose", "older"],
            Type::Released => &["id"],
            Type::Written => &["start", "bytes", "zeros", "possible", "queue", "list"],
            Type::Hash => &["start", "bytes", "hash", "zeros"],
            Type::Staged => &["stage", "start", "bytes"],
            Type::Filled | Type::GpuWritten => &WORK,
            Type::Read => &["texture", "levels", "part", "possible", "queue", "list"],
            Type::ReadBack => &["texture", "level", "stage", "queue", "list"],
            Type::WrittenBack => &["stage"],
            Type::Submitted => &["queue", "submission", "list"],
            Type::Discarded => &["queue", "list"],
            Type::FenceCompleted => &["queue", "submission", "delay_ns"],
            Type::QueueWaits => &["queue", "for", "submission"],
            Type::Decided => &["texture", "levels", "what", "why", "other"],
            Type::Frame => &["frame"],
            Type::End => &["records", "dropped"],
        };
        if let Some(key) = line.other_key(allowed) {
            return Err(format!("`{key}` does not belong to this type"));
        }
        if self.end.is_some() {
            return Err("there is something after the `end`".to_owned());
        }
        if line.kind != Type::End {
            self.records += 1;
        }
        match line.kind {
            Type::Texture => self.new_texture(line)?,
            Type::Released => {
                let id = need(line.id, "id")?;
                if self.texture(id).is_some() {
                    self.textures.remove(&id);
                }
            }
            Type::Written => self.written(&line)?,
            Type::Hash => self.hash(line)?,
            Type::Staged => {
                let stage = need(line.stage, "stage")?;
                let (from, to) = range(need(line.start, "start")?, need(line.bytes, "bytes")?)?;
                let range = self.range_number(from, to);
                let snap = self.snap(range, true);
                let number = count(self.out.stages.len());
                self.out.stages.push(Stage {
                    from,
                    to,
                    line: self.line,
                    snap,
                });
                self.stages.insert(stage, StageNow::Memory(number));
            }
            Type::Filled => self.filled(&line)?,
            Type::GpuWritten => self.gpu_written(&line)?,
            Type::Read => {
                if let Some((level, levels, part)) = self.levels(&line)? {
                    let does = if line.possible == Some(true) {
                        Does::PossibleRead
                    } else {
                        Does::Read
                    };
                    self.work(does, level, levels, part, &line)?;
                } else {
                    self.list(&line)?;
                }
            }
            Type::ReadBack => self.read_back(&line)?,
            Type::WrittenBack => self.written_back(&line)?,
            Type::Submitted => self.submitted(&line)?,
            Type::Discarded => self.discarded(&line)?,
            Type::FenceCompleted => self.fence(&line)?,
            Type::QueueWaits => {
                let queue = self.queue(need(line.queue, "queue")?)?;
                let awaited = self.queue(need(line.awaited, "for")?)?;
                let submission = need(line.submission, "submission")?;
                if queue == awaited {
                    return Err("a queue cannot wait for itself".to_owned());
                }
                self.waits[queue].push((awaited, submission));
            }
            Type::Decided => self.decided(line)?,
            Type::Frame => {
                let frame = need(line.frame, "frame")?;
                self.out.frames.push((self.line, frame));
            }
            Type::End => {
                let records = need(line.records, "records")?;
                self.end = Some((records, line.dropped.unwrap_or(0)));
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Recording, String> {
        match self.end {
            None => self.out.notes.push(
                "the recording has no `end`, so it may be cut off; all lines before count"
                    .to_owned(),
            ),
            Some((records, dropped)) => {
                self.out.dropped = dropped;
                self.out.ended = true;
                if dropped > 0 {
                    self.out.notes.push(format!(
                        "{dropped} records were dropped, so no kind of record is complete"
                    ));
                }
                if records != self.records {
                    self.out.notes.push(format!(
                        "`end` speaks of {records} records, but there are {}; no kind of record \
                         counts as complete",
                        self.records
                    ));
                    self.out.dropped = dropped.max(records.abs_diff(self.records));
                }
            }
        }
        if let Some(missing) = self.missing.filter(|_| self.out.dropped == 0) {
            return Err(missing);
        }
        // Without these, a new list with an old number can look like the old one.
        let lacks = [Kind::Reads, Kind::WriteBacks]
            .into_iter()
            .find(|kind| !self.out.has[*kind as usize]);
        if let ([Some(line), _], Some(kind)) = (self.perhaps_again, lacks) {
            self.out.notes.push(format!(
                "line {line} submits a list again, or it is a new one with the same number; \
                 `contains` lacks {}, so nobody can tell, and nothing is certain",
                kind.name()
            ));
            self.out.has[Kind::Submissions as usize] = false;
        } else if let [_, Some(line)] = self.perhaps_again {
            self.out.notes.push(format!(
                "line {line} submits a list again, and its uploads or writes run once more; if it \
                 is a new list with the same number, a `discarded` is missing before it"
            ));
        }
        let (count, first, second) = self.contradictions;
        if count > 0 && self.out.has(Kind::Writes) && self.out.has(Kind::WriteBacks) {
            self.out.notes.push(format!(
                "{count} times a hash differs from the one before, although no write lies in \
                 between, first in line {second} after line {first}; nothing is certain about what \
                 these ranges held"
            ));
        }
        if self.out.unknown_write {
            // Nobody knows where it wrote.
            self.out.has[Kind::GpuWrites as usize] = false;
        }
        Ok(self.out)
    }
}

/// Reads the first line.
fn head(text: &[u8], file: &str) -> Result<Reader, String> {
    let head: Head = serde_json::from_slice(text).map_err(|e| broken(&e))?;
    match head.ugv_contents {
        Some(1) => {}
        Some(version) => return Err(format!("version {version} is not known, only 1")),
        None => {
            return Err(
                "the file has to begin with a line that has `\"ugv_contents\":1`; \
                        docs/CONTENTS.md describes the format"
                    .to_owned(),
            );
        }
    }
    let names = || Kind::ALL.map(|(_, name)| name).join(", ");
    let Some(contains) = head.contains else {
        return Err(format!(
            "`contains` is missing: a list of what is recorded completely, of {}",
            names()
        ));
    };
    let mut has = [false; 9];
    for name in contains {
        let kind = Kind::ALL.iter().find(|(_, known)| *known == name);
        let Some((kind, _)) = kind else {
            return Err(format!(
                "`{}` in `contains` is not known, only {}",
                one_line(name),
                names()
            ));
        };
        has[*kind as usize] = true;
    }
    let short = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let short = short.strip_suffix(".jsonl").unwrap_or(short);
    let name = head.name.map_or_else(|| short.to_owned(), one_line);
    Ok(Reader::new(name, has, head.moment.unwrap_or_default()))
}

fn broken(e: &serde_json::Error) -> String {
    e.to_string().replace(" at line 1 column", " at column")
}

impl Recording {
    /// Reads a recording. `file` is its name.
    ///
    /// # Errors
    ///
    /// Says what is wrong with the file, with the number of the line.
    pub fn read(file: &str, mut input: impl BufRead) -> Result<Self, String> {
        let mut reader: Option<Reader> = None;
        let mut text = Vec::new();
        let mut number: u32 = 0;
        // A last line that is not whole. If another one follows, it is an error.
        let mut cut: Option<(u32, String)> = None;
        loop {
            text.clear();
            let read = input.read_until(b'\n', &mut text);
            if read.map_err(|e| e.to_string())? == 0 {
                break;
            }
            number = number.checked_add(1).ok_or("the file has too many lines")?;
            let mut line = text.as_slice();
            if number == 1 {
                line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            }
            let line = line.trim_ascii();
            if line.is_empty() {
                continue;
            }
            if let Some((number, what)) = cut {
                return Err(format!("line {number}: {what}"));
            }
            let error = |what: String| format!("line {number}: {what}");
            let Some(reader) = &mut reader else {
                reader = Some(head(line, file).map_err(error)?);
                continue;
            };
            reader.line = number;
            match serde_json::from_slice(line) {
                Ok(line) => reader.line(line).map_err(error)?,
                Err(e) if e.classify() == Category::Eof => cut = Some((number, broken(&e))),
                // The cut can be in the middle of a letter.
                Err(e) if std::str::from_utf8(line).is_err_and(|e| e.error_len().is_none()) => {
                    cut = Some((number, broken(&e)));
                }
                Err(e) => return Err(error(broken(&e))),
            }
        }
        let mut reader = reader.ok_or("the file is empty")?;
        if let Some((number, _)) = cut {
            let note = format!("the last line, {number}, is cut off and was ignored");
            reader.out.notes.push(note);
        }
        reader.finish()
    }
}
