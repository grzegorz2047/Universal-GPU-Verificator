//! What two runs have in common, and where they part.

use crate::curve::{Curve, STEPS};
use crate::read::{Better, Kind, Run, Series};
use crate::scatter::{Averages, Basis, MOVEMENTS, Sides, between_runs};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Two runs part if they differ in at least so many steps at the end.
const LASTING: usize = 3;

/// About how many rows the table has.
const ROWS: f64 = 8.0;

/// The name of the time, as an axis and as a figure.
const TIME: &str = "time";

/// The longest pauses that a report names for each run.
const PAUSES: usize = 3;

/// A comparison and the curves that belong to it.
pub struct Comparison {
    /// Everything that a report says.
    pub report: Report,
    /// For each figure, both runs.
    pub(crate) curves: Vec<[Curve; 2]>,
}

/// Everything that a report says. A and B are always in this order.
#[derive(Debug, Serialize)]
pub struct Report {
    /// The two runs.
    pub runs: [RunReport; 2],
    /// Further runs of the same kind as A, as B, and as both.
    pub further: [Vec<String>; 3],
    /// What measures the progress.
    pub axis: String,
    /// The unit of the axis.
    pub axis_unit: Option<String>,
    /// Where the part begins and ends that both runs reached.
    pub compared: (f64, f64),
    /// Settings with different values.
    pub settings: Vec<SettingReport>,
    /// Whether at least one run has no settings at all.
    pub settings_missing: bool,
    /// Figures that only one run has.
    pub only_in: [Vec<String>; 2],
    /// Figures that both have, but not in the same way, and why.
    pub not_compared: Vec<(String, String)>,
    /// All figures that were compared.
    pub figures: Vec<FigureReport>,
    /// The marks of both runs.
    pub marks: Vec<MarkReport>,
}

/// One run.
#[derive(Debug, Serialize)]
pub struct RunReport {
    /// What it is called.
    pub name: String,
    /// Its file.
    pub file: String,
    /// The progress at the beginning and at the end.
    pub progress: (f64, f64),
    /// From the first line to the last one, in seconds.
    pub seconds: f64,
    /// Why it ended. Nothing if the log has no end.
    pub end: Option<String>,
    /// What was noticed when the file was read.
    pub notes: Vec<String>,
    /// How long the progress stood still, as far as it was compared, and the longest times.
    pub paused_seconds: f64,
    /// The longest pauses.
    pub pauses: Vec<Pause>,
}

/// The progress stood still for longer than two of its values can be apart.
#[derive(Clone, Debug, Serialize)]
pub struct Pause {
    /// Where.
    pub at: f64,
    /// For how long at least.
    pub seconds: f64,
}

/// A setting that differs. Nothing if a run does not have it.
#[derive(Debug, Serialize)]
pub struct SettingReport {
    /// Its name.
    pub name: String,
    /// Its values.
    pub values: [Option<serde_json::Value>; 2],
}

/// A named moment. Nothing where a run did not reach it.
#[derive(Debug, Serialize)]
pub struct MarkReport {
    /// Its name.
    pub name: String,
    /// The seconds since the beginning.
    pub seconds: [Option<f64>; 2],
    /// The progress, if it is known at that time.
    pub progress: [Option<f64>; 2],
    /// The last progress that is known before that.
    pub after: [Option<f64>; 2],
}

/// A figure in both runs.
#[derive(Debug, Serialize)]
pub struct FigureReport {
    /// Its name.
    pub name: String,
    /// What the files say about its kind.
    pub kind: Option<Kind>,
    /// Its unit.
    pub unit: Option<String>,
    /// Which direction is better.
    pub better: Option<Better>,
    /// The table.
    pub rows: Vec<Row>,
    /// Where the scatter is from.
    pub basis: Basis,
    /// Whether enough was measured to tell if the two part.
    pub judged: bool,
    /// Where they part, if they do.
    pub parting: Option<Parting>,
    /// A lasting difference that is larger than this would have been noticed.
    pub noticeable: Option<f64>,
    /// What is missing in each run.
    pub gaps: [Gaps; 2],
    /// The averages that this was judged by.
    pub steps: Steps,
}

/// The values at one point of the axis.
#[derive(Debug, Serialize)]
pub struct Row {
    /// The progress.
    pub at: f64,
    /// The values.
    pub values: [Option<f64>; 2],
    /// The lowest and the highest values up to here.
    pub ranges: [Option<(f64, f64)>; 2],
}

/// Where two runs part.
#[derive(Debug, Serialize)]
pub struct Parting {
    /// From here on they differ.
    pub from: f64,
    /// They were last seen together here, if there is a gap before `from`.
    pub gap_since: Option<f64>,
    /// How much larger B is on average from there on, with its further runs, if there are any.
    pub difference: f64,
    /// The same in per cent of A, if A is not 0.
    pub percent: Option<f64>,
    /// How large a difference has to be there to be more than the scatter, on average.
    pub scatter: f64,
}

/// The parts of the axis in which a figure is not known.
#[derive(Clone, Debug, Serialize)]
pub struct Gaps {
    /// How far apart two values can be, in seconds.
    pub known_for: f64,
    /// How many gaps there are.
    pub count: usize,
    /// Which part of the axis they are, from 0 to 1.
    pub share: f64,
    /// Where the longest one begins and ends.
    pub longest: Option<(f64, f64)>,
    /// Values at a time at which the progress was not known.
    pub nowhere: usize,
    /// Whether an amount is missing, after which nothing is known about the sum.
    pub sum_ends: bool,
}

/// The averages in 100 steps of the compared part.
#[derive(Debug, Serialize)]
pub struct Steps {
    /// The averages of A and of B.
    pub averages: [Averages; 2],
    /// The same with all further runs of each side. These are judged.
    pub sides: [Averages; 2],
    /// How large a difference has to be.
    pub scatter: Averages,
}

/// A limit for a figure: `NAME worse by 5%`.
#[derive(Clone, Debug)]
pub struct Bound {
    name: String,
    percent: f64,
}

impl std::fmt::Display for Bound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} worse by more than {}%", self.name, self.percent)
    }
}

impl std::str::FromStr for Bound {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parts = text.rsplit_once(" worse by ");
        let parts = parts.and_then(|(name, by)| Some((name.trim(), by.strip_suffix('%')?)));
        let bound = parts.and_then(|(name, by)| Some((name, by.trim().parse::<f64>().ok()?)));
        match bound {
            Some((name, percent)) if percent >= 0.0 && percent.is_finite() => Ok(Self {
                name: name.to_owned(),
                percent,
            }),
            _ => Err("write it like this: NAME worse by 5%".to_owned()),
        }
    }
}

impl Report {
    /// Whether a figure is worse by more than the limit, and by more than the scatter.
    ///
    /// # Errors
    ///
    /// If this cannot be told.
    pub fn exceeds(&self, bound: &Bound) -> Result<bool, String> {
        let name = &bound.name;
        let figure = self.figures.iter().find(|figure| figure.name == *name);
        let figure = figure.ok_or_else(|| format!("`{name}` was not compared"))?;
        let better = figure.better.ok_or_else(|| {
            format!("`{name}` cannot be worse, as the files do not say which direction is better")
        })?;
        if !figure.judged {
            return Err(format!("not enough was measured of `{name}` in both runs"));
        }
        let Some(parting) = &figure.parting else {
            return Ok(false);
        };
        let worse = (better == Better::Less) == (parting.difference > 0.0);
        // Anything is more than any percentage of nothing.
        let percent = parting.percent.map_or(f64::INFINITY, f64::abs);
        Ok(worse && percent > bound.percent)
    }
}

/// The axis of one run against the time.
struct Progress {
    curve: Curve,
    first: f64,
    last: f64,
}

impl Progress {
    fn new(run: &Run, name: &str) -> Result<Self, String> {
        let file = &run.file;
        let curve = if name == TIME {
            let ends = [0.0, run.length].map(|t| (t, Some(t)));
            let series = Series {
                samples: ends.to_vec(),
                ..Series::default()
            };
            Curve::axis(&series, Some(f64::INFINITY))
        } else {
            let series = run.figures.get(name);
            let series = series.ok_or_else(|| format!("{file}: there is no `{name}`"))?;
            if series.about.kind != Some(Kind::Total) {
                return Err(format!(
                    "{file}: only a figure of the kind `total` can be the axis, and `{name}` is \
                     not declared as one"
                ));
            }
            Curve::axis(series, run.known_for)
        };
        let ends = (curve.points.first(), curve.points.last());
        let (Some(first), Some(last)) = ends else {
            return Err(format!("{file}: `{name}` has no values"));
        };
        let (first, last) = (first.y, last.y);
        Ok(Self { curve, first, last })
    }

    /// The pauses up to `to`, the longest ones first.
    fn pauses(&self, to: f64) -> Vec<Pause> {
        let points = &self.curve.points;
        let still = points.chunk_by(|a, b| a.y == b.y);
        let pause = |points: &[crate::curve::Point]| Pause {
            at: points[0].y,
            seconds: points[points.len() - 1].x - points[0].x,
        };
        let mut pauses: Vec<Pause> = still
            .map(pause)
            .filter(|pause| pause.at <= to && pause.seconds > self.curve.known_for)
            .collect();
        pauses.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        pauses
    }
}

/// Compares `a` with `b`. `further` runs tell how much runs of the same kind differ; each
/// belongs to the side with the same settings. `axis` is the name of a total, or `time`;
/// without it, the files have to name one.
///
/// # Errors
///
/// If the two cannot be compared.
pub fn compare(
    a: &Run,
    b: &Run,
    further: &[Run],
    axis: Option<&str>,
) -> Result<Comparison, String> {
    let axis = choose_axis([a, b], axis)?;
    let progress = [Progress::new(a, &axis)?, Progress::new(b, &axis)?];
    let from = progress[0].first.max(progress[1].first);
    let to = progress[0].last.min(progress[1].last);
    if to <= from {
        let [a, b] = &progress;
        return Err(format!(
            "the runs have no progress in common: A goes from {} to {}, B from {} to {}",
            a.first, a.last, b.first, b.last
        ));
    }
    let groups = sort_by_kind([a, b], further)?;
    let mut of_further = BTreeMap::new();
    for run in groups.iter().flatten() {
        let twice = [&a.file, &b.file].contains(&&run.file);
        let last = of_further.insert(run.file.as_str(), Progress::new(run, &axis)?);
        if twice || last.is_some() {
            return Err(format!(
                "{} is given twice, and a run does not differ from itself",
                run.file
            ));
        }
    }
    let mut report = Report {
        runs: [(a, &progress[0]), (b, &progress[1])].map(|(run, progress)| {
            let mut pauses = progress.pauses(to);
            let paused_seconds = pauses.iter().fold(0.0, |sum, pause| sum + pause.seconds);
            pauses.truncate(PAUSES);
            RunReport {
                name: run.name.clone(),
                file: run.file.clone(),
                progress: (progress.first, progress.last),
                seconds: run.length,
                end: run.end.clone(),
                notes: run.notes.clone(),
                paused_seconds,
                pauses,
            }
        }),
        further: groups
            .each_ref()
            .map(|runs| runs.iter().map(|run| run.file.clone()).collect()),
        axis_unit: if axis == TIME {
            Some("s".to_owned())
        } else {
            a.figures[&axis].about.unit.clone()
        },
        compared: (from, to),
        settings: settings([a, b]),
        settings_missing: a.settings.is_empty() || b.settings.is_empty(),
        only_in: Default::default(),
        not_compared: Vec::new(),
        figures: Vec::new(),
        marks: marks([a, b], &progress),
        axis,
    };
    let mut curves = Vec::new();
    let names: BTreeSet<&String> = a.figures.keys().chain(b.figures.keys()).collect();
    for name in names {
        if *name == report.axis {
            continue;
        }
        let both = [a, b].map(|run| run.figures.get(name));
        let [Some(of_a), Some(of_b)] = both else {
            let side = usize::from(both[0].is_none());
            report.only_in[side].push(name.clone());
            continue;
        };
        if let Some(why) = differ(of_a, of_b) {
            report.not_compared.push((name.clone(), why));
            continue;
        }
        let along = |run: &Run, progress: &Progress| -> Result<Option<Curve>, String> {
            let Some(series) = run.figures.get(name) else {
                return Ok(None);
            };
            if let Some(why) = differ(of_a, series) {
                return Err(format!("{}: `{name}`: {why}", run.file));
            }
            Ok(Some(
                Curve::of_time(series, run.known_for).along(&progress.curve),
            ))
        };
        let known = |curve: Option<Curve>| curve.expect("both have it");
        let pair = [
            known(along(a, &progress[0])?),
            known(along(b, &progress[1])?),
        ];
        let mut others: [Vec<Averages>; 3] = Default::default();
        for (runs, others) in groups.iter().zip(&mut others) {
            for run in runs {
                let curve = along(run, &of_further[run.file.as_str()])?;
                others.extend(curve.map(|curve| curve.averages(from, to)));
            }
        }
        let (of_a, of_b) = (&of_a.about, &of_b.about);
        report.figures.push(FigureReport {
            name: name.clone(),
            kind: of_a.kind.or(of_b.kind),
            unit: of_a.unit.clone(),
            better: of_a.better.or(of_b.better),
            ..figure(&pair, &others, (from, to))
        });
        curves.push(pair);
    }
    if report.axis != TIME {
        // How long the runs took to get there.
        let time = |progress: &Progress| Curve {
            points: progress.curve.points.iter().map(|p| turned(*p)).collect(),
            known_for: progress.curve.known_for,
            ..Curve::default()
        };
        let pair = progress.each_ref().map(time);
        let mut others: [Vec<Averages>; 3] = Default::default();
        for (runs, others) in groups.iter().zip(&mut others) {
            let averages = |run: &&Run| time(&of_further[run.file.as_str()]).averages(from, to);
            others.extend(runs.iter().map(averages));
        }
        report.figures.push(FigureReport {
            name: TIME.to_owned(),
            kind: Some(Kind::Total),
            unit: Some("s".to_owned()),
            ..figure(&pair, &others, (from, to))
        });
        curves.push(pair);
    }
    Ok(Comparison { report, curves })
}

fn turned(point: crate::curve::Point) -> crate::curve::Point {
    crate::curve::Point {
        x: point.y,
        y: point.x,
        ..point
    }
}

fn choose_axis(runs: [&Run; 2], given: Option<&str>) -> Result<String, String> {
    let [a, b] = runs;
    let named = match (given, &a.axis, &b.axis) {
        (Some(axis), ..) => Some(axis.to_owned()),
        (None, Some(a), Some(b)) if a != b => {
            return Err(format!(
                "the files name different axes, `{a}` and `{b}`: choose one with --axis"
            ));
        }
        (None, a, b) => a.clone().or(b.clone()),
    };
    if let Some(axis) = named {
        let unit = |run: &Run| run.figures.get(&axis).and_then(|f| f.about.unit.clone());
        if unit(a) != unit(b) {
            return Err(format!("the axis `{axis}` has different units"));
        }
        return Ok(axis);
    }
    let total = |run: &Run, name: &String| {
        let series = run.figures.get(name);
        series.is_some_and(|series| series.about.kind == Some(Kind::Total))
    };
    let names = a.figures.keys();
    let both = names.filter(|name| total(a, name) && total(b, name));
    let both: Vec<&str> = both.map(String::as_str).collect();
    Err(if both.is_empty() {
        "the files have no total in common that could measure the progress. Declare one, or use \
         --axis time; but then a slower run looks as if it needed less"
            .to_owned()
    } else {
        format!(
            "neither file says what measures the progress: choose it with --axis, one of: {}",
            both.join(", ")
        )
    })
}

/// Those of the same kind as A, as B, and as both.
fn sort_by_kind<'a>(runs: [&Run; 2], further: &'a [Run]) -> Result<[Vec<&'a Run>; 3], String> {
    let mut groups: [Vec<&Run>; 3] = Default::default();
    for run in further {
        let group = match runs.map(|side| side.settings == run.settings) {
            [true, true] => 2,
            [true, false] => 0,
            [false, true] => 1,
            [false, false] => {
                let other = |side: &Run| {
                    let differ = settings([side, run]);
                    let names: Vec<String> =
                        differ.iter().map(|s| format!("`{}`", s.name)).collect();
                    names.join(", ")
                };
                return Err(format!(
                    "{}: a further run needs the same settings as A or as B. Different from A: \
                     {}; from B: {}",
                    run.file,
                    other(runs[0]),
                    other(runs[1])
                ));
            }
        };
        groups[group].push(run);
    }
    Ok(groups)
}

fn settings(runs: [&Run; 2]) -> Vec<SettingReport> {
    let names: BTreeSet<&String> = runs.iter().flat_map(|run| run.settings.keys()).collect();
    let both = names.into_iter().map(|name| SettingReport {
        name: name.clone(),
        values: runs.map(|run| run.settings.get(name).cloned()),
    });
    both.filter(|s| s.values[0] != s.values[1]).collect()
}

/// Why two figures with the same name cannot be compared.
fn differ(a: &Series, b: &Series) -> Option<String> {
    let [kind_a, kind_b] = [a, b].map(|s| s.about.kind.unwrap_or(Kind::Level));
    if kind_a != kind_b {
        let text = |kind| match kind {
            Kind::Level => "a level",
            Kind::Total => "a total",
            Kind::Amount => "an amount",
        };
        return Some(format!(
            "it is {} in one run and {} in the other",
            text(kind_a),
            text(kind_b)
        ));
    }
    let [unit_a, unit_b] = [a, b].map(|s| s.about.unit.as_deref().unwrap_or("none"));
    if a.about.unit != b.about.unit {
        return Some(format!("it has different units, {unit_a} and {unit_b}"));
    }
    let better = a.about.better.zip(b.about.better);
    let other = better.is_some_and(|(a, b)| a != b);
    other.then(|| "more is better in one run and less in the other".to_owned())
}

fn marks(runs: [&Run; 2], progress: &[Progress; 2]) -> Vec<MarkReport> {
    let mut found: Vec<MarkReport> = Vec::new();
    for (side, run) in runs.iter().enumerate() {
        let mut seen: BTreeMap<&String, u32> = BTreeMap::new();
        for (t, name) in &run.marks {
            let times = seen.entry(name).or_default();
            *times += 1;
            let name = match times {
                1 => name.clone(),
                _ => format!("{name} ({times})"),
            };
            let i = found.iter().position(|mark| mark.name == name);
            let i = i.unwrap_or_else(|| {
                found.push(MarkReport {
                    name,
                    seconds: [None; 2],
                    progress: [None; 2],
                    after: [None; 2],
                });
                found.len() - 1
            });
            found[i].seconds[side] = Some(*t);
            let curve = &progress[side].curve;
            found[i].progress[side] = curve.at(*t);
            let before = curve.index(*t).checked_sub(1);
            found[i].after[side] = before.map(|before| curve.points[before].y);
        }
    }
    found
}

/// Everything about a figure but its name and what the files say about it.
fn figure(pair: &[Curve; 2], further: &[Vec<Averages>; 3], range: (f64, f64)) -> FigureReport {
    let (from, to) = range;
    let averages = pair.each_ref().map(|curve| curve.averages(from, to));
    let mut groups = further
        .each_ref()
        .map(|group| group.iter().collect::<Vec<_>>());
    groups[0].push(&averages[0]);
    groups[1].push(&averages[1]);
    let Sides {
        means,
        limits: mut scatter,
    } = between_runs(&groups);
    let mut basis = Basis::BetweenRuns;
    if scatter.iter().all(Option::is_none) {
        basis = Basis::WithinOneRun;
        let moves = pair.each_ref().map(|curve| curve.movement(from, to));
        scatter.fill(Some(moves[0].max(moves[1]) * MOVEMENTS));
    }
    let known: Vec<(usize, f64, f64, f64)> = (0..STEPS)
        .filter_map(|i| Some((i, means[0][i]?, means[1][i]?, scatter[i]?)))
        // Rounding is no difference.
        .map(|(i, a, b, scatter)| (i, a, b, scatter.max(a.abs().max(b.abs()) * 1e-9)))
        .collect();
    let last_sign = known.last().map(|(_, a, b, _)| b > a);
    let differs =
        |(_, a, b, s): &&(usize, f64, f64, f64)| (b - a).abs() > *s && Some(b > a) == last_sign;
    let lasting = known.iter().rev().take_while(differs).count();
    let (together, apart) = known.split_at(known.len() - lasting);
    let parting = (lasting >= LASTING).then(|| {
        let edge = |i: usize| from + (to - from) * (i as f64 / STEPS as f64);
        let count = apart.len() as f64;
        let mean = |value: fn(&(usize, f64, f64, f64)) -> f64| {
            apart.iter().map(value).sum::<f64>() / count
        };
        let difference = mean(|(_, a, b, _)| b - a);
        let of_a = mean(|(_, a, ..)| *a);
        let first = apart[0].0;
        let before = together.last().map_or(0, |(i, ..)| i + 1);
        Parting {
            from: edge(first),
            gap_since: (before < first).then(|| edge(before)),
            difference,
            percent: (of_a != 0.0).then(|| difference / of_a.abs() * 100.0),
            scatter: mean(|(.., scatter)| *scatter),
        }
    });
    let at = |at: f64| Row {
        at,
        values: pair.each_ref().map(|curve| curve.at(at)),
        ranges: pair.each_ref().map(|curve| curve.range(from, at)),
    };
    FigureReport {
        name: String::new(),
        kind: None,
        unit: None,
        better: None,
        rows: points(from, to).into_iter().map(at).collect(),
        basis,
        judged: known.len() >= LASTING,
        parting,
        noticeable: known.iter().map(|(.., scatter)| *scatter).reduce(f64::max),
        gaps: pair.each_ref().map(|curve| gaps(curve, range)),
        steps: Steps {
            averages,
            sides: means,
            scatter,
        },
    }
}

fn gaps(curve: &Curve, (from, to): (f64, f64)) -> Gaps {
    let ends = curve.points.first().zip(curve.points.last());
    let mut found = Vec::new();
    match ends {
        None => found.push((from, to)),
        Some((first, last)) => {
            // Less than a step at the ends is only the distance to the next sample.
            let step = (to - from) / STEPS as f64;
            if first.x > from + step {
                found.push((from, first.x));
            }
            let pairs = curve.points.windows(2).filter(|pair| !pair[1].joined);
            found.extend(pairs.map(|pair| (pair[0].x, pair[1].x)));
            if last.x < to - step {
                found.push((last.x, to));
            }
        }
    }
    let inside = found.iter().map(|(a, b)| (a.max(from), b.min(to)));
    let inside: Vec<(f64, f64)> = inside.filter(|(a, b)| b > a).collect();
    let longest = |a: &&(f64, f64), b: &&(f64, f64)| (a.1 - a.0).total_cmp(&(b.1 - b.0));
    Gaps {
        known_for: curve.known_for,
        count: inside.len(),
        share: inside.iter().fold(0.0, |sum, (a, b)| sum + (b - a)) / (to - from),
        longest: inside.iter().max_by(longest).copied(),
        nowhere: curve.nowhere,
        sum_ends: curve.sum_ends,
    }
}

/// A round distance, so that there are about `count` of them in `wide`.
pub(crate) fn round_step(wide: f64, count: f64) -> f64 {
    let rough = wide / count;
    // No logarithm, as it is not the same everywhere.
    let mut power = 1.0;
    while power * 10.0 <= rough {
        power *= 10.0;
    }
    let mut parts = 1.0;
    while 1.0 / parts > rough {
        parts *= 10.0;
    }
    let factors = [1.0, 2.0, 5.0, 10.0].map(|factor| factor * power / parts);
    let found = factors.into_iter().find(|step| *step >= rough);
    found.unwrap_or(factors[3])
}

/// Round points between `from` and `to`, and `to` itself.
fn points(from: f64, to: f64) -> Vec<f64> {
    let step = round_step(to - from, ROWS);
    let first = (from / step).floor() + 1.0;
    let round = (0..).map(|i| (first + f64::from(i)) * step);
    // The last one is not close to the end.
    let mut points: Vec<f64> = round.take_while(|at| *at < to - step / 4.0).collect();
    points.push(to);
    points
}
