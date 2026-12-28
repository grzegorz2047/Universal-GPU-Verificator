//! Names for the bytes in memory.
//!
//! Every write gets a name, and the checker follows names instead of bytes. Two equal names mean
//! equal bytes.

use std::collections::HashMap;

/// Why it is not known whether a read got the right bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    /// The recording lacks a kind of record that could explain it.
    Incomplete,
    /// The read is only possible.
    PossibleRead,
    /// The work waited for a submission that is not in the file.
    UnknownWait,
    /// Two hashes of a range differ, and no write in between was recorded.
    Contradiction,
    /// The order of two queues, or of a queue and the application, is not known.
    Order,
    /// A write is only possible.
    PossibleWrite,
    /// A hash covers one of two states, and no hash shows whether they have the same bytes.
    NoHash,
    /// Nobody knows which part of the level was written or read.
    SomePart,
    /// The range is larger than the level, and only a part of it is wrong.
    Loose,
    /// The level holds a newer state than the one that belongs to the read.
    Newer,
    /// The GPU read the application's memory itself while it was being written.
    WhileRead,
    /// The content comes from before the recording.
    Older,
    /// The content comes from a copy that converts.
    Converts,
    /// The application never wrote to the range.
    NeverWritten,
    /// The recording lacks write-backs, and the GPU has written to the range.
    WriteBacks,
    /// Too many writes could be the last one.
    TooMany,
}

impl Why {
    /// All of them.
    pub const ALL: [Self; 16] = [
        Self::Incomplete,
        Self::PossibleRead,
        Self::UnknownWait,
        Self::Contradiction,
        Self::Order,
        Self::PossibleWrite,
        Self::NoHash,
        Self::SomePart,
        Self::Loose,
        Self::Newer,
        Self::WhileRead,
        Self::Older,
        Self::Converts,
        Self::NeverWritten,
        Self::WriteBacks,
        Self::TooMany,
    ];

    /// A short sentence for the report.
    pub fn words(self) -> &'static str {
        match self {
            Self::Incomplete => "wrong as far as the file shows, but it is not complete",
            Self::PossibleRead => "wrong if it is read, but the read is only possible",
            Self::UnknownWait => "it ran after a submission that is not in the file",
            Self::Contradiction => {
                "a write is missing: two hashes differ, and nothing lies between"
            }
            Self::Order => "the order of the work is not known",
            Self::PossibleWrite => "a write is only possible",
            Self::NoHash => "no two hashes show whether the bytes differ",
            Self::SomePart => "nobody knows which part was written or read",
            Self::Loose => "the range is larger than the level",
            Self::Newer => "the level holds a newer state than the read asked for",
            Self::WhileRead => "the memory was written while the GPU could read it",
            Self::Older => "the content comes from before the recording",
            Self::Converts => "the content comes from a copy that converts",
            Self::NeverWritten => "the application never wrote to the range",
            Self::WriteBacks => "the GPU wrote to the range, and write-backs are not recorded",
            Self::TooMany => "too many writes could be the last one",
        }
    }
}

/// The name of some bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Val(u32);

impl Val {
    /// The name that was given so many names later.
    pub fn later(self, by: u32) -> Self {
        Self(self.0 + by)
    }
}

/// A name, and how far the bytes are from the place where they belong: bytes at address `a`
/// were made for address `a + shift`.
pub(crate) type Named = (Val, i64);

/// What the application's memory holds where nobody wrote yet.
pub(crate) const NEVER: Val = Val(0);
/// What a new level holds.
pub(crate) const NOTHING: Val = Val(1);
pub(crate) const ZEROS: Val = Val(2);
/// From here on, one for each `Why`.
const UNKNOWN: u32 = 3;

pub(crate) const fn unknown(why: Why) -> Val {
    Val(UNKNOWN + why as u32)
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// One of the constants, or bytes that are new.
    Plain,
    /// What was read back, by its number.
    Back(u32),
    /// The bytes of the first one, or those of the second one, which is a write.
    After(Named, Val),
}

struct Entry {
    kind: Kind,
    /// The certain name that is the oldest possibility.
    base: Named,
    /// The line of the write, or 0.
    line: u32,
    /// The write went to a part that nobody knows.
    somewhere: bool,
    /// The write copied bytes, so they can be the same as those with another name.
    moving: bool,
    zeros: bool,
}

/// All names.
pub(crate) struct Names {
    all: Vec<Entry>,
    after: HashMap<(Named, Val), Val>,
}

impl Names {
    pub fn new() -> Self {
        let mut names = Self {
            all: Vec::new(),
            after: HashMap::new(),
        };
        for _ in 0..UNKNOWN as usize + Why::ALL.len() {
            names.add(Kind::Plain, 0);
        }
        names
    }

    fn add(&mut self, kind: Kind, line: u32) -> Val {
        let val = Val(u32::try_from(self.all.len()).expect("fewer than 2^32 names"));
        let base = match kind {
            Kind::After(before, _) => self.base(before),
            _ => (val, 0),
        };
        self.all.push(Entry {
            kind,
            base,
            line,
            somewhere: false,
            moving: false,
            zeros: val == ZEROS,
        });
        val
    }

    /// The name of a new write.
    pub fn write(&mut self, line: u32) -> Val {
        self.add(Kind::Plain, line)
    }

    /// The name of a new write of zeros. They are the same bytes as all others, but newer.
    pub fn zeros(&mut self, line: u32) -> Val {
        let val = self.add(Kind::Plain, line);
        self.all[val.0 as usize].zeros = true;
        val
    }

    pub fn is_zeros(&self, val: Val) -> bool {
        // The names of the next levels of a write are given later than the first one.
        self.all
            .get(val.0 as usize)
            .is_some_and(|entry| entry.zeros)
    }

    /// Whether both names mean the same bytes for certain.
    pub fn is_same(&self, a: Named, b: Named) -> bool {
        a == b || self.is_zeros(a.0) && self.is_zeros(b.0)
    }

    /// The name of a new write to a part that nobody knows.
    pub fn somewhere(&mut self, line: u32) -> Val {
        let val = self.add(Kind::Plain, line);
        self.all[val.0 as usize].somewhere = true;
        val
    }

    /// The name of a copy to a part that nobody knows.
    pub fn moving(&mut self, line: u32) -> Val {
        let val = self.add(Kind::Plain, line);
        self.all[val.0 as usize].moving = true;
        val
    }

    pub fn back(&mut self, number: u32, line: u32) -> Val {
        self.add(Kind::Back(number), line)
    }

    /// What is there after a write that perhaps did not change it.
    pub fn after(&mut self, before: Named, by: Val) -> Val {
        if let Some(val) = self.after.get(&(before, by)) {
            return *val;
        }
        let val = self.add(Kind::After(before, by), self.line(by));
        self.after.insert((before, by), val);
        val
    }

    /// The certain name that is the oldest possibility.
    pub fn base(&self, (val, shift): Named) -> Named {
        if (val.0 as usize) >= self.all.len() {
            return (val, shift);
        }
        let (base, own) = self.all[val.0 as usize].base;
        (base, own + shift)
    }

    /// The line of the write that this name comes from.
    pub fn line(&self, val: Val) -> u32 {
        self.all[val.0 as usize].line
    }

    pub fn why(&self, val: Val) -> Option<Why> {
        let index = val.0.checked_sub(UNKNOWN)?;
        Why::ALL.get(index as usize).copied()
    }

    pub fn back_number(&self, val: Val) -> Option<u32> {
        match self.all[val.0 as usize].kind {
            Kind::Back(number) => Some(number),
            _ => None,
        }
    }

    /// The writes after the base that perhaps changed it, the newest one first.
    pub fn writes(&self, val: Val) -> impl Iterator<Item = Val> + '_ {
        let mut now = val;
        std::iter::from_fn(move || match self.all[now.0 as usize].kind {
            Kind::After((before, _), by) => {
                now = before;
                Some(by)
            }
            _ => None,
        })
    }

    /// The base, and the writes that perhaps changed it.
    pub fn parts(&self, name: Named) -> impl Iterator<Item = Named> + '_ {
        let writes = self.writes(name.0).map(move |by| (by, name.1));
        writes.chain([self.base(name)])
    }

    /// Whether nobody knows to which part the newest write went.
    pub fn is_somewhere(&self, val: Val) -> bool {
        let by = self.writes(val).next();
        by.is_some_and(|by| self.all[by.0 as usize].somewhere)
    }

    /// Whether a copy perhaps brought bytes that have another name, too.
    pub fn is_moved(&self, val: Val) -> bool {
        self.writes(val).any(|by| self.all[by.0 as usize].moving)
    }

    /// Whether both have a write in common that perhaps made them equal.
    pub fn share_a_write(&self, a: Val, b: Val) -> bool {
        // The numbers of the writes fall along both chains, since each one was named later than
        // the one before it. Only the work of several queues can be named in another order.
        let mut others: Vec<Val> = self.writes(b).collect();
        if others.is_empty() {
            return false;
        }
        others.sort_unstable();
        self.writes(a).any(|by| others.binary_search(&by).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_has_its_own_name() {
        let names = Names::new();
        for why in Why::ALL {
            assert_eq!(names.why(unknown(why)), Some(why));
        }
        assert_eq!(names.why(ZEROS), None);
    }

    #[test]
    fn a_chain_of_possible_writes_keeps_its_base() {
        let mut names = Names::new();
        let [a, b, c] = [1, 2, 3].map(|line| names.write(line));
        let ab = names.after((a, 5), b);
        let abc = names.after((ab, 2), c);
        assert_eq!(names.after((ab, 2), c), abc);
        assert_eq!(names.base((abc, 1)), (a, 8));
        assert_eq!(names.writes(abc).collect::<Vec<_>>(), [c, b]);
        assert!(names.share_a_write(abc, ab));
        assert!(!names.share_a_write(abc, a));
    }
}
