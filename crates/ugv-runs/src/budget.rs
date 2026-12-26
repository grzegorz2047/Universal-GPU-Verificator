//! What a run says about its budget: what is in use, its parts, and how far the limit is.

use crate::compare::Progress;
use crate::curve::Curve;
use crate::read::{BUDGET, Better, Budget, Kind, Limit, Run, Sample, Series, Whole};
use std::collections::BTreeSet;

/// The known part of a run is divided into this many steps.
pub(crate) const CELLS: usize = 40;

/// So many steps have to be known, or nothing is said.
pub(crate) const FEWEST: usize = 10;

/// A step that is farther from the usual one than so many deviations was taken at once.
const AT_ONCE: f64 = 8.0;

/// If more steps than this part of all are like that, it is how the figure grows.
const RARE: f64 = 0.15;

/// The program can be saving if less than this part of the budget is free.
const LOW: f64 = 0.2;

/// It is saving if it grows slower than this part of the usual, for so many steps.
const FLAT: f64 = 0.5;
/// Its parts still change if they do so by this part of the usual growth. Otherwise it may only
/// have nothing to do.
const MOVES: f64 = 0.05;
const FLAT_STEPS: usize = 4;

/// Parts may be larger than their whole by this part of the budget, as not all figures are
/// measured at the same moment.
const EXCESS: f64 = 0.005;

/// What one run says.
pub(crate) struct Seen<'a> {
    pub run: &'a Run,
    pub progress: Progress,
    in_use: Series,
    /// What is in use, against the progress.
    pub used: Curve,
    /// The parts of the budget itself, then what they leave over.
    pub parts: Vec<Part>,
    /// How far the limit is exceeded. The budget is used up when this reaches 0.
    pub over: Curve,
    /// Where the budget was used up.
    pub used_up: Option<f64>,
    /// The free amount or other figure at the end of a run that was used up before its limit.
    pub before_limit: Option<f64>,
}

/// A part of the budget, or what has no name.
pub(crate) struct Part {
    pub name: Option<String>,
    /// Nothing for the budget itself.
    pub of: Option<String>,
    pub curve: Curve,
}

/// A figure against the time, with values that are worked out from other figures.
fn worked_out(series: &Series, value: impl Fn(&Sample, f64) -> Option<f64>) -> Series {
    let samples = series.samples.iter().map(|sample| Sample {
        value: sample.value.and_then(|v| value(sample, v)),
        ..*sample
    });
    Series {
        samples: samples.collect(),
        ..Series::default()
    }
}

/// What the parts leave over of their whole, against the time. Only lines with all of them count,
/// if there are any: between two values of a part, it could have been anything.
fn rest(run: &Run, whole: &Series, parts: &[&Series]) -> Option<Curve> {
    let at = |part: &Series, line: usize| {
        let place = part
            .samples
            .binary_search_by_key(&line, |sample| sample.line);
        part.samples[place.ok()?].value
    };
    let mut rest = worked_out(whole, |sample, v| {
        let mut parts = parts.iter().map(|part| at(part, sample.line));
        parts.try_fold(v, |rest, part| Some(rest - part?))
    });
    rest.samples.retain(|sample| sample.value.is_some());
    if rest.samples.is_empty() {
        return None;
    }
    // Some parts may be written so rarely that their usual distance is what counts.
    let curve = Curve::of_time(&rest, None);
    let longer = run.known_for.filter(|known_for| *known_for > curve.usual);
    Some(if longer.is_some() {
        Curve::of_time(&rest, longer)
    } else {
        curve
    })
}

/// The same with values between two samples, if no lines have all of them.
fn rest_between(run: &Run, whole: &Series, parts: &[&Series]) -> Curve {
    let parts: Vec<Curve> = parts
        .iter()
        .map(|part| Curve::of_time(part, run.known_for))
        .collect();
    let rest = worked_out(whole, |sample, v| {
        let mut parts = parts
            .iter()
            .map(|part| part.progress(sample.t, sample.line));
        parts.try_fold(v, |rest, part| Some(rest - part?))
    });
    Curve::of_time(&rest, run.known_for)
}

/// The figures that are parts of this one, or of the budget itself.
fn parts_of<'a>(run: &'a Run, of: &str) -> Vec<&'a Series> {
    let parts = run.figures.values();
    parts
        .filter(|series| series.about.part_of.as_deref() == Some(of))
        .collect()
}

/// Whether two figures change and always have the same values.
fn the_same(a: &Series, b: &Series) -> bool {
    let known = |series: &Series| -> Vec<(usize, f64)> {
        let samples = series.samples.iter();
        samples
            .filter_map(|sample| Some((sample.line, sample.value?)))
            .collect()
    };
    let (a, b) = (known(a), known(b));
    a.len() >= FEWEST && a == b && a.iter().any(|(_, value)| *value != a[0].1)
}

/// Something that is wrong with the parts.
pub(crate) enum Wrong {
    /// They are larger than this whole, from here on, and by up to so much.
    Larger {
        of: Option<String>,
        at: f64,
        by: f64,
    },
    /// Two parts are the same.
    Twice(String, String),
}

/// The figure that a limit is on, and whether it falls to it.
pub(crate) fn falls(run: &Run, budget: &Budget, limit: &Limit) -> Result<bool, String> {
    let (file, name) = (&run.file, &limit.figure);
    if *name == budget.figure {
        return Ok(budget.free);
    }
    let series = run.figures.get(name);
    let series = series.ok_or_else(|| format!("{file}: there is no `{name}` for the limit"))?;
    if series.about.kind == Some(Kind::Amount) {
        return Err(format!(
            "{file}: the limit cannot be on `{name}`, which is an amount"
        ));
    }
    match series.about.better {
        Some(better) => Ok(better == Better::More),
        None => Err(format!(
            "{file}: the limit is on `{name}`, but the file does not say whether more or less \
             of it is better, and so not from which side the limit is reached"
        )),
    }
}

impl<'a> Seen<'a> {
    pub fn new(
        run: &'a Run,
        budget: &Budget,
        limit: Option<&Limit>,
        axis: &str,
    ) -> Result<Self, String> {
        let progress = Progress::new(run, axis)?;
        let file = &run.file;
        let series = |name: &str| {
            let series = run
                .figures
                .get(name)
                .filter(|series| !series.samples.is_empty());
            series.ok_or_else(|| format!("{file}: `{name}` has no values"))
        };
        let of_time = |series: &Series| Curve::of_time(series, run.known_for);
        let counted = series(&budget.figure)?;
        let whole = match &budget.whole {
            Whole::Number(_) => None,
            Whole::Figure(name) => Some(of_time(series(name)?)),
        };
        let whole = |sample: &Sample| match (&budget.whole, &whole) {
            (Whole::Number(whole), _) => Some(*whole),
            (_, whole) => whole.as_ref()?.progress(sample.t, sample.line),
        };
        let used = worked_out(counted, |sample, v| {
            if budget.free {
                Some(whole(sample)? - v)
            } else {
                Some(v)
            }
        });
        let over = match limit {
            None if budget.free => worked_out(counted, |_, v| Some(-v)),
            None => worked_out(counted, |sample, v| Some(v - whole(sample)?)),
            Some(limit) => {
                let sign = if falls(run, budget, limit)? {
                    -1.0
                } else {
                    1.0
                };
                worked_out(series(&limit.figure)?, |_, v| {
                    Some((v - limit.value) * sign)
                })
            }
        };

        let mut parts = Vec::new();
        for (name, series) in &run.figures {
            let Some(of) = &series.about.part_of else {
                continue;
            };
            let curve = of_time(series);
            let of = Some(of.clone()).filter(|of| of != BUDGET);
            parts.push(Part {
                name: Some(name.clone()),
                of: of.clone(),
                curve: curve.along(&progress.curve),
            });
        }
        let named = parts_of(run, BUDGET);
        let rest = rest(run, &used, &named).unwrap_or_else(|| rest_between(run, &used, &named));
        parts.push(Part {
            name: None,
            of: None,
            curve: rest.along(&progress.curve),
        });
        let along = |series: &Series| of_time(series).along(&progress.curve);
        let in_use = used;
        let (used, over) = (along(&in_use), along(&over));
        let reached = over
            .points
            .iter()
            .find(|point| point.y >= 0.0)
            .map(|point| point.x);
        let mut seen = Self {
            run,
            in_use,
            used,
            parts,
            over,
            used_up: reached,
            before_limit: None,
            progress,
        };
        if reached.is_none() && run.used_up == Some(true) {
            let last = seen
                .over
                .points
                .iter()
                .rev()
                .find(|point| !point.y.is_nan());
            seen.before_limit = last.map(|last| -last.y);
            seen.used_up = Some(seen.progress.last);
        }
        Ok(seen)
    }

    /// How much more or less is in use from one sample to the next.
    pub fn usual_change(&self) -> f64 {
        let pairs = self.over.points.windows(2);
        let changes = pairs.map(|pair| (pair[1].y - pair[0].y).abs());
        let known: Vec<f64> = changes.filter(|change| !change.is_nan()).collect();
        known.iter().sum::<f64>() / known.len().max(1) as f64
    }

    /// The parts of the budget itself.
    pub fn top(&self) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(|part| part.of.is_none())
    }

    /// What is wrong with the parts: where they are larger than their whole, and which of them are
    /// the same.
    pub fn wrong(&self, whole: f64, grid: &Grid) -> Vec<Wrong> {
        let mut wrong = Vec::new();
        let of = self.parts.iter().filter_map(|part| part.of.clone());
        let mut wholes: Vec<String> = of.collect::<BTreeSet<_>>().into_iter().collect();
        wholes.insert(0, BUDGET.to_owned());
        for of in wholes {
            let whole_figure = self.run.figures.get(&of).unwrap_or(&self.in_use);
            let parts = parts_of(self.run, &of);
            // Values of the same moment can be compared one by one, others only on average.
            let exact = rest(self.run, whole_figure, &parts);
            let limit = -EXCESS * whole;
            let along = |rest: Curve| rest.along(&self.progress.curve);
            let (rest, first) = if let Some(exact) = exact {
                let rest = along(exact);
                let first = rest
                    .points
                    .iter()
                    .find(|point| point.y < limit)
                    .map(|point| point.x);
                (rest, first)
            } else {
                let rest = along(rest_between(self.run, whole_figure, &parts));
                let averages = rest.averages_of(grid.from, grid.edge(grid.count), grid.count);
                let first = averages
                    .iter()
                    .position(|rest| rest.is_some_and(|rest| rest < limit));
                (rest, first.map(|i| grid.edge(i)))
            };
            if let Some(at) = first {
                let known = rest
                    .points
                    .iter()
                    .map(|point| point.y)
                    .filter(|y| !y.is_nan());
                wrong.push(Wrong::Larger {
                    of: Some(of).filter(|of| of != BUDGET),
                    at,
                    by: -known.fold(0.0, f64::min),
                });
            }
        }
        let parts: Vec<(&String, &Series)> = self
            .run
            .figures
            .iter()
            .filter(|(_, series)| series.about.part_of.is_some())
            .collect();
        for (i, (a, first)) in parts.iter().enumerate() {
            for (b, second) in &parts[i + 1..] {
                // A part of a part may be all of it.
                let inside = [(first, b), (second, a)];
                if !inside
                    .iter()
                    .any(|(s, name)| s.about.part_of.as_ref() == Some(**name))
                    && the_same(first, second)
                {
                    wrong.push(Wrong::Twice((*a).clone(), (*b).clone()));
                }
            }
        }
        wrong
    }

    /// Where the program was saving according to its marks.
    pub fn marked(&self) -> Vec<(f64, f64)> {
        let mut saving: Vec<(f64, f64)> = Vec::new();
        let mut since = None;
        for &(t, line, saves) in &self.run.saves {
            let (at, before) = self.progress.at(t, line);
            let at = at.or(before).unwrap_or(self.progress.first);
            match since {
                None if saves => since = Some(at),
                Some(from) if !saves => {
                    saving.push((from, at));
                    since = None;
                }
                _ => {}
            }
        }
        saving.extend(since.map(|from| (from, f64::INFINITY)));
        saving
    }

    /// Where the program seems to save: little is free until the end, and it hardly grows, while
    /// its parts still change.
    pub fn flat(&self, whole: f64, grid: &Grid) -> Option<f64> {
        let left = |i: usize| self.over.at(grid.edge(i)).map(|over| -over);
        let last = (0..=grid.count).rev().find(|i| left(*i).is_some())?;
        let low = (0..=last)
            .rev()
            .take_while(|i| left(*i).is_none_or(|left| left <= whole * LOW));
        let low = low.last()?;
        let steps = grid.steps(&self.over);
        let parts: Vec<Steps> = self.top().map(|part| grid.steps(&part.curve)).collect();
        (low..last)
            .find(|from| {
                let (Some(before), Some(after)) = (left(*from), left(last)) else {
                    return false;
                };
                let count = (last - from) as f64;
                let usual = usual(&steps[..*from]);
                let Some(usual) = usual.filter(|usual| *usual > 0.0 && last - from >= FLAT_STEPS)
                else {
                    return false;
                };
                let moved = parts
                    .iter()
                    .flat_map(|part| part[*from..last].iter().flatten());
                let moved: f64 = moved.map(|step| step.abs()).sum();
                (before - after) / count < usual * FLAT && moved > usual * count * MOVES
            })
            .map(|from| grid.edge(from))
    }
}

/// How much a figure changes in each step, where that is known.
pub(crate) type Steps = Vec<Option<f64>>;

/// Equal steps of the axis.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub from: f64,
    pub wide: f64,
    pub count: usize,
}

impl Grid {
    pub fn edge(&self, i: usize) -> f64 {
        self.from + self.wide * i as f64
    }

    pub fn steps(&self, curve: &Curve) -> Steps {
        let edges: Vec<Option<f64>> = (0..=self.count).map(|i| curve.at(self.edge(i))).collect();
        edges
            .windows(2)
            .map(|pair| Some(pair[1]? - pair[0]?))
            .collect()
    }
}

fn median(values: &mut [f64]) -> f64 {
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f64::total_cmp).1
}

/// Which steps are so much larger or smaller than the usual ones that this was taken at once.
pub(crate) fn at_once(steps: &[Option<f64>]) -> Vec<bool> {
    let mut known: Vec<f64> = steps.iter().copied().flatten().collect();
    if known.is_empty() {
        return vec![false; steps.len()];
    }
    let middle = median(&mut known);
    let mut apart: Vec<f64> = known.iter().map(|step| (step - middle).abs()).collect();
    // The deviation of a normal distribution, from its median.
    let limit = AT_ONCE * 1.4826 * median(&mut apart);
    let far = |step: &Option<f64>| step.is_some_and(|step| (step - middle).abs() > limit);
    let far: Vec<bool> = steps.iter().map(far).collect();
    let count = far.iter().filter(|far| **far).count();
    if count as f64 > RARE * known.len() as f64 {
        return vec![false; steps.len()];
    }
    far
}

/// The usual step, without what was taken at once. Nothing if too little is known.
pub(crate) fn usual(steps: &[Option<f64>]) -> Option<f64> {
    let far = at_once(steps);
    let near = steps.iter().zip(far).filter(|(_, far)| !far);
    let near: Vec<f64> = near.filter_map(|(step, _)| *step).collect();
    (near.len() >= FEWEST).then(|| near.iter().sum::<f64>() / near.len() as f64)
}
