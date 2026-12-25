//! The values of one figure along the axis.

use crate::read::{Kind, Series};

/// The compared part of the axis is divided into this many steps.
pub(crate) const STEPS: usize = 100;

/// Two values can be as many times farther apart than usual before there is a gap.
const USUAL: f64 = 3.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Point {
    /// The time or the progress.
    pub x: f64,
    pub y: f64,
    /// Whether the values between this point and the one before are known.
    pub joined: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Curve {
    pub points: Vec<Point>,
    /// How far apart two values can be in time.
    pub known_for: f64,
    /// Values without a known progress.
    pub nowhere: usize,
    /// Whether an amount is missing, so that nothing is known about the sum after that.
    pub sum_ends: bool,
}

/// Three times the usual distance in time between two values.
fn usual(samples: &[(f64, Option<f64>)]) -> f64 {
    let known = samples.iter().filter(|(_, value)| value.is_some());
    let times: Vec<f64> = known.map(|(t, _)| *t).collect();
    let apart = times.windows(2).map(|pair| pair[1] - pair[0]);
    let mut apart: Vec<f64> = apart.filter(|apart| *apart > 0.0).collect();
    if apart.is_empty() {
        return 0.0;
    }
    let middle = apart.len() / 2;
    let (_, median, _) = apart.select_nth_unstable_by(middle, f64::total_cmp);
    USUAL * *median
}

impl Curve {
    /// The values against the time.
    pub fn of_time(series: &Series, known_for: Option<f64>) -> Self {
        let known_for = known_for.unwrap_or_else(|| usual(&series.samples));
        let mut curve = Self {
            points: Vec::with_capacity(series.samples.len()),
            known_for,
            ..Self::default()
        };
        let (mut last, mut sum) = (None, 0.0);
        for &(x, value) in &series.samples {
            let Some(mut y) = value else {
                if series.about.kind == Some(Kind::Amount) {
                    curve.sum_ends = true;
                    break;
                }
                last = None;
                continue;
            };
            if series.about.kind == Some(Kind::Amount) {
                sum += y;
                y = sum;
            }
            // A little more, because times like 0.1 are not exact.
            let near = |last: f64| x - last <= known_for * (1.0 + 1e-9);
            let joined = last.is_some_and(near);
            curve.points.push(Point { x, y, joined });
            last = Some(x);
        }
        curve
    }

    /// The axis: a total against the time. If it is the same before and after a gap, it was the
    /// same in between.
    pub fn axis(series: &Series, known_for: Option<f64>) -> Self {
        let mut axis = Self::of_time(series, known_for);
        for i in 1..axis.points.len() {
            axis.points[i].joined |= axis.points[i].y == axis.points[i - 1].y;
        }
        axis
    }

    /// The same values against the progress.
    pub fn along(mut self, axis: &Self) -> Self {
        let mut lost = false;
        let before = self.points.len();
        self.points.retain_mut(|point| {
            let Some(progress) = axis.at(point.x) else {
                lost = true;
                return false;
            };
            point.x = progress;
            point.joined &= !lost;
            lost = false;
            true
        });
        self.nowhere = before - self.points.len();
        self
    }

    /// The first point that is not before `x`.
    pub fn index(&self, x: f64) -> usize {
        self.points.partition_point(|point| point.x < x)
    }

    /// The first value at `x`, on a straight line between two points.
    pub fn at(&self, x: f64) -> Option<f64> {
        let i = self.index(x);
        let next = self.points.get(i)?;
        if next.x == x {
            return Some(next.y);
        }
        let last = self.points.get(i.checked_sub(1)?)?;
        next.joined.then(|| between(last, next, x))
    }

    /// The lowest and the highest known value from `from` to the first one at `to`.
    pub fn range(&self, from: f64, to: f64) -> Option<(f64, f64)> {
        let last = self.index(to).max(self.index(from));
        let inside = self.points[self.index(from)..last].iter().map(|p| p.y);
        let ends = [self.at(from), self.at(to)].into_iter().flatten();
        inside.chain(ends).fold(None, |range, y| {
            let (low, high) = range.unwrap_or((y, y));
            Some((f64::min(low, y), f64::max(high, y)))
        })
    }

    /// The average in each step from `from` to `to`, if at least half of the step is known.
    pub fn averages(&self, from: f64, to: f64) -> Vec<Option<f64>> {
        let edge = |i: usize| from + (to - from) * (i as f64 / STEPS as f64);
        let mut sums = vec![(0.0, 0.0); STEPS];
        let mut step = 0;
        for pair in self.points.windows(2) {
            let [last, next] = [&pair[0], &pair[1]];
            if !next.joined || next.x <= from || next.x == last.x {
                continue;
            }
            while step < STEPS && edge(step + 1) <= last.x {
                step += 1;
            }
            for (i, (sum, wide)) in sums.iter_mut().enumerate().skip(step) {
                let (low, high) = (edge(i).max(last.x), edge(i + 1).min(next.x));
                if high > low {
                    let middle = low + (high - low) / 2.0;
                    *sum += between(last, next, middle) * (high - low);
                    *wide += high - low;
                }
                if edge(i + 1) >= next.x {
                    break;
                }
            }
        }
        let half = (to - from) / STEPS as f64 / 2.0;
        let average = |(sum, wide): (f64, f64)| (wide >= half).then_some(sum / wide);
        sums.into_iter().map(average).collect()
    }

    /// How far a value is from the straight line between its neighbours, on average.
    pub fn movement(&self, from: f64, to: f64) -> f64 {
        let (mut sum, mut count) = (0.0, 0u32);
        for three in self.points.windows(3) {
            let [a, b, c] = [&three[0], &three[1], &three[2]];
            if b.joined && c.joined && a.x >= from && c.x <= to {
                let line = if c.x > a.x {
                    between(a, c, b.x)
                } else {
                    f64::midpoint(a.y, c.y)
                };
                sum += (b.y - line).abs();
                count += 1;
            }
        }
        if count == 0 {
            0.0
        } else {
            sum / f64::from(count)
        }
    }
}

fn between(last: &Point, next: &Point, x: f64) -> f64 {
    let part = (x - last.x) / (next.x - last.x);
    let y = last.y + (next.y - last.y) * part;
    // Rounding must not lead beyond the ends.
    y.clamp(last.y.min(next.y), last.y.max(next.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(points: &[(f64, f64, bool)]) -> Curve {
        let points = points.iter().map(|&(x, y, joined)| Point { x, y, joined });
        Curve {
            points: points.collect(),
            ..Curve::default()
        }
    }

    #[test]
    fn a_value_is_on_the_line_and_never_in_a_gap() {
        let curve = curve(&[
            (0.0, 0.0, false),
            (10.0, 20.0, true),
            (10.0, 50.0, true),
            (20.0, 60.0, true),
            (40.0, 5.0, false),
        ]);
        assert_eq!(curve.at(5.0), Some(10.0));
        // The first one counts where the axis stands still.
        assert_eq!(curve.at(10.0), Some(20.0));
        assert_eq!(curve.at(15.0), Some(55.0));
        assert_eq!(curve.at(30.0), None);
        assert_eq!(curve.at(40.0), Some(5.0));
        assert_eq!((curve.at(-1.0), curve.at(41.0)), (None, None));
        assert_eq!(curve.range(0.0, 10.0), Some((0.0, 20.0)));
        assert_eq!(curve.range(0.0, 15.0), Some((0.0, 55.0)));
        assert_eq!(curve.range(25.0, 30.0), None);
    }

    #[test]
    fn averages_leave_gaps_out() {
        let curve = curve(&[
            (0.0, 0.0, false),
            (50.0, 50.0, true),
            (70.0, 1.0, false),
            (100.0, 1.0, true),
        ]);
        let averages = curve.averages(0.0, 100.0);
        assert_eq!(averages[0], Some(0.5));
        assert_eq!(averages[49], Some(49.5));
        assert!(averages[50..70].iter().all(Option::is_none));
        assert!(averages[70..].iter().all(|average| *average == Some(1.0)));
    }
}
