//! Random recordings of work that makes no sense, with everything that the format has. The checker
//! may say that it does not know, but it must never contradict the bytes.
//!
//! `CASES=0..20000 cargo test --release -p ugv-contents --test soup -- --nocapture`

mod machine;

use machine::{Machine, Part, Rng, Says, Work, is_mistake, try_verdicts, verdicts};
use std::collections::{BTreeMap, HashSet};
use ugv_contents::{Outcome, ReadOf, Rule, RuleReport, Status};

/// What may occur.
#[derive(Clone, Copy)]
struct Spice {
    queues: usize,
    /// Work on the GPU that writes into the application's memory itself.
    memory_writes: bool,
    loose: bool,
    /// Writes that nobody recorded, between two hashes.
    hidden: bool,
}

/// How often each kind of step comes in one recording. Each recording gets its own mixture, since
/// some mistakes need the same few things again and again.
struct Taste {
    steps: Vec<usize>,
    work: Vec<usize>,
    cells: usize,
    /// The size of a page.
    page: usize,
    /// One in so many lists waits when others are submitted.
    lag: usize,
    /// One in so many ranges has nothing to do with a level.
    odd: usize,
}

const STEPS: [usize; 16] = [4, 1, 6, 3, 1, 26, 4, 1, 4, 3, 5, 2, 2, 2, 1, 1];
const WORK: [usize; 13] = [16, 6, 2, 4, 2, 1, 4, 1, 2, 2, 3, 3, 1];

fn mix(c: &mut Rng, all: &[usize], needed: &[usize]) -> Vec<usize> {
    let all = all.iter().enumerate();
    let one = |(i, weight): (usize, &usize)| match c.below(6) {
        0 if !needed.contains(&i) => 0,
        1 => weight * 4,
        _ => *weight,
    };
    all.map(one).collect()
}

fn pick(c: &mut Rng, weights: &[usize]) -> usize {
    let mut at = c.below(weights.iter().sum());
    let found = weights.iter().position(|weight| {
        let is_here = at < *weight;
        at = at.wrapping_sub(if is_here { 0 } else { *weight });
        is_here
    });
    found.unwrap()
}

impl Taste {
    fn new(c: &mut Rng) -> Self {
        Self {
            steps: mix(c, &STEPS, &[0, 2, 5, 6]),
            work: mix(c, &WORK, &[0]),
            cells: [6, 12, 24][c.below(3)],
            page: [1, 2, 4, 8][c.below(4)],
            lag: [2, 2, 6][c.below(3)],
            odd: [2, 2, 8][c.below(3)],
        }
    }
}

/// Everything that a recording has so far.
struct Cook {
    c: Rng,
    m: Machine,
    taste: Taste,
    spice: Spice,
    /// Numbers of textures that are gone.
    ids: Vec<u64>,
    next_id: u64,
    next_stage: u64,
    submission: Vec<u64>,
    list: u64,
    /// Lists that can be used: queue, number, submitted before.
    lists: Vec<(usize, u64, bool)>,
    hashed: Vec<(usize, usize)>,
    stages: Vec<u64>,
    read_backs: Vec<u64>,
    waits: Vec<(usize, u64)>,
    /// What a range held when it had a hash, and what that hash said.
    states: Vec<((usize, usize), Vec<u64>, Says)>,
    /// Ranges that were written with bytes that they had before. They have to get a hash again, or
    /// nobody could know.
    owed: Vec<usize>,
}

fn says(c: &mut Rng) -> Says {
    [Says::Hash, Says::Hash, Says::Both, Says::Zeros][c.below(4)]
}

impl Cook {
    fn live(&self) -> Vec<usize> {
        let all = 0..self.m.textures.len();
        all.filter(|t| self.m.textures[*t].live).collect()
    }

    /// The range of a level, a page of it, or anything.
    fn range(&mut self) -> (usize, usize) {
        let live = self.live();
        if live.is_empty() || self.c.one_in(self.taste.odd) {
            return self.c.range(self.taste.cells);
        }
        let levels = &self.m.textures[live[self.c.below(live.len())]].levels;
        let level = levels[self.c.below(levels.len())];
        if self.c.one_in(4) {
            let pages = self.pages(level);
            return pages[self.c.below(pages.len())];
        }
        level
    }

    fn pages(&self, (from, to): (usize, usize)) -> Vec<(usize, usize)> {
        let page = self.taste.page;
        let all = (from..to).step_by(page);
        all.map(|at| (at, to.min(at + page))).collect()
    }

    /// A range, or each page of it.
    fn places(&mut self, range: (usize, usize)) -> Vec<(usize, usize)> {
        if self.c.one_in(3) {
            self.pages(range)
        } else {
            vec![range]
        }
    }

    fn hash(&mut self, places: &[(usize, usize)], says: Says) {
        for (from, to) in places.iter().copied() {
            self.m.hash_says((from, to), says);
            self.hashed.push((from, to));
            let bytes = self.m.real[from..to].to_vec();
            self.states.push(((from, to), bytes, says));
        }
    }

    fn texture(&mut self, live: &[usize]) {
        let c = &mut self.c;
        let cells = self.taste.cells;
        let count = 1 + c.below(3);
        let mut levels: Vec<_> = (0..count).map(|_| c.range(cells)).collect();
        if c.one_in(2) {
            // The same range as another texture.
            if let Some(other) = live.first() {
                levels = self.m.textures[*other].levels.clone();
            }
        }
        if c.one_in(3) {
            levels.truncate(1);
        }
        let loose = self.spice.loose && c.one_in(3);
        let real = loose.then(|| levels.iter().map(|(a, b)| c.range(b - a)).collect());
        let id = if self.ids.is_empty() || c.one_in(4) {
            self.next_id += 1;
            self.next_id
        } else {
            self.ids.swap_remove(c.below(self.ids.len()))
        };
        self.m.texture(id, &levels, real, c.one_in(6));
    }

    fn write(&mut self) {
        let range = self.range();
        let c = &mut self.c;
        match c.below(8) {
            0 => self.m.written(range, true, false, false),
            1 | 2 => self.m.written(range, c.one_in(4), false, true),
            3 => {
                let source = c.below(self.taste.cells);
                self.m.written_from_before(range, source);
            }
            _ => self.m.written(range, false, false, false),
        }
    }

    /// Writes that bring bytes a second time. A hash shows it at once, or later.
    fn write_again(&mut self) {
        match self.c.below(4) {
            0 => {
                let range = self.range();
                // Nothing else shows that a certain write brought the same bytes.
                let first = [Says::Hash, Says::Both][self.c.below(2)];
                let places = self.places(range);
                self.hash(&places, first);
                self.m.written(range, false, true, self.c.one_in(2));
                self.hash(&places, first);
            }
            1 if !self.states.is_empty() => {
                // An earlier state, but the hash comes only at the end.
                let state = self.c.below(self.states.len());
                let ((from, _), bytes, says) = &self.states[state];
                if *says != Says::Zeros || bytes.iter().all(|val| *val == 0) {
                    self.m.written_bytes(*from, bytes);
                    self.owed.push(state);
                }
            }
            2 if !self.states.is_empty() => {
                let state = self.c.below(self.states.len());
                self.come_back(state);
            }
            _ => {
                // The bytes of another place, with a hash for both.
                let from = self.range();
                let size = from.1 - from.0;
                let to = self.c.below(self.taste.cells - size + 1);
                // If they were at this place before, too, only a hash of just that part shows it.
                let bytes = &self.m.real[from.0..from.1];
                if to < from.1 && from.0 < to + size || self.m.was_here(to, bytes) {
                    return;
                }
                // Zeros are the same as any others, so the recording has to tell where they are.
                let zeros = bytes.iter().filter(|val| **val == 0).count();
                if zeros > 0 && zeros < bytes.len() {
                    return;
                }
                let says = [Says::Hash, Says::Both][usize::from(zeros > 0)];
                let pages = self.c.one_in(2);
                for start in [from.0, to] {
                    if start == to {
                        let bytes = self.m.real[from.0..from.1].to_vec();
                        self.m.written_bytes(to, &bytes);
                    }
                    let whole = [(from.0, from.1)];
                    let parts = if pages {
                        self.pages(from)
                    } else {
                        whole.to_vec()
                    };
                    for (a, b) in parts {
                        let place = (a - from.0 + start, b - from.0 + start);
                        self.m.hash_says(place, says);
                    }
                }
            }
        }
    }

    /// Writes an earlier state again, with the same hash as before.
    fn come_back(&mut self, state: usize) {
        let ((from, to), bytes, says) = self.states[state].clone();
        if says == Says::Zeros && bytes.iter().any(|val| *val != 0) {
            return;
        }
        self.m.written_bytes(from, &bytes);
        self.m.hash_says((from, to), says);
    }

    /// Work in a list that is open, or in a new one.
    fn place(&mut self) -> (usize, Option<u64>) {
        let c = &mut self.c;
        let queue = c.below(self.spice.queues);
        if c.one_in(5) {
            return (queue, None);
        }
        let open: Vec<_> = self.lists.iter().filter(|(q, _, _)| *q == queue).collect();
        if open.is_empty() || c.one_in(6) {
            self.list += 1;
            self.lists.push((queue, self.list, false));
            return (queue, Some(self.list));
        }
        let (_, number, _) = *open[c.below(open.len())];
        let entry = self
            .lists
            .iter_mut()
            .find(|l| (l.0, l.1) == (queue, number));
        entry.unwrap().2 = false;
        (queue, Some(number))
    }

    fn work(&mut self, live: &[usize]) {
        let place = self.place();
        let cells = self.taste.cells;
        let c = &mut self.c;
        let m = &mut self.m;
        let texture = live[c.below(live.len())];
        let all = m.textures[texture].levels.len();
        let (first, end) = c.range(all);
        let size = |m: &Machine, t: usize, l: usize| {
            let (a, b) = m.textures[t].levels[l];
            b - a
        };
        let mut levels = (first, end - first);
        let mut part = Part::All;
        if c.one_in(4) {
            levels.1 = 1;
            let (a, b) = c.range(size(m, texture, first));
            part = Part::Cells(a, b);
        } else if c.one_in(8) {
            part = Part::Some;
        }
        let work = match pick(c, &self.taste.work) {
            1 => Work::FillMemory,
            2 => Work::FillWhenRun,
            3 if !self.stages.is_empty() => {
                Work::FillStage(self.stages[c.below(self.stages.len())])
            }
            4 => Work::FillZeros,
            5 => Work::FillNothing,
            6 => Work::GpuWrite,
            7 => Work::GpuZeros,
            8 if self.spice.memory_writes => {
                let (from, to) = c.range(cells);
                part = Part::All;
                Work::MemoryWrite(from, to, c.one_in(5), c.one_in(5))
            }
            9 => {
                self.next_stage += 1;
                let mut number = self.next_stage;
                if c.one_in(4)
                    && let Some(other) = self.stages.pop()
                {
                    // The same number for another kind of copy.
                    number = other;
                    self.stages.retain(|stage| *stage != number);
                }
                self.read_backs.push(number);
                levels.1 = 1;
                part = Part::All;
                Work::ReadBack(number)
            }
            kind @ 10..=12 => {
                // A copy of one level. The sizes have to fit.
                levels.1 = 1;
                let source = live[c.below(live.len())];
                let level = c.below(m.textures[source].levels.len());
                let [a, b] = [size(m, source, level), size(m, texture, first)];
                let converts = kind == 12;
                let mut at = 0;
                if part != Part::Some && a == b && c.one_in(2) {
                    part = Part::All;
                } else if part != Part::Some && !(converts && c.one_in(2)) {
                    let count = 1 + c.below(a.min(b));
                    at = c.below(a - count + 1);
                    let to = c.below(b - count + 1);
                    part = Part::Cells(to, to + count);
                }
                if kind == 10 || c.one_in(2) {
                    Work::FillCopy(source, level, at, converts)
                } else {
                    Work::GpuCopy(source, level, at, converts)
                }
            }
            _ => Work::Read {
                possible: c.one_in(5),
            },
        };
        if matches!(work, Work::Read { .. }) && c.one_in(2) {
            // Then most of these reads are right.
            m.work(place, Work::FillMemory, texture, levels, Part::All);
        }
        m.work(place, work, texture, levels, part);
    }

    fn submit(&mut self) {
        let c = &mut self.c;
        let queues = self.spice.queues;
        let queue = c.below(queues);
        if queues > 1 && c.one_in(2) {
            // Sometimes for a submission that is still to come.
            let other = (queue + 1 + c.below(queues - 1)) % queues;
            let ahead = u64::from(c.one_in(6));
            if self.submission[other] + ahead > 0 {
                self.m.wait(queue, other, self.submission[other] + ahead);
                self.waits.push((other, self.submission[other] + ahead));
            }
        }
        let mine = (0..self.lists.len()).filter(|i| self.lists[*i].0 == queue);
        let mine: Vec<_> = mine.collect();
        self.submission[queue] += 1;
        let mut chosen = Vec::new();
        if !c.one_in(5) {
            for i in mine {
                let (_, number, before) = self.lists[i];
                if !before && !c.one_in(self.taste.lag) || before && c.one_in(6) {
                    chosen.push(Some(number));
                    self.lists[i].2 = true;
                }
            }
        }
        if chosen.is_empty() {
            chosen.push(None);
        }
        let each = c.one_in(2);
        self.m.submit(queue, self.submission[queue], &chosen, each);
    }

    fn learn(&mut self) {
        for queue in 0..self.spice.queues {
            while self.m.fence(queue) {}
        }
    }

    fn write_back(&mut self) {
        let found = self.read_backs.iter();
        let mut found = found.enumerate();
        let found = found.find(|(_, stage)| self.m.is_copied(**stage));
        let Some((i, stage)) = found.map(|(i, stage)| (i, *stage)) else {
            return;
        };
        // The program learns first that the copy is finished.
        self.learn();
        self.m.write_back(stage);
        if self.c.one_in(2) {
            self.read_backs.swap_remove(i);
        }
    }

    /// The GPU draws what is there already, and two hashes show it.
    fn draw_the_same(&mut self, live: &[usize]) {
        // Work that waits in the same list would come in between.
        let queue = self.c.below(self.spice.queues);
        self.submission[queue] += 1;
        self.m.submit(queue, self.submission[queue], &[None], false);
        self.m.finish();
        self.learn();
        let texture = live[self.c.below(live.len())];
        let level = self.c.below(self.m.textures[texture].levels.len());
        let range = self.m.textures[texture].levels[level];
        if !self.m.is_idle() || !self.m.is_written_back(range) {
            return;
        }
        self.next_stage += 1;
        let place = (queue, None);
        self.m.hash(range, false);
        // What the level held before does not matter, or the rest of it would be wrong.
        self.m
            .work(place, Work::FillMemory, texture, (level, 1), Part::All);
        let part = [Part::All, Part::Some][self.c.below(2)];
        self.m.work(place, Work::GpuSame, texture, (level, 1), part);
        let copy = Work::ReadBack(self.next_stage);
        self.m.work(place, copy, texture, (level, 1), Part::All);
        self.submission[queue] += 1;
        self.m.submit(queue, self.submission[queue], &[None], false);
        self.m.finish();
        self.learn();
        self.m.write_back(self.next_stage);
        self.m.hash(range, false);
    }

    fn step(&mut self) {
        let live = self.live();
        match pick(&mut self.c, &self.taste.steps) {
            0 if live.len() < 5 => self.texture(&live),
            1 if live.len() > 1 => {
                let texture = live[self.c.below(live.len())];
                self.ids.push(self.m.textures[texture].id);
                self.m.released(texture);
            }
            2 => self.write(),
            3 => {
                let range = if self.hashed.is_empty() || self.c.one_in(2) {
                    self.range()
                } else {
                    self.hashed[self.c.below(self.hashed.len())]
                };
                let says = says(&mut self.c);
                let places = self.places(range);
                self.hash(&places, says);
            }
            4 => {
                self.next_stage += 1;
                let number = if self.stages.is_empty() || self.c.one_in(2) {
                    self.next_stage
                } else {
                    self.stages[self.c.below(self.stages.len())]
                };
                let range = self.range();
                self.m.staged(number, range);
                self.stages.push(number);
            }
            5 if !live.is_empty() => self.work(&live),
            6 => self.submit(),
            7 if !self.lists.is_empty() => {
                let (queue, number, _) = self.lists.swap_remove(self.c.below(self.lists.len()));
                self.m.discard(queue, Some(number));
            }
            8 => {
                self.m.fence(self.c.below(self.spice.queues));
            }
            9 => self.write_back(),
            11 => self.write_again(),
            12 if !live.is_empty() => self.draw_the_same(&live),
            13 if self.spice.hidden => {
                let range = self.range();
                self.m.hidden_write(range);
            }
            _ => {
                for _ in 0..self.c.below(6) {
                    let queue = self.c.below(self.spice.queues);
                    self.m.step(queue);
                }
            }
        }
    }
}

fn cook(seed: u64, spice: Spice, steps: usize) -> Machine {
    let mut c = Rng(seed ^ 0x5eed);
    let taste = Taste::new(&mut c);
    let moment = c.one_in(4);
    let mut cook = Cook {
        m: Machine::new(seed, taste.cells, spice.queues, moment),
        c,
        taste,
        spice,
        ids: Vec::new(),
        next_id: 0,
        next_stage: 0,
        submission: vec![0; spice.queues],
        list: 0,
        lists: Vec::new(),
        hashed: Vec::new(),
        stages: Vec::new(),
        read_backs: Vec::new(),
        waits: Vec::new(),
        states: Vec::new(),
        owed: Vec::new(),
    };
    for _ in 0..steps {
        cook.step();
    }
    for state in std::mem::take(&mut cook.owed) {
        cook.come_back(state);
    }
    // What is waited for has to come, or nobody knows what the wait meant.
    for (queue, number) in std::mem::take(&mut cook.waits) {
        while cook.submission[queue] < number {
            cook.submission[queue] += 1;
            cook.m.submit(queue, cook.submission[queue], &[None], false);
        }
    }
    cook.m.finish();
    cook.m
}

/// Everything that the checker got wrong, by its kind, with the first seeds and one recording.
#[derive(Default)]
struct Complaints {
    all: BTreeMap<String, (u64, Vec<u64>, String)>,
}

impl Complaints {
    fn add(&mut self, seed: u64, kind: String, more: &dyn Fn() -> String) {
        let entry = self
            .all
            .entry(kind)
            .or_insert_with(|| (0, Vec::new(), more()));
        entry.0 += 1;
        if entry.1.len() < 5 && entry.1.last() != Some(&seed) {
            entry.1.push(seed);
        }
    }

    /// Fails if there is one. The shortest recording is shown.
    fn finish(self) {
        for (kind, (count, seeds, _)) in &self.all {
            println!("CONTRADICTION {count:>6}  {kind}; seeds {seeds:?}");
        }
        let texts = self.all.values().map(|(_, _, text)| text);
        if let Some(text) = texts.min_by_key(|text| text.len()) {
            panic!("the checker contradicts the bytes\n{text}");
        }
    }
}

fn numbered(text: &str) -> String {
    let all = text.lines().enumerate();
    all.map(|(i, line)| format!("{:>4} {line}\n", i + 1))
        .collect()
}

fn said(outcome: Outcome) -> String {
    match outcome {
        Outcome::Right => "right".to_owned(),
        Outcome::Wrong(rule) => format!("wrong ({})", rule.name()),
        Outcome::Open(why) => format!("open: {why:?}"),
    }
}

/// Removes some lines and says what the others were called.
fn without(m: &Machine, gone: &dyn Fn(usize, &str) -> bool, dropped: bool) -> (String, Vec<u32>) {
    let mut numbers = vec![0];
    let mut text = String::new();
    for (i, line) in m.lines.iter().enumerate() {
        if i == 0 || !gone(i, line) {
            text += line;
            text.push('\n');
            numbers.push(u32::try_from(i + 1).unwrap());
        }
    }
    let records = numbers.len() - 2;
    let dropped = if dropped {
        m.lines.len() - 1 - records
    } else {
        0
    };
    text += &format!("{{\"type\":\"end\",\"records\":{records},\"dropped\":{dropped}}}\n");
    (text, numbers)
}

fn seeds(standard: u64) -> std::ops::Range<u64> {
    let given = std::env::var("CASES").ok();
    let given = given.and_then(|given| {
        let (from, to) = given.split_once("..")?;
        Some(from.parse().ok()?..to.parse().ok()?)
    });
    given.unwrap_or(0..standard)
}

/// Seeds that showed a wrong answer once. They are tried each time.
const FAILED_BEFORE: [u64; 12] = [
    1256, 5208, 5497, 8017, 10_489, 11_243, 12_591, 13_959, 19_183, 22_586, 113_634, 140_935,
];

/// All that may occur, a little more each time.
const ALL: [Spice; 5] = [
    Spice {
        queues: 1,
        memory_writes: false,
        loose: false,
        hidden: false,
    },
    Spice {
        queues: 1,
        memory_writes: true,
        loose: true,
        hidden: false,
    },
    Spice {
        queues: 2,
        memory_writes: false,
        loose: false,
        hidden: false,
    },
    Spice {
        queues: 3,
        memory_writes: true,
        loose: true,
        hidden: false,
    },
    Spice {
        queues: 1,
        memory_writes: false,
        loose: false,
        hidden: true,
    },
];

fn steps(seed: u64) -> usize {
    20 + usize::try_from(seed % 60).unwrap()
}

#[test]
fn the_checker_never_contradicts_the_bytes() {
    let mut complaints = Complaints::default();
    let mut too_open = Vec::new();
    for spice in ALL {
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        for seed in seeds(1000).chain(FAILED_BEFORE) {
            let m = cook(seed, spice, steps(seed));
            if std::env::var_os("SHOW").is_some() {
                println!("{}", m.text());
            }
            let found = verdicts(&m);
            for read in &found.reads {
                let key = (read.0.line, read.0.submitted, read.0.level);
                let truth = match read.1 {
                    true => "right",
                    false if m.newer.contains(&key) => "newer",
                    false => "wrong",
                };
                let said = said(read.0.outcome);
                let is_fault = matches!(read.0.outcome, Outcome::Wrong(_));
                if is_mistake(read) || truth == "newer" && is_fault {
                    let hidden = if spice.hidden { ", hidden write" } else { "" };
                    let more = || format!("seed {seed}: {read:?}\n{}", numbered(&m.text()));
                    complaints.add(seed, format!("{truth}, said {said}{hidden}"), &more);
                }
                let said = said.split(" (").next().unwrap();
                *counts.entry(format!("{truth}, said {said}")).or_default() += 1;
            }
            let is_noted = found.report.notes.iter().any(|note| note.contains("hash"));
            if m.hidden == 0 && is_noted {
                let more = || format!("seed {seed}\n{}", numbered(&m.text()));
                complaints.add(seed, "a note, but no write is missing".into(), &more);
            }
            if m.hidden > 0 && !is_noted {
                let more = || format!("seed {seed}\n{}", numbered(&m.text()));
                complaints.add(seed, "two hashes without a write, no note".into(), &more);
            }
        }
        println!(
            "{} queues, {}, {}",
            spice.queues, spice.memory_writes, spice.hidden
        );
        for (what, count) in &counts {
            println!("  {count:>8}  {what}");
        }
        // It has to know many answers, or the test proves nothing.
        if seeds(1000).count() < 100 {
            continue;
        }
        let of = |truth: &str| {
            let all = counts.iter().filter(|(what, _)| what.starts_with(truth));
            all.map(|(_, count)| count).sum::<u64>()
        };
        let part = if spice.queues == 1 && !spice.memory_writes && !spice.hidden {
            2
        } else {
            5
        };
        for truth in ["wrong", "right"] {
            let said = counts.get(&format!("{truth}, said {truth}"));
            if said.is_none_or(|said| said * part <= of(truth)) {
                too_open.push(format!("{truth} reads, {} queues", spice.queues));
            }
        }
    }
    complaints.finish();
    assert!(too_open.is_empty(), "too much is open: {too_open:?}");
}

#[test]
fn a_kind_of_record_that_is_missing_never_makes_a_wrong_answer() {
    let kinds: [(&str, &[&str]); 9] = [
        ("textures", &["texture", "released"]),
        ("writes", &["written"]),
        ("fills", &["filled", "staged"]),
        ("gpu-writes", &["gpu-written"]),
        ("write-backs", &["written-back", "read-back"]),
        ("reads", &["read"]),
        (
            "submissions",
            &["submitted", "discarded", "fence-completed"],
        ),
        ("waits", &["queue-waits"]),
        ("fences", &["fence-completed"]),
    ];
    let mut complaints = Complaints::default();
    let mut accidents = 0;
    let mut not_checked = 0;
    for seed in seeds(300) {
        let m = cook(seed, ALL[usize::try_from(seed % 4).unwrap()], 60);
        for (kind, types) in kinds {
            // All of them, or only every second one.
            for half in [false, true] {
                let is_gone = |i: usize, line: &str| {
                    let mut types = types.iter();
                    let is_one = types.any(|name| line.contains(&format!("\"type\":\"{name}\"")));
                    is_one && (!half || i.is_multiple_of(2))
                };
                let (text, numbers) = without(&m, &is_gone, false);
                let (head, rest) = text.split_once('\n').unwrap();
                let [first, later] = [format!("\"{kind}\","), format!(",\"{kind}\"")];
                let head = head.replacen(&first, "", 1).replacen(&later, "", 1);
                let text = format!("{head}\n{rest}");
                let half = if half { "half of " } else { "" };
                let name = format!("without {half}the {kind}");
                let more = |what: String| {
                    let all = numbered(&m.text());
                    format!(
                        "seed {seed}, {name}: {what}\n{}\nall:\n{all}",
                        numbered(&text)
                    )
                };
                let found = match try_verdicts(&text, &m.truth, &|line| numbers[line as usize]) {
                    Ok(found) => found,
                    Err(e) => {
                        complaints.add(seed, format!("{name}: refused"), &|| more(e.clone()));
                        continue;
                    }
                };
                // If two queues wait for each other, their work never runs, and only the waits show it.
                let is_stuck = kind == "waits" && !m.is_idle();
                for read in found.invented.iter().filter(|_| !is_stuck) {
                    if let Outcome::Wrong(rule) = read.outcome {
                        let kind = format!("{name}: no read, said wrong ({})", rule.name());
                        complaints.add(seed, kind, &|| more(format!("{read:?}")));
                    }
                }
                for read in found.reads.iter().filter(|read| is_mistake(read)) {
                    if kind == "write-backs"
                        && read.0.outcome == Outcome::Wrong(Rule::Arrived)
                        && read.1
                    {
                        // What was in a level that nobody filled came into the memory, and the
                        // application wrote the same bytes again. It is right by accident.
                        accidents += 1;
                        continue;
                    }
                    // A write-back of something old changes the memory, and nothing shows it.
                    let is_unseen = kind == "write-backs" && m.is_older_back;
                    let is_skipped =
                        |rule: &RuleReport| matches!(rule.status, Status::Skipped { .. });
                    let is_skipped = found.report.rules.iter().all(is_skipped);
                    if !read.1 && (is_skipped || is_unseen) {
                        not_checked += 1;
                        continue;
                    }
                    let truth = if read.1 { "right" } else { "wrong" };
                    let kind = format!("{name}: {truth}, said {}", said(read.0.outcome));
                    complaints.add(seed, kind, &|| more(format!("{read:?}")));
                }
            }
        }
    }
    println!("{not_checked} wrong reads called right, although a rule was skipped");
    println!("{accidents} accidents without write-backs");
    complaints.finish();
    assert!(accidents <= seeds(300).count() / 200 + 1, "{accidents}");
}

/// If the last line says that records were dropped, no other line can make the file an error, and
/// nothing is certain.
#[test]
fn any_record_can_be_dropped() {
    let mut complaints = Complaints::default();
    for seed in seeds(300) {
        let m = cook(seed, ALL[usize::try_from(seed % 4).unwrap()], 60);
        let mut c = Rng(seed ^ 0xd409);
        let gone: HashSet<usize> = (0..m.lines.len()).filter(|_| c.one_in(6)).collect();
        let (text, numbers) = without(&m, &|i, _| gone.contains(&i), true);
        match try_verdicts(&text, &m.truth, &|line| numbers[line as usize]) {
            Ok(found) => {
                let all = found.reads.iter().map(|(read, _)| read);
                let all = all.chain(&found.invented);
                let is_fault = |read: &&ReadOf| matches!(read.outcome, Outcome::Wrong(_));
                if !gone.is_empty() && all.clone().any(|read| is_fault(&read)) {
                    complaints.add(seed, "dropped: a fault".into(), &|| numbered(&text));
                }
            }
            Err(e) => {
                let more = || format!("seed {seed}: {e}\n{}", numbered(&text));
                let kind = e.split_once(": ").map_or(e.as_str(), |(_, what)| what);
                let kind: String = kind.chars().filter(|c| !c.is_ascii_digit()).collect();
                complaints.add(seed, format!("dropped: refused, {kind}"), &more);
            }
        }
    }
    complaints.finish();
}

/// The checker keeps answers and uses them again. If all other reads look at a texture of their
/// own, the answer about one read has to stay the same.
#[test]
fn an_answer_does_not_depend_on_other_reads() {
    let mut complaints = Complaints::default();
    for seed in seeds(1000) {
        let spice = ALL[usize::try_from(seed % 5).unwrap()];
        let m = cook(seed, spice, steps(seed));
        let all = verdicts(&m);
        let is_read = |line: u32| m.lines[line as usize - 1].contains("\"type\":\"read\"");
        let reads: Vec<_> = all.reads.iter().map(|(read, _)| *read).collect();
        let lines: Vec<u32> = reads.iter().map(|read| read.line).collect();
        let lines: Vec<u32> = lines.into_iter().filter(|line| is_read(*line)).collect();
        if lines.is_empty() {
            continue;
        }
        let chosen = lines[Rng(seed ^ 0xcac4e).below(lines.len())];
        let mut changed = vec![m.lines[0].clone()];
        changed.push(r#"{"type":"texture","id":999999,"levels":[[1048576,256]]}"#.to_owned());
        for (number, line) in (2..).zip(&m.lines[1..]) {
            if number == chosen || !is_read(number) {
                changed.push(line.clone());
                continue;
            }
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            value["texture"] = 999_999.into();
            value["levels"] = serde_json::json!([0, 0]);
            value.as_object_mut().unwrap().remove("part");
            changed.push(value.to_string());
        }
        let end = format!("{{\"type\":\"end\",\"records\":{}}}\n", changed.len() - 1);
        let text = changed.join("\n") + "\n" + &end;
        let line_of = |line: u32| if line > 1 { line - 1 } else { line };
        let alone = try_verdicts(&text, &m.truth, &line_of).unwrap();
        for read in reads.iter().filter(|read| read.line == chosen) {
            let is_same = |other: &&(ReadOf, bool)| {
                let other = other.0;
                line_of(other.line) == read.line
                    && line_of(other.submitted) == read.submitted
                    && other.level == read.level
            };
            let other = alone.reads.iter().find(is_same).unwrap().0;
            if other.outcome != read.outcome {
                let [with, without] = [read.outcome, other.outcome].map(said);
                let kind = format!("{with} with other reads, and {without} alone");
                let more = || format!("seed {seed}: {read:?}\n{}", numbered(&m.text()));
                complaints.add(seed, kind, &more);
            }
        }
    }
    complaints.finish();
}
