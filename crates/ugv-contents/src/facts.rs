//! What the hashes in a recording prove, and which states they say something about.

use crate::names::{NOTHING, Named, Names, Val, ZEROS};
use crate::record::{Does, Kind};
use crate::space::{Piece, Touched};
use crate::state::{Sets, State};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

/// The names in a range, each with its offset from the beginning. All zeros are the same.
type Signature = Vec<(u64, Named)>;

/// Stands for a signature. A long one, for each hash of a large range, would need much memory.
type Print = [u64; 2];

/// What is known about the bytes that belong to a signature.
#[derive(Clone, Copy, Default)]
struct Known {
    hash: Option<u32>,
    zeros: Option<bool>,
    /// The line that said so first.
    line: u32,
    /// A later hash of the same state was another one.
    is_broken: bool,
}

impl Known {
    fn contradicts(self, other: Self) -> bool {
        let hashes = self.hash.zip(other.hash);
        let zeros = self.zeros.zip(other.zeros);
        hashes.is_some_and(|(a, b)| a != b) || zeros.is_some_and(|(a, b)| a != b)
    }
}

/// How many hashes contradict an earlier one, and the lines of the first two that do.
#[derive(Clone, Copy)]
pub(crate) struct Contradictions {
    pub count: u64,
    pub first: u32,
    pub second: u32,
}

#[derive(Default)]
pub(crate) struct Facts {
    known: HashMap<((u64, u64), Print), Known>,
    /// All ranges with a hash.
    hashed: Touched,
    /// The bytes of these names that a hash perhaps covered, where they belong.
    touched: HashMap<Val, Touched>,
    /// Ranges with a hash of something that nobody knows. It can be any state of them.
    unclear: Touched,
    /// Where these names stand for different bytes, because a write is missing in the recording.
    doubtful: HashMap<Val, Touched>,
    /// The ranges with such hashes. The missing write came before the line `last`, so it can be
    /// newer than any other write there before that line.
    broken: Touched,
    last: u32,
    /// Where any copy went.
    copied: Touched,
    pub contradictions: Option<Contradictions>,
}

impl Facts {
    pub fn new(state: &State) -> Self {
        let mut all = Self::default();
        // Then the memory changes only at a line that says so.
        let recording = &state.recording;
        let stays = recording.memory_writes.is_empty() && recording.has(Kind::WriteBacks);
        for op in &recording.ops {
            if matches!(op.does, Does::FillCopy(_) | Does::GpuCopy(_)) {
                for level in op.level..op.level + op.levels {
                    let (from, to, _) = recording.extent(op, level);
                    all.copied.add(from, to);
                }
            }
        }
        for (range, facts) in &recording.facts {
            all.hashed.add(range.0, range.1);
            let mut last: Option<(u32, Known)> = None;
            for fact in facts {
                state.begin();
                let names = state.names_in(*range, fact.snap, fact.line);
                note(&mut all.touched, state, &names);
                for piece in &names {
                    let of = state.names.borrow();
                    let is_unknown = |name: &Named| of.why(of.base(*name).0).is_some();
                    if piece.what.iter().any(is_unknown) {
                        all.unclear.add(piece.from, piece.to);
                    }
                }
                let mut new = Known {
                    hash: fact.hash,
                    zeros: fact.zeros,
                    line: fact.line,
                    is_broken: false,
                };
                let before = last.replace((fact.snap, new));
                let Some(signature) = Self::signature(state, &names, *range) else {
                    // Nobody knows these bytes, but they can be the same as at the last hash.
                    let before = before.filter(|(snap, known)| {
                        stays && *snap == fact.snap && known.contradicts(new)
                    });
                    if let Some((_, known)) = before {
                        all.contradict(known.line, fact.line, *range);
                        note(&mut all.doubtful, state, &names);
                    }
                    continue;
                };
                let zeros = is_zeros(&signature).then_some(true);
                let was = Known { zeros, ..new };
                let old = all.known.entry((*range, print(&signature)));
                let old = old.or_insert(was);
                if old.contradicts(new) {
                    let first = old.line;
                    // The next hash can contradict this one. But none of them proves anything.
                    *old = Known {
                        is_broken: true,
                        ..new
                    };
                    note(&mut all.doubtful, state, &names);
                    all.contradict(first, fact.line, *range);
                    continue;
                }
                new.line = old.line;
                old.hash = old.hash.or(new.hash);
                old.zeros = old.zeros.or(new.zeros);
            }
        }
        all
    }

    fn contradict(&mut self, first: u32, second: u32, range: (u64, u64)) {
        self.broken.add(range.0, range.1);
        self.last = self.last.max(second);
        let found = self.contradictions.get_or_insert(Contradictions {
            count: 0,
            first,
            second,
        });
        found.count += 1;
        if second < found.second {
            (found.first, found.second) = (first, second);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// Whether a hash covers a part of the place where these bytes belong.
    pub fn has_a_hash(&self, shift: i64, from: u64, to: u64) -> bool {
        let (from, to) = home(shift, from, to);
        self.hashed.overlaps(from, to)
    }

    /// Whether hashes cover all of it.
    pub fn has_all_hashes(&self, shift: i64, from: u64, to: u64) -> bool {
        let (from, to) = home(shift, from, to);
        self.hashed.covers(from, to)
    }

    /// Whether a missing write perhaps changed the bytes with this name.
    pub fn is_doubtful(&self, names: &Names, name: Named, from: u64, to: u64) -> bool {
        // A copy can have brought bytes that were changed on their way, and nobody follows that.
        if self.contradictions.is_some() && self.copied.overlaps(from, to) {
            return true;
        }
        let mut parts = names.parts(name);
        parts.any(|part| {
            overlaps(&self.doubtful, part, from, to)
                || self.broken.overlaps(from, to)
                    // All zeros have the same hashes, also those that are newer.
                    && (names.is_zeros(part.0) || names.line(part.0) < self.last)
        })
    }

    /// Whether some hash says something about these bytes. Then they can be the same as others.
    pub fn is_touched(&self, names: &Names, name: Named, from: u64, to: u64) -> bool {
        let mut parts = names.parts(name);
        parts.any(|(val, shift)| {
            let (a, b) = home(shift, from, to);
            overlaps(&self.touched, (val, shift), from, to) || self.unclear.overlaps(a, b)
        })
    }

    /// The names in a range, if each part has one that is known.
    fn signature(state: &State, names: &Sets, range: (u64, u64)) -> Option<Signature> {
        let mut result: Signature = Vec::new();
        let all = state.names.borrow();
        for piece in names {
            let name = *piece.what.first()?;
            let is_same = |other: &Named| all.is_same(*other, name);
            let base = all.base(name).0;
            let is_unknown = all.why(base).is_some() || base == NOTHING;
            if is_unknown || !piece.what.iter().all(is_same) {
                return None;
            }
            let name = if all.is_zeros(name.0) {
                (ZEROS, 0)
            } else {
                name
            };
            if result.last().is_none_or(|(_, last)| *last != name) {
                result.push((piece.from - range.0, name));
            }
        }
        Some(result)
    }

    /// Whether two states of a range have the same bytes, if hashes of exactly this range or
    /// zeros show it.
    pub fn compare(&self, state: &State, range: (u64, u64), [a, b]: [&Sets; 2]) -> Option<bool> {
        let known = |names: &Sets| {
            let is_doubtful = |piece: &Piece<Vec<Named>>| {
                let all = state.names.borrow();
                let mut what = piece.what.iter();
                what.any(|name| self.is_doubtful(&all, *name, piece.from, piece.to))
            };
            if names.iter().any(is_doubtful) {
                return None;
            }
            let signature = Self::signature(state, names, range)?;
            let known = self.known.get(&(range, print(&signature))).copied();
            let mut known = known.unwrap_or_default();
            if known.is_broken {
                return None;
            }
            known.zeros = known.zeros.or(is_zeros(&signature).then_some(true));
            Some(known)
        };
        let (a, b) = (known(a)?, known(b)?);
        let hashes = a.hash.zip(b.hash).map(|(a, b)| a == b);
        hashes.or_else(|| {
            let zeros = a.zeros.zip(b.zeros)?;
            (zeros != (false, false)).then_some(zeros.0 == zeros.1)
        })
    }
}

/// The addresses where the bytes in this range belong.
fn home(shift: i64, from: u64, to: u64) -> (u64, u64) {
    (
        from.wrapping_add_signed(shift),
        to.wrapping_add_signed(shift),
    )
}

fn overlaps(all: &HashMap<Val, Touched>, (val, shift): Named, from: u64, to: u64) -> bool {
    let (from, to) = home(shift, from, to);
    all.get(&val).is_some_and(|found| found.overlaps(from, to))
}

/// Adds the parts of all these names.
fn note(to: &mut HashMap<Val, Touched>, state: &State, sets: &Sets) {
    let names = state.names.borrow();
    for piece in sets {
        for part in piece.what.iter().flat_map(|name| names.parts(*name)) {
            let (a, b) = home(part.1, piece.from, piece.to);
            to.entry(part.0).or_default().add(a, b);
        }
    }
}

fn is_zeros(signature: &Signature) -> bool {
    signature.len() == 1 && signature[0].1.0 == ZEROS
}

fn print(signature: &Signature) -> Print {
    [0_u8, 1].map(|salt| {
        let mut hasher = DefaultHasher::new();
        (salt, signature).hash(&mut hasher);
        hasher.finish()
    })
}
