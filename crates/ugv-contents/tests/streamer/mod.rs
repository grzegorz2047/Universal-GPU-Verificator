//! A small program that streams textures, with an application that uses it.
//!
//! The application has textures with levels, small ones packed closely behind each other, textures
//! that lie on levels of others that nobody reads, two textures on one range, views that grow finer
//! and coarser, textures that go out of use and come back, targets that the GPU draws, and copies.
//! The program keeps a copy of each texture on the GPU and decides what to send, and when.

#![allow(dead_code)]

use crate::machine::{Machine, Notice, Part, Rng, Work, blocks};
use std::collections::BTreeSet;

/// How a correct program can work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Sends every level of every texture as soon as it is written.
    Everything,
    /// Sends what the views need, on a queue of its own, before the frame.
    Needed,
    /// Sends in the same list, just before the read.
    Late,
    /// Like `Late`, but copies from another texture on the same range if it can.
    Share,
}

pub const STRATEGIES: [Strategy; 4] = [
    Strategy::Everything,
    Strategy::Needed,
    Strategy::Late,
    Strategy::Share,
];

/// Mistakes that can be switched on, one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake {
    /// A texture counts as replaced as soon as another one overlaps its whole range.
    ReplacedByOverlap,
    /// A level that is written before a view needs it is left out, and nobody sends it later.
    WrittenBeforeTheView,
    /// Of two textures that become active at the same moment, only the older one is sent.
    OlderWins,
    /// Only the newer one is sent.
    NewerWins,
    /// A texture that comes back into use is marked as sent, but was not.
    BackButNotSent,
    /// An upload is thrown away after a second check and stays marked as done.
    TakenOffTheList,
    /// The upload read the memory, the application writes, and the new state is marked as sent.
    MarkedTooNew,
    /// A copy reads a level that no view reads, and that was therefore never sent.
    CopyOfUnsent,
    /// A write by the GPU is overwritten by an old upload.
    OldOverGpuWrite,
    /// The draws do not wait for the queue that does the uploads.
    DrawsDoNotWait,
    /// The uploads do not wait for the draws before them, which still use the old state.
    UploadsDoNotWait,
    /// The newest state is only on the GPU, in another texture, but the upload takes the memory.
    MemoryOlderThanGpu,
    /// The copy for the write-back is made before the draw that it should bring back.
    ReadBackTooEarly,
    /// A staged copy ends one cell too early.
    StagedTooShort,
    /// There are two places for staged copies, and they are used again while they are still needed.
    StageReused,
    /// The loop over the levels of a view ends before the last one.
    LastLevelForgotten,
    /// A new texture takes over what an older one with the same address and size holds.
    SameAddress,
    /// The end of a write is rounded down to a block of four cells.
    WriteRoundedDown,
    /// If a level was written several times, only the part of the last write is sent.
    OnlyTheLastWrite,
    /// The GPU takes the bytes from the memory when it runs, and they may have changed by then.
    ReadWhenRun,
    /// New data for a level that is already there is sent behind the draw that needs it.
    UploadBehindTheDraw,
    /// After a draw all levels are marked as sent, also those that the view does not show.
    WholeTextureMarked,
    /// Textures on the same cells share a mark for changes, and the first upload removes it.
    SharedChangeMark,
    /// The program thinks that the small levels stay on the GPU when a texture is evicted.
    TailThoughtToStay,
}

/// More mistakes, with other causes than the ones in `MISTAKES`.
pub const MORE: [Mistake; 15] = [
    Mistake::DrawsDoNotWait,
    Mistake::UploadsDoNotWait,
    Mistake::MemoryOlderThanGpu,
    Mistake::ReadBackTooEarly,
    Mistake::StagedTooShort,
    Mistake::StageReused,
    Mistake::LastLevelForgotten,
    Mistake::SameAddress,
    Mistake::WriteRoundedDown,
    Mistake::OnlyTheLastWrite,
    Mistake::ReadWhenRun,
    Mistake::UploadBehindTheDraw,
    Mistake::WholeTextureMarked,
    Mistake::SharedChangeMark,
    Mistake::TailThoughtToStay,
];

pub const MISTAKES: [Mistake; 9] = [
    Mistake::ReplacedByOverlap,
    Mistake::WrittenBeforeTheView,
    Mistake::OlderWins,
    Mistake::NewerWins,
    Mistake::BackButNotSent,
    Mistake::TakenOffTheList,
    Mistake::MarkedTooNew,
    Mistake::CopyOfUnsent,
    Mistake::OldOverGpuWrite,
];

const CELLS: usize = 768;
const AREA: usize = 64;
const AREAS: usize = CELLS / AREA;
/// The queue for draws, and the one for uploads.
const DRAWS: usize = 0;
const UPLOADS: usize = 1;

/// What the program knows about one texture.
pub struct Cached {
    /// Its number in the machine.
    pub texture: usize,
    pub levels: Vec<(usize, usize)>,
    /// For each level the state of the memory that it holds, if any.
    pub sent: Vec<Option<u64>>,
    /// The bytes that the memory had then. A real program would keep a hash.
    pub bytes: Vec<Option<Vec<u64>>>,
    /// The first level that a view needs, if there is a view.
    pub view: Option<usize>,
    /// The program thinks that nobody needs it any more.
    pub ended: bool,
    /// Its memory on the GPU was given to others.
    pub evicted: bool,
    pub last_used: usize,
    /// The frame in which it became active.
    pub born: usize,
    /// A copy of each level that was staged early: its number, and the state of the memory.
    pub staged: Vec<Option<(u64, u64)>>,
}

/// The program.
pub struct Program {
    pub m: Machine,
    pub strategy: Strategy,
    pub mistake: Option<Mistake>,
    /// Counts all writes to the application's memory.
    pub now: u64,
    /// When each cell was written last.
    pub written: Vec<u64>,
    /// The texture and level that has the newest state of a cell, if the GPU wrote it.
    pub on_gpu: Vec<Option<(usize, usize)>>,
    pub cached: Vec<Cached>,
    pub frame: usize,
    /// The open lists: draws, uploads.
    pub lists: [u64; 2],
    pub used: [bool; 2],
    pub submissions: [u64; 2],
    pub stage: u64,
    /// So many cells of textures fit on the GPU.
    pub budget: usize,
    /// Work that a mistake left out or did wrong.
    pub slips: u64,
}

impl Program {
    pub fn new(seed: u64, strategy: Strategy, mistake: Option<Mistake>) -> Self {
        Self {
            m: Machine::new(seed, CELLS, 2, false),
            strategy,
            mistake,
            now: 1,
            written: vec![1; CELLS],
            on_gpu: vec![None; CELLS],
            cached: Vec::new(),
            frame: 0,
            lists: [1, 1],
            used: [false; 2],
            submissions: [0; 2],
            stage: 0,
            budget: 180,
            slips: 0,
        }
    }

    pub fn has(&self, mistake: Mistake) -> bool {
        self.mistake == Some(mistake)
    }

    /// The whole range of a texture, from its first to its last cell.
    fn whole(&self, texture: usize) -> (usize, usize) {
        let levels = &self.cached[texture].levels;
        let from = levels.iter().map(|level| level.0).min().unwrap();
        (from, levels.iter().map(|level| level.1).max().unwrap())
    }

    fn work(&mut self, queue: usize, work: Work, texture: usize, level: usize) {
        let list = Some(self.lists[queue]);
        self.used[queue] = true;
        let texture = self.cached[texture].texture;
        self.m
            .work((queue, list), work, texture, (level, 1), Part::All);
    }

    /// Submits the open list of a queue. Work on the other queue that was submitted before is
    /// waited for.
    fn submit(&mut self, queue: usize) {
        if !std::mem::take(&mut self.used[queue]) {
            return;
        }
        let other = 1 - queue;
        let forgets = if queue == DRAWS {
            Mistake::DrawsDoNotWait
        } else {
            Mistake::UploadsDoNotWait
        };
        if self.submissions[other] > 0 {
            if self.has(forgets) {
                self.slips += 1;
            } else {
                self.m.wait(queue, other, self.submissions[other]);
            }
        }
        self.submissions[queue] += 1;
        let list = Some(self.lists[queue]);
        self.m
            .submit(queue, self.submissions[queue], &[list], false);
        self.lists[queue] += 1;
    }

    /// Waits for the GPU.
    fn wait_for_all(&mut self) {
        self.submit(UPLOADS);
        self.submit(DRAWS);
        self.m.finish();
        for queue in [DRAWS, UPLOADS] {
            while self.m.fence(queue) {}
        }
    }

    /// Brings what the GPU wrote back into the application's memory, if it is in this range.
    fn write_back(&mut self, (from, to): (usize, usize)) {
        let levels: BTreeSet<_> = self.on_gpu[from..to].iter().flatten().copied().collect();
        if levels.is_empty() {
            return;
        }
        let mut queue = DRAWS;
        if self.has(Mistake::ReadBackTooEarly) {
            // The other queue is submitted first, and the open list of draws comes after it.
            queue = UPLOADS;
            self.slips += u64::from(self.used[DRAWS]);
        }
        let mut stages = Vec::new();
        for (texture, level) in &levels {
            self.stage += 1;
            stages.push(self.stage);
            self.work(queue, Work::ReadBack(self.stage), *texture, *level);
        }
        self.wait_for_all();
        for stage in stages {
            self.m.write_back(stage);
        }
        for cell in &mut self.on_gpu {
            if cell.is_some_and(|level| levels.contains(&level)) {
                *cell = None;
            }
        }
    }

    pub fn is_valid(&self, texture: usize, level: usize) -> bool {
        let cached = &self.cached[texture];
        let (from, to) = cached.levels[level];
        let newest = self.written[from..to].iter().max().unwrap();
        cached.sent[level].is_some_and(|sent| sent >= *newest)
    }

    /// Notes that a level holds the newest state now.
    fn mark(&mut self, texture: usize, level: usize) {
        self.cached[texture].sent[level] = Some(self.now);
        let (from, to) = self.cached[texture].levels[level];
        let is_free = self.on_gpu[from..to].iter().all(Option::is_none);
        self.cached[texture].bytes[level] = is_free.then(|| self.m.real[from..to].to_vec());
        if !self.has(Mistake::SharedChangeMark) {
            return;
        }
        let (from, to) = self.cached[texture].levels[level];
        for other in 0..self.cached.len() {
            for level in 0..self.cached[other].levels.len() {
                let (a, b) = self.cached[other].levels[level];
                let was_sent = self.cached[other].sent[level].is_some();
                if a < to && from < b && was_sent && !self.is_valid(other, level) {
                    self.slips += 1;
                    self.cached[other].sent[level] = Some(self.now);
                }
            }
        }
    }

    /// A write into the same block says little about a level. If its bytes are still those that were
    /// sent, a program that knows only blocks finds out with a hash.
    fn is_unchanged(&mut self, texture: usize, level: usize) -> bool {
        let cached = &self.cached[texture];
        let (from, to) = cached.levels[level];
        let is_free = self.on_gpu[from..to].iter().all(Option::is_none);
        let bytes = cached.bytes[level].as_deref();
        let is_same = bytes == Some(&self.m.real[from..to]);
        if self.m.notice == Notice::Exact || cached.sent[level].is_none() || !is_free || !is_same {
            return false;
        }
        self.m.hash((from, to), false);
        self.mark(texture, level);
        true
    }

    /// The number for a new staged copy.
    fn new_stage(&mut self) -> u64 {
        self.stage += 1;
        if !self.has(Mistake::StageReused) {
            return self.stage;
        }
        let place = 1_000_000 + self.stage % 2;
        let mut waiting = self.cached.iter().flat_map(|cached| &cached.staged);
        let is_needed = waiting.any(|staged| staged.is_some_and(|(stage, _)| stage == place));
        self.slips += u64::from(is_needed);
        place
    }

    /// Sends only the cells of a level that were written last.
    fn send_last_write(&mut self, texture: usize, level: usize, queue: usize, sent: u64) {
        let (from, to) = self.cached[texture].levels[level];
        let cells = &self.written[from..to];
        let newest = *cells.iter().max().unwrap();
        let first = cells.iter().position(|at| *at == newest).unwrap();
        let end = 1 + cells.iter().rposition(|at| *at == newest).unwrap();
        let mut others = cells[..first].iter().chain(&cells[end..]);
        let is_missed = others.any(|at| *at > sent);
        self.slips += u64::from(is_missed);
        let place = (queue, Some(self.lists[queue]));
        self.used[queue] = true;
        let id = self.cached[texture].texture;
        let part = Part::Cells(first, end);
        self.m.work(place, Work::FillMemory, id, (level, 1), part);
        self.mark(texture, level);
    }

    /// Makes sure that a level holds the newest state. `queue` is where the work goes.
    pub fn ensure(&mut self, texture: usize, level: usize, queue: usize) {
        if self.is_valid(texture, level) {
            return;
        }
        if self.cached[texture].ended {
            self.slips += 1;
            let id = self.cached[texture].texture;
            self.m
                .decided(id, (level, level), "left-out", "the texture has ended");
            return;
        }
        if self.is_unchanged(texture, level) {
            return;
        }
        let range = self.cached[texture].levels[level];
        let mut on_gpu = self.on_gpu[range.0..range.1]
            .iter()
            .flatten()
            .next()
            .copied();
        if on_gpu.is_some() && self.has(Mistake::MemoryOlderThanGpu) {
            self.slips += 1;
            on_gpu = None;
        }
        let same = |program: &Self, (t, l): (usize, usize)| {
            program.cached[t].levels[l] == range && (t, l) != (texture, level)
        };
        let mut source =
            on_gpu.filter(|other| same(self, *other) && self.is_valid(other.0, other.1));
        if self.has(Mistake::ReadBackTooEarly) {
            // This program always takes the way through the memory.
            source = None;
        }
        if source.is_none() && self.strategy == Strategy::Share {
            let others = (0..self.cached.len()).flat_map(|t| {
                let levels = 0..self.cached[t].levels.len();
                levels.map(move |l| (t, l))
            });
            let mut others = others.filter(|other| same(self, *other));
            source =
                others.find(|(t, l)| self.is_valid(*t, *l) && self.cached[*t].sent[*l].is_some());
        }
        if let Some((other, from)) = source {
            let other = self.cached[other].texture;
            self.work(queue, Work::FillCopy(other, from, 0, false), texture, level);
            self.mark(texture, level);
            return;
        }
        if on_gpu.is_some() {
            self.write_back(range);
        }
        if self.has(Mistake::OnlyTheLastWrite)
            && let Some(sent) = self.cached[texture].sent[level]
        {
            self.send_last_write(texture, level, queue, sent);
            return;
        }
        if let Some((stage, state)) = self.cached[texture].staged[level].take() {
            let newest = *self.written[range.0..range.1].iter().max().unwrap();
            let is_new = state >= newest;
            if is_new || self.has(Mistake::MarkedTooNew) {
                self.slips += u64::from(!is_new);
                self.work(queue, Work::FillStage(stage), texture, level);
                self.mark(texture, level);
                return;
            }
        }
        if self.has(Mistake::TakenOffTheList) && self.m.rng.one_in(8) {
            // The upload has a list of its own, and that is thrown away.
            self.slips += 1;
            let list = Some(1_000_000 + self.slips);
            let id = self.cached[texture].texture;
            self.m
                .work((queue, list), Work::FillMemory, id, (level, 1), Part::All);
            self.m.discard(queue, list);
            self.cached[texture].sent[level] = Some(self.now);
            return;
        }
        let work = if self.has(Mistake::StageReused) {
            let stage = self.new_stage();
            self.m.staged(stage, range);
            Work::FillStage(stage)
        } else if self.has(Mistake::ReadWhenRun) {
            self.slips += 1;
            Work::FillWhenRun
        } else {
            Work::FillMemory
        };
        self.work(queue, work, texture, level);
        self.mark(texture, level);
    }

    /// Gives a texture memory on the GPU, and takes it from others if there is too little.
    fn make_room(&mut self, texture: usize) {
        self.cached[texture].last_used = self.frame;
        if self.cached[texture].evicted {
            self.cached[texture].evicted = false;
            if self.has(Mistake::BackButNotSent) {
                self.slips += 1;
                let now = self.now;
                self.cached[texture].sent.fill(Some(now));
            }
        }
        let size = |cached: &Cached| cached.levels.iter().map(|(a, b)| b - a).sum::<usize>();
        loop {
            let there = self.cached.iter().filter(|cached| !cached.evicted);
            if there.map(size).sum::<usize>() <= self.budget {
                return;
            }
            let old = (0..self.cached.len())
                .filter(|other| {
                    let cached = &self.cached[*other];
                    let holds_gpu = self.on_gpu.iter().flatten().any(|(t, _)| t == other);
                    !cached.evicted && cached.last_used < self.frame && !holds_gpu
                })
                .min_by_key(|other| self.cached[*other].last_used);
            let Some(old) = old else { return };
            for level in 0..self.cached[old].levels.len() {
                self.work(DRAWS, Work::FillNothing, old, level);
            }
            let keeps_small = self.has(Mistake::TailThoughtToStay);
            let cached = &mut self.cached[old];
            cached.evicted = true;
            for (sent, (a, b)) in cached.sent.iter_mut().zip(&cached.levels) {
                if keeps_small && b - a <= 2 && sent.is_some() {
                    self.slips += 1;
                } else {
                    *sent = None;
                }
            }
        }
    }

    /// Fills a new texture with what an older one with the same levels holds, old or not.
    fn take_over(&mut self, new: usize) {
        let old = (0..new).rev().find(|old| {
            let old = &self.cached[*old];
            !old.evicted && old.levels == self.cached[new].levels
        });
        let Some(old) = old else { return };
        let source = self.cached[old].texture;
        for level in 0..self.cached[old].levels.len() {
            if self.cached[old].sent[level].is_some() {
                self.slips += u64::from(!self.is_valid(old, level));
                self.work(DRAWS, Work::FillCopy(source, level, 0, false), new, level);
                self.mark(new, level);
            }
        }
    }

    /// The application made a texture.
    pub fn create(&mut self, id: u64, levels: &[(usize, usize)]) -> usize {
        let texture = self.m.texture(id, levels, None, false);
        self.cached.push(Cached {
            texture,
            levels: levels.to_vec(),
            sent: vec![None; levels.len()],
            bytes: vec![None; levels.len()],
            view: None,
            ended: false,
            evicted: false,
            last_used: self.frame,
            born: self.frame,
            staged: vec![None; levels.len()],
        });
        let new = self.cached.len() - 1;
        self.make_room(new);
        if self.has(Mistake::SameAddress) {
            self.take_over(new);
        }
        if self.has(Mistake::ReplacedByOverlap) {
            let (from, to) = self.whole(new);
            for old in 0..new {
                let (a, b) = self.whole(old);
                if a < to && from < b && !self.cached[old].ended {
                    self.cached[old].ended = true;
                    let id = self.cached[old].texture;
                    let last = self.cached[old].levels.len() - 1;
                    self.m
                        .decided(id, (0, last), "ended", "another texture lies on it");
                }
            }
        }
        new
    }

    /// The application needs a texture from this level on, or not any more.
    pub fn view(&mut self, texture: usize, level: Option<usize>) {
        if self.cached[texture].view.is_none() && level.is_some() {
            self.cached[texture].born = self.frame;
        }
        self.cached[texture].view = level;
    }

    /// What the program knows about a write to this range.
    pub fn noticed(&self, range: (usize, usize)) -> (usize, usize) {
        match self.m.notice {
            Notice::Exact => range,
            _ => blocks(range),
        }
    }

    /// The application is about to write.
    pub fn before_write(&mut self, range: (usize, usize)) {
        let (from, to) = self.noticed(range);
        // What the GPU wrote around it must not be lost.
        let mut levels = self.on_gpu[from..to].iter().flatten();
        let inside = |(t, l): &(usize, usize)| {
            let (a, b) = self.cached[*t].levels[*l];
            self.m.notice == Notice::Exact && from <= a && b <= to
        };
        if !levels.all(inside) {
            self.write_back((from, to));
        }
    }

    /// The application wrote.
    pub fn after_write(&mut self, range: (usize, usize)) {
        let (from, to) = self.noticed(range);
        self.now += 1;
        let mut end = to;
        if self.has(Mistake::WriteRoundedDown) {
            end = from.max(to - to % 4);
            self.slips += u64::from(end < to);
        }
        self.written[from..end].fill(self.now);
        self.on_gpu[from..to].fill(None);
        if self.has(Mistake::WrittenBeforeTheView) {
            for cached in &mut self.cached {
                for (level, (a, b)) in cached.levels.iter().enumerate() {
                    let is_seen = cached.view.is_some_and(|view| view <= level);
                    if *a < to && from < *b && !is_seen && cached.sent[level] < Some(self.now) {
                        cached.sent[level] = Some(self.now);
                        self.slips += 1;
                    }
                }
            }
        }
        if self.strategy == Strategy::Everything {
            self.send_all();
        } else {
            self.stage_early((from, to));
        }
    }

    fn send_all(&mut self) {
        for texture in 0..self.cached.len() {
            if self.cached[texture].evicted {
                continue;
            }
            for level in 0..self.cached[texture].levels.len() {
                let (from, to) = self.cached[texture].levels[level];
                if self.on_gpu[from..to].iter().all(Option::is_none) {
                    self.ensure(texture, level, DRAWS);
                }
            }
        }
    }

    pub fn begin_frame(&mut self, frame: usize) {
        self.frame = frame;
        self.m.frame(frame);
    }

    /// The application is done with its changes and begins to draw.
    pub fn prepare(&mut self) {
        let [older, newer] = [Mistake::OlderWins, Mistake::NewerWins].map(|m| self.has(m));
        if older || newer {
            for new in 0..self.cached.len() {
                for old in 0..new {
                    let born = [old, new].map(|t| self.cached[t].born);
                    if born != [self.frame; 2] {
                        continue;
                    }
                    let [(a, b), (c, d)] = [old, new].map(|t| self.whole(t));
                    let loser = if older { new } else { old };
                    if a < d && c < b && !self.cached[loser].ended {
                        self.cached[loser].ended = true;
                        let id = self.cached[loser].texture;
                        let last = self.cached[loser].levels.len() - 1;
                        self.m
                            .decided(id, (0, last), "ended", "the other one owns the range");
                    }
                }
            }
        }
        if self.strategy != Strategy::Needed {
            return;
        }
        // The draws before have to be submitted, since the uploads wait for them.
        self.submit(DRAWS);
        for texture in 0..self.cached.len() {
            let Some(view) = self.cached[texture].view else {
                continue;
            };
            self.make_room(texture);
            self.submit(DRAWS);
            for level in view..self.end_of_levels(texture) {
                self.ensure(texture, level, UPLOADS);
            }
        }
        self.submit(UPLOADS);
    }

    /// Where the loop over the levels that a view needs ends.
    fn end_of_levels(&mut self, texture: usize) -> usize {
        let levels = self.cached[texture].levels.len();
        if self.has(Mistake::LastLevelForgotten) && levels > 1 {
            self.slips += u64::from(!self.is_valid(texture, levels - 1));
            return levels - 1;
        }
        levels
    }

    /// The application draws with a texture.
    pub fn draw(&mut self, texture: usize) {
        let Some(view) = self.cached[texture].view else {
            return;
        };
        self.make_room(texture);
        let levels = self.cached[texture].levels.len();
        let mut behind = Vec::new();
        for level in view..self.end_of_levels(texture) {
            let was_sent = self.cached[texture].sent[level].is_some();
            let is_change = was_sent && !self.is_valid(texture, level);
            if is_change && self.has(Mistake::UploadBehindTheDraw) {
                self.slips += 1;
                behind.push(level);
            } else {
                self.ensure(texture, level, DRAWS);
            }
        }
        let id = self.cached[texture].texture;
        let work = Work::Read { possible: false };
        let place = (DRAWS, Some(self.lists[DRAWS]));
        self.used[DRAWS] = true;
        self.m
            .work(place, work, id, (view, levels - view), Part::All);
        for level in behind {
            self.ensure(texture, level, DRAWS);
        }
        if self.has(Mistake::WholeTextureMarked) {
            for level in 0..levels {
                self.slips += u64::from(!self.is_valid(texture, level));
                self.cached[texture].sent[level] = Some(self.now);
            }
        }
    }

    /// A view that was left behind is still in a table.
    pub fn bound(&mut self, texture: usize, view: usize) {
        let levels = self.cached[texture].levels.len();
        let id = self.cached[texture].texture;
        let work = Work::Read { possible: true };
        let place = (DRAWS, Some(self.lists[DRAWS]));
        self.used[DRAWS] = true;
        self.m
            .work(place, work, id, (view, levels - view), Part::All);
    }

    fn gpu_wrote(&mut self, texture: usize, level: usize) {
        let (from, to) = self.cached[texture].levels[level];
        self.now += 1;
        self.written[from..to].fill(self.now);
        if self.has(Mistake::OldOverGpuWrite) {
            self.slips += 1;
            return;
        }
        self.on_gpu[from..to].fill(Some((texture, level)));
        self.cached[texture].sent[level] = Some(self.now);
    }

    /// The application draws into a texture.
    pub fn render(&mut self, texture: usize, level: usize) {
        self.make_room(texture);
        self.work(DRAWS, Work::GpuWrite, texture, level);
        self.gpu_wrote(texture, level);
    }

    /// The application copies a level on the GPU.
    pub fn copy(&mut self, from: (usize, usize), to: (usize, usize)) {
        self.make_room(from.0);
        self.make_room(to.0);
        let is_seen = self.cached[from.0].view.is_some_and(|view| view <= from.1);
        if self.has(Mistake::CopyOfUnsent) && !is_seen && !self.is_valid(from.0, from.1) {
            self.slips += 1;
        } else {
            self.ensure(from.0, from.1, DRAWS);
        }
        let source = self.cached[from.0].texture;
        self.work(DRAWS, Work::GpuCopy(source, from.1, 0, false), to.0, to.1);
        self.gpu_wrote(to.0, to.1);
    }

    /// Copies what views need from a range, as long as there is time.
    fn stage_early(&mut self, (from, to): (usize, usize)) {
        for texture in 0..self.cached.len() {
            let Some(view) = self.cached[texture].view else {
                continue;
            };
            for level in view..self.cached[texture].levels.len() {
                let (a, b) = self.cached[texture].levels[level];
                let is_free = self.on_gpu[a..b].iter().all(Option::is_none);
                let is_there = a < to && from < b && is_free;
                if is_there && !self.is_valid(texture, level) && self.m.rng.one_in(2) {
                    let stage = self.new_stage();
                    let mut end = b;
                    if self.has(Mistake::StagedTooShort) && b - a > 1 {
                        self.slips += 1;
                        end -= 1;
                    }
                    self.m.staged(stage, (a, end));
                    self.cached[texture].staged[level] = Some((stage, self.now));
                }
            }
        }
    }

    pub fn end_frame(&mut self) {
        self.submit(DRAWS);
        self.stage_early((0, CELLS));
        for _ in 0..self.m.rng.below(40) {
            let queue = self.m.rng.below(2);
            self.m.step(queue);
        }
        for queue in [DRAWS, UPLOADS] {
            while self.m.fence(queue) {}
        }
    }

    pub fn finish(&mut self) {
        self.wait_for_all();
    }
}

/// What the application does with a texture.
struct Used {
    texture: usize,
    area: usize,
    /// The levels from here on have data.
    loaded: usize,
    drawn: bool,
}

/// The application.
struct App {
    program: Program,
    choice: Rng,
    ids: u64,
    big: Vec<Used>,
    small: Vec<usize>,
    /// A target, and another texture on the same range.
    target: [usize; 2],
    /// The latest textures that share a range with another one.
    twins: Vec<usize>,
    /// Views that nobody draws with any more.
    left: Vec<(usize, usize)>,
    areas: usize,
}

/// The levels of a big texture, packed behind each other.
fn big(area: usize) -> Vec<(usize, usize)> {
    let mut at = area * AREA;
    let mut next = |size: usize| {
        at += size;
        (at - size, at)
    };
    [32, 8, 2, 1].map(&mut next).to_vec()
}

impl App {
    fn write(&mut self, range: (usize, usize)) {
        self.program.before_write(range);
        self.program.m.written(range, false, false, false);
        self.program.after_write(range);
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    fn new_big(&mut self) {
        let area = self.choice.below(self.areas);
        // Whatever lies there goes out of use.
        for used in self
            .big
            .iter_mut()
            .filter(|used| used.area == area && used.drawn)
        {
            used.drawn = false;
            let view = self.program.cached[used.texture].view.unwrap_or(0);
            self.left.push((used.texture, view));
            self.program.view(used.texture, None);
        }
        let levels = big(area);
        let on_it = |program: &Program, t: usize| program.cached[t].levels[0].0 / AREA == area;
        for small in std::mem::take(&mut self.small) {
            if on_it(&self.program, small) {
                self.program.view(small, None);
            } else {
                self.small.push(small);
            }
        }
        for level in [3, 2] {
            self.write(levels[level]);
        }
        let id = self.id();
        let texture = self.program.create(id, &levels);
        self.program.view(texture, Some(2));
        let (loaded, drawn) = (2, true);
        self.big.push(Used {
            texture,
            area,
            loaded,
            drawn,
        });
    }

    /// Two textures on one range, made in the same moment. Only one of them is used.
    fn twins(&mut self) {
        let area = self.areas + self.choice.below(2);
        let from = area * AREA + 8 * self.choice.below(8);
        let levels = [(from, from + 4), (from + 4, from + 5)];
        for small in std::mem::take(&mut self.small) {
            if self.program.cached[small].levels[0].0 == from {
                self.program.view(small, None);
            } else {
                self.small.push(small);
            }
        }
        self.write((from, from + 5));
        let first = self.id();
        let first = self.program.create(first, &levels);
        let second = self.id();
        let second = self.program.create(second, &levels);
        for texture in [first, second] {
            self.program.view(texture, Some(0));
        }
        let (used, other) = if self.choice.one_in(2) {
            (first, second)
        } else {
            (second, first)
        };
        self.small.push(used);
        self.left.push((other, 0));
        self.twins.push(other);
        self.program.prepare();
        self.program.view(other, None);
    }

    fn change(&mut self) {
        let drawn: Vec<usize> = (0..self.big.len()).filter(|i| self.big[*i].drawn).collect();
        let one = (!drawn.is_empty()).then(|| drawn[self.choice.below(drawn.len().max(1))]);
        match (self.choice.below(12), one) {
            (0 | 1, _) | (_, None) => self.new_big(),
            (2 | 3, Some(i)) => {
                // A finer level arrives, and its view comes now or later.
                let Used {
                    texture, loaded, ..
                } = self.big[i];
                let view = self.program.cached[texture].view.unwrap_or(0);
                if loaded < view {
                    self.program.view(texture, Some(loaded));
                } else if loaded > 0 {
                    let level = loaded - 1;
                    let range = self.program.cached[texture].levels[level];
                    self.evict_small(range);
                    self.write(range);
                    self.big[i].loaded = level;
                    if self.choice.one_in(2) {
                        self.program.view(texture, Some(level));
                    }
                }
            }
            (4 | 5, Some(i)) => {
                // The finest level is given up, and small textures move in.
                let Used {
                    texture, loaded, ..
                } = self.big[i];
                let view = self.program.cached[texture].view.unwrap_or(0);
                if view >= 2 || loaded > view {
                    return;
                }
                self.left.push((texture, view));
                self.program.view(texture, Some(view + 1));
                self.big[i].loaded = view + 1;
                let (from, _) = self.program.cached[texture].levels[view];
                for at in 0..1 + self.choice.below(2) {
                    let from = from + 4 * at;
                    self.write((from, from + 4));
                    let id = self.id();
                    let small = self
                        .program
                        .create(id, &[(from, from + 3), (from + 3, from + 4)]);
                    self.program.view(small, Some(0));
                    self.small.push(small);
                }
            }
            (6, Some(i)) => {
                // New data in a level that is drawn, or in a part of it.
                let texture = self.big[i].texture;
                let view = self.program.cached[texture].view.unwrap_or(0);
                let level = view + self.choice.below(4 - view);
                let (from, to) = self.program.cached[texture].levels[level];
                let (a, b) = self.choice.range(to - from);
                self.write((from + a, from + b));
                if self.choice.one_in(2) {
                    self.write((from + a, from + a + 1));
                }
            }
            (7, _) => self.twins(),
            (8, Some(i)) => {
                // It goes out of use for some time.
                let texture = self.big[i].texture;
                self.big[i].drawn = false;
                let view = self.program.cached[texture].view.unwrap_or(0);
                self.left.push((texture, view));
                self.program.view(texture, None);
            }
            (9, _) => {
                // One comes back, with its old data or with new data.
                let is_free = |used: &Used| {
                    let mut all = self.big.iter();
                    !used.drawn && !all.any(|other| other.drawn && other.area == used.area)
                };
                let all: Vec<_> = (0..self.big.len())
                    .filter(|i| is_free(&self.big[*i]))
                    .collect();
                if all.is_empty() {
                    return;
                }
                let i = all[self.choice.below(all.len())];
                let texture = self.big[i].texture;
                if self.choice.one_in(2) {
                    for level in [3, 2] {
                        let range = self.program.cached[texture].levels[level];
                        self.write(range);
                    }
                }
                self.big[i].drawn = true;
                self.big[i].loaded = 2;
                self.program.view(texture, Some(2));
            }
            (10, Some(i)) => {
                // The same bytes again, which a hash shows.
                let texture = self.big[i].texture;
                let range = self.program.cached[texture].levels[2];
                let is_exact = self.program.m.notice == Notice::Exact;
                if !is_exact {
                    self.program.before_write(range);
                }
                let mut on_gpu = self.program.on_gpu[range.0..range.1].iter();
                if on_gpu.all(Option::is_none) {
                    self.program.m.hash(range, false);
                    self.program.m.written(range, false, true, false);
                    self.program.m.hash(range, false);
                }
                if !is_exact {
                    self.program.after_write(range);
                }
            }
            (_, Some(i)) => {
                // The application copies a level, also one that no view needs.
                let Used {
                    texture, loaded, ..
                } = self.big[i];
                if loaded <= 1 {
                    self.program.copy((texture, 1), (self.target[0], 0));
                } else {
                    self.program.render(self.target[0], 0);
                }
            }
        }
    }

    fn evict_small(&mut self, (from, to): (usize, usize)) {
        for small in std::mem::take(&mut self.small) {
            let (a, _) = self.program.cached[small].levels[0];
            if (from..to).contains(&a) {
                self.program.view(small, None);
                self.left.push((small, 0));
            } else {
                self.small.push(small);
            }
        }
    }

    fn draw(&mut self) {
        let mut all: Vec<usize> = self.small.clone();
        all.extend(
            self.big
                .iter()
                .filter(|used| used.drawn)
                .map(|used| used.texture),
        );
        for texture in all {
            if !self.choice.one_in(4) {
                self.program.draw(texture);
            }
            if self.choice.one_in(12) {
                // The application writes in the middle of a frame.
                let level = self.program.cached[texture].levels.len() - 1;
                let range = self.program.cached[texture].levels[level];
                self.write(range);
                self.program.draw(texture);
            }
        }
        if self.choice.one_in(3)
            && let Some(twin) = self.twins.last()
        {
            // The other one of two on the same range, just once.
            self.program.view(*twin, Some(0));
            self.program.prepare();
            self.program.draw(*twin);
            self.program.view(*twin, None);
        }
        if self.choice.one_in(2) {
            self.program.render(self.target[0], 0);
        }
        let other = self.target[self.choice.below(2)];
        self.program.view(other, Some(0));
        self.program.draw(other);
        for (texture, view) in self.left.clone() {
            if self.choice.one_in(6) {
                self.program.bound(texture, view);
            }
        }
    }
}

/// Runs the application for some frames.
pub fn run(seed: u64, strategy: Strategy, mistake: Option<Mistake>, frames: usize) -> Program {
    run_with(seed, strategy, mistake, Notice::Exact, frames)
}

pub fn run_with(
    seed: u64,
    strategy: Strategy,
    mistake: Option<Mistake>,
    notice: Notice,
    frames: usize,
) -> Program {
    let mut app = App {
        program: Program::new(seed, strategy, mistake),
        choice: Rng(seed ^ 0xa99),
        ids: 0,
        big: Vec::new(),
        small: Vec::new(),
        target: [0; 2],
        twins: Vec::new(),
        left: Vec::new(),
        areas: AREAS - 3,
    };
    app.program.m.notice = notice;
    let range = ((AREAS - 1) * AREA, (AREAS - 1) * AREA + 8);
    app.write(range);
    for i in 0..2 {
        let id = app.id();
        app.target[i] = app.program.create(id, &[range]);
    }
    for frame in 1..=frames {
        app.program.begin_frame(frame);
        for _ in 0..1 + app.choice.below(4) {
            app.change();
        }
        app.program.prepare();
        app.draw();
        app.program.end_frame();
    }
    app.program.finish();
    app.program
}
