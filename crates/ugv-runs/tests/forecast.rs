//! How well a forecast finds the known end of generated programs, next to two trivial methods.
//! `UGV_PROGRAMS` is the number of programs, or a range of seeds such as `70..80`. The tables
//! are printed with `--nocapture`.

mod budget;

use budget::{Case, Change, Ending, LAST, NAMELESS, Part, Program, Set};
use std::collections::BTreeMap;

/// The open programs begin with this seed. Others are kept apart.
const OPEN: u64 = 0;
/// A forecast is made after such parts of the run.
const SHARES: [f64; 3] = [0.25, 0.5, 0.75];

fn seeds(first: u64, default: u64) -> std::ops::Range<u64> {
    let programs = std::env::var("UGV_PROGRAMS").unwrap_or(default.to_string());
    let (from, end) = programs.split_once("..").unwrap_or(("0", &programs));
    let number = |n: &str| first + n.parse::<u64>().expect("a number");
    number(from)..number(end)
}

/// What a method says about the end.
#[derive(Clone, Copy, Debug, Default)]
struct Answer {
    likely: Option<f64>,
    from: Option<f64>,
    /// Without it, but with `from`, there is no upper end.
    to: Option<f64>,
}

/// Forecasts the end of the first run of the case from such a part of it.
type Method = fn(&Case, f64) -> Answer;

/// A straight line through the last third of what is known, by least squares, up to the limit.
/// Where the program waits, the first sample counts.
fn line(case: &Case, share: f64) -> Answer {
    let now = case.now.reached(share);
    let known = case
        .now
        .left
        .iter()
        .filter(|(progress, _)| *progress <= now);
    let mut known: Vec<(f64, f64)> = known.copied().collect();
    known.dedup_by_key(|(progress, _)| *progress);
    let (Some(first), Some(last)) = (known.first(), known.last()) else {
        return Answer::default();
    };
    let third = last.0 - (last.0 - first.0) / 3.0;
    known.retain(|(progress, _)| *progress >= third);
    let count = known.len() as f64;
    let x = known.iter().map(|(x, _)| x).sum::<f64>() / count;
    let y = known.iter().map(|(_, y)| y).sum::<f64>() / count;
    let both: f64 = known.iter().map(|(a, b)| (a - x) * (b - y)).sum();
    let square: f64 = known.iter().map(|(a, _)| (a - x) * (a - x)).sum();
    // It never gets there if what is left does not get less.
    let end = (both < 0.0).then_some(x - y * square / both);
    Answer {
        likely: end.map(|end| end.max(now)),
        ..Answer::default()
    }
}

/// It ends where the earlier runs were used up: the one in the middle, or between two of them.
fn as_before(case: &Case, share: f64) -> Answer {
    let ends = case.ends();
    let middle = |ends: &[f64]| (ends[(ends.len() - 1) / 2] + ends[ends.len() / 2]) / 2.0;
    let end = (!ends.is_empty()).then(|| middle(&ends));
    Answer {
        likely: end.map(|end| end.max(case.now.reached(share))),
        ..Answer::default()
    }
}

const TRIVIAL: [(&str, Method); 2] = [
    ("a line through the last third", line),
    ("where earlier runs ended", as_before),
];

/// How often and how well a method answered.
#[derive(Clone, Default)]
struct Score {
    asked: usize,
    /// In parts of the true end.
    errors: Vec<f64>,
    /// How many of the answers were too late.
    late: usize,
    intervals: usize,
    holds: usize,
    /// Without an upper end.
    open: usize,
    widths: Vec<f64>,
}

impl Score {
    fn add(&mut self, answer: Answer, truth: f64) {
        self.asked += 1;
        if let Some(likely) = answer.likely {
            self.errors.push((likely - truth).abs() / truth);
            self.late += usize::from(likely > truth);
        }
        if let Some(from) = answer.from {
            self.intervals += 1;
            let to = answer.to.unwrap_or(f64::INFINITY);
            self.holds += usize::from(from <= truth && truth <= to);
            match answer.to {
                Some(to) => self.widths.push((to - from) / truth),
                None => self.open += 1,
            }
        }
    }

    fn join(&mut self, other: &Self) {
        self.asked += other.asked;
        self.errors.extend(&other.errors);
        self.late += other.late;
        self.intervals += other.intervals;
        self.holds += other.holds;
        self.open += other.open;
        self.widths.extend(&other.widths);
    }

    /// The error that such a part of the answers does not exceed.
    fn error(&self, part: f64) -> f64 {
        quantile(&self.errors, part)
    }

    fn row(&self) -> String {
        let answers = self.errors.len();
        let mut cells = vec![percent(self.asked - answers, self.asked)];
        if answers > 0 {
            let error = |part| format!("{:.1} %", 100.0 * self.error(part));
            cells.extend([0.5, 0.95, 1.0].map(error));
            cells.push(percent(self.late, answers));
        } else {
            cells.extend(["–"; 4].map(str::to_owned));
        }
        if self.intervals > 0 {
            cells.push(percent(self.holds, self.intervals));
            cells.push(format!("{:.1} %", 100.0 * quantile(&self.widths, 0.5)));
            cells.push(percent(self.open, self.intervals));
        } else {
            cells.extend(["–"; 3].map(str::to_owned));
        }
        cells.join(" | ")
    }
}

fn quantile(values: &[f64], part: f64) -> f64 {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let place = (values.len() as f64 * part) as usize;
    let last = values.len().saturating_sub(1);
    values.get(place.min(last)).copied().unwrap_or(f64::NAN)
}

fn percent(part: usize, all: usize) -> String {
    format!("{:.1} %", 100.0 * part as f64 / all.max(1) as f64)
}

/// The scores by the number of earlier runs that were used up (none, 1 or 2, more), by the place
/// in `SHARES` and by the place of the method.
type Scores = BTreeMap<(usize, usize, usize), Score>;

/// Asks each method about each program. The work is divided among some threads, and the result
/// does not depend on them.
fn scores(
    set: Set,
    reacts: bool,
    seeds: std::ops::Range<u64>,
    methods: &[(&str, Method)],
) -> Scores {
    let some = |thread: u64| {
        let mut scores = Scores::new();
        for seed in seeds.clone().filter(|seed| seed % 4 == thread) {
            let mut program = set(seed);
            if reacts {
                program.react();
            }
            let case = Case::new(program);
            let Some(truth) = case.now.end else {
                continue;
            };
            let group = case.ends().len().div_ceil(2).min(2);
            for (i, share) in SHARES.into_iter().enumerate() {
                for (j, (_, method)) in methods.iter().enumerate() {
                    let score = scores.entry((group, i, j)).or_default();
                    score.add(method(&case, share), truth);
                }
            }
        }
        scores
    };
    let mut all = Scores::new();
    std::thread::scope(|scope| {
        let threads = [0, 1, 2, 3].map(|thread| scope.spawn(move || some(thread)));
        for thread in threads {
            for (key, score) in thread.join().expect("no panic") {
                all.entry(key).or_default().join(&score);
            }
        }
    });
    all
}

/// All groups together.
fn together(scores: &Scores, share: usize, method: usize) -> Score {
    let mut all = Score::default();
    for group in 0..3 {
        if let Some(score) = scores.get(&(group, share, method)) {
            all.join(score);
        }
    }
    all
}

fn print(title: &str, scores: &Scores, methods: &[(&str, Method)]) {
    println!(
        "\n{title}\n\n| Earlier runs that were used up | Known | Method | Programs | No answer | Error, median | 95 of 100 | Largest | Too late | Interval holds | Its width, median | Without an upper end |\n|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    for (group, name) in ["none", "1 or 2", "3 to 5", "all"].into_iter().enumerate() {
        for (i, share) in SHARES.into_iter().enumerate() {
            for (j, (method, _)) in methods.iter().enumerate() {
                let score = match group {
                    3 => together(scores, i, j),
                    _ => scores.get(&(group, i, j)).cloned().unwrap_or_default(),
                };
                let known = 100.0 * share;
                let (asked, row) = (score.asked, score.row());
                println!("| {name} | {known} % | {method} | {asked} | {row} |");
            }
        }
    }
}

#[test]
fn the_trivial_methods_on_the_open_programs() {
    for (title, reacts) in [("Open programs", false), ("The same, but they react", true)] {
        let scores = scores(Program::open, reacts, seeds(OPEN, 200), &TRIVIAL);
        print(title, &scores, &TRIVIAL);
        // They are no straw men: with half of the run, both are often near.
        for method in 0..2 {
            let score = together(&scores, 1, method);
            assert!(score.error(0.5) < 0.2, "{}", score.row());
        }
    }
}

/// The generator itself: what is said about the truth has to be true.
#[test]
fn the_generator_does_what_it_says() {
    let (mut without_an_end, mut longer, mut elastic) = (0, 0, 0);
    for seed in 0..100 {
        let program = Program::open(seed);
        let run = program.run(0, &[]);
        assert_eq!(
            run.text(Ending::CutOff(1.0)),
            program.run(0, &[]).text(Ending::CutOff(1.0))
        );
        let Some(end) = run.end else {
            without_an_end += 1;
            continue;
        };
        // It is planned to end at 1, and nothing in the file is beyond the limit.
        let planned = end / program.length;
        assert!((0.3..2.5).contains(&planned), "{seed}: {planned}");
        assert!(run.left.iter().all(|(_, left)| *left > 0.0));

        // With less growth or a smaller beginning, it lasts longer. It may never end then.
        let part = program.parts.iter().position(|part| part.growth[0] > 0.0);
        let part = part.expect("the first part grows");
        let slower = Change {
            part,
            less: 0.0,
            growth: 0.5,
        };
        let smaller = Change {
            part,
            less: (0.4 * program.parts[part].once).floor(),
            growth: 1.0,
        };
        let lasts = |program: &Program, change: Change| {
            let end = program.run(0, &[change]).end;
            end.unwrap_or(LAST as f64 * program.length)
        };
        for change in [slower, smaller] {
            assert!(lasts(&program, change) >= end, "{seed}: {change:?}");
        }

        // If a part also takes some of what is free, it ends earlier.
        let mut greedy = program.clone();
        greedy.parts[part].elastic = 0.5;
        if let Some(first) = greedy.run(0, &[]).end {
            assert!(first <= end, "{seed}");
            elastic += 1;
        }

        let mut careful = program.clone();
        careful.react();
        let careful = careful.run(0, &[]);
        assert!(careful.end.is_none_or(|later| later >= end), "{seed}");
        longer += usize::from(careful.end.is_none_or(|later| later > 1.02 * end));
        assert!(careful.saves_from.is_some_and(|from| from <= end), "{seed}");
    }
    println!("without an end: {without_an_end}, longer: {longer}, elastic: {elastic}");
    assert!(without_an_end <= 2 && longer >= 80);
    let named = Change {
        part: 0,
        less: 200.0,
        growth: 0.5,
    };
    let mut program = Program::open(0);
    program.parts[0].named = false;
    let texts = [
        format!("{NAMELESS} -200"),
        format!("{NAMELESS} growth -50%"),
    ];
    assert_eq!(program.what_if(&named), texts);
}

/// The files say what the generator knows, so that nothing has to be taken on trust.
#[test]
fn the_files_of_the_generator_add_up() {
    let mut hidden = 0;
    for seed in 0..60 {
        let case = Case::new(Program::open(seed));
        let program = &case.program;
        for text in case.texts(0.6) {
            let mut lines = text.lines().map(|line| {
                serde_json::from_str::<serde_json::Value>(line).expect("a JSON object")
            });
            let first = lines.next().expect("a first line");
            let parts = first["figures"].as_object().expect("figures");
            let parts = parts
                .iter()
                .filter(|(_, about)| about["part_of"] == "budget");
            let parts: Vec<&String> = parts.map(|(name, _)| name).collect();
            let mut rests = Vec::new();
            for line in lines {
                let values = &line["values"];
                let of_parts: Option<Vec<f64>> =
                    parts.iter().map(|part| values[*part].as_f64()).collect();
                let whole = values["size"].as_f64().unwrap_or(program.whole);
                let free = values["free"].as_f64().map(|free| whole - free);
                if let (Some(parts), Some(used)) = (of_parts, values["used"].as_f64().or(free)) {
                    let loaded = values["loaded"].as_f64().expect("a progress");
                    rests.push((loaded, used - parts.iter().sum::<f64>()));
                }
            }
            if program.parts.iter().all(|part| part.named) {
                assert!(rests.iter().all(|(_, rest)| rest.abs() < 1e-6), "{seed}");
            } else {
                hidden += 1;
                assert!(rests.iter().all(|(_, rest)| *rest > 0.0), "{seed}");
            }
        }
        // The known rate of a part without steps and swings is what its values show.
        let grows = |part: &Part| part.steps.is_empty() && part.swing.is_none();
        let Some(steady) = program
            .parts
            .iter()
            .position(|part| part.named && grows(part))
        else {
            continue;
        };
        let (until, own) = (case.now.reached(0.6), program.parts[steady].once);
        let has = own + case.now.rate(steady, until) * until;
        if program
            .parts
            .iter()
            .all(|part| part.part_of != Some(steady))
        {
            let name = &program.parts[steady].name;
            let text = case.now.text(Ending::CutOff(0.6));
            let last = text.lines().rev().find_map(|line| {
                let line: serde_json::Value = serde_json::from_str(line).ok()?;
                line["values"][name].as_f64()
            });
            let last = last.expect("a value");
            assert!(
                (last - has).abs() < 0.03 * program.whole,
                "{seed}: {last}, {has}"
            );
        }
    }
    assert!(hidden > 20);
}
