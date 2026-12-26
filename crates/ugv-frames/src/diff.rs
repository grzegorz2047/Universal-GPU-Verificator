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
    /// All figures are within the tolerance.
    Unseen(Diff),
    /// Only the hashes are known, and they are not equal.
    Bytes,
    Differs(Diff),
    Unknown,
}

impl State {
    /// The difference in tolerances, if it is known.
    pub fn ratio(&self) -> Option<f64> {
        match self {
            Self::Equal => Some(0.0),
            Self::Unseen(diff) | Self::Differs(diff) => Some(diff.ratio),
            Self::Bytes | Self::Unknown => None,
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
            Self::Bytes => true,
            Self::Unseen(diff) | Self::Differs(diff) => diff.equal_bytes == Some(false),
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
            Self::Bytes => (2, 0.0),
            Self::Unknown => (3, 0.0),
            Self::Differs(diff) => (4, diff.ratio),
        }
    }

    pub fn worse(self, other: Self) -> Self {
        let (a, b) = (self.rank(), other.rank());
        if b.0 > a.0 || b.0 == a.0 && b.1 > a.1 {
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

/// How far cell `i` of one grid is from what the other one can have there after its content has
/// moved by a part of a cell.
fn moved(from: &[Option<f64>], to: &[Option<f64>], i: usize, shift: f64) -> f64 {
    let (Some(old), Some(new)) = (from[i], to[i]) else {
        return 0.0;
    };
    let near = |i: usize| i.saturating_sub(1)..(i + 2).min(CELLS);
    let around = near(i / CELLS).flat_map(|y| near(i % CELLS).map(move |x| y * CELLS + x));
    let (low, high) = ends(around.filter_map(|i| from[i])).unwrap_or((old, old));
    let (low, high) = (old - (old - low) * shift, old + (high - old) * shift);
    f64::max(0.0, f64::max(low - new, new - high))
}

pub(crate) fn compare(a: Located<'_>, b: Located<'_>, tolerance: &Tolerance) -> State {
    let (Some(x), Some(y)) = (a.content, b.content) else {
        return State::Unknown;
    };
    let mut diff = Diff::default();
    if let (Some(x), Some(y)) = (&x.hash, &y.hash)
        && a.size == b.size
        && a.format == b.format
    {
        if x == y {
            return State::Equal;
        }
        diff.equal_bytes = Some(false);
    }
    // Nothing is added if a figure is missing on one side. An infinite ratio means "never".
    let mut add = |what, channel, a: Option<f64>, b: Option<f64>, off: f64, allowed: f64| {
        let ratio = if off <= 0.0 { 0.0 } else { off / allowed };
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
    let mut cells = [false; CELLS * CELLS];
    for c in 0..4 {
        let (p, q) = (at(x.mean.as_ref(), c), at(y.mean.as_ref(), c));
        let means = [p, q].into_iter().flatten();
        let level = tolerance.level * means.fold(0.0, |most, v| f64::max(most, v.abs()));
        let range = |content: &Content| {
            let ends = (
                at(content.lowest.as_ref(), c),
                at(content.highest.as_ref(), c),
            );
            Some(ends.1? - ends.0?)
        };
        let range = f64::max(range(x).unwrap_or(0.0), range(y).unwrap_or(0.0));
        let grids = [x, y].map(|content| content.grid.as_ref().and_then(|grid| grid.get(c)));
        let spread = |grid: &Vec<Option<f64>>| {
            ends(grid.iter().flatten().copied()).map_or(0.0, |(low, high)| high - low)
        };
        let spread = match grids {
            [Some(p), Some(q)] => f64::max(spread(p), spread(q)),
            _ => range,
        };
        let tiny = f64::MIN_POSITIVE;
        if let (Some(p), Some(q)) = (p, q) {
            let allowed = tolerance.mean * spread + level + tiny;
            add("mean", Some(c), Some(p), Some(q), (p - q).abs(), allowed);
        }
        for (what, p, q) in [
            ("lowest", &x.lowest, &y.lowest),
            ("highest", &x.highest, &y.highest),
        ] {
            if let (Some(p), Some(q)) = (at(p.as_ref(), c), at(q.as_ref(), c)) {
                let allowed = tolerance.extreme * range + level + tiny;
                add(what, Some(c), Some(p), Some(q), (p - q).abs(), allowed);
            }
        }
        if let [Some(p), Some(q)] = grids {
            let known = (0..CELLS * CELLS).filter_map(|i| Some((i, p[i]?, q[i]?)));
            let off = |(i, _, _): &(usize, f64, f64)| {
                f64::min(
                    moved(p, q, *i, tolerance.shift),
                    moved(q, p, *i, tolerance.shift),
                )
            };
            let known: Vec<_> = known.map(|cell| (cell, off(&cell))).collect();
            if !known.is_empty() {
                let sum: f64 = known.iter().map(|(_, off)| off).sum();
                let allowed = tolerance.grid * spread + level + tiny;
                let off = sum / known.len() as f64;
                add("grid", Some(c), None, Some(off), off, allowed);
                let allowed = tolerance.cell * spread + level + tiny;
                let mut most = known[0];
                for cell in &known {
                    cells[cell.0.0] |= cell.1 > allowed;
                    if cell.1 > most.1 {
                        most = *cell;
                    }
                }
                let ((_, p, q), off) = most;
                add("cell", Some(c), Some(p), Some(q), off, allowed);
            }
        }
        if let (Some(p), Some(q)) = (at(x.neighbours.as_ref(), c), at(y.neighbours.as_ref(), c)) {
            // With fewer pixels, a slope has larger steps, and noise has not.
            let more = match (a.length(), b.length()) {
                (Some(a), Some(b)) => a / b,
                _ => 1.0,
            };
            let expected = [p.min(p * more), p.max(p * more)];
            let off = f64::max(expected[0] - q, q - expected[1]);
            let allowed = tolerance.neighbours * p.max(q) + tolerance.level * spread + level + tiny;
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
    let one = |content: &Content| {
        content
            .common
            .as_ref()
            .is_some_and(|common| common.share >= 1.0)
    };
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
    }
    let measured = !diff.figures.is_empty();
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
    match (measured, diff.equal_bytes) {
        (false, None) => State::Unknown,
        (false, _) => State::Bytes,
        _ if diff.ratio > 1.0 => State::Differs(diff),
        _ => State::Unseen(diff),
    }
}
