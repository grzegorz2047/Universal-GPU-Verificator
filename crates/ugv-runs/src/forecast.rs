//! Where a budget goes, when it is used up, and what a change would bring.

use crate::budget::{CELLS, FEWEST, Grid, Part, Seen, Steps, Wrong, at_once, usual};
use crate::compare::TIME;
use crate::curve::Curve;
use crate::read::{Limit, Run, Whole};
use crate::text::{one_without_settings, place, short};
use serde::Serialize;

/// What the part without a name is called.
pub(crate) const NAMELESS: &str = "without a name";

/// The interval ends where the forecast is off by so many deviations. For a normal distribution,
/// 80 of 100 cases are inside.
const DEVIATIONS: f64 = 1.5;

/// How often the interval is meant to hold, in per cent.
pub(crate) const HOLDS: u32 = 80;

/// If earlier runs show what comes, this part of the difference to them goes on.
const GOES_ON: f64 = 0.5;

/// A line is made longer by up to so many times what is known.
const LONGER: usize = 10;

/// Nor is it followed any further with earlier runs, in steps.
const MOST_STEPS: usize = 100 * CELLS;

/// A program that fails writes no last value. If so many of its usual changes were missing, the
/// limit is not the right one.
const NEAR: f64 = 3.0;

/// So many parts are looked at first.
const LARGEST: usize = 3;

/// What the smallest part of all growth is that is worth a warning.
const SMALL: f64 = 0.01;

/// What to forecast.
#[derive(Clone, Debug, Default)]
pub struct ForecastOptions {
    /// The total that measures the progress, or `time`. Without it, the files have to name one.
    pub axis: Option<String>,
    /// When the budget counts as used up, in place of what the files say.
    pub used_up_at: Option<Limit>,
    /// What would be different.
    pub what_if: Vec<Change>,
    /// Whether to use earlier runs with other settings, too.
    pub mix_settings: bool,
}

/// A change to a part: `NAME -200` or `NAME growth -50%`.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    name: String,
    by: By,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Amount(f64),
    /// In per cent.
    Growth(f64),
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.by {
            By::Amount(amount) => write!(f, "{} {amount:+}", self.name),
            By::Growth(percent) => write!(f, "{} growth {percent:+}%", self.name),
        }
    }
}

impl std::str::FromStr for Change {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |text: &str| {
            let signed = text.starts_with(['+', '-']);
            let number = text.parse::<f64>().ok().filter(|v| signed && v.is_finite());
            number.ok_or(())
        };
        let change = || {
            let (name, by) = text.trim().rsplit_once(' ').ok_or(())?;
            let name = name.trim_end();
            let (name, by) = match by.strip_suffix('%') {
                Some(by) => (
                    name.strip_suffix(" growth").ok_or(())?,
                    By::Growth(number(by)?),
                ),
                None => (name, By::Amount(number(by)?)),
            };
            Ok::<_, ()>(Self {
                name: name.trim_end().to_owned(),
                by,
            })
        };
        change().map_err(|()| "write it like this: 'NAME -200' or 'NAME growth -50%'".to_owned())
    }
}

/// A forecast, and the curves that belong to it.
pub struct Forecast {
    /// Everything that the report says.
    pub report: ForecastReport,
    pub(crate) curves: Curves,
}

/// What the page draws.
pub(crate) struct Curves {
    /// How far the limit is exceeded: this run, and the earlier ones.
    pub over: Vec<Curve>,
    pub path: Option<Path>,
    /// Each part, in the order of the report.
    pub parts: Vec<Curve>,
}

/// Everything that a report says.
#[derive(Debug, Serialize)]
pub struct ForecastReport {
    /// What the run is called that this is about.
    pub name: String,
    /// Its file.
    pub file: String,
    /// What was noticed when the files were read.
    pub notes: Vec<String>,
    /// What has to be known before anything else is read.
    pub warnings: Vec<String>,
    /// What measures the progress.
    pub axis: String,
    /// The unit of the axis.
    pub axis_unit: Option<String>,
    /// The unit of the budget.
    pub unit: Option<String>,
    /// Where the known part of this run begins and ends.
    pub known: (f64, f64),
    /// How large the budget is at the beginning and at the end.
    pub whole: Option<(f64, f64)>,
    /// When it counts as used up.
    pub limit: String,
    /// The parts, those that grow most first. Parts of a part come after it.
    pub parts: Vec<PartReport>,
    /// All that is in use.
    pub together: PartReport,
    /// From where on the program saves.
    pub saving: Option<Saving>,
    /// When the budget is used up.
    pub end: End,
    /// How often the interval is meant to hold, in per cent.
    pub holds: u32,
    /// What a change would bring.
    pub what_if: Vec<WhatIfReport>,
    /// The runs that this rests on, this one first.
    pub runs: Vec<Basis>,
    /// Earlier runs that were not used, and why.
    pub not_used: Vec<(String, String)>,
}

/// A part of the budget.
#[derive(Clone, Debug, Serialize)]
pub struct PartReport {
    /// Nothing for what has no name.
    pub name: Option<String>,
    /// The part that this is a part of. Nothing for a part of the budget itself.
    pub part_of: Option<String>,
    /// The first value.
    pub beginning: Option<f64>,
    /// The last value.
    pub end: Option<f64>,
    /// The highest value.
    pub highest: Option<Highest>,
    /// How much was taken once.
    pub once: Option<f64>,
    /// How much it grows for each unit of the axis.
    pub rate: Option<f64>,
    /// What was taken or given back at once.
    pub steps: Vec<StepReport>,
}

/// The highest value of a figure.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Highest {
    /// The value.
    pub value: f64,
    /// Where.
    pub at: f64,
}

/// Something that was taken at once.
#[derive(Clone, Debug, Serialize)]
pub struct StepReport {
    /// Where.
    pub at: f64,
    /// How much. Less than 0 if it was given back.
    pub size: f64,
}

/// The program needs less than it would like to.
#[derive(Clone, Debug, Serialize)]
pub struct Saving {
    /// From where on.
    pub from: f64,
    /// Whether the file says so. Otherwise it only looks like that.
    pub marked: bool,
}

/// When the budget is used up.
#[derive(Clone, Debug, Default, Serialize)]
pub struct End {
    /// Whether this has already happened, and is no forecast.
    pub reached: bool,
    /// The most likely progress.
    pub likely: Option<f64>,
    /// Where the interval begins.
    pub from: Option<f64>,
    /// Where it ends. If only this is missing, no upper end can be named.
    pub to: Option<f64>,
    /// From here on, no run shows what comes, and this is only a line made longer.
    pub line_from: Option<f64>,
    /// How many seconds from the end of this run to `likely`, at its average speed.
    pub seconds: Option<f64>,
    /// Why it cannot be said.
    pub why: Option<String>,
}

/// What a change would bring.
#[derive(Clone, Debug, Serialize)]
pub struct WhatIfReport {
    /// The change.
    pub change: String,
    /// The part. Nothing for all changes together.
    pub part: Option<String>,
    /// The new end.
    pub end: End,
    /// What is odd about the change.
    pub note: Option<String>,
}

/// A run that the forecast rests on.
#[derive(Clone, Debug, Serialize)]
pub struct Basis {
    /// Its file.
    pub file: String,
    /// The part of the axis that it covers.
    pub covers: (f64, f64),
    /// Where its budget was used up.
    pub used_up: Option<f64>,
    /// Why it ended.
    pub end: Option<String>,
    /// From where on it saved until its end.
    pub saves_from: Option<f64>,
}

/// How far the limit is exceeded from the end of the known part on.
pub(crate) struct Path {
    pub at: Vec<f64>,
    pub over: Vec<f64>,
    /// How far this can be off.
    pub wide: Vec<f64>,
}

impl Path {
    /// Where the limit is reached, if the path is higher by `side` times its width and by `more`.
    fn end(&self, side: f64, more: &dyn Fn(f64) -> f64) -> Option<f64> {
        let mut last = None;
        for ((at, over), wide) in self.at.iter().zip(&self.over).zip(&self.wide) {
            let now = over + side * wide + more(*at);
            if now >= 0.0 {
                return Some(
                    last.map_or(*at, |(x, y): (f64, f64)| x + (at - x) * (-y / (now - y))),
                );
            }
            last = Some((*at, now));
        }
        None
    }
}

impl Path {
    /// Brings the most likely end nearer to `middle`, where earlier runs ended. The run itself
    /// counts as much as the part of the way to there that is known.
    fn towards(&mut self, middle: f64, from: f64) {
        let (now, last) = (self.at[0], self.at[self.at.len() - 1]);
        let middle = middle.clamp(now, last);
        let known = (now - from) / (middle - from);
        let own = self.end(0.0, &|_| 0.0).unwrap_or(last);
        let end = known * own + (1.0 - known) * middle;
        let Some(place) = (1..self.at.len()).find(|i| self.at[*i] >= end) else {
            return;
        };
        let between = (end - self.at[place - 1]) / (self.at[place] - self.at[place - 1]);
        let there = self.over[place - 1] + between * (self.over[place] - self.over[place - 1]);
        // What is over or missing there comes little by little.
        for (at, over) in self.at.iter().zip(&mut self.over) {
            *over -= there * ((at - now) / (end - now)).min(1.0);
        }
    }
}

/// The average of the steps of several runs.
fn mean(runs: &[Steps], count: usize) -> Steps {
    let step = |i: usize| {
        let known = runs
            .iter()
            .filter_map(|steps| steps.get(i).copied().flatten());
        let (sum, count) = known.fold((0.0, 0u32), |(sum, count), step| (sum + step, count + 1));
        (count > 0).then(|| sum / f64::from(count))
    };
    (0..count).map(step).collect()
}

/// Leaves out what lies in one of the ranges.
fn without(steps: Steps, grid: &Grid, ranges: &[(f64, f64)]) -> Steps {
    let outside = |i: usize| {
        let (low, high) = (grid.edge(i), grid.edge(i + 1));
        ranges.iter().all(|(from, to)| high <= *from || low >= *to)
    };
    let steps = steps.into_iter().enumerate();
    steps.map(|(i, step)| step.filter(|_| outside(i))).collect()
}

/// How many steps are outside of the ranges.
fn counted(grid: &Grid, ranges: &[(f64, f64)]) -> f64 {
    without(vec![Some(0.0); CELLS], grid, ranges)
        .iter()
        .flatten()
        .count() as f64
}

/// The variance of one step around the usual one. If the figure tends to go on in the same
/// direction, several steps together show more of it, and then they count.
fn variance(steps: &[Option<f64>], usual: f64) -> f64 {
    let of = |together: usize| {
        let blocks = steps.chunks_exact(together);
        let sums =
            blocks.filter_map(|block| block.iter().try_fold(0.0, |sum, step| Some(sum + (*step)?)));
        let off = sums.map(|sum: f64| sum - usual * together as f64);
        let off: Vec<f64> = off.map(|off| off * off).collect();
        if off.len() < 4 {
            return 0.0;
        }
        off.iter().sum::<f64>() / (off.len() - 1) as f64 / together as f64
    };
    [1, 2, 4, 5].map(of).into_iter().fold(0.0, f64::max)
}

/// Follows the run beyond its end. `saving` is where each run was saving, this one first.
fn path(
    own: &Seen<'_>,
    earlier: &[Seen<'_>],
    grid: &Grid,
    saving: &[Vec<(f64, f64)>],
    rate: Option<f64>,
) -> Result<Path, String> {
    let end = grid.edge(CELLS);
    let farthest = earlier
        .iter()
        .map(|run| run.progress.last)
        .fold(end, f64::max);
    let covered = ((farthest - grid.from) / grid.wide)
        .ceil()
        .min(MOST_STEPS as f64) as usize;
    let longer = Grid {
        count: covered.max(CELLS),
        ..*grid
    };
    let steps: Vec<Steps> = earlier.iter().map(|run| longer.steps(&run.over)).collect();
    let mut others = mean(&steps, longer.count);
    let known = without(grid.steps(&own.over), grid, &saving[0]);
    let count = known.iter().flatten().count();
    if count < FEWEST {
        return Err(format!(
            "only {count} of {CELLS} equal steps of the known part are known, and it takes \
             {FEWEST} to tell how fast it grows"
        ));
    }
    let both = known
        .iter()
        .zip(&others)
        .filter(|(own, other)| own.is_some() && other.is_some());
    let shown = others[CELLS..].iter().any(Option::is_some) && both.count() >= FEWEST;
    let mut beyond = 0.0;
    if shown {
        let growing = steps.into_iter().zip(&saving[1..]);
        let growing: Vec<Steps> = growing
            .map(|(steps, saving)| without(steps, &longer, saving))
            .collect();
        beyond = usual(&mean(&growing, longer.count)).unwrap_or(0.0);
    } else {
        others = vec![Some(0.0); CELLS];
    }
    let apart: Steps = known
        .iter()
        .zip(&others)
        .map(|(own, other)| Some((*own)? - (*other)?))
        .collect();
    let usual = match rate {
        Some(rate) if !shown => rate * grid.wide,
        _ => usual(&apart).ok_or("too little is known to tell how fast it grows")?,
    };
    let variance = variance(&apart, usual);
    let count = apart.iter().flatten().count() as f64;
    let goes_on = if shown { GOES_ON } else { 1.0 };

    let last = own.over.averages_of(end - grid.wide / 2.0, end, 1)[0];
    let slope = known.iter().flatten().sum::<f64>() / known.iter().flatten().count() as f64;
    let now = own.over.points.last().map_or(0.0, |point| point.y);
    let mut over = last.map_or(now, |last| last + slope / 4.0);
    let mut path = Path {
        at: vec![end],
        over: vec![over],
        wide: vec![0.0],
    };
    // How far the usual step is taken on. An error of it counts as often.
    let mut far = 0.0;
    for i in CELLS..others.len().max(CELLS * (1 + LONGER)) {
        let other = others.get(i).copied().flatten();
        over += other.unwrap_or(beyond) + goes_on * usual;
        far += if other.is_some() { goes_on } else { 1.0 };
        path.at.push(grid.edge(i + 1));
        path.over.push(over);
        let steps = (i + 1 - CELLS) as f64;
        path.wide
            .push(DEVIATIONS * (variance * (steps + far * far / count)).sqrt());
    }
    let mut ends: Vec<f64> = earlier.iter().filter_map(|run| run.used_up).collect();
    if shown && !ends.is_empty() {
        ends.sort_by(f64::total_cmp);
        let middle = f64::midpoint(ends[(ends.len() - 1) / 2], ends[ends.len() / 2]);
        path.towards(middle, grid.from);
    }
    Ok(path)
}

/// What a part took, once and with the progress.
fn part(curve: &Curve, grid: &Grid, saving: &[(f64, f64)]) -> PartReport {
    let steps = without(grid.steps(curve), grid, saving);
    let far = at_once(&steps);
    let usual = usual(&steps).filter(|_| grid.wide > 0.0);
    let known = || curve.points.iter().filter(|point| !point.y.is_nan());
    // Not every figure is measured at the very first and last point.
    let beginning = known().next().filter(|point| point.x <= grid.edge(1));
    let end = known()
        .next_back()
        .filter(|point| point.x >= grid.edge(CELLS - 1));
    let highest = known().fold(None, |highest: Option<Highest>, point| match highest {
        Some(highest) if highest.value >= point.y => Some(highest),
        _ => Some(Highest {
            value: point.y,
            at: point.x,
        }),
    });
    let mut taken: Vec<StepReport> = Vec::new();
    for (i, step) in steps.iter().enumerate().filter(|(i, _)| far[*i]) {
        let size = step.unwrap_or(0.0) - usual.unwrap_or(0.0);
        // Where exactly: at the largest change inside.
        let inside = curve.inside(grid.edge(i), grid.edge(i + 1)).windows(2);
        let largest = inside.max_by(|a, b| {
            let change = |pair: &[crate::curve::Point]| (pair[1].y - pair[0].y).abs();
            change(a).total_cmp(&change(b))
        });
        let at = largest.map_or(grid.edge(i + 1), |pair| pair[1].x);
        taken.push(StepReport { at, size });
    }
    PartReport {
        name: None,
        part_of: None,
        beginning: beginning.map(|point| point.y),
        end: end.map(|point| point.y),
        highest,
        // What did not grow was taken once.
        once: beginning
            .and(end)
            .zip(usual)
            .map(|(end, usual)| end.y - usual * counted(grid, saving)),
        rate: usual.map(|usual| usual / grid.wide),
        steps: taken,
    }
}

impl PartReport {
    /// What the part is called in a report.
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(NAMELESS)
    }
}

/// The parts of `of`, those that grow most first, each one followed by its own parts.
fn sorted<'a>(
    parts: &'a [(PartReport, &'a Curve)],
    of: Option<&str>,
    all: &mut Vec<&'a (PartReport, &'a Curve)>,
) {
    let mut own: Vec<_> = parts
        .iter()
        .filter(|(part, _)| part.part_of.as_deref() == of)
        .collect();
    let rate = |part: &PartReport| part.rate.unwrap_or(f64::NEG_INFINITY);
    own.sort_by(|(a, _), (b, _)| rate(b).total_cmp(&rate(a)));
    for part in own {
        all.push(part);
        if let Some(name) = &part.0.name {
            sorted(parts, Some(name), all);
        }
    }
}

/// Settings that differ, with both values.
fn differing(a: &Run, b: &Run) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> =
        a.settings.keys().chain(b.settings.keys()).collect();
    let value = |run: &Run, name: &String| {
        run.settings
            .get(name)
            .map_or("not given".to_owned(), ToString::to_string)
    };
    let names = names
        .into_iter()
        .filter(|name| a.settings.get(*name) != b.settings.get(*name));
    names
        .map(|name| format!("{name} is {} and here {}", value(b, name), value(a, name)))
        .collect()
}

/// Says when the budget of the first run is used up. The others are earlier runs of the same
/// program, and show what comes later.
///
/// # Errors
///
/// If the files do not fit together, or say nothing about a budget. That nothing can be said
/// about the end is not an error.
pub fn forecast(runs: &[Run], options: &ForecastOptions) -> Result<Forecast, String> {
    let (own, others) = runs.split_first().ok_or("there is no run")?;
    let budget = own.budget.as_ref().ok_or_else(|| {
        format!(
            "{}: the first line says nothing about a `budget`; docs/RUNS.md describes how",
            own.file
        )
    })?;
    let axis = match (&options.axis, &own.axis) {
        (Some(axis), _) | (None, Some(axis)) => axis.clone(),
        _ => {
            return Err(format!(
                "{}: name what measures the progress with --axis",
                own.file
            ));
        }
    };
    let limit = options.used_up_at.as_ref().or(budget.used_up_at.as_ref());
    let unit = |run: &Run, name: &str| run.figures.get(name).and_then(|f| f.about.unit.clone());
    let axis_unit = if axis == TIME {
        Some("s".to_owned())
    } else {
        unit(own, &axis)
    };
    let mut not_used = Vec::new();
    let mut warnings = Vec::new();
    let mut earlier = Vec::new();
    for run in others {
        let given = [own.settings.len(), run.settings.len()];
        let mut differing = differing(own, run);
        if differing.len() == given[0].max(given[1]) && given.contains(&0) && given != [0, 0] {
            differing.clear();
            warnings.push(format!(
                "{}.",
                one_without_settings([&own.file, &run.file], given)
            ));
        }
        if !differing.is_empty() && !options.mix_settings {
            not_used.push((run.file.clone(), differing.join(", ")));
            continue;
        }
        if !differing.is_empty() {
            warnings.push(format!(
                "{} has other settings: {}.",
                run.file,
                differing.join(", ")
            ));
        }
        let its = run.budget.as_ref().unwrap_or(budget);
        for (name, other) in [(&axis, &axis), (&budget.figure, &its.figure)] {
            if unit(own, name) != unit(run, other) {
                return Err(format!(
                    "{}: `{other}` has another unit than in {}",
                    run.file, own.file
                ));
            }
        }
        earlier.push(Seen::new(run, its, limit, &axis)?);
    }
    let seen = Seen::new(own, budget, limit, &axis)?;
    let points = (seen.over.points.first(), seen.over.points.last());
    let (Some(first), Some(last)) = points else {
        return Err(format!(
            "{}: nothing is known about the budget at any progress",
            own.file
        ));
    };
    let known = (first.x, last.x);
    let grid = Grid {
        from: known.0,
        wide: (known.1 - known.0) / CELLS as f64,
        count: CELLS,
    };
    let enough = grid.wide > 0.0;

    let whole = match &budget.whole {
        Whole::Number(whole) => Some((*whole, *whole)),
        Whole::Figure(name) => own.figures.get(name).and_then(|series| {
            let mut known = series.samples.iter().filter_map(|sample| sample.value);
            let first = known.next()?;
            Some((first, known.next_back().unwrap_or(first)))
        }),
    };
    // Whether what is over the limit is what is used, but for a constant.
    let on_budget = limit.is_none_or(|limit| limit.figure == budget.figure);
    let saving_of = |run: &Seen<'_>| -> Vec<(f64, f64)> {
        let mut saving = run.marked();
        let to = run.over.points.last().map_or(known.1, |last| last.x);
        let count = ((to - known.0) / grid.wide).floor().min(MOST_STEPS as f64) as usize;
        let its = Grid { count, ..grid };
        if let Some((_, whole)) = whole.filter(|_| on_budget && enough && saving.is_empty()) {
            saving.extend(run.flat(whole, &its).map(|from| (from, f64::INFINITY)));
        }
        saving
    };
    let mut saving = vec![saving_of(&seen)];
    saving.extend(earlier.iter().map(saving_of));
    let now = saving[0].last().filter(|(_, to)| to.is_infinite());
    let now = now.map(|(from, _)| Saving {
        from: *from,
        marked: !own.saves.is_empty(),
    });

    let report_of = |curve: &Curve| part(curve, &grid, &saving[0]);
    let of_part = |of: &Part| PartReport {
        name: of.name.clone(),
        part_of: of.of.clone(),
        ..report_of(&of.curve)
    };
    let parts: Vec<(PartReport, &Curve)> =
        seen.parts.iter().map(|p| (of_part(p), &p.curve)).collect();
    let mut order = Vec::new();
    sorted(&parts, None, &mut order);
    let mut together = report_of(&seen.used);
    // The parts add up to the whole.
    let first = parts.iter().filter(|(part, _)| part.part_of.is_none());
    let rate: Option<f64> = first.map(|(part, _)| part.rate).sum();
    if let Some((rate, grown)) = rate.zip(together.rate) {
        let wide = grid.wide * counted(&grid, &saving[0]);
        together.once = together.once.map(|once| once + (grown - rate) * wide);
        together.rate = Some(rate);
    }
    let sum = together
        .rate
        .filter(|_| on_budget && matches!(budget.whole, Whole::Number(_)));
    let path = if enough {
        path(&seen, &earlier, &grid, &saving, sum)
    } else {
        Err("the progress never changes in this run".to_owned())
    };
    let before_limit = seen.before_limit.unwrap_or(0.0);
    let seen_to = earlier
        .iter()
        .map(|run| run.progress.last)
        .fold(known.1, f64::max);
    let speed = {
        let axis = &seen.progress.curve.points;
        let there = axis.iter().find(|point| point.y == seen.progress.last);
        let took = there
            .zip(axis.first())
            .map(|(there, first)| there.x - first.x);
        took.filter(|took| *took > 0.0 && axis.len() > 1)
            .map(|took| (seen.progress.last - seen.progress.first) / took)
    };
    let end_with = |more: &dyn Fn(f64) -> f64, base: bool| -> End {
        let more = |at: f64| more(at) + before_limit;
        let reached = if base {
            seen.used_up
        } else {
            let over = seen
                .over
                .points
                .iter()
                .find(|point| point.y + more(point.x) >= 0.0);
            over.map(|point| point.x)
        };
        if let Some(at) = reached {
            let at = Some(at);
            return End {
                reached: true,
                likely: at,
                from: at,
                to: at,
                ..End::default()
            };
        }
        let path = match &path {
            Ok(path) => path,
            Err(why) => {
                return End {
                    why: Some(why.clone()),
                    ..End::default()
                };
            }
        };
        let likely = path.end(0.0, &more);
        let from = path.end(1.0, &more);
        let to = path.end(-1.0, &more).filter(|_| now.is_none());
        let why = from.is_none().then(|| {
            let grows = path.over.last() > path.over.first();
            if grows {
                format!("at this rate it is not used up within {LONGER} times what is known")
            } else {
                "what is in use does not grow".to_owned()
            }
        });
        let seconds = likely.zip(speed).filter(|_| axis != TIME);
        End {
            reached: false,
            likely,
            from,
            to,
            line_from: from.map(|_| seen_to),
            seconds: seconds.map(|(likely, speed)| (likely - known.1) / speed),
            why,
        }
    };
    let end = end_with(&|_| 0.0, true);
    let find = |name: &str| {
        let part = parts
            .iter()
            .map(|(part, _)| part)
            .find(|part| part.title() == name);
        part.ok_or_else(|| format!("`{name}` is no part of the budget in {}", own.file))
    };
    let more = |change: &Change, part: &PartReport, at: f64| match change.by {
        By::Amount(amount) => amount,
        By::Growth(percent) => part.rate.unwrap_or(0.0) * percent / 100.0 * (at - known.0),
    };
    let with = |changes: &[Change]| -> Result<WhatIfReport, String> {
        let parts: Vec<&PartReport> = changes
            .iter()
            .map(|change| find(&change.name))
            .collect::<Result<_, _>>()?;
        let mut note = None;
        for (change, part) in changes.iter().zip(&parts) {
            if let By::Amount(amount) = change.by
                && let Some(once) = part.once.filter(|once| *once < -amount)
            {
                note = Some(format!(
                    "{} took only {} at once, so there is not so much to take away",
                    part.title(),
                    short(once)
                ));
            }
        }
        let unknown = changes
            .iter()
            .zip(&parts)
            .find(|(change, part)| matches!(change.by, By::Growth(_)) && part.rate.is_none());
        let end = if !on_budget {
            End {
                why: Some(format!(
                    "the limit is on `{}`, and nobody knows how it depends on the parts",
                    limit.map_or("", |limit| &limit.figure)
                )),
                ..End::default()
            }
        } else if let Some((_, part)) = unknown {
            End {
                why: Some(format!("the growth of {} is not known", part.title())),
                ..End::default()
            }
        } else {
            let sum = |at: f64| {
                changes
                    .iter()
                    .zip(&parts)
                    .map(|(c, p)| more(c, p, at))
                    .sum()
            };
            end_with(&sum, false)
        };
        let names: Vec<String> = changes.iter().map(ToString::to_string).collect();
        Ok(WhatIfReport {
            change: names.join(", and "),
            part: (changes.len() == 1).then(|| changes[0].name.clone()),
            end,
            note,
        })
    };
    let all = together.rate.unwrap_or(0.0).abs();
    let top = order
        .iter()
        .map(|(part, _)| part)
        .filter(|part| part.part_of.is_none());
    let growing: Vec<&PartReport> = top.filter(|part| part.rate > Some(all * SMALL)).collect();
    let mut what_if = Vec::new();
    for change in &options.what_if {
        what_if.push(with(std::slice::from_ref(change))?);
    }
    if options.what_if.len() > 1 {
        what_if.push(with(&options.what_if)?);
    }
    if options.what_if.is_empty() && on_budget && end.why.is_none() {
        for part in growing.iter().take(LARGEST) {
            for by in [By::Amount(-100.0), By::Growth(-10.0)] {
                what_if.push(with(&[Change {
                    name: part.title().to_owned(),
                    by,
                }])?);
            }
        }
    }

    let nameless = growing.iter().take(LARGEST).any(|part| part.name.is_none());
    if parts.len() == 1 {
        warnings.insert(
            0,
            "The file names no parts, so all that is in use is without a name.".to_owned(),
        );
    } else if nameless {
        warnings.insert(
            0,
            format!("What is {NAMELESS} is among the three parts that grow most."),
        );
    }
    if let Some(saving) = &now {
        warnings.push(format!(
            "The program {} from {} on{}. What happens there does not count as its growth, and \
             nobody knows how long it can do so: no upper end is named.",
            if saving.marked {
                "saves"
            } else {
                "seems to save"
            },
            place(saving.from, known, axis_unit.as_deref()),
            if saving.marked {
                ""
            } else {
                ": little is left, and it takes less than half of what is usual, while its parts \
                 still change"
            }
        ));
    }
    if let Some((_, whole)) = whole.filter(|_| enough) {
        for wrong in seen.wrong(whole, &grid) {
            warnings.push(match wrong {
                Wrong::Larger { of, at, by } => format!(
                    "The parts of {} are larger than it, first at {} and by up to {}. Something \
                     is counted twice, or is no part of it.",
                    of.as_deref().unwrap_or("what is in use"),
                    place(at, known, axis_unit.as_deref()),
                    short(by)
                ),
                Wrong::Twice(a, b) => format!(
                    "{a} and {b} always have the same values. If they are the same, it is counted \
                     twice."
                ),
            });
        }
    }
    let basis = |(run, saving): (&Seen<'_>, &Vec<(f64, f64)>)| Basis {
        file: run.run.file.clone(),
        covers: (run.progress.first, run.progress.last),
        used_up: run.used_up,
        end: run.run.end.clone(),
        saves_from: saving
            .last()
            .filter(|(_, to)| to.is_infinite())
            .map(|(from, _)| *from),
    };
    let mut notes = Vec::new();
    for run in std::iter::once(&seen).chain(&earlier) {
        notes.extend(
            run.run
                .notes
                .iter()
                .map(|note| format!("{}: {note}", run.run.file)),
        );
        if let Some(left) = run
            .before_limit
            .filter(|left| *left > run.usual_change() * NEAR)
        {
            warnings.push(format!(
                "{} was used up {} before the limit. If that is usual, give the limit with \
                 --used-up-at.",
                run.run.file,
                short(left)
            ));
        }
    }
    let report = ForecastReport {
        name: own.name.clone(),
        file: own.file.clone(),
        notes,
        warnings,
        axis_unit,
        unit: unit(own, &budget.figure),
        axis: axis.clone(),
        known,
        whole,
        limit: limit.map_or_else(|| "nothing is free".to_owned(), ToString::to_string),
        parts: order.iter().map(|(part, _)| part.clone()).collect(),
        together,
        saving: now.clone(),
        end,
        holds: HOLDS,
        what_if,
        runs: std::iter::once(&seen)
            .chain(&earlier)
            .zip(&saving)
            .map(basis)
            .collect(),
        not_used,
    };
    let parts = order.iter().map(|(_, curve)| (*curve).clone()).collect();
    let mut over = vec![seen.over.clone()];
    over.extend(earlier.into_iter().map(|run| run.over));
    Ok(Forecast {
        report,
        curves: Curves {
            over,
            path: path.ok(),
            parts,
        },
    })
}
