//! Applies the rules to every read.

use crate::names::{NEVER, NOTHING, Named, Val, Why, ZEROS};
use crate::order::View;
use crate::record::{Does, Fate, Kind, Recording};
use crate::report::{Event, Fault, Missed, Open, Place, Reads, Report, Rule, RuleReport, Status};
use crate::space::{Overlaps, Piece};
use crate::state::{Sets, State};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What a read got from one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The bytes that it should have got.
    Right,
    /// Nobody can tell.
    Open(Why),
    /// Other bytes, and which rule is broken.
    Wrong(Rule),
}

/// A read of one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOf {
    /// The line of the `read`, or of the copy that reads.
    pub line: u32,
    /// The line of the `submitted`.
    pub submitted: u32,
    /// The `id` of the texture.
    pub texture: u64,
    /// The level.
    pub level: u32,
    /// The recording says only that it could have been read.
    pub possible: bool,
    /// What it got.
    pub outcome: Outcome,
}

/// How two names are related.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relation {
    Same,
    Other,
    Open(Why),
}

/// The names in a range, as offsets from its beginning.
type Signature = Vec<(u64, Named)>;

/// What is known about the bytes that belong to a signature.
#[derive(Clone, Copy, Default)]
struct Known {
    hash: Option<u32>,
    zeros: Option<bool>,
    /// Two facts contradict each other, so nothing is known.
    is_unclear: bool,
}

/// A wrong level, and what the report needs to explain it.
#[derive(Clone, Debug)]
struct Wrong {
    rule: Rule,
    missed: Missed,
    /// How many bytes are wrong for certain.
    bytes: u64,
    /// The first write that is missing.
    since: Option<u32>,
    /// The run that filled the level last, and the one that had brought the right state.
    held: Option<u32>,
    right: Option<u32>,
    /// The fill that should have been.
    fill: Option<u32>,
    decision: Option<u32>,
}

#[derive(Clone, Debug)]
enum Answer {
    Right,
    Open(Why),
    Wrong(Wrong),
}

/// The last answer about a level, and all that it depended on.
struct Last {
    key: Vec<u32>,
    /// The line of the read. A later one can use the answer, too, unless the level was newer than
    /// what this one asked for.
    line: u32,
    is_newer: bool,
    answer: usize,
}

/// The same cause in one or more levels.
struct Entry {
    wrong: Wrong,
    reads: u64,
    textures: BTreeSet<u32>,
    levels: BTreeSet<u32>,
    /// The first read that shows it.
    run: u32,
    level: u32,
    /// These reads are only possible.
    possible: bool,
}

struct Checker {
    state: State,
    /// The ranges with a hash that lies on addresses that nobody wrote to, without overlaps.
    hashed: Vec<(u64, u64)>,
    /// For each range with facts, what is known about its signatures.
    known: RefCell<HashMap<(u64, u64), HashMap<Signature, Known>>>,
    /// The recorded fills of each level.
    fills: HashMap<u32, Vec<u32>>,
    /// The decisions about each texture.
    decisions: HashMap<u32, Vec<u32>>,
    /// The loops by their range.
    loops: Overlaps,
    /// The hashes that ranges at several addresses have, and where to find them.
    twins: Vec<Twin>,
    twin_ranges: Overlaps,
    /// The names in the range of a twin.
    twin_names: RefCell<HashMap<u32, Sets>>,
}

/// A state of a range that has the same hash as another range of the same size.
struct Twin {
    from: u64,
    to: u64,
    hash: u32,
    snap: u32,
    line: u32,
}

/// A piece with what it holds and what it should hold.
#[derive(Clone)]
struct Both {
    from: u64,
    to: u64,
    holds: Vec<Named>,
    should: Vec<Named>,
    relation: Relation,
}

/// Cuts both answers into the same pieces.
fn pair(holds: Sets, should: Sets) -> Vec<Both> {
    let mut result = Vec::with_capacity(holds.len().max(should.len()));
    let (mut a, mut b) = (holds.into_iter(), should.into_iter());
    let (mut x, mut y) = (a.next(), b.next());
    while let (Some(held), Some(wanted)) = (&mut x, &mut y) {
        let (from, to) = (held.from.max(wanted.from), held.to.min(wanted.to));
        let take = |piece: &mut Piece<Vec<Named>>| {
            if piece.to == to {
                std::mem::take(&mut piece.what)
            } else {
                piece.what.clone()
            }
        };
        result.push(Both {
            from,
            to,
            holds: take(held),
            should: take(wanted),
            relation: Relation::Same,
        });
        let is_done = (held.to == to, wanted.to == to);
        if is_done.0 {
            x = a.next();
        }
        if is_done.1 {
            y = b.next();
        }
    }
    result
}

/// The names in a range, if each piece has only one.
fn signature<'a>(
    names: impl Iterator<Item = (u64, &'a Vec<Named>)>,
    start: u64,
) -> Option<Signature> {
    let mut result: Signature = Vec::new();
    for (from, names) in names {
        let [name] = names[..] else { return None };
        if result.last().is_none_or(|(_, last)| *last != name) {
            result.push((from - start, name));
        }
    }
    Some(result)
}

impl Checker {
    fn new(recording: Recording) -> Self {
        let mut hashed: Vec<(u64, u64)> = Vec::new();
        for (from, to) in recording.facts.keys() {
            match hashed.last_mut() {
                Some((_, end)) if *from <= *end => *end = (*end).max(*to),
                _ => hashed.push((*from, *to)),
            }
        }
        let mut fills: HashMap<u32, Vec<u32>> = HashMap::new();
        for (i, op) in (0..).zip(&recording.ops) {
            if matches!(op.does, Does::FillMemory | Does::FillStage(_)) {
                for level in op.level..op.level + op.levels {
                    fills.entry(level).or_default().push(i);
                }
            }
        }
        let mut decisions: HashMap<u32, Vec<u32>> = HashMap::new();
        for (i, decision) in (0..).zip(&recording.decisions) {
            let texture = recording.levels[decision.levels[0] as usize].texture;
            decisions.entry(texture).or_default().push(i);
        }
        let loops = Overlaps::new(recording.loops.iter().map(|l| (l.from, l.to)));
        let twins = Self::twins(&recording);
        Self {
            loops,
            twin_ranges: Overlaps::new(twins.iter().map(|twin| (twin.from, twin.to))),
            twins,
            twin_names: RefCell::new(HashMap::new()),
            state: State::new(recording),
            hashed,
            known: RefCell::new(HashMap::new()),
            fills,
            decisions,
        }
    }

    fn twins(recording: &Recording) -> Vec<Twin> {
        // The first place with each hash, or none if there are several.
        let mut places: HashMap<(u64, u32), Option<u64>> = HashMap::new();
        let mut all = Vec::new();
        for ((from, to), facts) in &recording.facts {
            for fact in facts {
                let Some(hash) = fact.hash else { continue };
                let place = places.entry((to - from, hash)).or_insert(Some(*from));
                *place = place.filter(|place| place == from);
                all.push(Twin {
                    from: *from,
                    to: *to,
                    hash,
                    snap: fact.snap,
                    line: fact.line,
                });
            }
        }
        all.retain(|twin| places[&(twin.to - twin.from, twin.hash)].is_none());
        // The same state again says nothing new.
        all.dedup_by_key(|twin| (twin.from, twin.to, twin.hash, twin.snap));
        all
    }

    fn recording(&self) -> &Recording {
        &self.state.recording
    }

    fn has_a_hash(&self, from: u64, to: u64) -> bool {
        let next = self.hashed.partition_point(|(_, end)| *end <= from);
        self.hashed.get(next).is_some_and(|(start, _)| *start < to)
    }

    /// Whether two ranges with the same hash have these bytes in the same place inside them. The
    /// hashes alone do not show it if something else has replaced the rest of a range since then.
    fn is_equal_inside(&self, held: Named, should: Named, from: u64, to: u64) -> bool {
        if self.twins.is_empty() {
            return false;
        }
        let [held, should] = [held, should].map(|name| self.hashes_around(name, from, to));
        let mut at = from;
        while at < to {
            let is_here = |(_, a, b): &&(_, u64, u64)| *a <= at && at < *b;
            let ends = held.iter().filter(is_here).filter_map(|(key, _, end)| {
                let mut others = should.iter().filter(is_here);
                let other = others.find(|(other, _, _)| other == key)?;
                Some(other.2.min(*end))
            });
            match ends.max() {
                Some(end) => at = end,
                None => return false,
            }
        }
        true
    }

    /// Where bytes with this name lay in ranges with a hash: the hash, the size and the distance
    /// from the beginning of the range, and for which part of `from..to` this holds.
    fn hashes_around(&self, name: Named, from: u64, to: u64) -> Vec<((u32, u64, i64), u64, u64)> {
        let home = |at: u64| at.wrapping_add_signed(name.1);
        let (first, end) = (home(from), home(to));
        let mut found = Vec::new();
        self.twin_ranges.each(first, end, &mut |i| {
            let twin = &self.twins[i as usize];
            let mut all = self.twin_names.borrow_mut();
            let names = all.entry(i).or_insert_with(|| {
                self.state.begin();
                let range = (twin.from, twin.to);
                let names = self.state.names_in(range, twin.snap, twin.line);
                names.unwrap_or_default()
            });
            let key = (twin.hash, twin.to - twin.from);
            let key = (key.0, key.1, first.wrapping_sub(twin.from).cast_signed());
            // A write that is only possible perhaps left these bytes.
            let base = |name: Named| self.state.names.borrow().base(name);
            let wanted = base((name.0, 0));
            for piece in names
                .iter()
                .filter(|p| p.what.iter().all(|n| base(*n) == wanted))
            {
                let (a, b) = (piece.from.max(first), piece.to.min(end));
                if a < b {
                    found.push((key, a - first + from, b - first + from));
                }
            }
        });
        found
    }

    /// Whether both names can mean the same bytes, because a range came back to earlier ones.
    fn came_back(&self, held: Named, should: Named, from: u64, to: u64) -> bool {
        if self.recording().loops.is_empty() {
            return false;
        }
        let [(held, all), (should, all_too)] =
            [held, should].map(|name| self.also_names(name, from, to));
        let is_before = |names: &Vec<Val>, until: u32| {
            let mut lines = names.iter().map(|val| self.state.names.borrow().line(*val));
            until > 0 && lines.any(|line| line <= until)
        };
        // Zeros are a value, and any write that is only possible can have written them.
        let maybe_zeros = |val: &Val| {
            let names = self.state.names.borrow();
            [ZEROS, NEVER].contains(val) || names.writes(*val).next().is_some()
        };
        let is_unknown = |val: &Val| self.state.names.borrow().why(*val).is_some();
        held.iter().chain(&should).any(is_unknown)
            || held.iter().any(|val| should.contains(val))
            || held.iter().any(maybe_zeros) && should.iter().any(maybe_zeros)
            || is_before(&should, all)
            || is_before(&held, all_too)
    }

    /// All names that can mean the same bytes as this one: between two states of a range with the
    /// same hash, anything can have brought these bytes, too. Also gives the line before which each
    /// name can mean them, or 0.
    fn also_names(&self, name: Named, from: u64, to: u64) -> (Vec<Val>, u32) {
        let loops = &self.recording().loops;
        let names = || self.state.names.borrow();
        let base = names().base(name);
        // Copies move bytes, and then a loop at the place where they belong counts.
        let mut shifts = vec![0, name.1, base.1];
        shifts.sort_unstable();
        shifts.dedup();
        let mut found = vec![name.0, base.0];
        let mut before = 0;
        let mut next = 0;
        while let Some(val) = found.get(next).copied() {
            next += 1;
            if names().why(val).is_some() {
                break;
            }
            let line = names().line(val);
            for shift in &shifts {
                let [from, to] = [from, to].map(|at| at.wrapping_add_signed(*shift));
                let mut same = Vec::new();
                self.loops.each(from, to, &mut |i| {
                    let l = &loops[i as usize];
                    if l.after < line && line <= l.until {
                        same.push(l.val);
                        before = before.max(if l.all { l.until } else { 0 });
                    }
                });
                for val in same.into_iter() {
                    // What a write-back brought is what a level held then.
                    let held = self.state.cell(val, from, to, 0);
                    for (val, _) in held.into_iter().flat_map(|piece| piece.what) {
                        for val in [val, names().base((val, 0)).0] {
                            if !found.contains(&val) {
                                found.push(val);
                            }
                        }
                    }
                }
            }
        }
        (found, before)
    }

    /// Compares two names of the bytes at the same place. `line` is that of the read.
    fn relate(&self, held: Named, should: Named, (from, to): (u64, u64), line: u32) -> Relation {
        let names = self.state.names.borrow();
        let bases = [names.base(held), names.base(should)];
        let all = [held.0, should.0, bases[0].0, bases[1].0];
        if let Some(why) = all.iter().find_map(|val| names.why(*val)) {
            return Relation::Open(why);
        }
        if bases.iter().all(|(val, _)| *val == NOTHING) {
            // The memory got what some level held that nobody had filled. That was perhaps this one.
            return Relation::Open(Why::NeverWritten);
        }
        if held == should {
            return Relation::Same;
        }
        let possible = if names.is_somewhere(held.0) || names.is_somewhere(should.0) {
            Why::SomePart
        } else {
            Why::PossibleWrite
        };
        let is_newer = |name: Named| {
            let is_cpu = |val: &Val| !self.state.runs.contains_key(val);
            let mut writes = names.writes(name.0).chain([names.base(name).0]);
            writes.any(|val| is_cpu(&val) && names.line(val) > line)
        };
        if is_newer(held) {
            return Relation::Open(Why::Newer);
        }
        if bases[0].0 == NOTHING {
            // Nobody sent anything, and a hash or a write shows that something should be there.
            if should.0 == NEVER && !self.has_a_hash(from, to) {
                return Relation::Open(Why::NeverWritten);
            }
        } else {
            // Bytes from before the recording can be the same as any others, except for those that
            // were in the same place before.
            let is_unknown = bases.iter().any(|(val, _)| *val == NEVER);
            if should.0 == NEVER || is_unknown && bases[0].1 != bases[1].1 {
                return Relation::Open(Why::NeverWritten);
            }
        }
        if bases[0].0 == bases[1].0 && (bases[0].1 == bases[1].1 || bases[0].0 == ZEROS) {
            return Relation::Open(possible);
        }
        if names.share_a_write(held.0, should.0) {
            return Relation::Open(possible);
        }
        // Zeros are a value, and any write that is only possible can have written them.
        let never = |name: Named| name.0 == NEVER;
        let maybe_zeros = |name: Named| never(name) || names.writes(name.0).next().is_some();
        if (bases[0].0 == ZEROS && maybe_zeros(should))
            || (bases[1].0 == ZEROS && maybe_zeros(held))
            || (maybe_zeros(held) && maybe_zeros(should))
        {
            return Relation::Open(if never(held) {
                Why::NeverWritten
            } else {
                possible
            });
        }
        if names.is_moved(held.0) || names.is_moved(should.0) {
            return Relation::Open(Why::SomePart);
        }
        drop(names);
        if self.is_equal_inside(held, should, from, to) {
            return Relation::Open(Why::PossibleWrite);
        }
        if self.came_back(held, should, from, to) {
            return Relation::Open(Why::PossibleWrite);
        }
        Relation::Other
    }

    /// Compares all names that a piece may hold with all that it should hold.
    fn relate_all(&self, piece: &Both, line: u32) -> Relation {
        let range = (piece.from, piece.to);
        let mut all = piece.holds.iter().flat_map(|held| {
            let should = piece.should.iter();
            should.map(|should| self.relate(*held, *should, range, line))
        });
        let first = all.next().unwrap_or(Relation::Open(Why::Order));
        let mut why = match first {
            Relation::Open(why) => Some(why),
            _ => None,
        };
        let mut mixed = false;
        for relation in all {
            if let Relation::Open(reason) = relation {
                why = Some(why.map_or(reason, |why| why.min(reason)));
            }
            mixed |= relation != first;
        }
        if first == Relation::Other && !mixed {
            return Relation::Other;
        }
        let single = piece.holds.len() == 1 && piece.should.len() == 1;
        match first {
            Relation::Same if single => Relation::Same,
            _ => Relation::Open(why.unwrap_or(Why::Order)),
        }
    }

    /// What is known about the bytes that belong to these names.
    fn look_up(&self, range: (u64, u64), wanted: &Signature) -> Option<Known> {
        let facts = self.recording().facts.get(&range)?;
        if let Some(known) = self.known.borrow().get(&range) {
            return known.get(wanted).copied();
        }
        let mut known: HashMap<Signature, Known> = HashMap::new();
        for fact in facts {
            self.state.begin();
            let names = self.state.names_in(range, fact.snap, fact.line);
            let pieces = names
                .iter()
                .flatten()
                .map(|piece| (piece.from, &piece.what));
            let Some(signature) = names.as_ref().and_then(|_| signature(pieces, range.0)) else {
                continue;
            };
            // Two levels without any content share this name, but not their bytes.
            let has_nothing =
                |(_, name): &(u64, Named)| self.state.names.borrow().base(*name).0 == NOTHING;
            if signature.iter().any(has_nothing) {
                continue;
            }
            let new = Known {
                hash: fact.hash,
                zeros: fact.zeros,
                is_unclear: false,
            };
            let found = known.entry(signature).or_insert(new);
            found.is_unclear |= found.hash.zip(fact.hash).is_some_and(|(a, b)| a != b)
                || found.zeros.zip(fact.zeros).is_some_and(|(a, b)| a != b);
            found.hash = found.hash.or(fact.hash);
            found.zeros = found.zeros.or(fact.zeros);
        }
        for found in known.values_mut().filter(|known| known.is_unclear) {
            (found.hash, found.zeros) = (None, None);
        }
        let found = known.get(wanted).copied();
        self.known.borrow_mut().insert(range, known);
        found
    }

    /// Compares hashes. Where two are equal, the bytes are right. Returns a range inside the level
    /// that surely has other bytes.
    fn use_hashes(&self, pieces: &mut Vec<Both>) -> Option<(u64, u64)> {
        let (from, to) = (pieces.first()?.from, pieces.last()?.to);
        let mut equal = Vec::new();
        let mut other = None;
        let facts = self.recording().facts.range((from, 0)..(to, 0));
        for (range, _) in facts.filter(|((_, end), _)| *end <= to) {
            let first = pieces.partition_point(|piece| piece.to <= range.0);
            let end = pieces.partition_point(|piece| piece.from < range.1);
            let inside = &pieces[first..end];
            if inside.iter().all(|piece| piece.relation == Relation::Same) {
                continue;
            }
            let start = |piece: &Both| piece.from.max(range.0);
            let holds = signature(inside.iter().map(|p| (start(p), &p.holds)), range.0);
            let should = signature(inside.iter().map(|p| (start(p), &p.should)), range.0);
            let (Some(holds), Some(should)) = (holds, should) else {
                continue;
            };
            let moved = self.look_up_elsewhere(*range, &should);
            let should = self.look_up(*range, &should);
            let here = self.look_up(*range, &holds).unwrap_or(Known {
                zeros: (holds.len() == 1 && holds[0].1.0 == ZEROS).then_some(true),
                ..Known::default()
            });
            let known = should.unwrap_or_default();
            let hashes = here.hash.zip(known.hash).map(|(a, b)| a == b);
            let is_same = hashes.or_else(|| {
                let zeros = here.zeros.zip(known.zeros)?;
                (zeros != (false, false)).then_some(zeros.0 == zeros.1)
            });
            // What is newer than the read asked for is not wrong, only because it differs.
            let is_newer = |piece: &Both| piece.relation == Relation::Open(Why::Newer);
            let is_newer = inside.iter().any(is_newer);
            match is_same {
                Some(true) => equal.push(*range),
                Some(false) if !is_newer => other = other.or(Some(*range)),
                None if {
                    let held = here.hash.or_else(|| self.look_up_elsewhere(*range, &holds));
                    held.is_some() && held == known.hash.or(moved)
                } =>
                {
                    equal.push(*range);
                }
                _ => {}
            }
        }
        for (from, to) in equal {
            for at in [from, to] {
                let i = pieces.partition_point(|piece| piece.to <= at);
                if let Some(piece) = pieces.get_mut(i).filter(|piece| piece.from < at) {
                    let mut rest = piece.clone();
                    (piece.to, rest.from) = (at, at);
                    pieces.insert(i + 1, rest);
                }
            }
            let first = pieces.partition_point(|piece| piece.to <= from);
            let inside = pieces[first..].iter_mut();
            for piece in inside.take_while(|piece| piece.from < to) {
                piece.relation = Relation::Same;
            }
        }
        other
    }

    /// The hash of bytes that a copy brought here, at the place where they come from.
    fn look_up_elsewhere(&self, range: (u64, u64), names: &Signature) -> Option<u32> {
        let shift = names[0].1.1;
        let away = |at: u64| at.checked_add_signed(shift);
        let (from, to) = (away(range.0)?, away(range.1)?);
        if shift == 0 {
            return None;
        }
        let names = names.iter();
        let names = names.map(|(at, (val, own))| (*at, (*val, own - shift)));
        self.look_up((from, to), &names.collect())?.hash
    }

    /// Finds out whether a level is right, and whether it held something newer than the read asked
    /// for.
    fn judge(&self, run: u32, level: u32, view: &View) -> (Answer, bool) {
        let recording = self.recording();
        self.state.begin();
        let read = recording.runs[run as usize];
        let op = recording.ops[read.op as usize];
        let snap = recording.level_snaps[(read.snaps + level - op.level) as usize];
        let (from, to, some) = recording.extent(&op, level);
        let holds = self.state.holds(level, (from, to), view, 0);
        let should = self.state.should(level, (from, to), snap, view);
        let mut pieces = pair(holds, should);
        // An answer with a gap would look like a level without any mistake.
        let covered: u64 = pieces.iter().map(|piece| piece.to - piece.from).sum();
        assert_eq!(covered, to - from, "every byte of a level needs an answer");
        for piece in &mut pieces {
            piece.relation = self.relate_all(piece, read.line);
        }
        let is_same = |piece: &Both| piece.relation == Relation::Same;
        if pieces.iter().all(is_same) {
            return (Answer::Right, false);
        }
        let is_newer = |piece: &Both| piece.relation == Relation::Open(Why::Newer);
        let is_newer = pieces.iter().any(is_newer);
        let loose = recording.levels[level as usize].loose;
        let mut differs = None;
        if !recording.facts.is_empty() {
            differs = self.use_hashes(&mut pieces);
            if pieces.iter().all(is_same) {
                return (Answer::Right, is_newer);
            }
        }
        let is_other = |piece: &&Both| piece.relation == Relation::Other;
        let wrong = if loose || some {
            pieces.iter().all(|piece| is_other(&piece))
        } else {
            differs.is_some() || pieces.iter().any(|p| is_other(&p))
        };
        let why = pieces.iter().filter_map(|piece| match piece.relation {
            Relation::Open(why) => Some(why),
            _ => None,
        });
        let why = why.min();
        if !wrong {
            let why = why.unwrap_or(if loose { Why::Loose } else { Why::SomePart });
            return (Answer::Open(why), is_newer);
        }
        let differs = differs.unwrap_or((from, to));
        let open =
            |piece: &&Both| !is_same(piece) && piece.from < differs.1 && differs.0 < piece.to;
        let piece = pieces
            .iter()
            .find(is_other)
            .or_else(|| pieces.iter().find(open));
        let bytes = pieces
            .iter()
            .filter(is_other)
            .map(|piece| piece.to - piece.from)
            .sum();
        let answer = match piece {
            Some(piece) => Answer::Wrong(self.explain(run, level, piece, bytes, view)),
            None => Answer::Open(Why::PossibleWrite),
        };
        (answer, is_newer)
    }

    /// Finds the rule that is broken, and what explains it.
    fn explain(&self, run: u32, level: u32, piece: &Both, bytes: u64, view: &View) -> Wrong {
        let recording = self.recording();
        let read = recording.runs[run as usize];
        let range = (piece.from, piece.to);
        let is_right = |sets: &Sets| {
            sets.iter().all(|piece_of: &Piece<Vec<Named>>| {
                let [name] = piece_of.what[..] else {
                    return false;
                };
                let mut should = piece.should.iter();
                should.any(|should| self.relate(name, *should, range, read.line) == Relation::Same)
            })
        };
        let items = self.state.last_items(level, piece.from, view);
        let held = items.iter().map(|item| item.run).max();
        // Did it hold the right state before?
        let earlier = self.state.content.of(level).iter().rev();
        let earlier = earlier.filter(|item| {
            let mut later = items.iter();
            later.any(|last| self.state.order.is_before(recording, item.run, last.run))
        });
        let mut right = None;
        let earlier = earlier.filter(|item| {
            let op = &recording.ops[recording.runs[item.run as usize].op as usize];
            let (from, to, _) = recording.extent(op, level);
            from <= piece.from && piece.to <= to
        });
        for item in earlier.take(64) {
            self.state.begin();
            if is_right(&self.state.put(*item, piece.from, piece.to, 0)) {
                right = Some(item.run);
                break;
            }
        }
        let names = self.state.names.borrow();
        let nothing = |name: &Named| names.base(*name).0 == NOTHING;
        let filler = held.map(|run| recording.ops[recording.runs[run as usize].op as usize].does);
        let own_zeros = matches!(filler, Some(Does::FillZeros | Does::FillCopy(_)))
            && piece.holds.iter().all(|(val, _)| *val == ZEROS);
        let foreign = matches!(filler, Some(Does::FillCopy(_)))
            && piece.holds.iter().all(|(_, shift)| *shift != 0);
        let rule = if right.is_some() {
            Rule::NotOverwritten
        } else if piece.holds.iter().all(nothing) || own_zeros || foreign {
            Rule::Arrived
        } else {
            Rule::UpToDate
        };
        let line = |name: &Named| {
            let base = names.base(*name).0;
            let base = names.back_number(base).map_or(names.line(base), |_| 0);
            names.line(name.0).max(base)
        };
        let held_line = piece.holds.iter().map(line).max().unwrap_or(0);
        drop(names);
        let number = recording.levels[level as usize].range;
        let since = self.state.next_write(number, piece.from, held_line, view);
        let since = since.filter(|_| rule != Rule::NotOverwritten);
        let (missed, fill) = self.missed(level, piece, view);
        let from = held.map_or(0, |run| recording.runs[run as usize].line);
        let texture = recording.levels[level as usize].texture;
        let decisions = self.decisions.get(&texture).into_iter().flatten().rev();
        let mut decisions = decisions.filter(|i| {
            let decision = &recording.decisions[**i as usize];
            let [first, last] = decision.levels;
            (first..=last).contains(&level) && (from..=read.line).contains(&decision.line)
        });
        Wrong {
            rule,
            missed,
            bytes,
            since,
            held,
            right,
            fill,
            decision: decisions.next().copied(),
        }
    }

    /// Looks for the upload that would have made the level right.
    fn missed(&self, level: u32, piece: &Both, view: &View) -> (Missed, Option<u32>) {
        let recording = self.recording();
        let fills = self.fills.get(&level).into_iter().flatten().rev();
        for number in fills {
            let op = recording.ops[*number as usize];
            let (from, to, _) = recording.extent(&op, level);
            if piece.from < from || to <= piece.from {
                continue;
            }
            let snap = match op.does {
                Does::FillStage(stage) => recording.stages[stage as usize].snap,
                _ => recording.level_snaps[(op.snaps + level - op.level) as usize],
            };
            let cells = &recording.snaps[snap as usize];
            let cell = cells.within(piece.from, piece.from + 1).next();
            let is_right = |val: Val| piece.should.contains(&(val, 0));
            if !cell.is_some_and(|cell| is_right(cell.what.val)) {
                continue;
            }
            let missed = match op.fate {
                Fate::Discarded => Missed::Discarded,
                Fate::Open => Missed::NotSubmitted,
                Fate::Submitted => {
                    let mut items = self.state.content.of(level).iter();
                    let ran_before = items.any(|item| {
                        recording.runs[item.run as usize].op == *number
                            && item.run < view.before[item.queue as usize]
                    });
                    if ran_before {
                        continue;
                    }
                    Missed::TooLate
                }
            };
            return (missed, Some(*number));
        }
        (Missed::Never, None)
    }
}

/// Follows all reads.
struct Reading<'a> {
    checker: &'a Checker,
    answers: Vec<Answer>,
    last: HashMap<(u32, bool), Last>,
    reads: Reads,
    open: BTreeMap<Why, (u64, u32, u32)>,
    entries: Vec<Entry>,
    /// Which entry an answer belongs to.
    entry_of: HashMap<(usize, bool), usize>,
    keys: HashMap<String, usize>,
    broken: BTreeMap<Rule, [u64; 2]>,
}

impl Reading<'_> {
    fn read(&mut self, run: u32, level: u32, view: &View, complete: bool) -> Outcome {
        let state = &self.checker.state;
        let recording = &state.recording;
        let read = recording.runs[run as usize];
        let op = recording.ops[read.op as usize];
        let snap = recording.level_snaps[(read.snaps + level - op.level) as usize];
        let mut key = vec![snap, op.part];
        state.content.seen(level, view, &mut key);
        let range = recording.levels[level as usize].range;
        state.written.seen(range, view, &mut key);
        // The report names the last decision before the read.
        let texture = recording.levels[level as usize].texture;
        let decisions = self.checker.decisions.get(&texture);
        let decided = decisions.map_or(0, |all| {
            all.partition_point(|i| recording.decisions[*i as usize].line <= read.line)
        });
        key.push(u32::try_from(decided).unwrap_or(u32::MAX));
        let whole = op.part == 0;
        let last = self.last.get(&(level, whole)).filter(|last| {
            let is_later = read.line > last.line && !last.is_newer;
            last.key == key && (is_later || read.line == last.line)
        });
        let number = if let Some(last) = last {
            last.answer
        } else {
            let (new, is_newer) = self.checker.judge(run, level, view);
            self.answers.push(new);
            let last = Last {
                key,
                line: read.line,
                is_newer,
                answer: self.answers.len() - 1,
            };
            self.last.insert((level, whole), last);
            self.answers.len() - 1
        };
        let possible = op.does == Does::PossibleRead;
        let outcome = match &self.answers[number] {
            Answer::Right => Outcome::Right,
            Answer::Open(why) => Outcome::Open(*why),
            Answer::Wrong(wrong) => {
                self.broken.entry(wrong.rule).or_default()[usize::from(possible || !complete)] += 1;
                if !complete {
                    Outcome::Open(Why::Incomplete)
                } else if possible {
                    Outcome::Open(Why::PossibleRead)
                } else {
                    Outcome::Wrong(wrong.rule)
                }
            }
        };
        match outcome {
            Outcome::Right if possible => self.reads.possible_right += 1,
            Outcome::Right => self.reads.right += 1,
            Outcome::Open(why) => {
                self.reads.open += 1;
                self.open.entry(why).or_insert((0, run, level)).0 += 1;
                if why == Why::PossibleRead {
                    self.add(number, run, level, true);
                }
            }
            Outcome::Wrong(_) => {
                self.reads.wrong += 1;
                self.add(number, run, level, false);
            }
        }
        outcome
    }

    fn add(&mut self, answer: usize, run: u32, level: u32, possible: bool) {
        let recording = self.checker.recording();
        let Answer::Wrong(wrong) = &self.answers[answer] else {
            return;
        };
        let texture = recording.levels[level as usize].texture;
        let entry = *self.entry_of.entry((answer, possible)).or_insert_with(|| {
            // Without a decision, only the texture tells one cause from another.
            let cause = match wrong.decision {
                Some(decision) => {
                    let decision = &recording.decisions[decision as usize];
                    format!("{} {:?}", decision.what, decision.why)
                }
                None => format!("\n{texture}"),
            };
            let key = format!("{possible} {:?} {:?} {cause}", wrong.rule, wrong.missed);
            *self.keys.entry(key).or_insert_with(|| {
                self.entries.push(Entry {
                    wrong: wrong.clone(),
                    reads: 0,
                    textures: BTreeSet::new(),
                    levels: BTreeSet::new(),
                    run,
                    level,
                    possible,
                });
                self.entries.len() - 1
            })
        });
        let entry = &mut self.entries[entry];
        entry.reads += 1;
        entry.textures.insert(texture);
        entry.levels.insert(level);
    }
}

impl Checker {
    fn place(&self, level: u32) -> Place {
        let recording = self.recording();
        let texture = &recording.textures[recording.levels[level as usize].texture as usize];
        Place {
            texture: texture.id,
            name: texture.name.clone(),
            level: level - texture.first,
        }
    }

    /// `queue 0, submission 4`
    fn where_it_ran(&self, run: u32) -> String {
        let recording = self.recording();
        let unit = &recording.units[recording.runs[run as usize].unit as usize];
        let queue = recording.queues[unit.queue];
        format!("queue {queue}, submission {}", unit.submission)
    }

    /// What a piece of work does, for the report.
    fn words(&self, does: Does) -> String {
        let recording = self.recording();
        let from = |source: u32| {
            let place = self.place(recording.sources[source as usize].level);
            format!("copied from {place}")
        };
        match does {
            Does::FillMemory => "filled from memory".to_owned(),
            Does::FillWhenRun => "filled from memory by the GPU itself".to_owned(),
            Does::FillStage(stage) => {
                let line = recording.stages[stage as usize].line;
                format!("filled with what was staged in line {line}")
            }
            Does::FillZeros => "filled with zeros".to_owned(),
            Does::FillNothing => "lost its content".to_owned(),
            Does::FillCopy(source) => from(source),
            Does::GpuWrite => "written by the application on the GPU".to_owned(),
            Does::GpuZeros => "cleared by the application".to_owned(),
            Does::GpuCopy(source) => format!("{} for the application", from(source)),
            Does::MemoryWrite(_) => "the application wrote there on the GPU".to_owned(),
            _ => "something else".to_owned(),
        }
    }

    fn events(&self, entry: &Entry) -> Vec<Event> {
        let recording = self.recording();
        let wrong = &entry.wrong;
        let level = recording.levels[entry.level as usize];
        let mut events: Vec<(u32, u32, String)> = Vec::new();
        let op_of = |run: u32| recording.ops[recording.runs[run as usize].op as usize];
        let ran = |run: u32| {
            format!(
                "{}, {}",
                self.words(op_of(run).does),
                self.where_it_ran(run)
            )
        };
        if let Some(run) = wrong.right {
            events.push((op_of(run).line, 0, format!("{}. That was right", ran(run))));
        }
        if let Some(run) = wrong.held {
            events.push((
                op_of(run).line,
                1,
                format!("{}. This is what the level holds", ran(run)),
            ));
        }
        let read = recording.runs[entry.run as usize];
        if let Some(since) = wrong.since {
            let size = level.to - level.from;
            let written = recording
                .writes
                .binary_search_by_key(&since, |(line, _, _)| *line);
            let text = match written {
                Ok(i) => {
                    let (_, from, to) = recording.writes[i];
                    let bytes = to.min(level.to).saturating_sub(from.max(level.from));
                    if bytes == size {
                        format!("the application wrote all {size} bytes of it")
                    } else {
                        format!("the application wrote {bytes} of its {size} bytes")
                    }
                }
                Err(_) => "the application wrote there on the GPU".to_owned(),
            };
            let end = if wrong.missed == Missed::Never {
                ". No upload brought this state"
            } else {
                ""
            };
            events.push((since, 2, format!("{text}{end}")));
        }
        if let Some(fill) = wrong.fill {
            let op = recording.ops[fill as usize];
            let text = format!("{}, but {}", self.words(op.does), wrong.missed.words());
            events.push((op.line, 3, text));
        }
        // The last three decisions about this level.
        let from = wrong
            .held
            .map_or(0, |run| recording.runs[run as usize].line);
        let decisions = self
            .decisions
            .get(&level.texture)
            .into_iter()
            .flatten()
            .rev();
        let decisions = decisions
            .map(|i| &recording.decisions[*i as usize])
            .filter(|decision| {
                let [first, last] = decision.levels;
                (first..=last).contains(&entry.level) && (from..=read.line).contains(&decision.line)
            });
        for decision in decisions.take(3) {
            let mut text = format!("decided: {}", decision.what);
            if let Some(why) = &decision.why {
                text += &format!(", because {why}");
            }
            if let Some(other) = decision.other {
                let other = &recording.textures[other as usize];
                text += &format!(" (texture {}{})", other.id, other.quoted());
            }
            events.push((decision.line, 4, text));
        }
        let what = match op_of(entry.run).does {
            Does::Read => "read",
            _ => "perhaps read",
        };
        let line = op_of(entry.run).line;
        events.push((
            line,
            5,
            format!("{what} by {}", self.where_it_ran(entry.run)),
        ));
        events.sort();
        let events = events.into_iter().map(|(line, _, text)| Event {
            line,
            frame: recording.frame(line),
            text,
        });
        events.collect()
    }
}

impl std::fmt::Debug for Recording {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recording {:?}", self.name)
    }
}

/// Applies the rules to a recording.
pub fn check(recording: Recording) -> Report {
    check_each(recording, &mut |_| {})
}

/// Applies the rules to a recording, and tells `each` what every read got from each level.
pub fn check_each(recording: Recording, each: &mut dyn FnMut(ReadOf)) -> Report {
    let checker = Checker::new(recording);
    let recording = checker.recording();
    let lacking: Vec<&str> = [
        Kind::Textures,
        Kind::Writes,
        Kind::Fills,
        Kind::GpuWrites,
        Kind::Submissions,
    ]
    .into_iter()
    .filter(|kind| !recording.has(*kind))
    .map(Kind::name)
    .collect();
    let mut reading = Reading {
        checker: &checker,
        answers: Vec::new(),
        last: HashMap::new(),
        reads: Reads::default(),
        open: BTreeMap::new(),
        entries: Vec::new(),
        entry_of: HashMap::new(),
        keys: HashMap::new(),
        broken: BTreeMap::new(),
    };
    for unit in &checker.state.order.sorted {
        for run in recording.runs_of(*unit) {
            let op = recording.ops[recording.runs[run as usize].op as usize];
            if !op.does.is_read() {
                continue;
            }
            let view = checker.state.order.view(recording, run);
            for level in op.level..op.level + op.levels {
                let outcome = reading.read(run, level, &view, lacking.is_empty());
                let place = recording.levels[level as usize].texture as usize;
                each(ReadOf {
                    line: op.line,
                    submitted: recording.units[*unit as usize].line,
                    texture: recording.textures[place].id,
                    level: level - recording.textures[place].first,
                    possible: op.does == Does::PossibleRead,
                    outcome,
                });
            }
        }
    }
    let Reading {
        reads,
        open,
        mut entries,
        broken,
        ..
    } = reading;

    let checked = reads.right + reads.wrong + reads.open + reads.possible_right;
    let rules = Rule::ALL.map(|rule| {
        let [wrong, open] = broken.get(&rule).copied().unwrap_or_default();
        let status = if !lacking.is_empty() {
            let why = format!("`contains` lacks {}", lacking.join(", "));
            let why = if recording.dropped > 0 {
                "records are missing".to_owned()
            } else {
                why
            };
            Status::Skipped { why }
        } else if checked == 0 {
            let why = "nothing was read".to_owned();
            Status::Skipped { why }
        } else if wrong > 0 {
            Status::Broken { reads: wrong }
        } else {
            Status::Kept
        };
        RuleReport { rule, status, open }
    });
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.reads));
    let fault = |entry: &Entry| {
        let level = recording.levels[entry.level as usize];
        let decision = entry
            .wrong
            .decision
            .map(|i| &recording.decisions[i as usize]);
        Fault {
            rule: entry.wrong.rule,
            missed: entry.wrong.missed,
            place: checker.place(entry.level),
            since: entry.wrong.since,
            overwritten: entry
                .wrong
                .right
                .and(entry.wrong.held)
                .map(|run| recording.ops[recording.runs[run as usize].op as usize].line),
            wrong_bytes: entry.wrong.bytes,
            bytes: level.to - level.from,
            decision: decision.map(|decision| decision.what.clone()),
            why: decision.and_then(|decision| decision.why.clone()),
            reads: entry.reads,
            textures: entry.textures.len(),
            levels: entry.levels.len(),
            events: checker.events(entry),
        }
    };
    let [possible, faults] = [true, false].map(|possible| {
        let all = entries.iter().filter(|entry| entry.possible == possible);
        all.map(fault).collect()
    });
    let open = open.into_iter().map(|(why, (reads, run, level))| {
        let line = recording.ops[recording.runs[run as usize].op as usize].line;
        Open {
            why: why.words(),
            reads,
            place: checker.place(level),
            line,
        }
    });
    let mut unchecked = Vec::new();
    let mut waiting = [0_u64; 2];
    for op in recording.ops.iter().filter(|op| op.does.is_read()) {
        match op.fate {
            Fate::Open => waiting[0] += u64::from(op.levels),
            Fate::Discarded => waiting[1] += u64::from(op.levels),
            Fate::Submitted => {}
        }
    }
    for (count, what) in waiting.iter().zip(["never submitted", "thrown away"]) {
        if *count > 0 {
            unchecked.push(format!("{count} reads of a level in work that was {what}"));
        }
    }
    if recording.unknown > 0 {
        unchecked.push(format!(
            "{} records about textures that are not described",
            recording.unknown
        ));
    }
    if !recording.has(Kind::Reads) {
        unchecked.push("other reads: `contains` does not list `reads`".to_owned());
    }
    let order = &checker.state.order;
    if order.stuck > 0 {
        unchecked.push(format!(
            "{} submissions that wait for each other, so that none of them can run",
            order.stuck
        ));
    }
    if order.unknown_waits > 0 {
        unchecked.push(format!(
            "{} waits for a submission that is not in the file",
            order.unknown_waits
        ));
    }
    Report {
        name: recording.name.clone(),
        notes: recording.notes.clone(),
        textures: recording.textures.len(),
        levels: recording.levels.len(),
        rules: rules.into(),
        faults,
        possible,
        reads,
        open: open.collect(),
        unchecked,
    }
}
