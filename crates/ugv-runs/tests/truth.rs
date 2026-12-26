//! How well the comparison finds what is known about generated runs. `UGV_PAIRS` is the number
//! of pairs in the first tests, or a range of seeds such as `70..80`. They print their tables
//! with `--nocapture`.

mod generator;

use generator::{Figure, Program, Scatter, Shape};
use std::collections::BTreeMap;
use ugv_runs::{Comparison, FigureReport, Run, compare};

/// Pairs are compared with so many runs of each side, the two themselves included.
const RUNS: [usize; 4] = [1, 2, 3, 5];
/// The place of 3 in `RUNS`: what `docs/RUNS.md` calls a good beginning.
const THREE: usize = 2;
/// Lengths of a passing difference in per cent of the compared part.
const LENGTHS: [f64; 4] = [12.0, 15.0, 20.0, 30.0];

fn seeds(default: u64) -> std::ops::Range<u64> {
    let pairs = std::env::var("UGV_PAIRS").unwrap_or(default.to_string());
    let (first, end) = pairs.split_once("..").unwrap_or(("0", &pairs));
    let number = |n: &str| n.parse().expect("a number");
    number(first)..number(end)
}

fn read(name: &str, text: &str) -> Run {
    Run::read(name, text.as_bytes(), None).expect("a valid file")
}

/// The first `count` runs of A and of B.
fn runs(program: &Program, count: usize) -> [Vec<Run>; 2] {
    [0, 1].map(|side| {
        (0..count as u64)
            .map(|i| read(&format!("{side}, {i}"), &program.run(side, i)))
            .collect()
    })
}

/// Compares with `count` runs of each side.
fn compared(runs: &[Vec<Run>; 2], count: usize, axis: &str) -> Comparison {
    let [a, b] = runs;
    let further = [&a[1..count], &b[1..count]];
    compare(&a[0], &b[0], further, Some(axis)).expect("two runs that can be compared")
}

fn figure<'a>(comparison: &'a Comparison, name: &str) -> &'a FigureReport {
    let mut figures = comparison.report.figures.iter();
    figures
        .find(|f| f.name == name)
        .expect("a figure of both runs")
}

fn is_called_different(figure: &FigureReport) -> bool {
    figure.parting.is_some() || figure.passing.is_some()
}

fn percent(part: usize, all: usize) -> String {
    format!("{:.1} %", 100.0 * part as f64 / all.max(1) as f64)
}

/// The median and the 90 % quantile.
fn quantiles(mut values: Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    let at = |part: f64| {
        values
            .get((values.len() as f64 * part) as usize)
            .unwrap_or(&f64::NAN)
    };
    format!("{:.1} / {:.1}", at(0.5), at(0.9))
}

/// What became of a known difference.
#[derive(Default)]
struct Found {
    found: usize,
    found_clean: usize,
    /// The right figure, but a lasting difference is called a passing one or the other way round.
    other_kind: usize,
    /// Another figure is named, too, or instead.
    others_too: usize,
    others_instead: usize,
    /// How far the beginning and the end are off, in per cent of the compared part.
    begins: Vec<f64>,
    ends: Vec<f64>,
}

/// In each pair, one figure differs in a known way. Medium and large differences have to be
/// found in at least so many per cent of the pairs with three and with five runs.
fn known_difference(shape: Shape, medium: [usize; 2], large: [usize; 2]) {
    println!("\n{shape:?}\n");
    println!(
        "| Size, median / 90 % in per cent of the value | Runs of each side | Found | Found in clean logs | Only as the other kind | Missed | Another figure, too | Another one instead | Begin off by, median / 90 % | End off by |\n|---|---|---|---|---|---|---|---|---|---|"
    );
    for (size, times, demanded) in [
        ("small", 2.0, [0, 0]),
        ("medium", 5.0, medium),
        ("large", 15.0, large),
    ] {
        let mut table: [Found; 4] = Default::default();
        let (mut sizes, mut clean) = (Vec::new(), 0);
        for seed in seeds(40) {
            let mut program = Program::new(seed);
            program.differ(times, shape);
            let truth = program.truth.expect("one figure differs");
            sizes.push(truth.percent);
            clean += usize::from(program.clean);
            let runs = runs(&program, 5);
            for (count, line) in RUNS.into_iter().zip(&mut table) {
                let comparison = compared(&runs, count, "loaded");
                let name = program.figures[truth.figure].name;
                let right = figure(&comparison, name);
                let mut kinds = [&right.parting, &right.passing];
                if shape == Shape::Passing {
                    kinds.reverse();
                }
                let [kind, other] =
                    kinds.map(|k| k.as_ref().filter(|k| k.difference * truth.sign > 0.0));
                if let Some(stretch) = kind {
                    let (first, last) = comparison.report.compared;
                    let off = |a: f64, b: f64| 100.0 * (a - b).abs() / (last - first);
                    line.found += 1;
                    line.found_clean += usize::from(program.clean);
                    line.begins.push(off(stretch.from, truth.from));
                    line.ends.push(off(stretch.to, truth.to.min(last)));
                } else if other.is_some() {
                    line.other_kind += 1;
                }
                let mut others = comparison.report.figures.iter();
                if others.any(|f| f.name != name && f.name != "time" && is_called_different(f)) {
                    if kind.or(other).is_some() {
                        line.others_too += 1;
                    } else {
                        line.others_instead += 1;
                    }
                }
            }
        }
        let pairs = sizes.len();
        for (count, line) in RUNS.into_iter().zip(table) {
            println!(
                "| {size}, {times} × ({}) | {count} | {} | {} | {} | {} | {} | {} | {} | {} |",
                quantiles(sizes.clone()),
                percent(line.found, pairs),
                percent(line.found_clean, clean),
                percent(line.other_kind, pairs),
                percent(pairs - line.found - line.other_kind, pairs),
                percent(line.others_too, pairs),
                percent(line.others_instead, pairs),
                quantiles(line.begins.clone()),
                if shape == Shape::Passing {
                    quantiles(line.ends)
                } else {
                    "–".to_owned()
                },
            );
            if let Some(i) = [3, 5].iter().position(|n| *n == count) {
                let what = format!("{shape:?}, {size}, {count} runs of each side");
                assert!(100 * line.found >= demanded[i] * pairs, "{what}");
                // The beginning of a slow growth is hidden in the scatter.
                if size == "large" && shape != Shape::Growth {
                    let near = line.begins.iter().filter(|off| **off <= 2.0).count();
                    assert!(100 * near >= 85 * line.found, "{what}");
                }
            }
        }
    }
}

#[test]
fn a_jump_is_found_where_it_is() {
    known_difference(Shape::Jump, [45, 75], [75, 90]);
}

#[test]
fn a_difference_that_grows_slowly_is_found() {
    known_difference(Shape::Growth, [40, 75], [75, 90]);
}

#[test]
fn a_difference_that_goes_away_again_is_found() {
    known_difference(Shape::Passing, [75, 90], [90, 95]);
}

/// How often something was judged, and with how many runs it was called different.
#[derive(Default)]
struct Alarms {
    judged: [usize; 4],
    either: [usize; 4],
    /// With three runs of each side.
    parting: usize,
    passing: usize,
    /// Until the end, or passing and at least as long as in `LENGTHS`.
    long: [usize; 4],
}

impl Alarms {
    /// `i` is the place in `RUNS`.
    fn add(&mut self, i: usize, figure: &FigureReport, compared: (f64, f64)) {
        self.judged[i] += usize::from(figure.judged.is_some());
        self.either[i] += usize::from(is_called_different(figure));
        if i == THREE {
            let parting = figure.parting.is_some();
            let length = figure.passing.as_ref().map(|p| p.to - p.from);
            self.parting += usize::from(parting);
            self.passing += usize::from(length.is_some());
            for (count, least) in self.long.iter_mut().zip(LENGTHS) {
                // Not exactly, because the ends of the steps are rounded.
                let least = (least - 0.5) / 100.0 * (compared.1 - compared.0);
                *count += usize::from(parting || length.is_some_and(|l| l > least));
            }
        }
    }
}

#[test]
fn runs_that_differ_only_by_chance_are_not_called_different() {
    // For each figure and for each scatter, in clean logs and in others.
    let mut alarms = BTreeMap::<(bool, String), Alarms>::new();
    let mut pairs = [0; 4];
    for seed in seeds(200) {
        let program = Program::new(seed);
        let runs = runs(&program, 5);
        for (i, count) in RUNS.into_iter().enumerate() {
            let comparison = compared(&runs, count, "loaded");
            let mut add = |name: String, report: &FigureReport| {
                let alarms = alarms.entry((program.clean, name)).or_default();
                alarms.add(i, report, comparison.report.compared);
            };
            let mut any = false;
            for Figure { name, scatter, .. } in &program.figures {
                let report = figure(&comparison, name);
                any |= is_called_different(report);
                add((*name).to_owned(), report);
                add(format!("{scatter:?}"), report);
            }
            pairs[i] += usize::from(any);
            // If one side is faster, the time does differ.
            if program.speeds[0] == program.speeds[1] {
                add(
                    "time, at the same speed".to_owned(),
                    figure(&comparison, "time"),
                );
            }
        }
    }
    println!(
        "\n| Logs | Figure or scatter | Judged | Until the end | Passing | Either, 3 runs of each side | Until the end, or passing for 12 % | 15 % | 20 % | 30 % | 2 runs | 5 runs | 1 run |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    for ((clean, name), it) in &alarms {
        let count = |n: usize, i: usize| {
            format!(
                "{n} ({:.2} %)",
                100.0 * n as f64 / it.judged[i].max(1) as f64
            )
        };
        let mut cells = vec![count(it.parting, THREE), count(it.passing, THREE)];
        cells.push(count(it.either[THREE], THREE));
        cells.extend(it.long.map(|n| count(n, THREE)));
        cells.extend([1, 3, 0].map(|i| count(it.either[i], i)));
        let (logs, judged) = (if *clean { "clean" } else { "others" }, it.judged[THREE]);
        println!("| {logs} | {name} | {judged} | {} |", cells.join(" | "));
    }
    let all = seeds(200).count();
    println!("\nPairs with any such figure, with 1, 2, 3 and 5 runs: {pairs:?} of {all}");
    for figure in &Program::new(0).figures {
        let both = [false, true].map(|clean| &alarms[&(clean, figure.name.to_owned())]);
        let sum = |count: fn(&Alarms) -> usize| both.map(count).iter().sum::<usize>() as f64;
        // 1 of 100, and what chance can add to that in so few pairs: three standard deviations.
        let expected = sum(|a| a.judged[THREE]) / 100.0;
        assert!(
            sum(|a| a.either[THREE]) <= expected + 3.0 * expected.sqrt(),
            "{}",
            figure.name
        );
    }
}

#[test]
fn a_slower_run_differs_by_time_but_not_by_progress() {
    for count in [1, 3] {
        let mut different = [0, 0];
        for seed in 0..30 {
            let mut program = Program::new(seed);
            program.speeds = [1.0, 0.5];
            program.pauses = false;
            if count == 1 {
                // One run of each side cannot tell anything else from a difference.
                program
                    .figures
                    .iter_mut()
                    .for_each(|f| f.scatter = Scatter::NoiseOnly);
            }
            let runs = runs(&program, count);
            // It falls while the program loads, so the slower run has more of it.
            let by_time = compared(&runs, count, "time");
            let free = figure(&by_time, "free");
            let higher = [&free.parting, &free.passing].into_iter().flatten();
            different[0] += usize::from(higher.into_iter().any(|s| s.difference > 0.0));
            let by_progress = compared(&runs, count, "loaded");
            different[1] += usize::from(is_called_different(figure(&by_progress, "free")));
        }
        println!("{count} runs of each side, by time and by progress: {different:?} of 30");
        assert!(
            different[0] >= 28 && different[1] <= 1,
            "{count}: {different:?}"
        );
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

/// A log with `n` samples in which the same thing happens again and again.
fn monotonous(n: usize, shape: &str) -> String {
    let mut lines =
        vec![r#"{"ugv_run":1,"axis":"loaded","figures":{"loaded":{"kind":"total"}}}"#.to_owned()];
    for t in 0..n {
        // Two lines change places.
        let i = if shape == "late" { t ^ 1 } else { t };
        let loaded = match shape {
            "one pause" => i.clamp(n / 20, n - n / 20),
            "many pauses" => i / 20 * 20,
            _ => i,
        };
        let free = if shape == "gaps" && i % 10 < 5 {
            "null"
        } else {
            "7.5"
        };
        lines.push(format!(
            r#"{{"t":{i},"values":{{"free":{free},"loaded":{loaded}}}}}"#
        ));
        if shape == "marks" && i % 10 == 0 {
            lines.push(format!(r#"{{"t":{i},"mark":"part {i} done"}}"#));
        }
    }
    lines.join("\n") + "\n"
}

#[test]
fn a_long_log_takes_no_longer_for_each_sample() {
    for shape in [
        "program",
        "one pause",
        "many pauses",
        "gaps",
        "late",
        "marks",
    ] {
        let time = |n: usize| {
            let mut program = Program::new(1);
            (program.samples, program.speeds) = (n as f64, [1.0, 1.0]);
            let texts = [0, 1].map(|side| match shape {
                "program" => program.run(side, 0),
                _ => monotonous(n, shape),
            });
            seconds(3, || {
                let [a, b] = [0, 1].map(|i| read(&i.to_string(), &texts[i]));
                let comparison = compare(&a, &b, [&[], &[]], None).expect("the same figures");
                assert!(comparison.text().len() + comparison.page("").len() > 1_000);
            })
        };
        let (short, long) = (time(1_000), time(16_000));
        println!("{shape}: {:.1} ms, {:.1} ms", 1e3 * short, 1e3 * long);
        // It would be 256 times with the square of the length.
        assert!(long < 60.0 * short, "{shape}: {short} s, {long} s");
    }
}

#[test]
#[ignore = "a measurement, only useful with --release"]
fn a_million_samples_take_a_few_seconds() {
    let mut program = Program::new(1);
    (program.samples, program.speeds) = (1e6, [1.0, 1.0]);
    let texts = [0, 1].map(|side| program.run(side, 0));
    let lines = [0, 1].map(|i| texts[i].lines().count());
    let bytes = texts[0].len() + texts[1].len();
    let reading = seconds(3, || texts.iter().for_each(|text| drop(read("a", text))));
    let [a, b] = [0, 1].map(|i| read(&i.to_string(), &texts[i]));
    let comparing = seconds(3, || {
        let comparison = compare(&a, &b, [&[], &[]], None).expect("the same figures");
        assert!(comparison.text().len() + comparison.page("").len() > 1_000);
    });
    println!(
        "{lines:?} lines, {bytes} bytes: read in {reading:.2} s, compared in {comparing:.2} s"
    );
}

#[test]
fn the_same_files_give_the_same_report() {
    for seed in 0..20 {
        let program = Program::new(seed);
        let report = || {
            let comparison = compared(&runs(&program, 2), 2, "loaded");
            let json = serde_json::to_string(&comparison.report).expect("a report");
            (comparison.text(), comparison.page(""), json)
        };
        assert!(report() == report(), "{seed}");
    }
}
