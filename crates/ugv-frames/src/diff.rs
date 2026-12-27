//! How much two contents differ, measured in tolerances.

use crate::content::{CELLS, Content};
use serde::Serialize;

/// Below this part of the tolerance, a difference is far enough away from it to be nothing.
pub(crate) const QUIET: f64 = 0.7;
/// From here on, a difference is so far beyond the tolerance that a pass may be named.
pub(crate) const LOUD: f64 = 1.5;
/// A pass can make a small difference larger. So its output has to differ by this many times the
/// largest difference of its inputs more before it is named.
pub(crate) const GROWTH: f64 = 2.5;
/// So many of the lowest and of the highest cells do not count for the spread of the others. A sun
/// would hide everything else.
const OUTER: usize = 8;
/// If the values are so many times as far apart as their mean, a few pixels are much brighter than the
/// others. How bright these are depends on the size of the picture.
const PEAK: f64 = 10.0;
/// A larger share of negative values means that the values have a sign, such as a direction.
const SIGNED: f64 = 0.01;

/// How much two correct contents may differ. These are guesses.
///
/// Values are compared with the spread of the content: the distance between the lowest and the
/// highest cell of the grid or, without a grid, between the lowest and the highest value. The
/// larger one of both sides counts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Tolerance {
    /// The mean, as a part of the spread.
    pub mean: f64,
    /// The mean difference of all cells of the grid, as a part of the spread.
    pub grid: f64,
    /// The cell that differs most, as a part of the spread.
    pub cell: f64,
    /// How far the content may have moved, as a part of a cell. The two figures above only count
    /// what is left after that.
    pub shift: f64,
    /// The lowest and the highest value, as a part of the distance between them.
    pub extreme: f64,
    /// The mean difference between neighbours, as a part of the larger one.
    pub neighbours: f64,
    /// Shares of pixels: negative values, the most frequent value, and NaN if both have it.
    pub share: f64,
    /// Is added to all of them but the shares: a part of the mean.
    pub level: f64,
}

impl Default for Tolerance {
    fn default() -> Self {
        Self {
            mean: 0.07,
            grid: 0.06,
            cell: 0.3,
            shift: 0.25,
            extreme: 0.5,
            neighbours: 0.3,
            share: 0.2,
            level: 0.02,
        }
    }
}

impl Tolerance {
    /// Changes one of them: `cell=0.3`.
    ///
    /// # Errors
    ///
    /// If there is no such name, or if it is not a number above 0.
    pub fn set(&mut self, text: &str) -> Result<(), String> {
        let help = "write it like this: cell=0.3. The names are mean, grid, cell, shift, \
                    extreme, neighbours, share and level";
        let (name, value) = text.split_once('=').ok_or(help)?;
        let value: f64 = value.trim().parse().map_err(|_| help)?;
        let field = match name.trim() {
            "mean" => &mut self.mean,
            "grid" => &mut self.grid,
            "cell" => &mut self.cell,
            "shift" => &mut self.shift,
            "extreme" => &mut self.extreme,
            "neighbours" => &mut self.neighbours,
            "share" => &mut self.share,
            "level" => &mut self.level,
            _ => return Err(help.to_owned()),
        };
        if !(value > 0.0 && value.is_finite()) {
            return Err("a tolerance has to be more than 0".to_owned());
        }
        *field = value;
        Ok(())
    }
}

/// One figure on both sides.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Figure {
    /// What it is.
    pub what: &'static str,
    /// The channel, from 0, if it belongs to one.
    pub channel: Option<usize>,
    /// The value in A.
    pub a: Option<f64>,
    /// The value in B.
    pub b: Option<f64>,
    /// The difference in tolerances. Nothing if it is never within the tolerance.
    pub ratio: Option<f64>,
}

/// Where two contents differ: columns and rows of the grid, without the last ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Area {
    /// From this column to the one before that.
    pub columns: [usize; 2],
    /// The same for the rows.
    pub rows: [usize; 2],
    /// So many cells differ.
    pub cells: usize,
}

/// The difference of two contents.
#[derive(Clone, Debug, Default)]
pub(crate) struct Diff {
    /// Whether the hashes are equal, if they can be compared.
    pub equal_bytes: Option<bool>,
    /// The largest difference comes first.
    pub figures: Vec<Figure>,
    /// The largest difference in tolerances.
    pub ratio: f64,
    pub area: Option<Area>,
    /// Only B has values that are not finite, or only A.
    pub not_finite: bool,
    /// B is a single colour and A is not.
    pub one_colour: bool,
}

/// What is known about two contents.
#[derive(Clone, Debug)]
pub(crate) enum State {
    /// The hashes are equal.
    Equal,
    /// All figures are within the tolerance, and they are enough to say that.
    Unseen(Diff),
    /// None of the figures that both sides have is beyond the tolerance, but they are too few, or
    /// there is none and only the hashes differ.
    Few(Diff),
    Differs(Diff),
    Unknown,
}

impl State {
    /// The difference in tolerances, if it is known.
    pub fn ratio(&self) -> Option<f64> {
        match self {
            Self::Equal => Some(0.0),
            Self::Unseen(diff) | Self::Differs(diff) => Some(diff.ratio),
            Self::Few(_) | Self::Unknown => None,
        }
    }

    pub fn differs(&self) -> bool {
        matches!(self, Self::Differs(_))
    }

    /// No difference that comes near the tolerance.
    pub fn clean(&self) -> bool {
        !self.differs() && self.ratio().is_some_and(|ratio| ratio <= QUIET)
    }

    pub fn other_bytes(&self) -> bool {
        match self {
            Self::Unseen(diff) | Self::Few(diff) | Self::Differs(diff) => {
                diff.equal_bytes == Some(false)
            }
            Self::Equal | Self::Unknown => false,
        }
    }

    pub fn diff(&self) -> Option<&Diff> {
        match self {
            Self::Unseen(diff) | Self::Differs(diff) => Some(diff),
            _ => None,
        }
    }

    /// Sorts what is known by how bad it is.
    pub fn rank(&self) -> (u8, f64) {
        match self {
            Self::Equal => (0, 0.0),
            Self::Unseen(diff) => (1, diff.ratio),
            Self::Few(diff) => (2, diff.ratio),
            Self::Unknown => (3, 0.0),
            Self::Differs(diff) => (4, diff.ratio),
        }
    }

    pub fn worse(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// A content, and what is known about the texture around it.
#[derive(Clone, Copy)]
pub(crate) struct Located<'a> {
    pub content: Option<&'a Content>,
    /// The width and height of the part.
    pub size: Option<[u32; 2]>,
    pub format: Option<&'a str>,
}

impl Located<'_> {
    /// How many pixels the part has in one direction, on average.
    fn length(&self) -> Option<f64> {
        let area = self.size.map(|[w, h]| f64::from(w) * f64::from(h));
        let pixels = self.content.and_then(|content| content.pixels);
        area.or(pixels.map(|pixels| pixels as f64)).map(f64::sqrt)
    }
}

/// Entry `i` of a list, if there is one and it is known.
fn at(list: Option<&Vec<Option<f64>>>, i: usize) -> Option<f64> {
    list.and_then(|list| *list.get(i)?)
}

/// The lowest and the highest one.
fn ends(values: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    values.fold(None, |ends, v| {
        let (low, high) = ends.unwrap_or((v, v));
        Some((f64::min(low, v), f64::max(high, v)))
    })
}

/// The lowest and the highest cell.
fn ends_of(grid: &[Option<f64>]) -> Option<(f64, f64)> {
    ends(grid.iter().flatten().copied())
}

/// The same without the outermost ones. If there are fewer pixels than cells, each of them covers
/// several cells.
fn most_of(grid: &[Option<f64>], pixels: Option<u64>) -> Option<(f64, f64)> {
    let mut cells: Vec<f64> = grid.iter().flatten().copied().collect();
    cells.sort_by(f64::total_cmp);
    let each = pixels.map_or(1.0, |pixels| (cells.len() as f64 / pixels as f64).max(1.0));
    let outer = ((OUTER as f64 * each) as usize).min(cells.len() / 4);
    ends(cells[outer..cells.len() - outer].iter().copied())
}

/// How many cells the picture may have moved in each direction. With another size, that is half a
/// pixel of the smaller one, as a cell of a tiny picture is less than a pixel.
fn shifts(a: Located<'_>, b: Located<'_>, tolerance: &Tolerance) -> [f64; 2] {
    let (Some(a), Some(b)) = (a.size, b.size) else {
        return [tolerance.shift; 2];
    };
    [0, 1].map(|i| {
        let pixel = CELLS as f64 / f64::from(a[i].min(b[i]).max(1));
        if a == b {
            tolerance.shift
        } else {
            tolerance.shift.max(pixel / 2.0)
        }
    })
}

/// How far cell `i` of one grid is from what the other one can have there after its content has
/// moved by `shift` cells.
fn moved(from: &[Option<f64>], to: &[Option<f64>], i: usize, shift: [f64; 2]) -> f64 {
    let (Some(old), Some(new)) = (from[i], to[i]) else {
        return 0.0;
    };
    let near = |i: usize, shift: f64| {
        let far = (shift.ceil() as usize).clamp(1, CELLS);
        i.saturating_sub(far)..(i + far + 1).min(CELLS)
    };
    let columns = near(i % CELLS, shift[0]);
    let around = near(i / CELLS, shift[1]);
    let around = around.flat_map(|y| columns.clone().map(move |x| y * CELLS + x));
    let shift = f64::min(1.0, f64::max(shift[0], shift[1]));
    let (low, high) = ends(around.filter_map(|i| from[i])).unwrap_or((old, old));
    let (low, high) = (old - (old - low) * shift, old + (high - old) * shift);
    f64::max(0.0, f64::max(low - new, new - high))
}

pub(crate) fn compare(a: Located<'_>, b: Located<'_>, tolerance: &Tolerance) -> State {
    let (Some(x), Some(y)) = (a.content, b.content) else {
        return State::Unknown;
    };
    let mut diff = Diff::default();
    let pixels = x.pixels.zip(y.pixels);
    if let (Some(x), Some(y)) = (&x.hash, &y.hash)
        && a.size == b.size
        && a.format == b.format
    {
        if x == y {
            return State::Equal;
        }
        // Another size or format has other bytes, too.
        if a.format.is_some() && (a.size.is_some() || pixels.is_some_and(|(p, q)| p == q)) {
            diff.equal_bytes = Some(false);
        }
    }
    if [x, y].iter().any(|content| content.pixels == Some(0)) {
        return State::Unknown;
    }
    // Nothing is added if a figure is missing on one side. An infinite ratio means "never".
    let mut add = |what, channel, a: Option<f64>, b: Option<f64>, off: f64, allowed: f64| {
        let ratio = if off <= 0.0 { 0.0 } else { off / allowed };
        // Such as an infinite difference with an infinite range.
        let too_large = ratio.is_nan() || off > 0.0 && allowed.is_infinite();
        let ratio = if too_large { f64::INFINITY } else { ratio };
        diff.ratio = diff.ratio.max(ratio);
        diff.figures.push(Figure {
            what,
            channel,
            a,
            b,
            ratio: ratio.is_finite().then_some(ratio),
        });
    };
    let share = |counts: &Option<Vec<u64>>, pixels: Option<u64>, c: usize| {
        let count = counts.as_ref()?.get(c)?;
        Some(*count as f64 / pixels? as f64)
    };
    let mut not_finite = false;
    for (what, p, q) in [
        ("NaN", &x.nan, &y.nan),
        ("infinite", &x.infinite, &y.infinite),
    ] {
        for c in 0..4 {
            if let (Some(a), Some(b)) = (share(p, x.pixels, c), share(q, y.pixels, c)) {
                let one = (a > 0.0) != (b > 0.0);
                not_finite |= one;
                let off = if one { f64::INFINITY } else { (a - b).abs() };
                add(what, Some(c), Some(a), Some(b), off, tolerance.share);
            }
        }
    }
    let shift = shifts(a, b, tolerance);
    let mut cells = [false; CELLS * CELLS];
    for c in 0..4 {
        let (p, q) = (at(x.mean.as_ref(), c), at(y.mean.as_ref(), c));
        let range = |content: &Content| {
            let ends = (
                at(content.lowest.as_ref(), c),
                at(content.highest.as_ref(), c),
            );
            Some(ends.1? - ends.0?)
        };
        let known = range(x).is_some() && range(y).is_some();
        let range = f64::max(range(x).unwrap_or(0.0), range(y).unwrap_or(0.0));
        let grids = [x, y].map(|content| content.grid.as_ref().and_then(|grid| grid.get(c)));
        let spread = |grid| ends_of(grid).map_or(0.0, |(low, high)| high - low);
        let spread = match grids {
            [Some(p), Some(q)] => f64::max(spread(p), spread(q)),
            _ => range,
        };
        // Without these, nobody knows how far the values are apart, and so nothing is compared
        // with that. Less knowledge may never make the tolerance smaller.
        let pixel = x.pixels == Some(1) && y.pixels == Some(1);
        let compared = known || pixel || matches!(grids, [Some(_), Some(_)]);
        let middle = |content: &Content| {
            let ends = at(content.lowest.as_ref(), c).zip(at(content.highest.as_ref(), c));
            let cells = content.grid.as_ref().and_then(|grid| grid.get(c));
            let cells = cells.and_then(|cells| ends_of(cells.as_slice()));
            let ends = ends
                .or(cells)
                .map(|(low, high)| f64::max(low.abs(), high.abs()));
            at(content.mean.as_ref(), c).map(f64::abs).or(ends)
        };
        let level = [x, y].into_iter().filter_map(middle).fold(0.0, f64::max);
        // What a few pixels do is no difference between two sizes, and it clears nothing either.
        let wide = a.size != b.size && f64::max(range, spread) > PEAK * level;
        let at_most = |off: f64, allowed: f64| if wide { allowed.max(off) } else { allowed };
        let limit = PEAK * level;
        let level = tolerance.level * level;
        let tiny = f64::MIN_POSITIVE;
        let below = |content: &Content| {
            let cells = content.grid.as_ref().and_then(|grid| grid.get(c));
            let cells = cells.map(|cells| {
                let below = cells.iter().flatten().filter(|cell| **cell < 0.0);
                below.count() as f64 / cells.len() as f64
            });
            let lowest = at(content.lowest.as_ref(), c).is_some_and(|v| v < 0.0);
            let counted = share(&content.negative, content.pixels, c).or(cells);
            counted.unwrap_or(if lowest { 1.0 } else { 0.0 }) > SIGNED
        };
        let signed = below(x) || below(y);
        if let (Some(p), Some(q), true) = (p, q, compared) {
            // A few very bright pixels can make the spread so large that it hides everything else.
            let least = if signed { 0.0 } else { large_change(p, q) };
            let allowed = tolerance.mean * spread + level + tiny;
            let allowed = allowed.min((p - q).abs() / least);
            let off = (p - q).abs();
            add(
                "mean",
                Some(c),
                Some(p),
                Some(q),
                off,
                at_most(off, allowed),
            );
        }
        for (what, p, q) in [
            ("lowest", &x.lowest, &y.lowest),
            ("highest", &x.highest, &y.highest),
        ] {
            // One of them alone says nothing, as nobody knows how far the values are apart.
            let both = (at(p.as_ref(), c), at(q.as_ref(), c));
            if let (Some(p), Some(q), true) = (both.0, both.1, known) {
                let allowed = tolerance.extreme * range + level + tiny;
                let off = (p - q).abs();
                add(what, Some(c), Some(p), Some(q), off, at_most(off, allowed));
            }
        }
        if let [Some(p), Some(q)] = grids {
            let known = (0..CELLS * CELLS).filter_map(|i| Some((i, p[i]?, q[i]?)));
            let off = |(i, _, _): &(usize, f64, f64)| {
                f64::min(moved(p, q, *i, shift), moved(q, p, *i, shift))
            };
            let known: Vec<_> = known.map(|cell| (cell, off(&cell))).collect();
            if !known.is_empty() {
                // The outermost cells are compared with the spread of all, and the others only
                // with their own.
                let most = [most_of(p, x.pixels), most_of(q, y.pixels)]
                    .map(|ends| ends.unwrap_or_default());
                let body = f64::max(most[0].1 - most[0].0, most[1].1 - most[1].0);
                // Without a sun, the spread of all is about as large.
                let body = spread.min(body * 1.25);
                let outside = |v: f64, (low, high): (f64, f64)| v < low || v > high;
                let outer = |p: f64, q: f64| outside(p, most[0]) || outside(q, most[1]);
                // The sun makes the mean of all larger, too.
                let far = |(low, high): (f64, f64)| f64::max(low.abs(), high.abs());
                let dim = level.min(tolerance.level * f64::max(far(most[0]), far(most[1])));
                let allowed = |part: f64, spread: f64, level: f64| part * spread + level + tiny;
                let grid = |spread: f64, level: f64, all: bool| {
                    let cells = known.iter().filter(|((_, p, q), _)| all || !outer(*p, *q));
                    let offs: Vec<f64> = cells.map(|(_, off)| *off).collect();
                    let off = offs.iter().sum::<f64>() / offs.len().max(1) as f64;
                    (off, allowed(tolerance.grid, spread, level))
                };
                let (mut all, inner) = (grid(spread, level, true), grid(body, dim, false));
                all.1 = at_most(all.0, all.1);
                let more = inner.0 / inner.1 > all.0 / all.1;
                let (off, allow) = if more { inner } else { all };
                add("grid", Some(c), None, Some(off), off, allow);
                let mut worst = (known[0], 0.0, tiny);
                // What is left of a difference if both are cut to where the others end.
                let cut = |v: f64, (low, high): (f64, f64)| v.max(low).min(high);
                let cut = |p: f64, q: f64| (cut(p, most[0]) - cut(q, most[1])).abs();
                for cell in &known {
                    let ((i, p, q), off) = *cell;
                    let allow = if outer(p, q) || body > limit {
                        let allow = at_most(off, allowed(tolerance.cell, spread, level));
                        // Nobody knows whether that is the edge of the sun, so it is no difference,
                        // but it clears nothing either.
                        if cut(p, q).min(off) > allowed(tolerance.cell, body, dim) {
                            allow.min(off)
                        } else {
                            allow
                        }
                    } else {
                        allowed(tolerance.cell, body, dim)
                    };
                    cells[i] |= off > allow;
                    if off / allow > worst.1 {
                        worst = (*cell, off / allow, allow);
                    }
                }
                let (((_, p, q), off), _, allow) = worst;
                let changed = known.iter().filter(|((_, p, q), off)| {
                    !signed && *off > 0.0 && large_change(*p, *q) >= 1.0
                });
                let allow = if changed.count() * 4 > known.len() && off > 0.0 {
                    allow.min(off)
                } else {
                    allow
                };
                add("cell", Some(c), Some(p), Some(q), off, allow);
            }
        }
        let steps = (at(x.neighbours.as_ref(), c), at(y.neighbours.as_ref(), c));
        if let (Some(p), Some(q), true) = (steps.0, steps.1, compared) {
            // With fewer pixels, a slope has larger steps, and noise has not.
            let more = match (a.length(), b.length()) {
                (Some(a), Some(b)) => a / b,
                _ => 1.0,
            };
            let expected = [p.min(p * more), p.max(p * more)];
            let off = f64::max(expected[0] - q, q - expected[1]);
            let allowed = tolerance.neighbours * p.max(q) + tolerance.level * spread + level + tiny;
            let allowed = at_most(off, allowed);
            add("neighbours", Some(c), Some(p), Some(q), off, allowed);
        }
        if let (Some(p), Some(q)) = (
            share(&x.negative, x.pixels, c),
            share(&y.negative, y.pixels, c),
        ) {
            add(
                "negative",
                Some(c),
                Some(p),
                Some(q),
                (p - q).abs(),
                tolerance.share,
            );
        }
    }
    let mut one_colour = false;
    if let (Some(p), Some(q)) = (&x.common, &y.common) {
        let off = (p.share - q.share).abs();
        add(
            "most frequent",
            None,
            Some(p.share),
            Some(q.share),
            off,
            tolerance.share,
        );
        one_colour = one(y) && !one(x);
        if one(x) && one(y) {
            for (c, (p, q)) in p.value.iter().zip(&q.value).enumerate() {
                let (off, allowed) = match (p, q) {
                    (Some(p), Some(q)) => ((p - q).abs(), tolerance.level * p.abs().max(q.abs())),
                    (None, None) => (0.0, 1.0),
                    _ => (f64::INFINITY, 1.0),
                };
                add("only value", Some(c), *p, *q, off, allowed);
            }
        }
    }
    let enough = enough(x, y);
    diff.figures.sort_by(|a, b| {
        let ratio = |figure: &Figure| figure.ratio.unwrap_or(f64::INFINITY);
        ratio(b).total_cmp(&ratio(a))
    });
    let bad = || (0..CELLS * CELLS).filter(|i| cells[*i]);
    if let (Some(columns), Some(rows)) = (
        ends(bad().map(|i| (i % CELLS) as f64)),
        ends(bad().map(|i| (i / CELLS) as f64)),
    ) {
        let ends = |(from, to): (f64, f64)| [from as usize, to as usize + 1];
        diff.area = Some(Area {
            columns: ends(columns),
            rows: ends(rows),
            cells: bad().count(),
        });
    }
    (diff.not_finite, diff.one_colour) = (not_finite, one_colour);
    if diff.ratio > 1.0 {
        State::Differs(diff)
    } else if enough {
        State::Unseen(diff)
    } else if diff.figures.is_empty() && diff.equal_bytes.is_none() {
        State::Unknown
    } else {
        State::Few(diff)
    }
}

/// How much a value that is never negative has changed: 1 if one is at least twice the other.
fn large_change(p: f64, q: f64) -> f64 {
    let most = f64::max(p.abs(), q.abs());
    if most > 0.0 {
        f64::min(1.0, 2.0 * (p - q).abs() / most)
    } else {
        0.0
    }
}

/// Whether all pixels are the same.
fn one(content: &Content) -> bool {
    let common = content.common.as_ref();
    common.is_some_and(|common| common.share >= 1.0)
}

/// Whether so much is known on both sides that a difference would show. Otherwise a fault that is
/// only visible in a figure that is missing would be blamed on the next pass.
fn enough(x: &Content, y: &Content) -> bool {
    if one(x) && one(y) {
        return true;
    }
    let names = |content: &Content| {
        let lists = content.lists().into_iter();
        let given = lists.filter_map(|(name, len)| len.map(|_| name));
        given.collect::<Vec<_>>()
    };
    let (p, q) = (names(x), names(y));
    p == q
        && ["nan", "infinite", "grid"]
            .iter()
            .all(|name| p.contains(name))
}
