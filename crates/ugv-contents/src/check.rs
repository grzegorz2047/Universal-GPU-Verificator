//! Applies the rules to every read.

use crate::facts::Facts;
use crate::names::{NEVER, NOTHING, Named, Val, Why};
use crate::order::View;
use crate::record::{Does, Fate, Kind, Recording};
use crate::report::{Event, Fault, Missed, Open, Place, Reads, Report, Rule, RuleReport, Status};
use crate::space::Piece;
use crate::state::{Sets, State};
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
    facts: Facts,
    /// The recorded fills of each level.
    fills: HashMap<u32, Vec<u32>>,
    /// The decisions about each texture.
    decisions: HashMap<u32, Vec<u32>>,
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

impl Checker {
    fn new(recording: Recording) -> Self {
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
        let state = State::new(recording);
        Self {
            facts: Facts::new(&state),
            state,
            fills,
            decisions,
        }
    }

    fn recording(&self) -> &Recording {
        &self.state.recording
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
        let is_newer = |name: Named| {
            let is_cpu = |val: &Val| !self.state.runs.contains_key(val);
            let mut writes = names.writes(name.0).chain([names.base(name).0]);
            writes.any(|val| is_cpu(&val) && names.line(val) > line)
        };
        if !names.is_same(held, should) && is_newer(held) {
            return Relation::Open(Why::Newer);
        }
        let mut both = [held, should].into_iter();
        if both.any(|name| self.facts.is_doubtful(&names, name, from, to)) {
            return Relation::Open(Why::Contradiction);
        }
        if names.is_same(held, should) {
            return Relation::Same;
        }
        let possible = if names.is_somewhere(held.0) || names.is_somewhere(should.0) {
            Why::SomePart
        } else {
            Why::PossibleWrite
        };
        let is_never = should.0 == NEVER;
        if held.0 == NOTHING {
            // Nobody sent anything, and a hash or a write shows that something should be there. But
            // what was in the level by chance can have come into the memory.
            return if self.facts.is_touched(&names, held, from, to) {
                Relation::Open(Why::NoHash)
            } else if is_never && !self.facts.has_a_hash(should.1, from, to) {
                Relation::Open(Why::NeverWritten)
            } else {
                Relation::Other
            };
        }
        // Bytes from before the recording can be the same as any others, except for those that were
        // in the same place before.
        let is_unknown = bases.iter().any(|(val, _)| *val == NEVER);
        if is_never || is_unknown && bases[0].1 != bases[1].1 {
            return Relation::Open(Why::NeverWritten);
        }
        // Zeros are a value, and any write that is only possible can have written them.
        let never = |name: Named| name.0 == NEVER;
        let changed = |name: Named| names.writes(name.0).next().is_some();
        let maybe_zeros = |name: Named| never(name) || changed(name) || names.is_zeros(name.0);
        let is_touched = |name: Named| self.facts.is_touched(&names, name, from, to);
        if is_touched(held) || is_touched(should) {
            // Only two hashes can tell, and they were compared if there are any.
            let is_changed = changed(held) || changed(should);
            return Relation::Open(if is_changed { possible } else { Why::NoHash });
        }
        if bases[0] == bases[1] || names.share_a_write(held.0, should.0) {
            return Relation::Open(possible);
        }
        if maybe_zeros(held) && maybe_zeros(should) {
            let is_new = never(held);
            return Relation::Open(if is_new { Why::NeverWritten } else { possible });
        }
        if names.is_moved(held.0) || names.is_moved(should.0) {
            return Relation::Open(Why::SomePart);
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
        if mixed || !matches!(first, Relation::Same | Relation::Other) {
            return Relation::Open(why.unwrap_or(Why::Order));
        }
        first
    }

    /// Compares hashes of ranges inside the level. Where two are equal, the bytes are right. Returns
    /// a range that surely has other bytes.
    fn use_hashes(&self, pieces: &mut Vec<Both>) -> Option<(u64, u64)> {
        let (from, to) = (pieces.first()?.from, pieces.last()?.to);
        let mut equal = Vec::new();
        let mut other = Vec::new();
        let facts = self.recording().facts.range((from, 0)..(to, 0));
        for (range, _) in facts.filter(|((_, end), _)| *end <= to) {
            let first = pieces.partition_point(|piece| piece.to <= range.0);
            let end = pieces.partition_point(|piece| piece.from < range.1);
            let inside = &pieces[first..end];
            if inside.iter().all(|piece| piece.relation == Relation::Same) {
                continue;
            }
            let names = |of: fn(&Both) -> &Vec<Named>| -> Sets {
                let cut = |piece: &Both| Piece {
                    from: piece.from.max(range.0),
                    to: piece.to.min(range.1),
                    what: of(piece).clone(),
                };
                inside.iter().map(cut).collect()
            };
            let both = [names(|piece| &piece.holds), names(|piece| &piece.should)];
            // What is newer than the read asked for is not wrong, only because it differs.
            let is_newer = |piece: &Both| piece.relation == Relation::Open(Why::Newer);
            match self.facts.compare(&self.state, *range, both.each_ref()) {
                Some(true) => equal.push(*range),
                Some(false) if !inside.iter().any(is_newer) => other.push(*range),
                _ => {}
            }
        }
        for (from, to) in &equal {
            for at in [*from, *to] {
                let i = pieces.partition_point(|piece| piece.to <= at);
                if let Some(piece) = pieces.get_mut(i).filter(|piece| piece.from < at) {
                    let mut rest = piece.clone();
                    (piece.to, rest.from) = (at, at);
                    pieces.insert(i + 1, rest);
                }
            }
            // If a smaller range differs, the hashes contradict each other.
            let is_inside = |(a, b): &(u64, u64)| from <= a && b <= to;
            let relation = if other.iter().any(is_inside) {
                Relation::Open(Why::Contradiction)
            } else {
                Relation::Same
            };
            let first = pieces.partition_point(|piece| piece.to <= *from);
            let inside = pieces[first..].iter_mut();
            for piece in inside.take_while(|piece| piece.from < *to) {
                piece.relation = relation;
            }
        }
        let is_apart = |(a, b): &(u64, u64)| !equal.iter().any(|(from, to)| from <= a && b <= to);
        other.into_iter().find(is_apart)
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
        if !self.facts.is_empty() {
            differs = self.use_hashes(&mut pieces);
            if pieces.iter().all(is_same) {
                return (Answer::Right, is_newer);
            }
        }
        let is_other = |piece: &&Both| piece.relation == Relation::Other;
        let wrong = if loose || some {
            // Where nobody wrote, only a hash shows that something should be there.
            pieces.iter().all(|piece| {
                let is_there = |(val, shift): &Named| {
                    let facts = &self.facts;
                    *val != NEVER || facts.has_all_hashes(*shift, piece.from, piece.to)
                };
                is_other(&piece) && piece.should.iter().all(is_there)
            })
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
        let should = vec![Piece {
            from: piece.from,
            to: piece.to,
            what: piece.should.clone(),
        }];
        let is_right = |sets: &Sets| {
            let is_equal = self.facts.compare(&self.state, range, [sets, &should]);
            is_equal == Some(true)
                || sets.iter().all(|piece_of: &Piece<Vec<Named>>| {
                    let [name] = piece_of.what[..] else {
                        return false;
                    };
                    let mut should = piece.should.iter();
                    should.any(|should| {
                        self.relate(name, *should, range, read.line) == Relation::Same
                    })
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
            && piece.holds.iter().all(|(val, _)| names.is_zeros(*val));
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
        let unit = read.unit as usize;
        let number = if state.order.strange[unit] {
            self.answers.push(Answer::Open(Why::UnknownWait));
            self.answers.len() - 1
        } else if let Some(last) = last {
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
    let mut lacking: Vec<String> = [
        Kind::Textures,
        Kind::Writes,
        Kind::Fills,
        Kind::GpuWrites,
        Kind::Submissions,
    ]
    .into_iter()
    .filter(|kind| !recording.has(*kind))
    .map(|kind| format!("`contains` lacks {}", kind.name()))
    .collect();
    if let Some((line, kind)) = recording.unknown_list {
        let kind = kind.name();
        lacking.push(format!(
            "line {line} can submit a new list, and `contains` lacks {kind}"
        ));
    }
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
            let why = lacking.join("; ");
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
    if recording.unknown_fences > 0 {
        unchecked.push(format!(
            "{} fences of a submission that is not in the file",
            recording.unknown_fences
        ));
    }
    let mut notes = recording.notes.clone();
    if let Some(found) = checker.facts.contradictions {
        notes.push(format!(
            "{} times a hash differs from the one before, although no write lies in between, first \
             in line {} after line {}; nothing is certain about what these ranges held",
            found.count, found.second, found.first
        ));
    }
    Report {
        name: recording.name.clone(),
        notes,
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
