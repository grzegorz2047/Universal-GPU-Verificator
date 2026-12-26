//! What two runs have in common, and where they part.

use crate::curve::{Curve, Point, STEPS};
use crate::read::{Better, Kind, Run, Sample, Series};
use crate::scatter::{Averages, Basis, CHANCE, MOVEMENTS, Sides, between_runs};
use crate::text;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Two runs part if they differ in at least so many steps at the end.
const LASTING: usize = 3;

/// A difference that goes away again is reported if it lasts for so many steps.
const PASSING: usize = 15;

/// So many steps can be missing at the end: runs of the same kind end at different points.
const NEAR: usize = 5;

/// About how many rows the table has.
const ROWS: f64 = 8.0;

/// The name of the time, as an axis and as a figure.
pub(crate) const TIME: &str = "time";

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
    /// Further runs of the same kind as A, and as B.
    pub further: [Vec<String>; 2],
    /// What was noticed about them.
    pub further_notes: Vec<String>,
    /// What measures the progress.
    pub axis: String,
    /// The unit of the axis.
    pub axis_unit: Option<String>,
    /// Where the part begins and ends that both runs reached.
    pub compared: (f64, f64),
    /// Settings with different values.
    pub settings: Vec<SettingReport>,
    /// How many settings each run gives.
    pub settings_given: [usize; 2],
    /// Figures for which a run gives no kind.
    pub without_kind: [Vec<String>; 2],
    /// Figures that only one run has.
    pub only_in: [Vec<String>; 2],
    /// Figures that both have, but not in the same way, and why.
    pub not_compared: Vec<(String, String)>,
    /// All figures that were compared.
    pub figures: Vec<FigureReport>,
    /// How many of them were checked for a difference.
    pub checked: usize,
    /// How many differences chance alone would give among them, if that is known.
    pub by_chance: Option<f64>,
    /// The marks of both runs.
    pub marks: Vec<MarkReport>,
    /// The last and the extreme values of each run by itself. They are not compared.
    pub ends: [Vec<EndReport>; 2],
}

/// The last and the extreme values of a figure over a whole run.
#[derive(Debug, Serialize)]
pub struct EndReport {
    /// The name of the figure.
    pub name: String,
    /// The last value.
    pub last: Extreme,
    /// The lowest and the highest value. Only for a level.
    pub range: Option<[Extreme; 2]>,
}

/// A value and when it was reached for the first time.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Extreme {
    /// The value.
    pub value: f64,
    /// The seconds since the beginning.
    pub seconds: f64,
    /// The progress, if it is known at that time.
    pub progress: Option<f64>,
    /// The last progress that is known before that.
    pub after: Option<f64>,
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
    /// The progress stood still if it did not change for longer than this.
    pub usual: f64,
    /// How long it did in all, as far as it was compared.
    pub paused_seconds: f64,
    /// The longest pauses.
    pub pauses: Vec<Pause>,
    /// The longest time for which the progress is not known, with the last and the next one.
    pub silence: Option<(f64, f64, f64)>,
    /// How long the run went on after its progress had ended.
    pub went_on: Option<f64>,
}

/// The progress stood still.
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
    /// What could be judged, if enough was measured.
    pub judged: Option<Judged>,
    /// Where they part, if they do: from here to the end, they differ.
    pub parting: Option<Stretch>,
    /// The longest difference that went away again.
    pub passing: Option<Stretch>,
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

/// A stretch of the axis in which two runs differ by more than the scatter.
#[derive(Debug, Serialize)]
pub struct Stretch {
    /// Where it begins.
    pub from: f64,
    /// Where it ends.
    pub to: f64,
    /// They were last seen together here, if there is a gap before `from`.
    pub gap_since: Option<f64>,
    /// How much larger B is there on average, with its further runs, if there are any.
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

/// The part of the axis in which a figure could be judged: both sides and the scatter are known.
#[derive(Clone, Debug, Serialize)]
pub struct Judged {
    /// Where it begins.
    pub from: f64,
    /// Where it ends.
    pub to: f64,
    /// Which part of all is known, from 0 to 1.
    pub share: f64,
    /// Whether it goes to the end of the compared part, or nearly.
    pub to_the_end: bool,
    /// How many runs were used. It changes where one of them ends or has a gap.
    pub used: Vec<Used>,
}

/// How many runs of each side were used in a part of the axis.
#[derive(Clone, Debug, Serialize)]
pub struct Used {
    /// Where the part begins.
    pub from: f64,
    /// Where it ends.
    pub to: f64,
    /// The runs of A and of B, the two themselves included.
    pub runs: [usize; 2],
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
        if !figure
            .judged
            .as_ref()
            .is_some_and(|judged| judged.to_the_end)
        {
            return Err(format!(
                "`{name}` cannot be judged up to the end of the compared part: {}",
                figure.verdict(self)
            ));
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
pub(crate) struct Progress {
    pub curve: Curve,
    pub first: f64,
    pub last: f64,
}

impl Progress {
    pub fn new(run: &Run, name: &str) -> Result<Self, String> {
        let file = &run.file;
        let curve = if name == TIME {
            let ends = [0.0, run.length].map(|t| Sample {
                t,
                line: 0,
                value: Some(t),
            });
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

    /// The progress at a time, if it is known, and the last one that is known before that.
    pub fn at(&self, t: f64, line: usize) -> (Option<f64>, Option<f64>) {
        let before = self.curve.index(t).checked_sub(1);
        let before = before.map(|before| self.curve.points[before].y);
        (self.curve.progress(t, line), before)
    }

    /// The longest time for which nothing is known, with the progress before and after it.
    fn silence(&self) -> Option<(f64, f64, f64)> {
        let pairs = self.curve.points.windows(2).filter(|pair| !pair[1].joined);
        let silence = pairs.map(|pair| (pair[1].x - pair[0].x, pair[0].y, pair[1].y));
        silence.max_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// How long a run went on after the progress had ended.
    fn went_on(&self, run: &Run) -> Option<f64> {
        let last = self
            .curve
            .points
            .iter()
            .find(|point| point.y == self.last)?;
        Some(run.length - last.x).filter(|seconds| *seconds > self.curve.usual)
    }

    /// The pauses up to `to`, the longest ones first.
    fn pauses(&self, to: f64) -> Vec<Pause> {
        let points = &self.curve.points;
        let still = points.chunk_by(|a, b| a.y == b.y);
        let pause = |points: &[Point]| Pause {
            at: points[0].y,
            seconds: points[points.len() - 1].x - points[0].x,
        };
        let mut pauses: Vec<Pause> = still
            .map(pause)
            .filter(|pause| pause.at <= to && pause.seconds > self.curve.usual)
            .collect();
        pauses.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        pauses
    }
}

/// Compares `a` with `b`. The `further` runs of A and of B tell how much runs of the same kind
/// differ. `axis` is the name of a total, or `time`; without it, the files have to name one.
///
/// # Errors
///
/// If the two cannot be compared.
pub fn compare(
    a: &Run,
    b: &Run,
    further: [&[Run]; 2],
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
    let mut of_further = BTreeMap::new();
    let unit = |run: &Run| run.figures.get(&axis).and_then(|f| f.about.unit.clone());
    for run in further.iter().copied().flatten() {
        if unit(run) != unit(a) {
            return Err(format!(
                "{}: the axis `{axis}` has a different unit",
                run.file
            ));
        }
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
                usual: progress.curve.usual,
                paused_seconds,
                pauses,
                silence: progress.silence(),
                went_on: progress.went_on(run),
            }
        }),
        further: further.map(|runs| runs.iter().map(|run| run.file.clone()).collect()),
        further_notes: further_notes([a, b], further),
        axis_unit: if axis == TIME {
            Some("s".to_owned())
        } else {
            unit(a)
        },
        compared: (from, to),
        settings: settings([a, b]),
        settings_given: [a, b].map(|run| run.settings.len()),
        without_kind: [a, b].map(|run| {
            let figures = run
                .figures
                .iter()
                .filter(|(_, series)| series.about.kind.is_none());
            figures.map(|(name, _)| name.clone()).collect()
        }),
        only_in: Default::default(),
        not_compared: Vec::new(),
        figures: Vec::new(),
        checked: 0,
        by_chance: None,
        marks: marks([a, b], &progress),
        ends: [(a, &progress[0]), (b, &progress[1])]
            .map(|(run, progress)| ends(run, &axis, progress)),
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
            let curve = Curve::of_time(series, run.known_for).along(&progress.curve);
            Ok(Some(if series.about.kind == Some(Kind::Amount) {
                curve.since(from)
            } else {
                curve
            }))
        };
        let known = |curve: Option<Curve>| curve.expect("both have it");
        let pair = [
            known(along(a, &progress[0])?),
            known(along(b, &progress[1])?),
        ];
        let mut others: [Vec<Averages>; 2] = Default::default();
        for (runs, others) in further.iter().zip(&mut others) {
            for run in *runs {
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
        // How long the runs took to get there. The further runs are not needed for that.
        let time = |progress: &Progress| Curve {
            points: progress.curve.points.iter().map(turned).collect(),
            ..progress.curve
        };
        let pair = progress.each_ref().map(time);
        report.figures.push(FigureReport {
            name: TIME.to_owned(),
            kind: Some(Kind::Total),
            unit: Some("s".to_owned()),
            // A few long pauses can make any two runs differ, and a few runs cannot tell how
            // often that happens.
            judged: None,
            parting: None,
            passing: None,
            noticeable: None,
            ..figure(&pair, &Default::default(), (from, to))
        });
        curves.push(pair);
    }
    let checked = || {
        report
            .figures
            .iter()
            .filter(|figure| figure.judged.is_some())
    };
    report.checked = checked().count();
    let known = report.checked > 0 && checked().all(|figure| figure.basis == Basis::BetweenRuns);
    report.by_chance = known.then_some(report.checked as f64 * CHANCE);
    Ok(Comparison { report, curves })
}

fn turned(point: &Point) -> Point {
    Point {
        x: point.y,
        y: point.x,
        ..*point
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

/// Gives each further run to the side with the same settings.
///
/// # Errors
///
/// If the settings of a run fit both sides or none.
pub fn sort_by_settings(a: &Run, b: &Run, further: Vec<Run>) -> Result<[Vec<Run>; 2], String> {
    let mut sides: [Vec<Run>; 2] = Default::default();
    for run in further {
        let side = match [a, b].map(|side| side.settings == run.settings) {
            [true, false] => 0,
            [false, true] => 1,
            [both, _] => {
                let fits = if both {
                    "both A and B"
                } else {
                    "neither A nor B"
                };
                return Err(format!(
                    "{}: its settings are those of {fits}, so it is not clear to which side it \
                     belongs. Use --same-a or --same-b instead of --same",
                    run.file
                ));
            }
        };
        sides[side].push(run);
    }
    Ok(sides)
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
    let [kind_a, kind_b] = [a, b].map(|s| s.about.kind);
    if kind_a.unwrap_or(Kind::Level) != kind_b.unwrap_or(Kind::Level) {
        let text = |kind| match kind {
            None => "a level (no kind is given)",
            Some(Kind::Level) => "a level",
            Some(Kind::Total) => "a total",
            Some(Kind::Amount) => "an amount",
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

/// What a reader has to know about further runs.
fn further_notes(runs: [&Run; 2], further: [&[Run]; 2]) -> Vec<String> {
    let mut found = Vec::new();
    for (side, further) in runs.iter().zip(further) {
        for run in further {
            let file = &run.file;
            found.extend(run.notes.iter().map(|note| format!("{file}: {note}")));
            let other: Vec<String> = settings([side, run]).into_iter().map(|s| s.name).collect();
            let given = [side, run].map(|run| run.settings.len());
            if given[0].min(given[1]) == 0 && given != [0, 0] {
                found.push(format!(
                    "{file} counts as a run of the same kind, but {}",
                    text::one_without_settings([&side.file, file], given)
                ));
            } else if !other.is_empty() {
                let other = other.join(", ");
                found.push(format!(
                    "{file} counts as a run of the same kind, but it has other settings: {other}"
                ));
            }
            let known = |run: &Run, name: &str| {
                let series = run.figures.get(name);
                series.is_some_and(|series| series.samples.iter().any(|s| s.value.is_some()))
            };
            let names = side.figures.keys().map(String::as_str);
            let without = names.filter(|name| known(side, name) && !known(run, name));
            let without: Vec<&str> = without.collect();
            if !without.is_empty() {
                found.push(format!("{file} does not have: {}", without.join(", ")));
            }
        }
    }
    found
}

/// The last and the extreme values of all figures but the axis, over the whole run.
fn ends(run: &Run, axis: &str, progress: &Progress) -> Vec<EndReport> {
    let mut ends = Vec::new();
    for (name, series) in run.figures.iter().filter(|(name, _)| *name != axis) {
        let points = Curve::of_time(series, run.known_for).points;
        let extreme = |point: &Point| {
            let (at, after) = progress.at(point.x, point.line);
            Extreme {
                value: point.y,
                seconds: point.x,
                progress: at,
                after,
            }
        };
        let Some(last) = points.last().map(extreme) else {
            continue;
        };
        // The first one of equal values.
        let low = points.iter().min_by(|a, b| a.y.total_cmp(&b.y));
        let high = points.iter().rev().max_by(|a, b| a.y.total_cmp(&b.y));
        let level = series.about.kind.unwrap_or(Kind::Level) == Kind::Level;
        let range = low.zip(high).filter(|_| level);
        ends.push(EndReport {
            name: name.clone(),
            last,
            range: range.map(|(low, high)| [extreme(low), extreme(high)]),
        });
    }
    ends
}

fn marks(runs: [&Run; 2], progress: &[Progress; 2]) -> Vec<MarkReport> {
    let mut found: Vec<MarkReport> = Vec::new();
    for (side, run) in runs.iter().enumerate() {
        let mut seen: BTreeMap<&String, u32> = BTreeMap::new();
        for (t, line, name) in &run.marks {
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
            (found[i].progress[side], found[i].after[side]) = progress[side].at(*t, *line);
        }
    }
    found
}

/// The number of a step, both averages, and how large the difference has to be.
type Known = (usize, f64, f64, f64);

/// Sums up steps in which the runs differ. `before` is the first step after the last known one.
fn stretch(steps: &[Known], before: usize, (from, to): (f64, f64)) -> Stretch {
    let edge = |i: usize| from + (to - from) * (i as f64 / STEPS as f64);
    let mean = |value: fn(&Known) -> f64| steps.iter().map(value).sum::<f64>() / steps.len() as f64;
    let difference = mean(|(_, a, b, _)| b - a);
    let of_a = mean(|(_, a, ..)| *a);
    let first = steps[0].0;
    Stretch {
        from: edge(first),
        to: edge(steps[steps.len() - 1].0 + 1),
        gap_since: (before < first).then(|| edge(before)),
        difference,
        percent: (of_a != 0.0).then(|| difference / of_a.abs() * 100.0),
        scatter: mean(|(.., scatter)| *scatter),
    }
}

/// Everything about a figure but its name and what the files say about it.
fn figure(pair: &[Curve; 2], further: &[Vec<Averages>; 2], range: (f64, f64)) -> FigureReport {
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
        factors,
        runs,
    } = between_runs(&groups);
    let mut basis = Basis::BetweenRuns;
    if scatter.iter().all(Option::is_none) {
        basis = Basis::WithinOneRun;
        let moves = pair.each_ref().map(|curve| curve.movement(from, to));
        let most = moves[0].zip(moves[1]).map(|(a, b)| a.max(b));
        scatter.fill(most.map(|most| most * MOVEMENTS));
    }
    let mut known: Vec<Known> = (0..STEPS)
        .filter_map(|i| Some((i, means[0][i]?, means[1][i]?, scatter[i]?)))
        // Rounding is no difference.
        .map(|(i, a, b, scatter)| (i, a, b, scatter.max(a.abs().max(b.abs()) * 1e-9)))
        .collect();
    // Neighbouring steps with a difference to the same side.
    let side = |step: &Known| {
        let (_, a, b, scatter) = *step;
        ((b - a).abs() > scatter).then_some(b > a)
    };
    // If the difference is still there, and only the scatter is less well known because a run is
    // missing, the two are not together again.
    let mut last = None;
    known.retain(|step| {
        let (i, a, b, scatter) = *step;
        if side(step).is_some() {
            last = Some((b > a, scatter, factors[i]));
            return true;
        }
        let still =
            |(more, limit, before)| more == (b > a) && (b - a).abs() > limit && factors[i] > before;
        last = last.filter(|last| still(*last));
        last.is_none()
    });
    let mut stretches = Vec::new();
    let mut before = 0;
    for steps in known.chunk_by(|one, next| side(one) == side(next)) {
        if side(&steps[0]).is_some() {
            stretches.push((stretch(steps, before, range), steps.len()));
        }
        before = steps[steps.len() - 1].0 + 1;
    }
    let differ_at_the_end = known.last().is_some_and(|last| side(last).is_some());
    let last = stretches.pop_if(|_| differ_at_the_end);
    let parting = last.filter(|(_, steps)| *steps >= LASTING);
    let passing = stretches.into_iter().filter(|(_, steps)| *steps >= PASSING);
    // The first one of those with the same length.
    let passing = passing.rev().max_by_key(|(_, steps)| *steps);
    let at = |at: f64| Row {
        at,
        values: pair.each_ref().map(|curve| curve.at(at)),
        ranges: pair.each_ref().map(|curve| curve.range(from, at)),
    };
    let edge = |i: usize| from + (to - from) * (i as f64 / STEPS as f64);
    let judged = known.first().zip(known.last());
    let judged = judged.filter(|_| known.len() >= LASTING);
    FigureReport {
        name: String::new(),
        kind: None,
        unit: None,
        better: None,
        rows: points(from, to).into_iter().map(at).collect(),
        basis,
        judged: judged.map(|(first, last)| Judged {
            from: edge(first.0),
            to: edge(last.0 + 1),
            share: known.len() as f64 / STEPS as f64,
            to_the_end: last.0 + 1 + NEAR >= STEPS,
            used: known
                .chunk_by(|one, next| runs[one.0] == runs[next.0])
                .map(|steps| Used {
                    from: edge(steps[0].0),
                    to: edge(steps[steps.len() - 1].0 + 1),
                    runs: runs[steps[0].0],
                })
                .collect(),
        }),
        parting: parting.map(|(stretch, _)| stretch),
        passing: passing.map(|(stretch, _)| stretch),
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
    let round = round.take(ROWS as usize * 2);
    let mut points: Vec<f64> = round.take_while(|at| *at < to - step / 4.0).collect();
    points.push(to);
    points
}
