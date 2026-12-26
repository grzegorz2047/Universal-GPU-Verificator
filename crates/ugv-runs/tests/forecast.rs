//! How well a forecast finds the known end of generated programs, next to two trivial methods.
//! `UGV_PROGRAMS` is the number of programs, or a range of seeds such as `70..80`. The tables
//! are printed with `--nocapture`.

mod budget;

use budget::{
    Case, Change, Ending, LAST, NAMELESS, Part, Program, Set, apart, apart2, case, early,
};
use ugv_runs::{Forecast, ForecastOptions, PartReport, Run, forecast};
use ugv_trace::Rng;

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
fn middle(ends: &[f64], now: f64) -> Answer {
    let middle = |ends: &[f64]| (ends[(ends.len() - 1) / 2] + ends[ends.len() / 2]) / 2.0;
    let end = (!ends.is_empty()).then(|| middle(ends));
    Answer {
        likely: end.map(|end| end.max(now)),
        ..Answer::default()
    }
}

/// It ends where the files of the earlier runs end.
fn as_before(case: &Case, share: f64) -> Answer {
    middle(
        &case.written_ends(),
        case.now.written(case.now.reached(share)),
    )
}

/// It ends where the earlier runs really ended. That is a little after the last sample, and no
/// file says it. This is only here to show how much it matters.
fn as_before_but_exact(case: &Case, share: f64) -> Answer {
    middle(&case.ends(), case.now.reached(share))
}

/// The command itself, from the files alone.
fn command(case: &Case, share: f64) -> Answer {
    let end = forecast_of(&case.texts(share), &[]).report.end;
    Answer {
        likely: end.likely,
        from: end.from,
        to: end.to,
    }
}

/// The first text is the run that is asked about.
fn forecast_of(texts: &[String], what_if: &[String]) -> Forecast {
    let read = |(i, text): (usize, &String)| {
        Run::read(&format!("run{i}.jsonl"), text.as_bytes(), None).expect("a valid file")
    };
    let runs: Vec<Run> = texts.iter().enumerate().map(read).collect();
    let what_if = what_if
        .iter()
        .map(|change| change.parse().expect("a change"));
    let options = ForecastOptions {
        what_if: what_if.collect(),
        ..ForecastOptions::default()
    };
    forecast(&runs, &options).expect("a forecast")
}

/// The command and the trivial methods.
const METHODS: [(&str, Method); 4] = [
    ("the command", command),
    ("a line through the last third", line),
    ("where earlier runs ended", as_before),
    ("the same, with their real ends", as_before_but_exact),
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
    /// Those with an upper end that hold. Without one, only the beginning can be wrong.
    closed_hold: usize,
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
            let holds = usize::from(from <= truth && truth <= to);
            self.holds += holds;
            self.closed_hold += if answer.to.is_some() { holds } else { 0 };
            match answer.to {
                Some(to) => self.widths.push((to - from) / truth),
                None => self.open += 1,
            }
        }
    }

    /// The error that such a part of the answers does not exceed.
    fn error(&self, part: f64) -> f64 {
        quantile(&self.errors, part)
    }

    fn row(&self) -> String {
        let answers = self.errors.len();
        let without = self.asked - answers;
        let mut cells = vec![format!("{without} ({})", percent(without, self.asked))];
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
            cells.push(percent(self.closed_hold, self.widths.len()));
        } else {
            cells.extend(["–"; 4].map(str::to_owned));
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

/// What the methods say about one program after one part of its run.
struct Asked {
    /// 0 without an earlier run that was used up, 1 with one or two, 2 with more.
    group: usize,
    /// The place in `SHARES`.
    share: usize,
    truth: f64,
    /// In the order of `METHODS`.
    answers: [Answer; 4],
}

/// Does something with each seed, on some threads. The result is in the order of the seeds.
fn each<T: Send>(seeds: std::ops::Range<u64>, work: impl Fn(u64) -> T + Sync) -> Vec<T> {
    let some = |thread: u64| -> Vec<(u64, T)> {
        let own = seeds.clone().filter(|seed| seed % 4 == thread);
        own.map(|seed| (seed, work(seed))).collect()
    };
    let mut all: Vec<(u64, T)> = std::thread::scope(|scope| {
        let threads = [0, 1, 2, 3].map(|thread| scope.spawn(move || some(thread)));
        let results = threads.map(|thread| thread.join().expect("no panic"));
        results.into_iter().flatten().collect()
    });
    all.sort_by_key(|(seed, _)| *seed);
    all.into_iter().map(|(_, result)| result).collect()
}

/// Asks each method about each program, after each part of its run.
fn ask(set: Set, reacts: bool, seeds: std::ops::Range<u64>) -> Vec<Asked> {
    let ask = |seed: u64| {
        let case = set(seed, reacts);
        let group = case.ends().len().div_ceil(2).min(2);
        let asked = |(share, part)| {
            Some(Asked {
                group,
                share,
                truth: case.now.end?,
                answers: METHODS.map(|(_, method)| method(&case, part)),
            })
        };
        let shares = SHARES.into_iter().enumerate();
        shares.filter_map(asked).collect::<Vec<Asked>>()
    };
    each(seeds, ask).into_iter().flatten().collect()
}

/// The score of a method in the cases that are chosen.
fn score(asked: &[Asked], method: usize, chosen: impl Fn(&Asked) -> bool) -> Score {
    let mut score = Score::default();
    for it in asked.iter().filter(|it| chosen(it)) {
        score.add(it.answers[method], it.truth);
    }
    score
}

/// Whether all methods have an answer. "Where earlier runs ended" has none without such a run.
fn all_answer(asked: &Asked) -> bool {
    asked.answers.iter().all(|answer| answer.likely.is_some())
}

/// The programs without an earlier run that was used up, if the command and the line answer.
fn both_answer(asked: &Asked) -> bool {
    asked.group == 0 && asked.answers[..2].iter().all(|a| a.likely.is_some())
}

/// The name of a group of programs, how many of the methods are compared, and who belongs to it.
type Group = (&'static str, usize, fn(&Asked) -> bool);

const GROUPS: [Group; 6] = [
    ("none", 4, |it| it.group == 0),
    (
        "none, where the command and the line answer",
        2,
        both_answer,
    ),
    ("1 or 2", 4, |it| it.group == 1),
    ("3 to 5", 4, |it| it.group == 2),
    ("all", 4, |_| true),
    ("all, where each method answers", 4, all_answer),
];

fn print(title: &str, asked: &[Asked]) {
    println!(
        "\n{title}\n\n| Earlier runs that were used up | Known | Method | Programs | No answer | Error, median | 95 of 100 | Largest | Too late | Interval holds | Its width, median | Without an upper end | Those with one hold |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    for (name, methods, chosen) in GROUPS {
        for (i, part) in SHARES.into_iter().enumerate() {
            for (j, (method, _)) in METHODS.iter().enumerate().take(methods) {
                let score = score(asked, j, |it| it.share == i && chosen(it));
                let known = 100.0 * part;
                let (count, row) = (score.asked, score.row());
                println!("| {name} | {known} % | {method} | {count} | {row} |");
            }
        }
    }
}

/// How often the command is nearer to the truth than each other method, where all answer.
fn print_nearer(asked: &[Asked]) {
    println!("\n| Known | Programs | The command is nearer than | in |\n|---|---|---|---|");
    for (i, part) in SHARES.into_iter().enumerate() {
        let both: Vec<&Asked> = asked
            .iter()
            .filter(|it| it.share == i && all_answer(it))
            .collect();
        for (j, (method, _)) in METHODS.iter().enumerate().skip(1) {
            let off = |it: &Asked, method: usize| {
                it.answers[method]
                    .likely
                    .map_or(f64::NAN, |end| (end - it.truth).abs())
            };
            let nearer = both.iter().filter(|it| off(it, 0) < off(it, j)).count();
            println!(
                "| {} % | {} | {method} | {} |",
                100.0 * part,
                both.len(),
                percent(nearer, both.len())
            );
        }
    }
}

/// What the interval of the command has to keep to, near what it does with 2,000 programs. So a
/// change that makes it say less is noticed, and not only one that makes it wrong.
struct Bounds {
    /// How often it holds, at least and at most. `chance` widens both.
    holds: [f64; 2],
    /// Its median width in parts of the true end, for each of `SHARES`, if it has both ends. This
    /// is a fifth more than measured, as the median of 400 programs is off by up to a tenth.
    width: [f64; 3],
    /// How often no upper end is named. Chance is added.
    open: [f64; 3],
}

/// How far a share can be off by chance with so many programs: three standard deviations.
fn chance(share: f64, programs: usize) -> f64 {
    3.0 * (share * (1.0 - share) / programs as f64).sqrt()
}

/// Programs that belong together.
struct Programs {
    name: &'static str,
    set: Set,
    first: u64,
    /// For those that do not react, those that do, and those of these without an earlier run that
    /// was used up.
    bounds: &'static [Bounds; 3],
    /// Whether earlier ends say more than the command after a quarter of the run.
    earlier_ends_win: bool,
}

/// It is meant to hold in 80 of 100.
const USUAL: [Bounds; 3] = [
    // Measured: 82.0 to 89.8 %; 59, 37 and 25 % wide; no upper end in 22, 9 and 5 %.
    Bounds {
        holds: [0.82, 0.9],
        width: [0.72, 0.45, 0.3],
        open: [0.23, 0.09, 0.06],
    },
    // Measured: 82.7 to 89.6 %; 62, 40 and 25 %; 22, 10 and 35 %. No upper end is named once the
    // file says that the program saves.
    Bounds {
        holds: [0.82, 0.9],
        width: [0.75, 0.48, 0.3],
        open: [0.23, 0.11, 0.36],
    },
    // Measured: 66.9 to 85.9 %; 67, 55 and 50 %; 46, 27 and 40 %. Nothing in the file tells that
    // these last longer than their beginning lets one expect. These are few, so their width can
    // be off by more.
    Bounds {
        holds: [0.66, 0.86],
        width: [0.85, 0.7, 0.65],
        open: [0.46, 0.28, 0.4],
    },
];

/// The interval of these is much too wide, and often has no upper end, as what was taken at the
/// beginning could come again. It holds nearly always, so there is no real bound from above. The
/// others only keep it from getting worse.
const EARLY: [Bounds; 3] = [
    // Measured: 93.5 to 98.0 %; 113, 97 and 51 %; 76, 32 and 26 %.
    Bounds {
        holds: [0.93, 0.98],
        width: [1.35, 1.16, 0.62],
        open: [0.76, 0.33, 0.26],
    },
    // Measured: 95.8 to 98.2 %; 108, 80 and 44 %; 70, 50 and 53 %.
    Bounds {
        holds: [0.95, 0.98],
        width: [1.3, 0.96, 0.53],
        open: [0.71, 0.5, 0.53],
    },
    // Measured: 85.4 to 99.2 %; 61, 92 and 61 %; 74, 87 and 94 %.
    Bounds {
        holds: [0.85, 0.99],
        width: [0.78, 1.2, 0.8],
        open: [0.75, 0.88, 0.95],
    },
];

const SETS: [Programs; 4] = [
    Programs {
        name: "open programs",
        set: |seed, reacts| case(Program::open(seed), reacts),
        first: OPEN,
        bounds: &USUAL,
        earlier_ends_win: false,
    },
    Programs {
        name: "the first programs kept apart, now for development",
        set: |seed, reacts| case(apart::program(seed), reacts),
        first: apart::FIRST,
        bounds: &USUAL,
        // If they react: 4.4 % instead of 4.9 %.
        earlier_ends_win: true,
    },
    Programs {
        name: "the programs that decided first",
        set: apart2::case,
        first: apart2::FIRST,
        bounds: &USUAL,
        earlier_ends_win: false,
    },
    Programs {
        name: "programs that take most at the beginning",
        set: early::case,
        first: early::FIRST,
        bounds: &EARLY,
        // 7.5 % instead of 7.6 %, and if they react 5.6 % instead of 6.1 %.
        earlier_ends_win: true,
    },
];

/// Seeds that nobody had looked at begin so much later. The first ones decided before the last
/// change of the command, the others after it. docs/RUNS.md has their table.
const UNSEEN: [u64; 2] = [640_000, 1_280_000];

const fn fresh(later: u64) -> [Programs; 2] {
    [
        Programs {
            name: "fresh programs of the kinds that decided first",
            first: apart2::FIRST + later,
            ..SETS[2]
        },
        Programs {
            name: "fresh programs that take most at the beginning",
            first: early::FIRST + later,
            ..SETS[3]
        },
    ]
}

/// Prints how well each method finds the ends of these programs, and gives back what is not as it
/// should be. So all tables are there, whatever they say.
fn compare(programs: &Programs, count: u64) -> Vec<String> {
    let mut wrong = Vec::new();
    for reacts in [false, true] {
        let asked = ask(programs.set, reacts, seeds(programs.first, count));
        let how = if reacts {
            "that react to little that is left"
        } else {
            "that do not react"
        };
        let title = format!("{}, {how}", programs.name);
        print(&title, &asked);
        print_nearer(&asked);
        for (share, known) in SHARES.into_iter().enumerate() {
            let mut check = |right: bool, what: &str| {
                if !right {
                    wrong.push(format!("{title}, {} %: {what}", 100.0 * known));
                }
            };
            let of = |method, chosen: fn(&Asked) -> bool| {
                score(&asked, method, |it| it.share == share && chosen(it))
            };
            let [command, line, before] = [0, 1, 2].map(|method| of(method, all_answer));
            check(command.error(0.5) < line.error(0.5), "the line is better");
            check(
                command.error(0.95) < line.error(0.95),
                "the line is better at its worst",
            );
            if share > 0 || !programs.earlier_ends_win {
                check(
                    command.error(0.5) < before.error(0.5),
                    "earlier ends are better",
                );
            }
            // Without earlier ends, the line is as good in the middle, or better, and much better
            // for programs that take most at the beginning. But at its worst it is worse.
            // Of 400 programs, about 85 have no earlier runs, and five of them decide this. That is
            // too few for the first set for development; with 2,000 it is true there, too.
            let [command, line] = [0, 1].map(|method| of(method, both_answer));
            if line.asked >= 400 || programs.first != apart::FIRST {
                check(
                    command.error(0.95) < line.error(0.95),
                    "without earlier runs, the line is better at its worst",
                );
            }

            let all = of(0, |_| true);
            check(
                100 * all.holds >= 75 * all.intervals,
                "the interval holds in less than 75 of 100",
            );
            let [plain, reacting, alone] = programs.bounds;
            let bounds = if reacts { reacting } else { plain };
            for what in bounds.exceeded(&all, share) {
                check(false, &what);
            }
            if reacts {
                for what in alone.exceeded(&of(0, |it| it.group == 0), share) {
                    check(false, &format!("without earlier runs, {what}"));
                }
            }
        }
    }
    wrong
}

impl Bounds {
    /// What the interval does not keep to after one of the `SHARES`.
    fn exceeded(&self, score: &Score, share: usize) -> Vec<String> {
        let part = |count: usize| count as f64 / score.intervals.max(1) as f64;
        let (holds, open) = (part(score.holds), part(score.open));
        let width = quantile(&score.widths, 0.5);
        let by_chance = |share: f64| chance(share, score.intervals);
        let [least, most] = self.holds;
        let mut wrong = Vec::new();
        if holds < least - by_chance(least) || holds > most + by_chance(most) {
            wrong.push(format!("the interval holds in {holds:.3}"));
        }
        if open > self.open[share] + by_chance(self.open[share]) {
            wrong.push(format!("no upper end in {open:.3}"));
        }
        // The median of a few says nothing.
        if score.widths.len() >= 40 && width > self.width[share] {
            wrong.push(format!("the interval is {width:.3} wide"));
        }
        wrong
    }
}

#[test]
fn the_command_next_to_the_trivial_methods() {
    let wrong: Vec<String> = SETS.iter().flat_map(|set| compare(set, 400)).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// With 2,000 programs, these decided before the last change of the command.
#[test]
fn the_fresh_programs() {
    let sets = fresh(UNSEEN[0]);
    let wrong: Vec<String> = sets.iter().flat_map(|set| compare(set, 400)).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// These decided after it, and nothing failed. Of the first 400 of them, too few have no earlier
/// run: the line is better at its worst there in 2 of 12 rows, where five programs decide. So all
/// 2,000 are asked.
#[test]
#[ignore = "takes long without --release; the CI runs it"]
fn the_programs_that_decided_last() {
    let sets = fresh(UNSEEN[1]);
    let wrong: Vec<String> = sets.iter().flat_map(|set| compare(set, 2_000)).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn most_is_taken_at_the_beginning_and_then_little() {
    for seed in early::FIRST..early::FIRST + 200 {
        let program = early::program(seed);
        let run = program.run(0, &[]);
        let end = run.end.expect("it is used up");
        // It is planned to end at 1.
        let planned = end / program.length;
        assert!((0.3..2.5).contains(&planned), "{seed}: {planned}");
        let left = |from: f64| {
            let mut left = run.left.iter();
            let found = left.find(|(at, _)| *at >= from * program.length);
            *found.expect("a value")
        };
        // Less than half is left after the first scene, and that lasts for most of the run.
        let ((_, first), (scene, then)) = (left(0.0), left(early::LATEST));
        assert!(then < 0.5 * first, "{seed}: {then} of {first}");
        assert!(scene < 0.4 * end, "{seed}: {scene} of {end}");
    }
}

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

/// What the report says if a part without a name is among the three that grow most.
const ALARM: &str = "among the three parts that grow most";

fn has_alarm(forecast: &Forecast) -> bool {
    let warnings = &forecast.report.warnings;
    warnings.iter().any(|warning| warning.contains(ALARM))
}

fn nameless(forecast: &Forecast) -> &PartReport {
    let mut parts = forecast.report.parts.iter();
    parts.find(|part| part.name.is_none()).expect("its own row")
}

/// Whether the part without a name is one of the first three rows of the table.
fn is_high_up(forecast: &Forecast) -> bool {
    let parts = forecast.report.parts.iter();
    let mut first = parts.filter(|part| part.part_of.is_none()).take(3);
    first.any(|part| part.name.is_none() && part.rate > Some(0.0))
}

/// Whether a part takes something at once later on.
fn in_steps(part: &Part) -> bool {
    part.steps.iter().any(|step| step.at >= 0.05)
}

/// Whether a part takes nothing at once later on, and does not rise and fall.
fn only_grows(part: &Part) -> bool {
    part.swing.is_none() && !in_steps(part) && part.growth.iter().all(|cell| *cell >= 0.0)
}

/// What came out when parts were left out of the file.
#[derive(Default)]
struct LeftOut {
    /// Nothing is left out: programs, and those with an alarm.
    complete: [usize; 2],
    /// Nothing is left out, but the parts are said to be larger than the whole.
    larger: usize,
    /// Something that grows and is one of the three largest: all, and those with an alarm.
    large: [usize; 2],
    /// Something that does not grow, or is not one of the three.
    small: [usize; 2],
    /// For those that are large: how far the rate is off, in parts of the true one, and how
    /// often none is given.
    rates: Vec<f64>,
    no_rate: usize,
    /// How often the table of the report has it among the first three, but there is no alarm.
    silent: usize,
    /// Parts that grow in steps, for which there is no known rate to compare with: all, those that
    /// are one of the three that took most in the known part, and how many of these have an alarm.
    in_steps: [usize; 3],
}

/// Leaves out each part in turn after half of the run.
fn left_out(seed: u64, set: Set) -> LeftOut {
    let mut found = LeftOut::default();
    let mut program = set(seed, false).program;
    program.parts.iter_mut().for_each(|part| part.named = true);
    let log = program.run(0, &[]);
    let known = log.reached(0.5);
    let text = |program: &Program| [program.run(0, &[]).text(Ending::CutOff(0.5))];
    let alarm = |yes: bool| [1, usize::from(yes)];
    let complete = forecast_of(&text(&program), &[]);
    found.complete = alarm(has_alarm(&complete));
    let mut warnings = complete.report.warnings.iter();
    found.larger = usize::from(warnings.any(|warning| warning.contains("larger than it")));
    let inside = |place: usize| {
        let parts = program.parts.iter().enumerate();
        parts.filter(move |(_, part)| part.part_of == Some(place))
    };
    // What is grown by a part and by those in it.
    let rate = |place: usize| {
        let inner: f64 = inside(place).map(|(inner, _)| log.rate(inner, known)).sum();
        log.rate(place, known) + inner
    };
    let top = |place: &usize| program.parts[*place].part_of.is_none();
    let rates: Vec<f64> = (0..program.parts.len()).filter(top).map(rate).collect();
    let all: f64 = rates.iter().sum();
    let with_steps = |place: usize| {
        let inner = inside(place).map(|(inner, _)| log.rate_with_steps(inner, known));
        log.rate_with_steps(place, known) + inner.sum::<f64>()
    };
    let all_taken: Vec<f64> = (0..program.parts.len())
        .filter(top)
        .map(with_steps)
        .collect();
    for place in (0..program.parts.len()).filter(top) {
        // No part that others belong to is left out.
        let part = &program.parts[place];
        if inside(place).count() > 0 || !(only_grows(part) || in_steps(part)) {
            continue;
        }
        let mut without = program.clone();
        without.parts[place].named = false;
        let forecast = forecast_of(&text(&without), &[]);
        if in_steps(part) {
            let truth = with_steps(place);
            let larger = all_taken.iter().filter(|other| **other > truth).count();
            let large = larger < 3 && truth > 0.02 * all_taken.iter().sum::<f64>();
            found.in_steps[0] += 1;
            found.in_steps[1] += usize::from(large);
            found.in_steps[2] += usize::from(large && has_alarm(&forecast));
            continue;
        }
        let truth = rate(place);
        let larger = rates.iter().filter(|other| **other > truth).count();
        let to = if larger < 3 && truth > 0.02 * all {
            let said = nameless(&forecast).rate;
            found
                .rates
                .extend(said.map(|said| (said - truth).abs() / truth));
            found.no_rate += usize::from(said.is_none());
            found.silent += usize::from(is_high_up(&forecast) && !has_alarm(&forecast));
            &mut found.large
        } else {
            &mut found.small
        };
        to[0] += 1;
        to[1] += usize::from(has_alarm(&forecast));
    }
    found
}

#[test]
fn a_part_that_was_left_out_is_found_with_its_rate() {
    for Programs {
        name, set, first, ..
    } in SETS
    {
        let all = each(seeds(first, 200), |seed| left_out(seed, set));
        let sum = |count: fn(&LeftOut) -> [usize; 2]| {
            let counts = all.iter().map(count);
            counts.fold([0, 0], |a, b| [a[0] + b[0], a[1] + b[1]])
        };
        let (complete, large, small) = (sum(|a| a.complete), sum(|a| a.large), sum(|a| a.small));
        let rates: Vec<f64> = all.iter().flat_map(|a| a.rates.clone()).collect();
        let in_steps = [0, 1, 2].map(|i| all.iter().map(|a| a.in_steps[i]).sum::<usize>());
        println!(
            "\n{name}: alarms if nothing is left out: {} of {}, and \"larger than it\" in {}; \
             alarms if a part is left out that is one of the three that grow most: \
             {} of {}; another part: {} of {}. The rate is off by {:.1} % (median), {:.1} % (95 of \
             100), {:.1} % (largest), and not given in {}. No alarm, although it is one of the \
             first three rows: {}. Not in these numbers: {} parts that take something at once \
             later on. {} of them are one of the three that took most, and of these {} have an \
             alarm.",
            complete[1],
            complete[0],
            all.iter().map(|a| a.larger).sum::<usize>(),
            large[1],
            large[0],
            small[1],
            small[0],
            100.0 * quantile(&rates, 0.5),
            100.0 * quantile(&rates, 0.95),
            100.0 * quantile(&rates, 1.0),
            all.iter().map(|a| a.no_rate).sum::<usize>(),
            all.iter().map(|a| a.silent).sum::<usize>(),
            in_steps[0],
            in_steps[1],
            in_steps[2],
        );
        assert!(100 * complete[1] <= complete[0], "alarms without a reason");
        // The third and the fourth can be nearly the same.
        // In programs that take most at the beginning, the command counts much of that as growth,
        // for it is more than 15 of 100 steps. So its order is another one: 188 of 742 with 2,000.
        if first != early::FIRST {
            assert!(10 * small[1] <= small[0], "alarms for what grows little");
        }
        assert_eq!(
            all.iter().map(|a| a.larger).sum::<usize>(),
            0,
            "they add up"
        );
        if first == OPEN {
            assert!(100 * large[1] >= 85 * large[0], "it is found");
            assert!(quantile(&rates, 0.5) < 0.05, "with its rate");
        }
    }
}

/// A change to a part that only grows, a fixed amount or half of the growth. The limit has to be
/// on the budget, as nobody knows how a largest free piece depends on the parts.
fn change(program: &mut Program, growth: bool) -> Option<Change> {
    if matches!(program.limit_on, budget::LimitOn::Piece(..)) {
        return None;
    }
    let grows = |part: &Part| part.growth[0] > 0.0 && only_grows(part);
    let part = program.parts.iter().position(grows)?;
    // What is taken a little after the beginning is there at once here.
    let own = &mut program.parts[part];
    own.once += own.steps.drain(..).map(|step| step.size).sum::<f64>();
    let less = (0.8 * own.once).floor();
    Some(if growth {
        Change {
            part,
            less: 0.0,
            growth: 0.5,
        }
    } else {
        Change {
            part,
            less,
            growth: 1.0,
        }
    })
}

/// How a what-if after half of a run compares with the run that really has the change.
struct WhatIf {
    /// The errors of the forecast without and with the change, in parts of the true end.
    plain: f64,
    changed: f64,
    /// The change of the end that the report gives, for each that really came.
    moved: f64,
    too_late: bool,
}

fn what_if(case: &Case, change: &Change) -> Option<WhatIf> {
    let truth = case.now.end?;
    let changed = case.program.run(0, &[*change]).end?;
    let forecast = forecast_of(&case.texts(0.5), &case.program.what_if(change));
    let text = forecast.text();
    assert!(text.contains("arithmetic and not a promise"), "{text}");
    assert!(
        text.contains("a program that has more may also load more"),
        "{text}"
    );
    let old = forecast.report.end.likely?;
    let new = forecast.report.what_if[0].end.likely?;
    Some(WhatIf {
        plain: (old - truth).abs() / truth,
        changed: (new - changed).abs() / changed,
        moved: (new - old) / (changed - truth),
        too_late: new > changed,
    })
}

fn tell(what: &str, all: &[WhatIf]) -> [f64; 3] {
    let median =
        |value: fn(&WhatIf) -> f64| quantile(&all.iter().map(value).collect::<Vec<f64>>(), 0.5);
    let late = all.iter().filter(|it| it.too_late).count();
    let medians = [
        median(|it| it.plain),
        median(|it| it.changed),
        median(|it| it.moved),
    ];
    println!(
        "{what}: {} programs; the end is off by {:.1} % without the change and by {:.1} % with it \
         (medians); the report moves it by {:.2} of what really came (median); too late in {}",
        all.len(),
        100.0 * medians[0],
        100.0 * medians[1],
        medians[2],
        percent(late, all.len()),
    );
    medians
}

#[test]
fn a_what_if_is_what_happens_unless_the_program_loads_more() {
    for (growth, what) in [(false, "a fixed amount"), (true, "half of the growth")] {
        let mut medians = Vec::new();
        for (elastic, how) in [(0.0, "loads the same"), (1.0, "loads more if it has more")] {
            let all = each(seeds(OPEN, 200), |seed| {
                let mut program = Program::open(seed);
                let change = change(&mut program, growth)?;
                let other = (change.part + 1) % program.parts.len();
                program.parts[other].elastic = elastic;
                program.parts[other].total = false;
                what_if(&Case::new(program), &change)
            });
            let all: Vec<WhatIf> = all.into_iter().flatten().collect();
            let [_, changed, moved] = tell(&format!("{what}, {how}"), &all);
            // Half of the growth moves the end far beyond what is known.
            assert!(
                changed < if growth { 0.15 } else { 0.1 },
                "{what}, {how}: {changed}"
            );
            medians.push(moved);
        }
        assert!((0.9..1.3).contains(&medians[0]), "{what}: {medians:?}");
        // It promises too much if the program loads more. With half of the growth, that is
        // hidden by how far away the end is.
        if !growth {
            assert!(medians[1] > 1.3, "{what}: {medians:?}");
        }
    }
}

/// What earlier runs that were closed do to a forecast after half of a run.
struct Closed {
    truth: f64,
    /// The forecasts: without them, with them, with them as if they were used up there, with
    /// all of the same runs, and with the closed ones if no file says how or that they ended.
    ends: [f64; 5],
    /// Where they were closed, the one in the middle.
    middle: f64,
}

fn closed(seed: u64, set: Set) -> Option<Closed> {
    let program = set(seed, false).program;
    let rng = &mut Rng::new(seed ^ 0xc105);
    let earlier = [1, 2, 3].map(|number| program.run(number, &[]));
    let shares = [(); 3].map(|()| budget::within(rng, 0.55, 0.95));
    let now = program.run(0, &[]);
    let likely = |earlier: Vec<String>| {
        let texts = [vec![now.text(Ending::CutOff(0.5))], earlier].concat();
        forecast_of(&texts, &[]).report.end.likely
    };
    let runs = || earlier.iter().zip(shares);
    let closed: Vec<String> = runs()
        .map(|(log, share)| log.text(Ending::Closed(share)))
        .collect();
    let as_used_up = closed
        .iter()
        .map(|text| text.replace(r#""used_up":false"#, r#""used_up":true"#));
    let cut_off = runs().map(|(log, share)| log.text(Ending::CutOff(share)));
    let cut_off: Vec<String> = cut_off.collect();
    let mut places: Vec<f64> = runs()
        .map(|(log, share)| log.written(log.reached(share)))
        .collect();
    places.sort_by(f64::total_cmp);
    let whole = runs().map(|(log, _)| log.end.map(|_| log.text(Ending::UsedUp)));
    Some(Closed {
        truth: now.end?,
        ends: [
            likely(Vec::new())?,
            likely(closed.clone())?,
            likely(as_used_up.collect())?,
            likely(whole.collect::<Option<_>>()?)?,
            likely(cut_off)?,
        ],
        middle: places[1],
    })
}

#[test]
fn closed_runs_help_and_are_no_ends() {
    for Programs {
        name, set, first, ..
    } in SETS
    {
        let all = each(seeds(first, 200), |seed| closed(seed, set));
        let all: Vec<Closed> = all.into_iter().flatten().collect();
        let error = |place: usize| {
            let off = all
                .iter()
                .map(|it| (it.ends[place] - it.truth).abs() / it.truth);
            quantile(&off.collect::<Vec<f64>>(), 0.5)
        };
        let count = |what: fn(&Closed) -> bool| all.iter().filter(|it| what(it)).count();
        let earlier = count(|it| it.ends[1] < it.ends[0]);
        let nearer = count(|it| {
            let off = |end: f64| (end - it.truth).abs();
            off(it.ends[1]) < off(it.ends[0])
        });
        let below = count(|it| it.ends[1] < it.ends[2]);
        // As if they were used up there, the end would be drawn to that place, also from below.
        let without_reason = count(|it| it.ends[1] < it.ends[2] && it.ends[1] >= it.middle);
        println!(
            "\n{name}, {} programs with three earlier runs. Median error of the end without them: \
             {:.1} %, with them closed after 55 to 95 %: {:.1} %, if the file says that they were \
             used up there: {:.1} %, with all of them: {:.1} %. The closed runs move the end \
             nearer in {}, and make it earlier in {}. Earlier than as if they were used up there: \
             {below}, and of these the end is not before the place where they were closed in: \
             {without_reason}",
            all.len(),
            100.0 * error(0),
            100.0 * error(1),
            100.0 * error(2),
            100.0 * error(3),
            percent(nearer, all.len()),
            percent(earlier, all.len()),
        );
        // They show what comes. That can make the end earlier, but not that they ended.
        assert_eq!(without_reason, 0);
        assert!(all.iter().all(|it| it.ends[1] == it.ends[4]), "{name}");
        assert!(error(1) < error(0) && error(3) <= error(1), "{name}");
        assert!(2 * nearer > all.len(), "{name}");
    }
}

/// The best of several runs, as something else can slow down any of them.
#[allow(clippy::disallowed_methods)] // This measures the program and is not a replay.
fn seconds(times: usize, work: impl Fn()) -> f64 {
    let measured = (0..times).map(|_| {
        let start = std::time::Instant::now();
        work();
        start.elapsed().as_secs_f64()
    });
    measured.fold(f64::INFINITY, f64::min)
}

/// A run with about `samples` samples until its end, half of which is known, and a whole one.
fn long(samples: f64) -> [String; 2] {
    let mut program = Program::open(3);
    (program.samples, program.pauses) = (samples, 0);
    let half = program.run(0, &[]).text(Ending::CutOff(0.5));
    [half, program.run(1, &[]).text(Ending::UsedUp)]
}

#[test]
fn a_long_run_takes_no_longer_for_each_sample() {
    let time = |samples: f64| {
        let texts = long(samples);
        seconds(3, || {
            let forecast = forecast_of(&texts, &[]);
            assert!(forecast.text().len() + forecast.page("").len() > 1_000);
        })
    };
    let (short, long) = (time(2_000.0), time(32_000.0));
    println!("{:.1} ms, {:.1} ms", 1e3 * short, 1e3 * long);
    // It would be 256 times with the square of the length.
    assert!(long < 60.0 * short, "{short} s, {long} s");
}

#[test]
#[ignore = "a measurement, only useful with --release"]
fn a_million_samples_take_a_few_seconds() {
    let texts = long(700_000.0);
    let lines: usize = texts.iter().map(|text| text.lines().count()).sum();
    let bytes: usize = texts.iter().map(String::len).sum();
    let took = seconds(3, || {
        let forecast = forecast_of(&texts, &[]);
        assert!(forecast.text().len() + forecast.page("").len() > 1_000);
    });
    println!("{lines} lines, {bytes} bytes: {took:.2} s");
}

#[test]
fn the_same_files_give_the_same_forecast() {
    for seed in 0..20 {
        let texts = Case::new(Program::open(seed)).texts(0.5);
        let report = || {
            let forecast = forecast_of(&texts, &[]);
            let json = serde_json::to_string(&forecast.report).expect("a report");
            (forecast.text(), forecast.page(""), json)
        };
        assert!(report() == report(), "{seed}");
    }
}
