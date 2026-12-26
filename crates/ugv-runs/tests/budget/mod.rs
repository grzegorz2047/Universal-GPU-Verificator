//! Logs of random programs that use up a budget. A program is a set of parts over the
//! progress; each of its runs differs from it in a drawn way. The truth is known: what each
//! part had, and the progress at which the budget was used up.
//!
//! **What is the truth?** The values in the file are what the program really has at that
//! moment, noise included. A run is used up at the first moment at which the limit is reached,
//! also if no sample was written then. As the allocation fails, the values that would have been
//! too much are never written: the last sample is a little before the end.
//!
//! Only `+ - * /` and `sqrt` are used for numbers, which give the same on all systems.

use ugv_trace::Rng;

pub mod apart;
pub mod apart2;
pub mod early;

/// So many cells of a table are between no progress and the planned end of a program, which is 1.
pub const CELLS: usize = 500;
/// Nothing is known about a program after this progress. A run that gets there has no end.
pub const LAST: usize = 4;
/// What the command calls the part of the budget that no figure stands for.
pub const NAMELESS: &str = "without a name";

const NAMES: [&str; 8] = [
    "tiles", "index", "cache", "records", "sessions", "journal", "scratch", "queues",
];

/// A number from `low` to `high`.
pub fn within(rng: &mut Rng, low: f64, high: f64) -> f64 {
    low + (high - low) * (rng.below(1 << 32) as f64 / (1u64 << 32) as f64)
}

/// Nearly a normal distribution with the standard deviation 1.
pub fn normal(rng: &mut Rng) -> f64 {
    (0..12).map(|_| within(rng, 0.0, 1.0)).sum::<f64>() - 6.0
}

/// 1 on average. It moves up and down with the standard deviation `size`, and has a new
/// direction `turns` times between the progress 0 and 1. It is never less than 0.
pub fn wander(rng: &mut Rng, size: f64, turns: f64) -> Vec<f64> {
    let knots: Vec<f64> = (0..=(turns * LAST as f64) as usize + 1)
        .map(|_| normal(rng))
        .collect();
    let at = |cell: usize| {
        let place = cell as f64 / CELLS as f64 * turns;
        let (left, part) = (place as usize, place.fract());
        let between = knots[left] + (knots[left + 1] - knots[left]) * part;
        (1.0 + size * between).max(0.0)
    };
    (0..CELLS * LAST).map(at).collect()
}

/// Growth in each cell as given by `rate`, which is about 1. Until the progress 1 it adds up to
/// `amount`.
pub fn growth(amount: f64, rate: impl Fn(f64) -> f64) -> Vec<f64> {
    let cells = 0..CELLS * LAST;
    let mut cells: Vec<f64> = cells
        .map(|cell| rate((cell as f64 + 0.5) / CELLS as f64))
        .collect();
    let sum: f64 = cells[..CELLS].iter().sum();
    cells.iter_mut().for_each(|cell| *cell *= amount / sum);
    cells
}

/// Changes the growth in the cells for one run, with a number whose meaning it knows.
pub type Own = (fn(&mut Rng, f64, &mut [f64]), f64);

/// The same growth, but in pieces of about `size`.
pub fn in_pieces(rng: &mut Rng, size: f64, cells: &mut [f64]) {
    let (mut waiting, mut next) = (0.0, size * within(rng, 0.0, 1.0));
    for cell in cells {
        waiting += std::mem::take(cell);
        while waiting >= next {
            *cell += next;
            waiting -= next;
            next = size * within(rng, 0.2, 1.8);
        }
    }
}

/// Something that is taken at once.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub at: f64,
    /// Less than 0 if it is given back.
    pub size: f64,
}

/// Rises and falls again, from 0 to `size` and back.
#[derive(Clone, Copy, Debug)]
pub struct Swing {
    pub size: f64,
    /// How much progress one rise and fall takes.
    pub period: f64,
    /// The part of it that is the rise.
    pub rise: f64,
    pub phase: f64,
    /// Each run begins it at another point.
    pub own_phase: bool,
}

/// Something that takes a part of the budget. Amounts are in the unit of the file, and the
/// progress is 1 at the planned end.
#[derive(Clone)]
pub struct Part {
    pub name: String,
    /// The place of the part that this one belongs to. The values in the file are added up.
    pub part_of: Option<usize>,
    /// Without it, the file does not have this part.
    pub named: bool,
    /// The file calls it a total. It must never fall then.
    pub total: bool,
    /// Only one of so many samples has it.
    pub every: usize,
    /// What it has at the beginning.
    pub once: f64,
    /// How much it grows in each cell of the progress, the same in all runs.
    pub growth: Vec<f64>,
    pub own: Option<Own>,
    pub steps: Vec<Step>,
    /// The standard deviation of the places of the steps between runs.
    pub steps_move: f64,
    pub swing: Option<Swing>,
    /// From sample to sample.
    pub noise: f64,
    /// The standard deviation of its growth between runs, in parts of the growth.
    pub between: f64,
    /// It takes such a part of what is free, for each progress of 1. So it loads more if the
    /// program has more.
    pub elastic: f64,
}

/// A program that begins to free things when little is left.
#[derive(Clone, Copy, Debug)]
pub struct Reaction {
    /// It begins when less than this is free.
    pub below: f64,
    /// It gives back such a part of all that is taken from then on.
    pub share: f64,
    /// It cannot give back more than this.
    pub most: f64,
    /// The part that gets smaller.
    pub part: usize,
    /// The file says when it begins.
    pub told: bool,
}

/// What the limit is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LimitOn {
    /// Nothing is said in the file: used up when nothing is free.
    Nothing,
    Budget,
    /// The largest free piece. It is such a part of what is free, at the progress 0 and at 1.
    Piece(f64, f64),
}

/// What all runs of a program have in common.
#[derive(Clone)]
pub struct Program {
    pub parts: Vec<Part>,
    pub whole: f64,
    /// The whole is a figure, and changes by so much at this progress.
    pub whole_changes: Option<Step>,
    /// The file counts what is free, and not what is used.
    pub counts_free: bool,
    pub limit_on: LimitOn,
    /// How much is left when the budget counts as used up, in the figure of the limit.
    pub limit: f64,
    pub reaction: Option<Reaction>,
    /// How much `loaded` is at the progress 1.
    pub length: f64,
    /// About how many samples there are until the progress 1.
    pub samples: f64,
    /// Seconds between two samples.
    pub interval: f64,
    pub pauses: u64,
    pub gaps: u64,
    /// The standard deviations between runs: of all growth, of what is there at the beginning,
    /// and of the growth from one stretch of a run to the next, with the number of stretches.
    pub between: f64,
    pub between_once: f64,
    pub wander: (f64, f64),
    /// What is taken at once before this progress belongs to the beginning, and is at the same
    /// place in all runs.
    pub settled: f64,
    pub seed: u64,
}

/// Something is made smaller, from the beginning of the run on.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub part: usize,
    pub less: f64,
    /// What is left of the growth. 1 is no change.
    pub growth: f64,
}

/// How the file of a run ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ending {
    /// The budget was used up, and the file says so.
    UsedUp,
    /// Somebody closed it after such a part of the way to its end.
    Closed(f64),
    /// The same, but the file has no `end`.
    CutOff(f64),
}

/// A run up to its real end, and what is known about it.
pub struct Log {
    first: String,
    /// The progress, the time and the line.
    lines: Vec<(f64, f64, String)>,
    /// The progress as in the file, and how far the figure of the limit is from the limit.
    pub left: Vec<(f64, f64)>,
    /// The progress, as in the file, at which it was used up.
    pub end: Option<f64>,
    /// The progress, as in the file, from which on the program gave something back.
    pub saves_from: Option<f64>,
    /// What each part has gained by growth, without steps and swings, up to each cell.
    grown: Vec<Vec<f64>>,
    /// The same with steps.
    taken: Vec<Vec<f64>>,
    length: f64,
}

/// A run that is asked about, with earlier ones.
pub struct Case {
    pub program: Program,
    pub now: Log,
    pub earlier: Vec<(Log, Ending)>,
}

/// Steady, slower, faster, in pieces, in steps, up and down, or only at the beginning.
fn open_part(rng: &mut Rng, place: usize, planned: f64) -> (Part, f64) {
    let kind = if place == 0 {
        rng.below(4)
    } else {
        rng.below(8)
    };
    let mut part = Part::new(NAMES[place]);
    part.between = within(rng, 0.0, 0.08);
    if rng.percent(50) {
        part.noise = planned * within(rng, 0.0002, 0.003);
    }
    part.every = [1, 1, 2, 5][rng.below(4) as usize];
    let bend = within(rng, 0.3, 1.2);
    let (size, turns) = (within(rng, 0.0, 0.3), within(rng, 3.0, 12.0));
    let uneven = wander(rng, size, turns);
    let uneven = move |u: f64| uneven[(u * CELLS as f64) as usize];
    // The amounts are for a growth of 1, and are multiplied later.
    part.growth = match kind {
        0 | 7 => growth(1.0, uneven),
        1 => growth(1.0, |u| uneven(u) / (1.0 + bend * u)),
        2 => growth(1.0, |u| uneven(u) * (1.0 + bend * u)),
        3 => {
            part.own = Some((in_pieces, 1.0 / within(rng, 15.0, 80.0)));
            growth(1.0, uneven)
        }
        _ => vec![0.0; CELLS * LAST],
    };
    if kind == 4 {
        // As many for each progress of 1, and all until then add up to 1.
        let count = rng.between(1, 3);
        for later in 0..LAST {
            for _ in 0..count {
                let at = later as f64 + within(rng, 0.1, 0.95);
                let size = within(rng, 0.6, 1.4) / count as f64;
                part.steps.push(Step { at, size });
            }
        }
        part.steps_move = [0.0, 0.0, 0.05, 0.3][rng.below(4) as usize];
    }
    if kind == 5 {
        part.swing = Some(Swing {
            size: planned * within(rng, 0.02, 0.1),
            period: within(rng, 0.1, 0.7),
            rise: within(rng, 0.3, 0.95),
            phase: within(rng, 0.0, 1.0),
            own_phase: rng.percent(50),
        });
    }
    let weight = match kind {
        5 | 6 => 0.0,
        4 => within(rng, 0.15, 0.6),
        _ => within(rng, 0.2, 1.0),
    };
    (part, weight)
}

impl Part {
    /// A part that has nothing.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            part_of: None,
            named: true,
            total: false,
            every: 1,
            once: 0.0,
            growth: vec![0.0; CELLS * LAST],
            own: None,
            steps: Vec::new(),
            steps_move: 0.0,
            swing: None,
            noise: 0.0,
            between: 0.0,
            elastic: 0.0,
        }
    }

    /// Multiplies what comes after the beginning.
    pub fn times(&mut self, factor: f64) {
        self.growth.iter_mut().for_each(|cell| *cell *= factor);
        self.steps.iter_mut().for_each(|step| step.size *= factor);
        if let Some((_, number)) = &mut self.own {
            *number *= factor;
        }
    }
}

impl Program {
    /// A program of the open set: these may be looked at while a method is chosen.
    pub fn open(seed: u64) -> Self {
        let rng = &mut Rng::new(seed);
        let whole = within(rng, 2_000.0, 16_000.0).round();
        let mut program = Self::frame(rng, whole, seed);
        let planned = program.planned();
        let count = rng.between(2, 7) as usize;
        let drawn = (0..count).map(|place| open_part(rng, place, planned));
        let drawn: Vec<(Part, f64)> = drawn.collect();
        program.fill(rng, drawn);
        program
    }

    /// Everything but the parts.
    pub fn frame(rng: &mut Rng, whole: f64, seed: u64) -> Self {
        let small = whole * within(rng, 0.01, 0.04);
        let (limit_on, limit) = match rng.below(4) {
            0 | 1 => (LimitOn::Nothing, 0.0),
            2 => (LimitOn::Budget, small.round()),
            _ => {
                let first = within(rng, 0.7, 0.95);
                let last = first * within(rng, 0.4, 1.0);
                (LimitOn::Piece(first, last), (small * last).round())
            }
        };
        let changes = rng.percent(15).then(|| Step {
            at: within(rng, 0.1, 0.9),
            size: whole * [0.0, within(rng, -0.05, 0.03)][rng.below(2) as usize],
        });
        Self {
            parts: Vec::new(),
            whole,
            whole_changes: changes,
            counts_free: rng.percent(50),
            limit_on,
            limit,
            reaction: None,
            length: within(rng, 5e3, 5e4),
            samples: within(rng, 150.0, 600.0),
            interval: within(rng, 0.2, 1.0),
            pauses: 3,
            gaps: 2,
            // Some programs are used in another way in each run.
            between: if rng.percent(25) {
                within(rng, 0.08, 0.25)
            } else {
                within(rng, 0.0, 0.08)
            },
            between_once: within(rng, 0.0, 0.03),
            wander: (within(rng, 0.0, 0.35), within(rng, 3.0, 12.0)),
            settled: 0.05,
            seed,
        }
    }

    /// What is used when the limit is reached at the progress 1.
    pub fn planned(&self) -> f64 {
        let whole = self.whole_at(1.0);
        match self.limit_on {
            LimitOn::Piece(_, last) => whole - self.limit / last,
            _ => whole - self.limit,
        }
    }

    fn whole_at(&self, u: f64) -> f64 {
        let change = self.whole_changes.filter(|change| u >= change.at);
        self.whole + change.map_or(0.0, |change| change.size)
    }

    /// Divides the budget among the parts, so that it is used up at about the progress 1. The
    /// numbers are the weights of the parts in what comes after the beginning.
    pub fn fill(&mut self, rng: &mut Rng, parts: Vec<(Part, f64)>) {
        let planned = self.planned();
        let beginning = planned * within(rng, 0.15, 0.5);
        let begins: Vec<f64> = parts.iter().map(|_| within(rng, 0.1, 1.0)).collect();
        let all_begins: f64 = begins.iter().sum();
        let weights: f64 = parts.iter().map(|(_, weight)| weight).sum();
        // In some programs, most of the beginning is only taken a little later.
        let warm_up = rng.percent(30).then(|| within(rng, 0.003, 0.02));
        for ((mut part, weight), begin) in parts.into_iter().zip(begins) {
            part.times((planned - beginning) * weight / weights);
            part.once = beginning * begin / all_begins;
            if let Some(at) = warm_up {
                let size = 0.6 * part.once;
                part.once -= size;
                part.steps.push(Step { at, size });
            }
            part.total = part.noise == 0.0 && part.swing.is_none() && rng.percent(40);
            self.parts.push(part);
        }
        if self.parts.len() > 3 && rng.percent(35) {
            let inner = 1..=rng.between(1, 2) as usize;
            self.parts[inner]
                .iter_mut()
                .for_each(|part| part.part_of = Some(0));
            // If a part of it falls, it falls, too.
            self.parts[0].total = false;
        }
        if rng.percent(40) {
            // The first one always grows, but a part with parts has to have a name.
            let grown = usize::from(self.parts[1].part_of == Some(0));
            let last = self.parts.len() - 1;
            self.parts[if grown == 0 { 0 } else { last }].named = false;
        }
        if rng.percent(30) {
            // Something small that nobody thinks of.
            let mut rest = Part::new("small things");
            rest.once = planned * within(rng, 0.003, 0.02);
            rest.noise = rest.once * 0.1;
            rest.named = false;
            self.parts.push(rest);
        }
    }

    /// The same program, but it begins to free things when little is left.
    pub fn react(&mut self) {
        let rng = &mut Rng::new(self.seed ^ 0x5a5e);
        let planned = self.planned();
        let size = |part: &Part| part.once + part.growth[..CELLS].iter().sum::<f64>();
        let parts = 0..self.parts.len();
        let largest = parts.max_by(|a, b| size(&self.parts[*a]).total_cmp(&size(&self.parts[*b])));
        let part = largest.expect("a program has parts");
        self.parts[part].total = false;
        if let Some(whole) = self.parts[part].part_of {
            self.parts[whole].total = false;
        }
        self.reaction = Some(Reaction {
            below: self.whole - planned + planned * within(rng, 0.05, 0.2),
            share: within(rng, 0.5, 0.95),
            most: planned * within(rng, 0.03, 0.15),
            part,
            told: rng.percent(50),
        });
    }

    /// A run with the number `number`. The same number gives the same run, except for what
    /// follows from the changes.
    pub fn run(&self, number: u64, changes: &[Change]) -> Log {
        let rng = &mut Rng::new((self.seed << 8) + number);
        let (own, [grown, taken], saves) = self.tables(rng, changes);
        let log = self.write(rng, &own, saves);
        Log {
            grown,
            taken,
            ..log
        }
    }

    /// What each part has at the end of each cell, what it has gained by growth, without and with
    /// steps, and the first cell in which something is given back.
    #[allow(clippy::type_complexity)]
    fn tables(
        &self,
        rng: &mut Rng,
        changes: &[Change],
    ) -> (Vec<Vec<f64>>, [Vec<Vec<f64>>; 2], Option<usize>) {
        let all = LAST * CELLS;
        let faster = (1.0 + self.between * normal(rng)).max(0.2);
        let (mut own, mut grown, mut with_steps) = (Vec::new(), Vec::new(), Vec::new());
        let less = |place: usize| {
            let less = changes.iter().filter(|change| change.part == place);
            less.map(|change| change.less).sum::<f64>()
        };
        let slower = |place: usize| {
            let growth = changes.iter().filter(|change| change.part == place);
            growth.map(|change| change.growth).product::<f64>()
        };
        for (place, part) in self.parts.iter().enumerate() {
            let factor = faster * (1.0 + part.between * normal(rng)).max(0.2) * slower(place);
            let uneven = wander(rng, self.wander.0, self.wander.1);
            let mut cells = part.growth.clone();
            if let Some((change, number)) = part.own {
                change(rng, number, &mut cells);
            }
            let once = part.once * (1.0 + self.between_once * normal(rng));
            let mut steps = vec![0.0; all + 1];
            for step in &part.steps {
                let moves = if step.at < self.settled {
                    0.0
                } else {
                    part.steps_move
                };
                let at = step.at + moves * normal(rng) + 0.002 * normal(rng);
                let cell = (at.max(0.0) * CELLS as f64) as usize + 1;
                steps[cell.min(all)] += step.size * (1.0 + 0.03 * normal(rng));
            }
            let own_phase = within(rng, 0.0, 1.0);
            let swing = |cell: usize| {
                part.swing.map_or(0.0, |it| {
                    let phase = if it.own_phase { own_phase } else { it.phase };
                    let at = (cell as f64 / CELLS as f64 / it.period + phase).fract();
                    let falls = (1.0 - at) / (1.0 - it.rise);
                    it.size * (at / it.rise).min(falls)
                })
            };
            let (mut gained, mut stepped) = (0.0, 0.0);
            let (mut has, mut gains, mut takes) = (Vec::new(), Vec::new(), Vec::new());
            for cell in 0..=all {
                if cell > 0 {
                    gained += cells[cell - 1] * factor * uneven[cell - 1];
                }
                stepped += steps[cell];
                has.push((once - less(place) + gained + stepped + swing(cell)).max(0.0));
                gains.push(gained);
                takes.push(gained + stepped);
            }
            own.push(has);
            grown.push(gains);
            with_steps.push(takes);
        }
        // What depends on how much is free comes last.
        let (mut saved, mut saves, mut wanted) = (0.0f64, None, None);
        let mut taken = vec![0.0; self.parts.len()];
        for cell in 0..=all {
            let u = cell as f64 / CELLS as f64;
            let want: f64 =
                own.iter().map(|has| has[cell]).sum::<f64>() + taken.iter().sum::<f64>();
            let free = self.whole_at(u) - want + saved;
            if let Some(it) = self.reaction {
                let more = (want - wanted.unwrap_or(want)).max(0.0);
                if free < it.below {
                    let most = it.most.min(0.8 * own[it.part][cell]);
                    saved = (saved + it.share * more).min(most).max(saved);
                    saves = saves.or((saved > 0.0).then_some(cell));
                }
                own[it.part][cell] -= saved;
            }
            wanted = Some(want);
            for (place, part) in self.parts.iter().enumerate() {
                if part.elastic > 0.0 {
                    own[place][cell] += taken[place];
                    grown[place][cell] += taken[place];
                    with_steps[place][cell] += taken[place];
                    let growth = part.elastic * free.max(0.0) / CELLS as f64;
                    taken[place] += growth * slower(place);
                }
            }
        }
        (own, [grown, with_steps], saves)
    }

    /// The first line of the file.
    fn first(&self) -> String {
        let counted = if self.counts_free { "free" } else { "used" };
        let mut figures = format!(
            r#""loaded":{{"kind":"total","unit":"MiB"}},"{counted}":{{"kind":"level","unit":"MiB"}}"#
        );
        for part in self.parts.iter().filter(|part| part.named) {
            let kind = if part.total { "total" } else { "level" };
            let of = part.part_of.map_or("budget", |of| &self.parts[of].name);
            let name = &part.name;
            figures += &format!(r#","{name}":{{"kind":"{kind}","unit":"MiB","part_of":"{of}"}}"#);
        }
        let mut whole = self.whole.to_string();
        if self.whole_changes.is_some() {
            figures += r#","size":{"kind":"level","unit":"MiB"}"#;
            whole = r#""size""#.to_owned();
        }
        let limit = match self.limit_on {
            LimitOn::Nothing => String::new(),
            LimitOn::Budget if self.counts_free => {
                format!(r#","used_up_at":"free {}""#, self.limit)
            }
            LimitOn::Budget => format!(r#","used_up_at":"used {}""#, self.whole - self.limit),
            LimitOn::Piece(..) => {
                figures += r#","largest free piece":{"kind":"level","unit":"MiB","better":"more"}"#;
                format!(r#","used_up_at":"largest free piece {}""#, self.limit)
            }
        };
        format!(
            r#"{{"ugv_run":1,"axis":"loaded","budget":{{"{counted}":"{counted}","whole":{whole}{limit}}},"figures":{{{figures}}}}}"#
        )
    }

    /// The file, still without what the parts have gained.
    fn write(&self, rng: &mut Rng, own: &[Vec<f64>], saves: Option<usize>) -> Log {
        // Where the program waits, or the log or a figure has a gap, and for how long.
        let mut places = |most: u64, shortest: f64, longest: f64| -> Vec<(f64, f64)> {
            let count = rng.below(most + 1);
            let place = |_| {
                let seconds = within(rng, shortest, longest) * self.interval;
                (within(rng, 0.0, 1.1), seconds)
            };
            (0..count).map(place).collect()
        };
        let mut pauses = places(self.pauses, 10.0, 120.0);
        let mut gaps = places(self.gaps, 5.0, 25.0);
        let mut nulls = places(self.gaps, 2.0, 25.0);
        // At a place, `until` becomes the time at which it is over.
        let arrive = |places: &mut Vec<(f64, f64)>, u: f64, t: f64, until: &mut f64| {
            if let Some(i) = places.iter().position(|(at, _)| *at <= u) {
                *until = t + places.swap_remove(i).1;
            }
        };
        // 0 is the figure that counts the budget, and the parts follow.
        let unknown = rng.below(self.parts.len() as u64 + 1) as usize;
        let speed = (1.0 + 0.05 * normal(rng)).max(0.5) / self.samples / self.interval;
        let counted = if self.counts_free { "free" } else { "used" };

        let mut log = Log {
            first: self.first(),
            lines: Vec::new(),
            left: Vec::new(),
            end: None,
            saves_from: None,
            grown: Vec::new(),
            taken: Vec::new(),
            length: self.length,
        };
        let (mut t, mut u) = (within(rng, 0.0, 100.0), 0.0f64);
        let (mut goes_on, mut heard, mut known, mut now) = (0.0, 0.0, 0.0, 1.0);
        for n in 0.. {
            // The noise is drawn also where nothing is written, so that all runs with the same
            // number have the same.
            let mut has: Vec<f64> = Vec::new();
            let cell = (u * CELLS as f64) as usize;
            let between = u * CELLS as f64 - cell as f64;
            for (part, own) in self.parts.iter().zip(own) {
                let value = own[cell] + (own[cell + 1] - own[cell]) * between;
                let noise = if part.noise > 0.0 { normal(rng) } else { 0.0 };
                has.push(((value + part.noise * noise).max(0.0) * 100.0).round() / 100.0);
            }
            let used: f64 = has.iter().sum();
            let whole = (self.whole_at(u) * 100.0).round() / 100.0;
            let free = whole - used;
            let mut piece = None;
            let left = match self.limit_on {
                LimitOn::Piece(first, last) => {
                    let share = (first + (last - first) * u).max(0.2) * (1.0 + 0.01 * normal(rng));
                    let largest = (free * share.min(1.0) * 100.0).round() / 100.0;
                    piece = Some(largest);
                    largest - self.limit
                }
                _ => free - self.limit,
            };
            let progress = u * self.length;
            if left <= 0.0 {
                log.end = Some(progress);
                log.lines.push((progress, t, String::new()));
                break;
            }
            if log.saves_from.is_none() && saves.is_some_and(|from| cell >= from) {
                log.saves_from = Some(progress);
                if self.reaction.is_some_and(|reaction| reaction.told) {
                    let mark = [r#""mark":"begins to save","#, ""][rng.below(2) as usize];
                    let line = format!(r#"{{"t":{t:.3},{mark}"saves":true}}"#);
                    log.lines.push((progress, t, line));
                }
            }
            if t >= heard {
                let is_known = |figure: usize| t >= known || figure != unknown;
                let mut values = format!(r#""loaded":{progress:.3}"#);
                let mut add = |name: &str, value: f64, is_known: bool| {
                    values += &if is_known {
                        format!(r#","{name}":{value:.2}"#)
                    } else {
                        format!(r#","{name}":null"#)
                    };
                };
                let value = if self.counts_free { free } else { used };
                add(counted, value, is_known(0));
                if let Some(piece) = piece {
                    add("largest free piece", piece, is_known(0));
                }
                if self.whole_changes.is_some() {
                    add("size", whole, true);
                }
                if is_known(0) {
                    log.left.push((progress, left));
                }
                for (place, part) in self.parts.iter().enumerate() {
                    if part.named && n % part.every == 0 {
                        let inner = self.parts.iter().zip(&has);
                        let inner = inner.filter(|(inner, _)| inner.part_of == Some(place));
                        let value = has[place] + inner.map(|(_, has)| has).sum::<f64>();
                        add(&part.name, value, is_known(place + 1));
                    }
                }
                let line = format!(r#"{{"t":{t:.3},"values":{{{values}}}}}"#);
                log.lines.push((progress, t, line));
            }
            let passed = self.interval * within(rng, 0.5, 1.5);
            let faster = rng.percent(5).then(|| within(rng, 0.5, 1.5));
            let waits = t < goes_on;
            t += passed;
            if !waits {
                now = faster.unwrap_or(now);
                u += speed * now * passed;
                arrive(&mut pauses, u, t, &mut goes_on);
            }
            if u >= LAST as f64 {
                break;
            }
            arrive(&mut gaps, u, t, &mut heard);
            arrive(&mut nulls, u, t, &mut known);
        }
        log
    }

    /// The text of a what-if for the command. `None` if the part cannot be named there.
    pub fn what_if(&self, change: &Change) -> Vec<String> {
        let part = &self.parts[change.part];
        let name = if part.named { &part.name } else { NAMELESS };
        let mut texts = Vec::new();
        if change.less != 0.0 {
            texts.push(format!("{name} -{}", change.less));
        }
        if change.growth != 1.0 {
            texts.push(format!(
                "{name} growth -{}%",
                (100.0 * (1.0 - change.growth)).round()
            ));
        }
        texts
    }
}

impl Log {
    /// The file. A run without an end cannot be written as one that was used up.
    pub fn text(&self, ending: Ending) -> String {
        let share = match ending {
            Ending::UsedUp => 1.0,
            Ending::Closed(share) | Ending::CutOff(share) => share,
        };
        let until = self.reached(share);
        let mut text = self.first.clone();
        let mut last = 0.0;
        for (progress, t, line) in &self.lines {
            if *progress > until {
                break;
            }
            if !line.is_empty() {
                text += "\n";
                text += line;
            }
            last = *t;
        }
        match ending {
            Ending::UsedUp => {
                assert!(self.end.is_some(), "it was not used up");
                text += &format!(
                    "\n{{\"t\":{last:.3},\"end\":\"an allocation failed\",\"used_up\":true}}"
                );
            }
            Ending::Closed(_) => {
                text += &format!(
                    "\n{{\"t\":{last:.3},\"end\":\"closed by the user\",\"used_up\":false}}"
                );
            }
            Ending::CutOff(_) => {}
        }
        text + "\n"
    }

    /// The progress after such a part of the run, as in the file.
    pub fn reached(&self, share: f64) -> f64 {
        share * self.end.unwrap_or(LAST as f64 * self.length)
    }

    /// The last progress that the file has until then. After a gap, it can be far before it.
    pub fn written(&self, until: f64) -> f64 {
        let lines = self.lines.iter().take_while(|(at, _, _)| *at <= until);
        let values = lines.filter(|(_, _, line)| line.contains("values"));
        values.last().map_or(0.0, |(at, _, _)| *at)
    }

    /// How much a part grew for each unit of `loaded` until then, without steps and swings.
    pub fn rate(&self, part: usize, until: f64) -> f64 {
        let cell = (until / self.length * CELLS as f64) as usize;
        self.grown[part][cell] / until
    }

    /// The same with steps.
    pub fn rate_with_steps(&self, part: usize, until: f64) -> f64 {
        let cell = (until / self.length * CELLS as f64) as usize;
        self.taken[part][cell] / until
    }
}

impl Case {
    /// The run that is asked about, and up to five earlier ones. A quarter of these did not
    /// end because the budget was used up.
    pub fn new(program: Program) -> Self {
        let rng = &mut Rng::new(program.seed ^ 0xca5e);
        let mut earlier = Vec::new();
        for number in 1..=rng.below(6) {
            let log = program.run(number, &[]);
            let share = within(rng, 0.3, 0.95);
            let ending = match rng.below(8) {
                0 => Ending::Closed(share),
                1 => Ending::CutOff(share),
                _ if log.end.is_none() => Ending::CutOff(share),
                _ => Ending::UsedUp,
            };
            earlier.push((log, ending));
        }
        Self {
            now: program.run(0, &[]),
            earlier,
            program,
        }
    }

    /// The file that is asked about after such a part of the run, and the earlier ones.
    pub fn texts(&self, share: f64) -> Vec<String> {
        let now = self.now.text(Ending::CutOff(share));
        let earlier = self.earlier.iter().map(|(log, ending)| log.text(*ending));
        std::iter::once(now).chain(earlier).collect()
    }

    /// Where the earlier runs were really used up, sorted.
    pub fn ends(&self) -> Vec<f64> {
        let used_up = self
            .earlier
            .iter()
            .filter(|(_, how)| *how == Ending::UsedUp);
        let mut ends: Vec<f64> = used_up.filter_map(|(log, _)| log.end).collect();
        ends.sort_by(f64::total_cmp);
        ends
    }

    /// The same as somebody knows it who only has the files: the last progress of each.
    pub fn written_ends(&self) -> Vec<f64> {
        let used_up = self
            .earlier
            .iter()
            .filter(|(_, how)| *how == Ending::UsedUp);
        let ends = used_up.filter_map(|(log, _)| Some(log.written(log.end?)));
        let mut ends: Vec<f64> = ends.collect();
        ends.sort_by(f64::total_cmp);
        ends
    }
}

/// A set of programs: from a seed, and whether the program reacts to little that is left.
pub type Set = fn(u64, bool) -> Case;

/// The case of a program that may react.
pub fn case(mut program: Program, reacts: bool) -> Case {
    if reacts {
        program.react();
    }
    Case::new(program)
}
