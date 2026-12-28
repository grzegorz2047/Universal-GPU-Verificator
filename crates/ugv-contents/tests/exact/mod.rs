//! An exact judge for small recordings. It goes through all runs that fit to the file: every order
//! that the queues allow, and all that a possible write, an unknown part, a loose level or a missing
//! `written-back` can have done. What is certain is only what holds in all of them.
//!
//! It reads the file itself and shares no code with the checker.
//!
//! A range is cut into cells. The content of a cell is a symbol, one for each write, and not a
//! number: the hashes are equations between symbols. So it covers all contents that there can be.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

/// More cells or more states than this are not judged.
const CELLS: usize = 12;
const STATES: usize = 150_000;

/// What a cell holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Byte {
    Zero,
    /// What was in the memory before the recording.
    Before(u8),
    /// A new level, in which nobody has put anything yet.
    Unsent(u8, u8),
    Write {
        line: u32,
        cell: u8,
        possible: bool,
    },
    /// Work of the application on the GPU: which run, and the cell.
    Drawn(u8, u8, u8),
    /// A write that is not in the file.
    Hidden(u8, u8),
    /// Anything: an older texture, or a buffer that nobody filled.
    Strange(u32, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Cell {
    byte: Byte,
    /// The line of the processor's write that brought it.
    since: u32,
}

fn cell(byte: Byte) -> Cell {
    Cell { byte, since: 0 }
}

/// Which read is meant: the line, the line of the `submitted`, the texture and the level.
pub type Key = (u32, u32, u64, u32);

/// What can be, over all runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Judged {
    /// In some run, the level did not hold what it should have held.
    pub not_right: bool,
    /// In some run, it did, or it held something newer.
    pub not_wrong: bool,
}

/// Why a recording is not judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unjudged {
    /// It lacks a kind of record without which nothing is certain.
    Incomplete,
    TooLarge,
    /// No run fits to it.
    NoRun,
}

#[derive(Clone, Debug)]
enum From {
    Memory(usize),
    Stage(usize),
    WhenRun,
    Zeros,
    Nothing,
    /// A level, the first cell in it, and whether the copy converts.
    Level(usize, usize, bool),
    /// New bytes.
    Draw,
}

#[derive(Clone, Debug)]
enum Act {
    /// The first one of each submission. It has to wait for other queues.
    Begin,
    Read(u64, u32),
    Fill(From),
    Gpu(From),
    ReadBack(usize),
    Job {
        zeros: bool,
        possible: bool,
    },
}

#[derive(Clone, Debug)]
struct Op {
    line: u32,
    act: Act,
    level: usize,
    /// Its cells, counted over all addresses.
    cells: (usize, usize),
    some: bool,
}

struct Run {
    op: usize,
    unit: usize,
    /// The line that counts for the application's memory.
    line: u32,
}

struct Unit {
    queue: usize,
    line: u32,
    submission: u64,
    /// Its runs on its queue.
    end: usize,
    /// Queues, and how many of their runs have to come first.
    waits: Vec<(usize, usize)>,
    /// Something ran before it that is not in the file.
    strange: bool,
}

struct Level {
    texture: u64,
    number: u32,
    cells: (usize, usize),
    loose: bool,
    older: bool,
}

/// What the processor does in a line.
enum Event {
    Write {
        cells: (usize, usize),
        zeros: bool,
        possible: bool,
    },
    /// Copies the memory now, for later.
    Capture(usize, (usize, usize)),
    Hash(usize),
    /// Which copy of a level it writes.
    Back(Option<usize>),
    /// So many runs of a queue have to be over.
    Fence(usize, usize),
}

struct HashOf {
    text: Option<String>,
    zeros: Option<bool>,
    cells: (usize, usize),
    bytes: u64,
}

struct Film {
    cells: usize,
    levels: Vec<Level>,
    ops: Vec<Op>,
    units: Vec<Unit>,
    /// The runs of each queue.
    queues: Vec<Vec<Run>>,
    events: Vec<(u32, Event)>,
    hashes: Vec<HashOf>,
    captures: usize,
    backs: Vec<usize>,
    has_backs: bool,
    lines: u32,
    /// Where hashes contradict each other, so that a write is missing.
    broken: BTreeSet<(usize, usize)>,
}

fn number(line: &Value, key: &str) -> Option<u64> {
    line.get(key)?.as_u64()
}

fn is(line: &Value, key: &str) -> bool {
    line.get(key).and_then(Value::as_bool) == Some(true)
}

fn pair(value: &Value) -> Option<(u64, u64)> {
    Some((value.get(0)?.as_u64()?, value.get(1)?.as_u64()?))
}

/// All places where a range can begin or end, also after a copy or by an equal hash.
fn cuts(lines: &[Value]) -> Vec<u64> {
    let mut all = BTreeSet::new();
    let mut pairs: Vec<(u64, u64, u64)> = Vec::new();
    let mut textures: HashMap<u64, Vec<(u64, u64)>> = HashMap::new();
    let mut hashes: HashMap<u64, u64> = HashMap::new();
    let mut is_split = false;
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for line in lines {
        is_split |= is(line, "possible") && line["type"] == "written";
        is_split |= line.get("part").is_some_and(|part| part == "some");
        is_split |= line.get("loose").is_some();
        if let (Some(start), Some(bytes)) = (number(line, "start"), number(line, "bytes")) {
            ranges.push((start, start + bytes));
            if line["type"] == "hash" {
                let first = *hashes.entry(bytes).or_insert(start);
                pairs.push((first, start, bytes));
            }
        }
        if line["type"] == "texture" {
            let levels = line["levels"].as_array().into_iter().flatten();
            let levels: Vec<(u64, u64)> = levels.filter_map(pair).collect();
            ranges.extend(levels.iter().map(|(from, bytes)| (*from, from + bytes)));
            textures.insert(number(line, "id").unwrap_or(0), levels);
            continue;
        }
        let place = |texture: u64, level: u64, part: Option<&Value>| {
            let (from, bytes) = *textures.get(&texture)?.get(usize::try_from(level).ok()?)?;
            Some(match part.and_then(pair) {
                Some((start, bytes)) => (from + start, bytes),
                None => (from, bytes),
            })
        };
        let Some((texture, (first, last))) =
            number(line, "texture").zip(line.get("levels").and_then(pair))
        else {
            continue;
        };
        for level in first..=last {
            let Some((to, bytes)) = place(texture, level, line.get("part")) else {
                continue;
            };
            ranges.push((to, to + bytes));
            let source = line.get("from").filter(|from| from.is_object());
            let source = source.and_then(|source| {
                let level = number(source, "level")? + level - first;
                place(number(source, "texture")?, level, source.get("part"))
            });
            if let Some((from, size)) = source {
                ranges.push((from, from + size));
                pairs.push((from, to, size.min(bytes)));
            }
        }
    }
    for (from, to) in ranges {
        all.extend([from, to]);
    }
    if is_split {
        let now: Vec<u64> = all.iter().copied().collect();
        all.extend(now.windows(2).map(|two| two[0] + (two[1] - two[0]) / 2));
    }
    loop {
        let before = all.len();
        for (a, b, bytes) in &pairs {
            for (a, b) in [(a, b), (b, a)] {
                let inside: Vec<u64> = all.range(*a..=a + bytes).copied().collect();
                all.extend(inside.into_iter().map(|at| at - a + b));
            }
        }
        if all.len() == before || all.len() > CELLS + 1 {
            return all.into_iter().collect();
        }
    }
}

/// What a list holds until it is submitted or thrown away.
#[derive(Default)]
struct List {
    ops: Vec<usize>,
    submitted: bool,
}

impl Film {
    #[allow(clippy::too_many_lines)] // One arm for each type of record.
    fn new(lines: &[Value]) -> Result<Self, Unjudged> {
        let head = &lines[0];
        let has = |kind: &str| {
            let contains = head["contains"].as_array();
            contains.is_some_and(|all| all.iter().any(|name| name == kind))
        };
        let needed = ["textures", "writes", "fills", "gpu-writes", "submissions"];
        let end = lines.last().filter(|line| line["type"] == "end");
        let is_whole = end.is_none_or(|end| {
            number(end, "dropped").unwrap_or(0) == 0
                && number(end, "records") == Some(lines.len() as u64 - 2)
        });
        if !is_whole || needed.iter().any(|kind| !has(kind)) {
            return Err(Unjudged::Incomplete);
        }
        let cuts = cuts(&lines[1..]);
        if cuts.len() > CELLS + 1 {
            return Err(Unjudged::TooLarge);
        }
        let at = |address: u64| cuts.binary_search(&address).expect("a cut");
        let range = |start: u64, bytes: u64| (at(start), at(start + bytes));
        let mut film = Self {
            cells: cuts.len().saturating_sub(1),
            levels: Vec::new(),
            ops: Vec::new(),
            units: Vec::new(),
            queues: Vec::new(),
            events: Vec::new(),
            hashes: Vec::new(),
            captures: 0,
            backs: Vec::new(),
            has_backs: has("write-backs"),
            lines: u32::try_from(lines.len()).unwrap(),
            broken: BTreeSet::new(),
        };
        let mut queues: Vec<u64> = Vec::new();
        let mut queue_of = |film: &mut Self, name: u64| {
            queues
                .iter()
                .position(|all| *all == name)
                .unwrap_or_else(|| {
                    queues.push(name);
                    film.queues.push(Vec::new());
                    queues.len() - 1
                })
        };
        let mut textures: HashMap<u64, usize> = HashMap::new();
        let mut lists: HashMap<(usize, Option<u64>), List> = HashMap::new();
        let mut stages: HashMap<u64, usize> = HashMap::new();
        let mut read_backs: HashMap<u64, usize> = HashMap::new();
        let mut waits: Vec<(usize, usize, u64)> = Vec::new();
        let mut waiting: HashMap<usize, Vec<(usize, u64)>> = HashMap::new();
        let mut fences: Vec<(u32, usize, u64)> = Vec::new();
        let late = head["moment"] == "submitted";
        let mut lacks_a_list = false;
        for (i, line) in (2..).zip(&lines[1..]) {
            let kind = line["type"].as_str().unwrap_or("");
            let bytes = || {
                let bytes = number(line, "bytes").unwrap();
                range(number(line, "start").unwrap(), bytes)
            };
            let key = |queue: usize| (queue, number(line, "list"));
            // The levels that a record names: which one, its cells, and whether the part is known.
            let places = |film: &Self, value: &Value, count: u64| {
                let first = value.get("levels").and_then(pair).map(|(first, _)| first);
                let first = first.or(number(value, "level")).unwrap();
                let texture = textures[&number(value, "texture").unwrap()];
                let part = value.get("part").and_then(pair);
                let some = value.get("part").is_some_and(|part| part == "some");
                let one = |i: u64| {
                    let level = texture + usize::try_from(first + i).unwrap();
                    let (from, to) = film.levels[level].cells;
                    let cells = part.map_or((from, to), |(start, bytes)| {
                        range(cuts[from] + start, bytes)
                    });
                    (level, cells, some)
                };
                (0..count).map(one).collect::<Vec<_>>()
            };
            let count = line.get("levels").and_then(pair);
            let count = count.map_or(1, |(first, last)| last.saturating_sub(first) + 1);
            let mut work: Vec<Op> = Vec::new();
            let mut add = |act: Act, (level, cells, some): (usize, (usize, usize), bool)| {
                work.push(Op {
                    line: i,
                    act,
                    level,
                    cells,
                    some,
                });
            };
            let from_level = |film: &Self, i: u64| {
                let from = &line["from"];
                let count = i + 1;
                let (level, cells, _) = places(film, from, count)[usize::try_from(i).unwrap()];
                let start = cells.0 - film.levels[level].cells.0;
                (
                    level,
                    cells,
                    From::Level(level, start, is(line, "converts")),
                )
            };
            match kind {
                "texture" => {
                    let id = number(line, "id").unwrap();
                    textures.insert(id, film.levels.len());
                    let loose = line.get("loose");
                    for (n, level) in (0..).zip(line["levels"].as_array().unwrap()) {
                        let (start, bytes) = pair(level).unwrap();
                        let is_loose = loose.is_some_and(|loose| match pair(loose) {
                            Some((first, last)) => (first..=last).contains(&u64::from(n)),
                            None => loose == true,
                        });
                        film.levels.push(Level {
                            texture: id,
                            number: n,
                            cells: range(start, bytes),
                            loose: is_loose,
                            older: is(line, "older"),
                        });
                    }
                }
                "written" if line.get("queue").is_none() => {
                    let event = Event::Write {
                        cells: bytes(),
                        zeros: is(line, "zeros"),
                        possible: is(line, "possible"),
                    };
                    film.events.push((i, event));
                }
                "written" => {
                    let act = Act::Job {
                        zeros: is(line, "zeros"),
                        possible: is(line, "possible"),
                    };
                    add(act, (usize::MAX, bytes(), false));
                }
                "hash" => {
                    film.events.push((i, Event::Hash(film.hashes.len())));
                    film.hashes.push(HashOf {
                        text: line["hash"].as_str().map(str::to_owned),
                        zeros: line.get("zeros").and_then(Value::as_bool),
                        cells: bytes(),
                        bytes: number(line, "bytes").unwrap(),
                    });
                }
                "staged" => {
                    stages.insert(number(line, "stage").unwrap(), film.captures);
                    film.events
                        .push((i, Event::Capture(film.captures, bytes())));
                    film.captures += 1;
                }
                "filled" | "gpu-written" => {
                    for (n, place) in (0..).zip(places(&film, line, count)) {
                        let from = &line["from"];
                        let from = match from.as_str() {
                            Some("memory") => {
                                let capture = film.captures;
                                film.captures += 1;
                                film.events.push((i, Event::Capture(capture, place.1)));
                                From::Memory(capture)
                            }
                            Some("memory-when-run") => From::WhenRun,
                            Some("zeros") => From::Zeros,
                            Some("nothing") => From::Nothing,
                            _ => match number(from, "stage") {
                                Some(stage) => From::Stage(stages[&stage]),
                                None if from.is_null() => From::Draw,
                                None => {
                                    let (source, cells, from) = from_level(&film, n);
                                    let sizes = [cells, place.1].map(|(from, to)| to - from);
                                    if sizes[0] != sizes[1] && !is(line, "converts") {
                                        return Err(Unjudged::TooLarge);
                                    }
                                    if kind == "gpu-written" {
                                        let level = &film.levels[source];
                                        let act = Act::Read(level.texture, level.number);
                                        add(act, (source, cells, false));
                                    }
                                    from
                                }
                            },
                        };
                        let act = match kind {
                            "filled" => Act::Fill(from),
                            _ => Act::Gpu(from),
                        };
                        add(act, place);
                    }
                }
                "read" => {
                    for place in places(&film, line, count) {
                        let level = &film.levels[place.0];
                        add(Act::Read(level.texture, level.number), place);
                    }
                }
                "read-back" => {
                    let back = film.backs.len();
                    let place = places(&film, line, 1)[0];
                    film.backs.push(place.0);
                    read_backs.insert(number(line, "stage").unwrap(), back);
                    add(Act::ReadBack(back), place);
                }
                "written-back" => {
                    let back = read_backs.get(&number(line, "stage").unwrap()).copied();
                    film.events.push((i, Event::Back(back)));
                }
                "submitted" => {
                    let queue = queue_of(&mut film, number(line, "queue").unwrap());
                    let list = lists.entry(key(queue)).or_default();
                    let again = std::mem::replace(&mut list.submitted, true);
                    lacks_a_list |= again && !list.ops.is_empty();
                    let ops = list.ops.clone();
                    if line.get("list").is_none() {
                        *list = List::default();
                    }
                    let unit = film.units.len();
                    let submission = number(line, "submission").unwrap();
                    for (awaited, submission) in waiting.remove(&queue).unwrap_or_default() {
                        waits.push((unit, awaited, submission));
                    }
                    film.ops.push(Op {
                        line: i,
                        act: Act::Begin,
                        level: usize::MAX,
                        cells: (0, 0),
                        some: false,
                    });
                    let begin = film.ops.len() - 1;
                    for op in std::iter::once(begin).chain(ops) {
                        let asks = matches!(
                            film.ops[op].act,
                            Act::Read(..) | Act::Gpu(_) | Act::Job { .. }
                        );
                        let line = if asks && (again || late) {
                            i
                        } else {
                            film.ops[op].line
                        };
                        film.queues[queue].push(Run { op, unit, line });
                    }
                    let end = film.queues[queue].len();
                    film.units.push(Unit {
                        queue,
                        line: i,
                        submission,
                        end,
                        waits: Vec::new(),
                        strange: false,
                    });
                }
                "discarded" => {
                    let queue = queue_of(&mut film, number(line, "queue").unwrap());
                    lists.remove(&key(queue));
                }
                "fence-completed" => {
                    let queue = queue_of(&mut film, number(line, "queue").unwrap());
                    fences.push((i, queue, number(line, "submission").unwrap()));
                }
                "queue-waits" => {
                    let queue = queue_of(&mut film, number(line, "queue").unwrap());
                    let awaited = queue_of(&mut film, number(line, "for").unwrap());
                    let submission = number(line, "submission").unwrap();
                    waiting
                        .entry(queue)
                        .or_default()
                        .push((awaited, submission));
                }
                // The others change nothing.
                _ => {}
            }
            if !work.is_empty() {
                let queue = queue_of(&mut film, number(line, "queue").unwrap());
                let list = lists.entry(key(queue)).or_default();
                if list.submitted {
                    *list = List::default();
                }
                for op in work {
                    list.ops.push(film.ops.len());
                    film.ops.push(op);
                }
            }
        }
        if lacks_a_list && !(has("reads") && has("write-backs")) {
            // It could be a new list with the same number.
            return Err(Unjudged::Incomplete);
        }
        film.order(&waits, &fences, end.is_some() && has("fences"));
        film.events.sort_by_key(|(line, _)| *line);
        Ok(film)
    }

    /// Which units wait for which, and what each fence shows.
    fn order(&mut self, waits: &[(usize, usize, u64)], fences: &[(u32, usize, u64)], whole: bool) {
        let of = |queue: usize, submission: u64| {
            let units = self.units.iter().enumerate();
            let same = units.filter(|(_, u)| (u.queue, u.submission) == (queue, submission));
            same.map(|(i, _)| i).collect::<Vec<usize>>()
        };
        let mut found = Vec::new();
        for (unit, queue, submission) in waits {
            let last = of(*queue, *submission).last().copied();
            found.push((*unit, last.map(|last| (*queue, self.units[last].end))));
        }
        // What was over in which line.
        let mut over: Vec<(u32, usize)> = Vec::new();
        for (n, (line, queue, submission)) in fences.iter().enumerate() {
            let group = of(*queue, *submission);
            if group.is_empty() {
                // It was submitted before the recording began.
                continue;
            }
            let there = group
                .iter()
                .filter(|i| self.units[**i].line < *line)
                .count();
            let same = |fence: &&(u32, usize, u64)| (fence.1, fence.2) == (*queue, *submission);
            let is_alone = fences.iter().filter(same).count() == 1;
            let last = group[group.len() - 1];
            let has_a_later_one = fences.iter().any(|fence| {
                fence.1 == *queue && of(fence.1, fence.2).last().is_some_and(|i| *i > last)
            });
            let count = if is_alone && whole && has_a_later_one {
                there
            } else {
                (fences[..n].iter().filter(same).count() + 1).min(there)
            };
            over.push((*line, group[count - 1]));
        }
        for (line, unit) in &over {
            let unit = &self.units[*unit];
            self.events
                .push((*line, Event::Fence(unit.queue, unit.end)));
        }
        for (unit, awaited) in found {
            match awaited {
                Some(awaited) => self.units[unit].waits.push(awaited),
                None => self.units[unit].strange = true,
            }
        }
        // What runs after something unknown can have seen what that did.
        for _ in 0..self.units.len() {
            for i in 0..self.units.len() {
                let unit = &self.units[i];
                let mut others = self.units.iter().enumerate();
                let is_before = |(j, other): (usize, &Unit)| {
                    let is_earlier = other.queue == unit.queue && j < i;
                    let is_awaited = unit.waits.contains(&(other.queue, other.end));
                    let is_over = over.iter().any(|(line, o)| *o == j && *line < unit.line);
                    other.strange && (is_earlier || is_awaited || is_over)
                };
                if others.any(is_before) {
                    self.units[i].strange = true;
                }
            }
        }
    }
}

/// Subsets of so many cells: all, if there are not too many, or all that lie together.
fn subsets((from, to): (usize, usize)) -> Vec<Vec<usize>> {
    if to - from <= 4 {
        let all = 0..1_usize << (to - from);
        let way = |bits: usize| {
            (from..to)
                .filter(|at| bits >> (at - from) & 1 == 1)
                .collect()
        };
        return all.map(way).collect();
    }
    let mut found = vec![Vec::new()];
    for a in from..to {
        found.extend((a + 1..=to).map(|b| (a..b).collect()));
    }
    found.push((from..to).step_by(2).collect());
    found.push((from + 1..to).step_by(2).collect());
    found
}

/// What a read got and what it should have got in one cell, whether that was something newer,
/// and whether the application perhaps wrote there.
type Seen = (Byte, Option<Byte>, bool, bool);

/// A moment in a run, and all that happened before.
#[derive(Clone, PartialEq, Eq, Hash)]
struct World {
    /// The next thing that the processor does.
    at: usize,
    /// The next run of each queue.
    next: Vec<usize>,
    memory: Vec<Cell>,
    levels: Vec<Vec<Cell>>,
    /// The cells that are really used by a level.
    real: Rc<Vec<Vec<usize>>>,
    captures: Vec<Option<Rc<Vec<Cell>>>>,
    backs: Vec<Option<Rc<Vec<Cell>>>>,
    /// The application's own writes: the line, the cell and the bytes.
    cpu: Vec<(u32, usize, Byte)>,
    gpu: Vec<(u32, usize, Byte)>,
    /// Where a write was possible.
    perhaps: BTreeSet<usize>,
    /// What levels held after the application's work, if a write-back can be missing.
    past: Vec<(usize, Rc<Vec<Cell>>)>,
    /// So many writes, and so many write-backs, can still come that are not in the file.
    hidden: u8,
    unseen: u8,
    hashes: Vec<Rc<Vec<Cell>>>,
    reads: Vec<(usize, usize, Rc<Vec<Seen>>)>,
}

/// What is left of a run at its end.
type Ended = (Vec<Rc<Vec<Cell>>>, Vec<(usize, usize, Rc<Vec<Seen>>)>);

impl World {
    fn new(film: &Film, real: Vec<Vec<usize>>, hidden: u8) -> Self {
        // A texture from before the recording can have been drawn to, and read back.
        let older = film
            .levels
            .iter()
            .enumerate()
            .filter(|(_, level)| level.older);
        let strange = |i: usize, level: &Level| -> Vec<Cell> {
            let all = level.cells.0..level.cells.1;
            all.map(|at| cell(Byte::Strange(i as u32, at as u8)))
                .collect()
        };
        let past = match film.has_backs {
            true => Vec::new(),
            false => older
                .map(|(i, level)| (i, Rc::new(strange(i, level))))
                .collect(),
        };
        let before = (0..film.cells).map(|at| cell(Byte::Before(at as u8)));
        let levels = film.levels.iter().enumerate().map(|(i, level)| {
            let (from, to) = level.cells;
            let new = |at: usize| match level.older {
                true => cell(Byte::Strange(i as u32, at as u8)),
                false => cell(Byte::Unsent(i as u8, at as u8)),
            };
            (from..to).map(new).collect()
        });
        Self {
            at: 0,
            next: vec![0; film.queues.len()],
            memory: before.collect(),
            levels: levels.collect(),
            real: Rc::new(real),
            captures: vec![None; film.captures],
            backs: vec![None; film.backs.len()],
            cpu: Vec::new(),
            gpu: Vec::new(),
            perhaps: BTreeSet::new(),
            past,
            hidden,
            unseen: u8::from(!film.has_backs),
            hashes: Vec::new(),
            reads: Vec::new(),
        }
    }

    /// What the application's own work left in a cell, as seen by work in this line. Nothing, if
    /// the lines and the queues disagree.
    fn should(&self, at: usize, line: u32) -> Option<Byte> {
        let cpu = self.cpu.iter().rev();
        let cpu = cpu.copied().find(|(l, c, _)| *c == at && *l < line);
        let (written, _, byte) = cpu.unwrap_or((0, at, Byte::Before(at as u8)));
        let mut gpu = self.gpu.iter().rev().filter(|(_, c, _)| *c == at);
        let Some(last) = gpu.next() else {
            return Some(byte);
        };
        if last.0 >= written {
            return Some(last.2);
        }
        gpu.all(|(l, _, _)| *l < written).then_some(byte)
    }

    fn store(&mut self, at: usize, byte: Byte, line: u32) {
        self.memory[at] = Cell { byte, since: line };
        self.cpu.push((line, at, byte));
    }

    /// All that can happen next.
    fn steps(&self, film: &Film) -> Vec<Self> {
        let mut found = Vec::new();
        let line = film
            .events
            .get(self.at)
            .map_or(film.lines, |(line, _)| *line);
        for queue in 0..film.queues.len() {
            let Some(run) = film.queues[queue].get(self.next[queue]) else {
                continue;
            };
            let unit = &film.units[run.unit];
            // If all that the processor did is over, everything was submitted.
            let is_there = unit.line < line || self.at == film.events.len();
            let mut waits = unit.waits.iter();
            if !is_there || !waits.all(|(queue, end)| self.next[*queue] >= *end) {
                continue;
            }
            let mut now = self.clone();
            now.next[queue] += 1;
            let op = &film.ops[run.op];
            let all = now.run(film, op, (queue, self.next[queue]), run.line, line);
            // With one queue, the processor does not notice when this happens.
            let is_quiet = match &op.act {
                Act::ReadBack(_) | Act::Job { .. } => false,
                Act::Fill(From::WhenRun) => false,
                Act::Gpu(_) => film.has_backs,
                _ => true,
            };
            if is_quiet && film.queues.len() == 1 {
                return all;
            }
            found.extend(all);
        }
        if let Some((line, event)) = film.events.get(self.at) {
            self.hide(film, *line, &mut found);
            self.event(*line, event, film, &mut found);
        }
        found
    }

    /// What can happen without a record.
    fn hide(&self, film: &Film, line: u32, found: &mut Vec<Self>) {
        if self.hidden > 0 {
            let ways: BTreeSet<_> = film.broken.iter().copied().flat_map(subsets).collect();
            for cells in ways.into_iter().filter(|cells| !cells.is_empty()) {
                // Work can be recorded between the last thing that happened and this one.
                let last = self.at.checked_sub(1).map_or(1, |last| film.events[last].0);
                for line in BTreeSet::from([last, line - 1]) {
                    let mut now = self.clone();
                    now.hidden -= 1;
                    for at in &cells {
                        now.store(*at, Byte::Hidden(self.hidden, *at as u8), line);
                    }
                    found.push(now);
                }
            }
        }
        if self.unseen > 0 {
            for (level, held) in &self.past {
                let mut now = self.clone();
                now.unseen -= 1;
                now.write_back(film, *level, held);
                found.push(now);
            }
        }
    }

    fn write_back(&mut self, film: &Film, level: usize, held: &[Cell]) {
        let first = film.levels[level].cells.0;
        let real = Rc::clone(&self.real);
        for at in &real[level] {
            self.memory[*at] = held[at - first];
        }
    }

    fn event(&self, line: u32, event: &Event, film: &Film, found: &mut Vec<Self>) {
        let mut now = self.clone();
        now.at += 1;
        match event {
            Event::Write {
                cells,
                zeros,
                possible,
            } => {
                let ways = if *possible {
                    subsets(*cells)
                } else {
                    vec![(cells.0..cells.1).collect()]
                };
                if *possible {
                    now.perhaps.extend(cells.0..cells.1);
                }
                for way in ways {
                    let mut now = now.clone();
                    for at in way {
                        let byte = if *zeros {
                            Byte::Zero
                        } else {
                            let cell = at as u8;
                            let possible = *possible;
                            Byte::Write {
                                line,
                                cell,
                                possible,
                            }
                        };
                        now.store(at, byte, line);
                    }
                    found.push(now);
                }
                return;
            }
            Event::Capture(capture, (from, to)) => {
                now.captures[*capture] = Some(Rc::new(self.memory[*from..*to].to_vec()));
            }
            Event::Hash(hash) => {
                let (from, to) = film.hashes[*hash].cells;
                now.hashes.push(Rc::new(self.memory[from..to].to_vec()));
            }
            Event::Back(back) => {
                if !film.has_backs {
                    // Another `read-back` with this number can be missing.
                    found.push(now.clone());
                }
                let Some(back) = back else {
                    found.push(now);
                    return;
                };
                let level = film.backs[*back];
                let (from, to) = film.levels[level].cells;
                let strange = |at: usize| cell(Byte::Strange(1000 + line, at as u8));
                if !film.has_backs {
                    let mut now = now.clone();
                    let other: Vec<Cell> = (from..to).map(strange).collect();
                    now.write_back(film, level, &other);
                    found.push(now);
                }
                let held = self.backs[*back].clone();
                let held = held.unwrap_or_else(|| Rc::new((from..to).map(strange).collect()));
                now.write_back(film, level, &held);
            }
            Event::Fence(queue, end) => {
                if self.next[*queue] < *end {
                    return;
                }
            }
        }
        found.push(now);
    }

    /// Does one piece of work.
    fn run(
        mut self,
        film: &Film,
        op: &Op,
        (queue, number): (usize, usize),
        line: u32,
        now: u32,
    ) -> Vec<Self> {
        let (from, to) = op.cells;
        let all: Vec<usize> = (from..to).collect();
        let first = film.levels.get(op.level).map_or(0, |level| level.cells.0);
        let loose = film.levels.get(op.level).is_some_and(|level| level.loose);
        let used = |ways: Vec<Vec<usize>>, real: &Vec<usize>| -> Vec<Vec<usize>> {
            let ways = ways.into_iter();
            ways.map(|way| way.into_iter().filter(|at| real.contains(at)).collect())
                .collect()
        };
        let ways = if op.some {
            subsets(op.cells)
        } else {
            vec![all]
        };
        let drawn = |at: usize| Byte::Drawn(queue as u8, number as u8, at as u8);
        match &op.act {
            Act::Begin => {}
            Act::Read(..) => {
                let is_strange = film.units[film.queues[queue][number].unit].strange;
                let mut found = Vec::new();
                for way in used(ways, &self.real[op.level]) {
                    if way.is_empty() {
                        // It read nothing.
                        found.push(self.clone());
                        continue;
                    }
                    let seen = way.iter().map(|at| {
                        let held = self.levels[op.level][at - first];
                        let should = self.should(*at, line).filter(|_| !is_strange);
                        // A copy moves the question to where the bytes belong.
                        let home = match should {
                            Some(Byte::Before(home)) => usize::from(home),
                            _ => *at,
                        };
                        let perhaps = [home, *at].iter().any(|at| self.perhaps.contains(at));
                        (held.byte, should, held.since > line, perhaps)
                    });
                    let mut now = self.clone();
                    now.reads.push((queue, number, Rc::new(seen.collect())));
                    found.push(now);
                }
                return found;
            }
            Act::ReadBack(back) => {
                self.backs[*back] = Some(Rc::new(self.levels[op.level].clone()));
            }
            Act::Job { zeros, possible } => {
                let ways = if *possible { subsets(op.cells) } else { ways };
                let one = |way: Vec<usize>| {
                    let mut world = self.clone();
                    if *possible {
                        world.perhaps.extend(from..to);
                    }
                    for at in way {
                        let byte = if *zeros { Byte::Zero } else { drawn(at) };
                        world.memory[at] = cell(byte);
                        // The moment counts between this and the processor.
                        world.gpu.push((now, at, byte));
                    }
                    world
                };
                return ways.into_iter().map(one).collect();
            }
            Act::Fill(source) | Act::Gpu(source) => {
                let is_gpu = matches!(op.act, Act::Gpu(_));
                if is_gpu && op.some {
                    self.perhaps.extend(from..to);
                }
                let ways = if is_gpu && loose {
                    used(ways, &self.real[op.level])
                } else {
                    ways
                };
                // What comes into each cell, and what should have come.
                let (held, should) = self.source(film, op, source, line, &drawn);
                let mut found = Vec::new();
                for way in ways {
                    let mut now = self.clone();

                    for at in way {
                        now.levels[op.level][at - first] = held[at - from];
                        if is_gpu {
                            // If nobody can tell what it should be, it can be anything.
                            let strange = Byte::Strange(2000 + op.line, at as u8);
                            let byte = should[at - from].unwrap_or(strange);
                            now.gpu.push((line, at, byte));
                        }
                    }
                    if is_gpu && !film.has_backs {
                        let held = Rc::new(now.levels[op.level].clone());
                        now.past.push((op.level, held));
                    }
                    found.push(now);
                }
                return found;
            }
        }
        vec![self]
    }

    fn source(
        &self,
        film: &Film,
        op: &Op,
        source: &From,
        line: u32,
        drawn: &dyn Fn(usize) -> Byte,
    ) -> (Vec<Cell>, Vec<Option<Byte>>) {
        let (from, to) = op.cells;
        let held: Vec<Cell> = match source {
            From::Memory(capture) => {
                let held = self.captures[*capture].as_ref();
                held.expect("a list is submitted after its records")
                    .to_vec()
            }
            From::Stage(capture) => {
                let staged = film.events.iter().find_map(|(_, event)| match event {
                    Event::Capture(other, cells) if other == capture => Some(*cells),
                    _ => None,
                });
                let (a, b) = staged.unwrap();
                let held = self.captures[*capture].as_ref().unwrap();
                let one = |at: usize| match (a..b).contains(&at) {
                    true => held[at - a],
                    false => cell(Byte::Unsent(op.level as u8, at as u8)),
                };
                (from..to).map(one).collect()
            }
            From::WhenRun => self.memory[from..to].to_vec(),
            From::Zeros => vec![cell(Byte::Zero); to - from],
            From::Nothing => (from..to)
                .map(|at| cell(Byte::Unsent(op.level as u8, at as u8)))
                .collect(),
            From::Draw => (from..to).map(|at| cell(drawn(at))).collect(),
            From::Level(level, start, converts) => {
                let first = film.levels[*level].cells.0 + start;
                let held = &self.levels[*level];
                if *converts {
                    let should: Option<Vec<Byte>> = (first..film.levels[*level].cells.1)
                        .map(|at| self.should(at, line))
                        .collect();
                    let real = &self.real[*level];
                    let is_real = |at: &usize| real.contains(at);
                    // What is not of the level is not converted.
                    let should: Option<Vec<Byte>> = should.map(|should| {
                        let all = (first..).zip(should);
                        all.filter(|(at, _)| is_real(at))
                            .map(|(_, byte)| byte)
                            .collect()
                    });
                    let held = (first..).zip(&held[*start..]);
                    let held = held.filter(|(at, _)| is_real(at));
                    let held: Vec<Byte> = held.map(|(_, cell)| cell.byte).collect();
                    let new = |bytes: &Vec<Byte>, at: usize| {
                        let mut hasher = DefaultHasher::new();
                        (op.line, bytes).hash(&mut hasher);
                        Byte::Strange(hasher.finish() as u32 | 1 << 31, at as u8)
                    };
                    let one = |at: usize| should.as_ref().map(|should| new(should, at));
                    return (
                        (from..to).map(|at| cell(new(&held, at))).collect(),
                        (from..to).map(one).collect(),
                    );
                }
                let held = held[*start..start + to - from].to_vec();
                let should = (0..to - from).map(|i| self.should(first + i, line));
                return (held, should.collect());
            }
        };
        let should = held.iter().map(|cell| Some(cell.byte)).collect();
        (held, should)
    }
}

/// The classes of the bytes in a hashed range, its size, and what the hash says.
type Kind<'a> = (Vec<usize>, (u64, Option<&'a String>));

/// Symbols that are known to be equal.
struct Classes {
    all: Vec<Byte>,
    of: Vec<usize>,
}

impl Classes {
    fn find(&mut self, byte: Byte) -> usize {
        let at = self.all.iter().position(|other| *other == byte);
        let at = at.unwrap_or_else(|| {
            self.all.push(byte);
            self.of.push(self.all.len() - 1);
            self.all.len() - 1
        });
        self.of[at]
    }

    fn join(&mut self, a: Byte, b: Byte) {
        let (a, b) = (self.find(a), self.find(b));
        for class in &mut self.of {
            if *class == a {
                *class = b;
            }
        }
    }

    /// Whether two contents of one class cannot be the same, and makes those zeros that have to be.
    fn is_impossible(&mut self, is_free: &dyn Fn(Byte) -> bool) -> bool {
        let mut zeros = Vec::new();
        for class in 0..self.all.len() {
            let all = self.all.iter().zip(&self.of);
            let all = all.filter(|(_, of)| **of == class).map(|(byte, _)| *byte);
            let all: Vec<Byte> = all.filter(|byte| !is_free(*byte)).collect();
            let is_firm = |byte: &Byte| {
                matches!(
                    byte,
                    Byte::Drawn(..)
                        | Byte::Write {
                            possible: false,
                            ..
                        }
                )
            };
            let place = |byte: &Byte| match byte {
                Byte::Write { cell, .. } | Byte::Drawn(_, _, cell) => Some(*cell),
                _ => None,
            };
            let firm = all.iter().filter(|byte| is_firm(byte)).count();
            let soft = all
                .iter()
                .filter(|byte| !is_firm(byte) && place(byte).is_some());
            let soft = soft.count();
            let has_zeros = all.contains(&Byte::Zero);
            // Other bytes than those that were in the same place before.
            let is_new = all.iter().any(|byte| match byte {
                Byte::Before(at) => all.iter().any(|other| place(other) == Some(*at)),
                _ => false,
            });
            if firm > 1 || firm == 1 && (soft > 0 || has_zeros || is_new) {
                return true;
            }
            // A write that is only possible can have written zeros, but nothing else that is there.
            if !has_zeros && (soft > 1 || is_new) {
                zeros.push(all[0]);
            }
        }
        for byte in &zeros {
            self.join(*byte, Byte::Zero);
        }
        !zeros.is_empty() && self.is_impossible(is_free)
    }
}

/// Finds out which symbols are equal in a run in which these are, too. Nothing, if there is no such
/// run.
fn solve(
    film: &Film,
    hashes: &[Rc<Vec<Cell>>],
    more: &[(Byte, Byte)],
    is_free: &dyn Fn(Byte) -> bool,
) -> Option<Classes> {
    let mut classes = Classes {
        all: vec![Byte::Zero],
        of: vec![0],
    };
    let bytes = |cells: &Rc<Vec<Cell>>| cells.iter().map(|cell| cell.byte).collect();
    let all: Vec<(&HashOf, Vec<Byte>)> = film.hashes.iter().zip(hashes.iter().map(bytes)).collect();
    let mut first: HashMap<(u64, &String), &Vec<Byte>> = HashMap::new();
    for (hash, bytes) in &all {
        if hash.zeros == Some(true) {
            bytes
                .iter()
                .for_each(|byte| classes.join(*byte, Byte::Zero));
        }
        // Ranges of the same size are cut in the same places.
        if let Some(text) = &hash.text {
            let same = first.entry((hash.bytes, text)).or_insert(bytes);
            same.iter()
                .zip(bytes.iter())
                .for_each(|(a, b)| classes.join(*a, *b));
        }
    }
    more.iter().for_each(|(a, b)| classes.join(*a, *b));
    if classes.is_impossible(is_free) {
        return None;
    }
    let zero = classes.find(Byte::Zero);
    let mut kinds: Vec<Kind> = Vec::new();
    for (hash, bytes) in &all {
        let kind: Vec<usize> = bytes.iter().map(|byte| classes.find(*byte)).collect();
        if hash.zeros == Some(false) && kind.iter().all(|class| *class == zero) {
            return None;
        }
        kinds.push((kind, (hash.bytes, hash.text.as_ref())));
    }
    for (i, (kind, text)) in kinds.iter().enumerate() {
        let mut others = kinds[..i].iter();
        let is_other = |(other, name): &Kind| {
            let both = text.1.is_some() && name.1.is_some() && name.0 == text.0;
            both && name.1 != text.1 && other == kind
        };
        if others.any(is_other) {
            return None;
        }
    }
    Some(classes)
}

/// All ways to choose the cells of the loose levels.
fn choices(film: &Film) -> Vec<Vec<Vec<usize>>> {
    let mut all = vec![Vec::new()];
    for level in &film.levels {
        let ways = if level.loose {
            let mut ways = subsets(level.cells);
            ways.retain(|way| !way.is_empty());
            ways
        } else {
            vec![(level.cells.0..level.cells.1).collect()]
        };
        all = all
            .iter()
            .flat_map(|before| {
                ways.iter().map(|way| {
                    let mut now = before.clone();
                    now.push(way.clone());
                    now
                })
            })
            .collect();
    }
    all
}

/// So many ways to choose the loose levels are too many.
const CHOICES: usize = 1000;

fn runs(film: &Film, hidden: u8) -> Result<HashSet<Ended>, Unjudged> {
    let mut seen: HashSet<World> = HashSet::new();
    let mut ended = HashSet::new();
    let loose = film.levels.iter().filter(|level| level.loose);
    let count = loose
        .map(|level| subsets(level.cells).len())
        .product::<usize>();
    if count > CHOICES {
        return Err(Unjudged::TooLarge);
    }
    let mut begin = choices(film);
    // What a copy from a loose level brings to another one belongs to both.
    for op in &film.ops {
        let (Act::Fill(From::Level(from, start, false))
        | Act::Gpu(From::Level(from, start, false))) = &op.act
        else {
            continue;
        };
        if film.levels[*from].loose {
            let first = film.levels[*from].cells.0 + start;
            begin.retain(|real| {
                let used = real[op.level].iter();
                let mut used = used.filter(|at| (op.cells.0..op.cells.1).contains(at));
                used.all(|at| real[*from].contains(&(at - op.cells.0 + first)))
            });
        }
    }
    let mut open: Vec<World> = begin
        .into_iter()
        .map(|real| World::new(film, real, hidden))
        .collect();
    while let Some(world) = open.pop() {
        if seen.len() > STATES {
            return Err(Unjudged::TooLarge);
        }
        let next = world.steps(film);
        if next.is_empty() && world.at == film.events.len() {
            ended.insert((world.hashes, world.reads));
            continue;
        }
        for world in next {
            if !seen.contains(&world) {
                seen.insert(world.clone());
                open.push(world);
            }
        }
    }
    Ok(ended)
}

/// The ranges where a hash differs from an earlier one although they hold the same in both moments,
/// in all runs, once for each such hash.
/// Contradictions that are harder to see show that no run fits, too, but nobody promises to notice
/// them.
fn contradictions(film: &Film, all: &HashSet<Ended>) -> Vec<(usize, usize)> {
    let Some((first, _)) = all.iter().next() else {
        return Vec::new();
    };
    // Nobody knows what was in a level by chance, not even that it was the same.
    let is_known = |cell: &Cell| !matches!(cell.byte, Byte::Unsent(..) | Byte::Strange(..));
    let is_certain = |i: usize| {
        first[i].iter().all(is_known) && all.iter().all(|(hashes, _)| hashes[i] == first[i])
    };
    let certain: Vec<usize> = (0..first.len()).filter(|i| is_certain(*i)).collect();
    let is_broken = |a: &usize| {
        let is_zeros = first[*a].iter().all(|cell| cell.byte == Byte::Zero);
        let one = &film.hashes[*a];
        let is_other = |b: &usize| {
            let other = &film.hashes[*b];
            let texts = one.text.as_ref().zip(other.text.as_ref());
            let zeros = one.zeros.zip(other.zeros);
            let differ = texts.is_some_and(|(a, b)| a != b) || zeros.is_some_and(|(a, b)| a != b);
            differ && one.cells == other.cells && first[*a] == first[*b]
        };
        is_zeros && one.zeros == Some(false) || {
            let mut earlier = certain.iter().filter(|b| *b < a);
            earlier.any(is_other)
        }
    };
    let broken = certain.iter().filter(|a| is_broken(a));
    broken.map(|a| film.hashes[*a].cells).collect()
}

/// Judges all reads of a recording. With `convention`, two writes bring different bytes as long as
/// no hash covers one of them, as the document says. Without it, only the hashes count.
pub fn judge(text: &str, convention: bool) -> Result<BTreeMap<Key, Judged>, Unjudged> {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    let lines: Vec<Value> = lines
        .map(|line| serde_json::from_str(line).expect("a line of JSON"))
        .collect();
    let mut film = Film::new(&lines)?;
    // So many writes are missing at most, if the hashes show it.
    let mut most = 0;
    for hidden in 0..=2 {
        if usize::from(hidden) > most {
            break;
        }
        let all = runs(&film, hidden)?;
        let hashed = all.iter().flat_map(|(hashes, _)| hashes);
        let hashed: HashSet<Byte> = hashed
            .flat_map(|cells| cells.iter().map(|cell| cell.byte))
            .collect();
        let is_free = |byte: Byte| match byte {
            Byte::Zero => false,
            Byte::Before(_) | Byte::Write { .. } | Byte::Drawn(..) => {
                !convention || hashed.contains(&byte)
            }
            _ => true,
        };
        let mut found: BTreeMap<Key, Judged> = BTreeMap::new();
        let mut fits = false;
        for (hashes, reads) in &all {
            let Some(mut classes) = solve(&film, hashes, &[], &is_free) else {
                continue;
            };
            fits = true;
            for (queue, number, seen) in reads {
                let run = &film.queues[*queue][*number];
                let op = &film.ops[run.op];
                let Act::Read(texture, level) = op.act else {
                    unreachable!("only reads are kept");
                };
                let key = (op.line, film.units[run.unit].line, texture, level);
                let judged = found.entry(key).or_default();
                let mut same = Vec::new();
                let mut is_sent = true;
                for (held, should, newer, perhaps) in seen.iter() {
                    let Some(should) = should else {
                        // It is right or wrong, as the others are.
                        judged.not_right = true;
                        continue;
                    };
                    if matches!(held, Byte::Unsent(..)) {
                        judged.not_right = true;
                        let is_hashed = |at: &u8| {
                            let at = usize::from(*at);
                            let mut hashes = film.hashes.iter();
                            hashes.any(|hash| (hash.cells.0..hash.cells.1).contains(&at))
                        };
                        // Nobody ever wrote there, so nobody knows what is missing.
                        let is_nothing = matches!(should, Byte::Before(at) if !is_hashed(at));
                        is_sent &= is_nothing && !perhaps;
                        continue;
                    }
                    if classes.find(*held) != classes.find(*should) {
                        judged.not_right = true;
                    }
                    if !newer {
                        same.push((*held, *should));
                    }
                }
                let can_be = is_sent && solve(&film, hashes, &same, &is_free).is_some();
                judged.not_wrong |= can_be;
            }
        }
        if fits {
            return Ok(found);
        }
        // A write that is missing explains this, if two hashes of one state differ.
        if hidden == 0 {
            let broken = contradictions(&film, &all);
            most = broken.len();
            film.broken = broken.into_iter().collect();
        }
    }
    Err(Unjudged::NoRun)
}
