//! The method of the forecast: what a part took, and how the run goes on. docs/RUNS.md explains it.

use crate::budget::{self, CELLS, FEWEST, Grid, Seen, Steps, at_once, usual};
use crate::curve::Curve;
use crate::forecast::{Highest, PartReport, StepReport};

/// The interval ends where the forecast is off by so many deviations. With a normal distribution,
/// 1.3 would hold in 80 of 100 cases, but how much the steps scatter is an estimate, too.
const DEVIATIONS: f64 = 1.5;

/// With earlier runs, this part of the difference to them goes on, also after their end.
const GOES_ON: f64 = 0.5;

/// A line is made longer by up to so many times what is known.
pub(crate) const LONGER: usize = 10;

/// Nor is it followed any further with earlier runs, in steps.
const MOST_STEPS: usize = 100 * CELLS;

/// How far the limit is exceeded from the end of the known part on.
pub(crate) struct Path {
    pub at: Vec<f64>,
    pub over: Vec<f64>,
    /// How far this can be off.
    pub wide: Vec<f64>,
    /// How many steps of this run are known in earlier runs, too, and whether these show what comes.
    pub shared: usize,
    pub shown: bool,
}

impl Path {
    /// Where the limit is reached, if the path is higher by `side` times its width and by `more`.
    pub fn end(&self, side: f64, more: &dyn Fn(f64) -> f64) -> Option<f64> {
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
pub(crate) fn without(steps: Steps, grid: &Grid, ranges: &[(f64, f64)]) -> Steps {
    let outside = |i: usize| {
        let (low, high) = (grid.edge(i), grid.edge(i + 1));
        ranges.iter().all(|(from, to)| high <= *from || low >= *to)
    };
    let steps = steps.into_iter().enumerate();
    steps.map(|(i, step)| step.filter(|_| outside(i))).collect()
}

/// How many steps are outside of the ranges.
pub(crate) fn counted(grid: &Grid, ranges: &[(f64, f64)]) -> f64 {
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

/// At how many places a value was written. All that is between them is only a straight line.
pub(crate) fn values(curve: &Curve) -> usize {
    let written = curve
        .points
        .iter()
        .filter(|point| point.written && !point.y.is_nan());
    written.count()
}

/// Follows the run beyond its end. `saving` is where each run was saving, this one first.
pub(crate) fn path(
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
    let growing = steps.iter().zip(&saving[1..]);
    let growing: Vec<Steps> = growing
        .map(|(steps, saving)| without(steps.clone(), &longer, saving))
        .collect();
    let shows = earlier.iter().zip(steps).zip(&growing);
    let shows = shows.map(|((run, steps), growing)| {
        // With more to use, it would not have saved there, but gone on.
        let instead = budget::usual(growing).filter(|_| run.smaller);
        let steps = steps.into_iter().zip(growing);
        let steps = steps.map(|(step, growing)| match growing {
            None if run.smaller => step.and(instead),
            _ => step,
        });
        steps.collect()
    });
    let mut others = mean(&shows.collect::<Vec<Steps>>(), longer.count);
    let all_known = grid.steps(&own.over);
    let known = without(all_known.clone(), grid, &saving[0]);
    let values = values(&own.over);
    if values < FEWEST {
        return Err(format!(
            "there are only {values} places with a value, and it takes {FEWEST} to tell how fast \
             it grows"
        ));
    }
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
    let shared = both.count();
    let shown = others[CELLS..].iter().any(Option::is_some) && shared >= FEWEST;
    let mut beyond = 0.0;
    if shown {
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

    // The average of the last half step scatters less than the last value, and is a quarter of a
    // step behind. It says nothing if something was taken at once there.
    let now = own.over.points.last().map_or(0.0, |point| point.y);
    let average = own.over.averages_of(end - grid.wide / 2.0, end, 1)[0];
    let own_usual = budget::usual(&known).unwrap_or(0.0);
    let mut with_last = known.clone();
    with_last[CELLS - 1] = all_known[CELLS - 1];
    // That it grows less while it saves is nothing that was taken at once.
    let saves = |step: f64| known[CELLS - 1].is_none() && step.abs() <= own_usual.abs();
    let quiet = with_last[CELLS - 1].is_some_and(saves);
    let average = average.filter(|_| quiet || !at_once(&with_last)[CELLS - 1]);
    let start = average.map(|average| average + own_usual / 4.0);
    // The limit is not reached yet, whatever the average says.
    let mut over = start.filter(|start| *start < 0.0).unwrap_or(now);
    let mut path = Path {
        at: vec![end],
        over: vec![over],
        wide: vec![0.0],
        shared,
        shown,
    };
    for i in CELLS..others.len().max(CELLS * (1 + LONGER)) {
        let other = others.get(i).copied().flatten();
        over += other.unwrap_or(beyond) + goes_on * usual;
        path.at.push(grid.edge(i + 1));
        path.over.push(over);
        let steps = (i + 1 - CELLS) as f64;
        // An error of the usual step counts as often as it is taken on.
        let far = goes_on * steps;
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

/// The first and the last place with a value.
pub(crate) fn known_from_to(curve: &Curve) -> Option<(f64, f64)> {
    let mut known = curve.points.iter().filter(|point| !point.y.is_nan());
    let first = known.next()?;
    Some((first.x, known.next_back().unwrap_or(first).x))
}

/// What a part took, once and with the progress. The latter is known only if the run says
/// `enough`.
pub(crate) fn part(curve: &Curve, grid: &Grid, saving: &[(f64, f64)], enough: bool) -> PartReport {
    let steps = without(grid.steps(curve), grid, saving);
    let far = at_once(&steps);
    let usual = usual(&steps).filter(|_| enough);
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
        known: known_from_to(curve),
        name: None,
        part_of: None,
        in_a_piece: false,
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
