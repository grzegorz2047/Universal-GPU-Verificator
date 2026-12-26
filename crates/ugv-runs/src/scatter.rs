//! How much two runs of the same kind differ.

use crate::curve::STEPS;
use serde::Serialize;

/// Where the scatter comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Basis {
    /// Measured between runs of the same kind.
    BetweenRuns,
    /// Only from how much the figure moves within one run. That proves little.
    WithinOneRun,
}

/// A step is taken together with so many before and after it.
const AROUND: usize = 5;

/// Without further runs, a difference has to be so many times the movement within a run.
pub(crate) const MOVEMENTS: f64 = 4.0;

/// How often chance alone makes a difference look like more than the scatter.
pub(crate) const CHANCE: f64 = 0.01;

/// The quantile 0.995 of Student's t for 1, 2, 3, … runs beyond the first one of each kind. The
/// difference of two averages is within so many of its standard deviations in 99 of 100 cases,
/// if there is no other difference than the scatter.
const QUANTILES: [f64; 10] = [
    63.657, 9.925, 5.841, 4.604, 4.032, 3.707, 3.499, 3.355, 3.250, 3.169,
];

/// The quantile for a number of runs. Between two entries, the one for fewer runs holds.
fn quantile(further: usize) -> f64 {
    match further {
        0 => f64::INFINITY,
        1..=10 => QUANTILES[further - 1],
        11..=14 => 3.169,
        15..=19 => 2.947,
        20..=29 => 2.845,
        30..=59 => 2.750,
        _ => 2.660,
    }
}

/// The averages of one figure in all steps, for one run.
pub(crate) type Averages = Vec<Option<f64>>;

/// What several runs of the same kind say about the two sides.
pub(crate) struct Sides {
    /// The averages of all runs of each side.
    pub means: [Averages; 2],
    /// How large the difference between the two has to be. Nothing where not enough is known.
    pub limits: Averages,
    /// So many deviations of a single run. It is larger where fewer runs are known.
    pub factors: Averages,
    /// How many runs of A and of B are known.
    pub runs: Vec<[usize; 2]>,
}

/// Puts the runs of each side together, those of A and those of B.
pub(crate) fn between_runs(groups: &[Vec<&Averages>; 2]) -> Sides {
    let known = |group: &[&Averages], i: usize| -> Vec<f64> {
        group.iter().filter_map(|run| run[i]).collect()
    };
    let mean = |known: &[f64]| known.iter().sum::<f64>() / known.len() as f64;
    // For each step the sum of the squares, and the number of runs beyond the first ones.
    let of_step = |i: usize| {
        let mut step = (0.0, 0);
        for group in groups {
            let known = known(group, i);
            if known.len() > 1 {
                let mean = mean(&known);
                step.0 += known.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>();
                step.1 += known.len() - 1;
            }
        }
        step
    };
    let steps: Vec<(f64, usize)> = (0..STEPS).map(of_step).collect();
    let limit = |i: usize| -> Option<(f64, f64)> {
        let [a, b] = [&groups[0], &groups[1]].map(|group| known(group, i).len() as f64);
        if a == 0.0 || b == 0.0 {
            return None;
        }
        let around = &steps[i.saturating_sub(AROUND)..STEPS.min(i + AROUND + 1)];
        let (mut sum, mut count, mut most) = (0.0, 0, 0);
        for (squares, further) in around.iter().filter(|(_, further)| *further > 0) {
            sum += squares;
            count += further;
            // Neighbouring steps are not further runs.
            most = most.max(*further);
        }
        if count == 0 {
            return None;
        }
        let factor = (1.0 / a + 1.0 / b).sqrt() * quantile(most);
        Some(((sum / count as f64).sqrt() * factor, factor))
    };
    let limits: Vec<_> = (0..STEPS).map(limit).collect();
    let side = |group: &Vec<&Averages>| {
        let of_step = |i| Some(known(group, i)).filter(|known| !known.is_empty());
        (0..STEPS).map(|i| of_step(i).map(|k| mean(&k))).collect()
    };
    Sides {
        means: [side(&groups[0]), side(&groups[1])],
        limits: limits.iter().map(|limit| Some(limit.as_ref()?.0)).collect(),
        runs: (0..STEPS)
            .map(|i| groups.each_ref().map(|group| known(group, i).len()))
            .collect(),
        factors: limits.iter().map(|limit| Some(limit.as_ref()?.1)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scatter_is_the_deviation_within_the_groups() {
        let run = |value: f64| vec![Some(value); STEPS];
        let runs = [10.0, 12.0, 100.0, 102.0].map(run);
        let groups = [vec![&runs[0], &runs[1]], vec![&runs[2], &runs[3]]];
        let sides = between_runs(&groups);
        assert_eq!(
            (sides.means[0][7], sides.means[1][7]),
            (Some(11.0), Some(101.0))
        );
        // The deviation of one run is the square root of 2, and that of the difference of two
        // averages of two runs is the same.
        assert!((sides.limits[50].unwrap() - 2f64.sqrt() * 9.925).abs() < 1e-9);
        let alone = [vec![&runs[0]], vec![&runs[2]]];
        assert_eq!(between_runs(&alone).limits[0], None);
        assert!((1..100).all(|further| quantile(further + 1) <= quantile(further)));
    }
}
