//! What a recording says, in a compact form.

use crate::line::Moment;
use crate::names::{Names, Val};
use crate::space::{Cell, Piece};
use std::collections::{BTreeMap, HashMap};

/// A kind of record that a recording can contain completely.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Textures,
    Writes,
    Fills,
    GpuWrites,
    WriteBacks,
    Reads,
    Submissions,
    Waits,
    Fences,
}

impl Kind {
    pub const ALL: [(Self, &'static str); 9] = [
        (Self::Textures, "textures"),
        (Self::Writes, "writes"),
        (Self::Fills, "fills"),
        (Self::GpuWrites, "gpu-writes"),
        (Self::WriteBacks, "write-backs"),
        (Self::Reads, "reads"),
        (Self::Submissions, "submissions"),
        (Self::Waits, "waits"),
        (Self::Fences, "fences"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

/// Which part of a level is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Part {
    All,
    /// Nobody knows.
    Some,
    /// From and to, counted from the beginning of the level.
    Range(u64, u64),
}

pub(crate) struct Texture {
    pub id: u64,
    pub name: Option<String>,
    /// Its first level in the list of all levels.
    pub first: u32,
    pub loose: bool,
    pub older: bool,
}

impl Texture {
    /// Its name, ready to follow a number.
    pub fn quoted(&self) -> String {
        let name = self.name.as_ref();
        name.map(|name| format!(" \"{name}\"")).unwrap_or_default()
    }
}

/// A level of a texture, with its range in the application's memory.
#[derive(Clone, Copy)]
pub(crate) struct Level {
    pub from: u64,
    pub to: u64,
    pub texture: u32,
    /// The number of its range. Equal ranges have the same.
    pub range: u32,
}

/// What a recorded piece of work does. The number points into the list with the details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Does {
    Read,
    PossibleRead,
    /// Fills a level from the application's memory, as it was in the line of the record.
    FillMemory,
    /// The same, but the GPU reads the memory itself.
    FillWhenRun,
    FillStage(u32),
    FillZeros,
    FillNothing,
    FillCopy(u32),
    /// The program did something with a texture that the file does not describe.
    FillUnknown,
    GpuWrite,
    GpuZeros,
    GpuCopy(u32),
    /// The GPU copies the level into a buffer.
    ReadBack,
    /// The GPU writes into the application's memory.
    MemoryWrite(u32),
}

impl Does {
    pub fn is_read(self) -> bool {
        matches!(self, Self::Read | Self::PossibleRead)
    }

    pub fn is_fill(self) -> bool {
        matches!(
            self,
            Self::FillMemory
                | Self::FillWhenRun
                | Self::FillStage(_)
                | Self::FillZeros
                | Self::FillNothing
                | Self::FillCopy(_)
                | Self::FillUnknown
        )
    }

    /// Whether the application's own work changes a level.
    pub fn is_gpu_write(self) -> bool {
        matches!(self, Self::GpuWrite | Self::GpuZeros | Self::GpuCopy(_))
    }
}

/// What became of recorded work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Open,
    Discarded,
    Submitted,
}

/// A recorded piece of work.
#[derive(Clone, Copy)]
pub(crate) struct Op {
    pub does: Does,
    pub fate: Fate,
    pub line: u32,
    /// The first of its levels, in the list of all levels.
    pub level: u32,
    pub levels: u32,
    /// Points into the list of parts.
    pub part: u32,
    /// The snapshots of its levels begin here, one for each, if it has any.
    pub snaps: u32,
}

/// A piece of work each time it was submitted.
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub op: u32,
    pub unit: u32,
    pub snaps: u32,
    /// The name of what it writes into its first level; the next levels have the names after it.
    /// Reads and fills have none.
    pub val: Val,
    /// The line that counts for the application's memory.
    pub line: u32,
}

/// One `submitted`.
pub(crate) struct Unit {
    pub queue: usize,
    pub line: u32,
    pub submission: u64,
    /// Its first piece of work; the next unit begins where it ends.
    pub first: u32,
}

/// Where a copy comes from.
#[derive(Clone, Copy)]
pub(crate) struct Source {
    /// The level that belongs to the first level of the copy.
    pub level: u32,
    /// How far the copied range begins after the beginning of that level.
    pub from: u64,
    pub converts: bool,
}

pub(crate) struct Stage {
    pub from: u64,
    pub to: u64,
    pub line: u32,
    pub snap: u32,
}

/// The program writes what the GPU copied into the application's memory.
pub(crate) struct Back {
    /// The piece of work that made the copy.
    pub op: u32,
    pub line: u32,
}

/// Work on the GPU that writes into the application's memory.
pub(crate) struct MemoryWrite {
    pub from: u64,
    pub to: u64,
    pub possible: bool,
    pub zeros: bool,
}

/// What is known about the bytes in a range at one moment.
pub(crate) struct Fact {
    pub line: u32,
    /// Equal numbers are equal hashes.
    pub hash: Option<u32>,
    pub zeros: Option<bool>,
    pub snap: u32,
    /// Whether this is also what the application's memory should hold.
    pub should: bool,
}

/// Between two lines, a range came back to the bytes that it had. What happened to it in between
/// is not certain, even if it was called so.
pub(crate) struct Loop {
    pub from: u64,
    pub to: u64,
    pub after: u32,
    pub until: u32,
    pub val: Val,
    /// The GPU wrote there, too, so that even the name is not certain.
    pub gpu: bool,
}

pub(crate) struct Decision {
    pub line: u32,
    /// The first and the last level, in the list of all levels.
    pub levels: [u32; 2],
    pub what: String,
    pub why: Option<String>,
    pub other: Option<u32>,
}

/// A wait of a queue for a submission of another one.
pub(crate) struct Wait {
    /// The unit that has to wait.
    pub unit: u32,
    pub awaited: usize,
    pub submission: u64,
}

/// A recording, ready to be checked.
pub struct Recording {
    /// What the report calls it.
    pub name: String,
    pub(crate) notes: Vec<String>,
    /// Whether each kind of record is complete, by its number.
    pub(crate) has: [bool; 9],
    pub(crate) dropped: u64,
    /// Whether the last line is there.
    pub(crate) ended: bool,
    pub(crate) moment: Moment,
    pub(crate) names: Names,
    pub(crate) textures: Vec<Texture>,
    pub(crate) levels: Vec<Level>,
    pub(crate) ranges: Vec<(u64, u64)>,
    pub(crate) ops: Vec<Op>,
    pub(crate) parts: Vec<Part>,
    pub(crate) snaps: Vec<Box<[Piece<Cell>]>>,
    /// The snapshots of the levels of all work, in a row.
    pub(crate) level_snaps: Vec<u32>,
    pub(crate) sources: Vec<Source>,
    pub(crate) stages: Vec<Stage>,
    pub(crate) backs: Vec<Back>,
    pub(crate) memory_writes: Vec<MemoryWrite>,
    pub(crate) queues: Vec<u32>,
    pub(crate) units: Vec<Unit>,
    pub(crate) runs: Vec<Run>,
    pub(crate) waits: Vec<Wait>,
    /// The line, the queue and the number of each submission that was finished.
    pub(crate) fences: Vec<(u32, usize, u64)>,
    /// What the program's processor wrote: the line, from, to.
    pub(crate) writes: Vec<(u32, u64, u64)>,
    /// What is known about each range that has a hash, in the order of the file.
    pub(crate) facts: BTreeMap<(u64, u64), Vec<Fact>>,
    /// Names that turned out to be other names, in these ranges.
    pub(crate) aliases: HashMap<Val, Vec<(u64, u64, Val)>>,
    pub(crate) loops: Vec<Loop>,
    pub(crate) decisions: Vec<Decision>,
    /// The line and the number of each frame.
    pub(crate) frames: Vec<(u32, u64)>,
    /// How many records named a texture that is not described.
    pub(crate) unknown: u64,
    /// Whether one of these was a write by the GPU.
    pub(crate) unknown_write: bool,
}

impl Recording {
    /// Whether this kind of record is complete.
    pub(crate) fn has(&self, kind: Kind) -> bool {
        self.dropped == 0 && self.has[kind as usize]
    }

    pub(crate) fn has_an_end(&self) -> bool {
        self.ended && self.dropped == 0
    }

    /// The runs of a unit.
    pub(crate) fn runs_of(&self, unit: u32) -> std::ops::Range<u32> {
        let next = self.units.get(unit as usize + 1);
        let end = next.map_or(self.runs.len(), |next| next.first as usize);
        self.units[unit as usize].first..u32::try_from(end).expect("fewer than 2^32 runs")
    }

    /// The ranges of all levels that a run works on.
    pub(crate) fn op_ranges(&self, run: u32) -> Vec<(u64, u64)> {
        let op = &self.ops[self.runs[run as usize].op as usize];
        let levels = &self.levels[op.level as usize..(op.level + op.levels) as usize];
        levels.iter().map(|level| (level.from, level.to)).collect()
    }

    /// The range of addresses that a piece of work means in one of its levels, and whether nobody
    /// knows which part of it.
    pub(crate) fn extent(&self, op: &Op, level: u32) -> (u64, u64, bool) {
        let Level { from, to, .. } = self.levels[level as usize];
        match self.parts[op.part as usize] {
            Part::All => (from, to, false),
            Part::Some => (from, to, true),
            Part::Range(a, b) => (from + a, from + b, false),
        }
    }

    pub(crate) fn frame(&self, line: u32) -> Option<u64> {
        let next = self.frames.partition_point(|(at, _)| *at <= line);
        self.frames[..next].last().map(|(_, frame)| *frame)
    }
}
