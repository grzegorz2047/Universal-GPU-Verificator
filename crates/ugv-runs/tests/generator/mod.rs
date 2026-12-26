//! Logs of random programs. A program is a set of curves over the progress. Each of its runs
//! has its own scatter, speed, pauses, gaps and length. In the runs of B, one figure can leave
//! its curve at a known point.

use Curve::*;
use Scatter::*;
use ugv_trace::Rng;

/// So many points of a curve are between no progress and the usual end of a run, which is 1.
const POINTS: usize = 400;

/// A figure of the program, as a function of the progress.
#[derive(Clone, Copy, Debug)]
enum Curve {
    Falls,
    Rises,
    SawTooth,
    Jumps,
    Constant,
    Square,
}

/// How runs of the same program differ in a figure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scatter {
    /// Not at all; there is only the noise from sample to sample.
    NoiseOnly,
    /// The whole run is higher or lower.
    Offset,
    /// The whole run is larger or smaller by a factor.
    Factor,
    /// The runs move apart evenly.
    Drift,
    /// Many small independent differences add up.
    Walk,
    /// The same saw-tooth in all runs, but each begins it at another point.
    Phase,
    /// The run moves up and down around the curve. It forgets where it was about so many times
    /// between the progress 0 and 1.
    Wander(u32),
}

/// The first five are for sums, too. The others would make a sum fall.
const SCATTERS: [Scatter; 10] = [
    NoiseOnly,
    Offset,
    Factor,
    Drift,
    Walk,
    Phase,
    Wander(3),
    Wander(10),
    Wander(30),
    Wander(100),
];

/// The sizes in here are in parts of `scale`.
#[derive(Clone, Debug)]
pub struct Figure {
    pub name: &'static str,
    pub scatter: Scatter,
    kind: &'static str,
    curve: Curve,
    /// Where the curve jumps, or stops rising.
    place: f64,
    teeth: f64,
    scale: f64,
    /// Values are whole multiples of this, which is not in parts of `scale`.
    quantum: f64,
    /// Only one of so many samples has this figure.
    every: u64,
    /// The standard deviation between runs, where it is largest.
    between: f64,
    /// The standard deviation from sample to sample.
    noise: f64,
}

/// How a figure of B leaves its curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// At once, and until the end.
    Jump,
    /// Slowly. The difference has its full size at the progress 1.
    Growth,
    /// At once, and back again after a third of the usual length.
    Passing,
}

/// One figure of B leaves its curve.
#[derive(Clone, Copy, Debug)]
pub struct Truth {
    pub figure: usize,
    /// The progress, as in the file.
    pub from: f64,
    pub to: f64,
    /// The full difference in per cent of the curve at the progress 1.
    pub percent: f64,
    /// 1, or -1 if B is lower.
    pub sign: f64,
    shape: Shape,
    size: f64,
}

/// What all runs of a program have in common.
#[derive(Clone, Debug)]
pub struct Program {
    pub figures: Vec<Figure>,
    pub truth: Option<Truth>,
    /// The speed of A and of B.
    pub speeds: [f64; 2],
    pub pauses: bool,
    /// The logs have no gaps, the values no noise, and all runs get equally far. Then nothing
    /// hides the scatter between runs.
    pub clean: bool,
    /// About how many samples a run at speed 1 has.
    pub samples: f64,
    /// Seconds between two samples.
    interval: f64,
    /// How much `loaded` is at the progress 1.
    length: f64,
    seed: u64,
}

/// A number from `low` to `high`.
fn within(rng: &mut Rng, low: f64, high: f64) -> f64 {
    low + (high - low) * (rng.below(1 << 32) as f64 / (1u64 << 32) as f64)
}

/// Nearly a normal distribution with the standard deviation 1.
fn normal(rng: &mut Rng) -> f64 {
    (0..12).map(|_| within(rng, 0.0, 1.0)).sum::<f64>() - 6.0
}

impl Figure {
    fn curve(&self, u: f64) -> f64 {
        match self.curve {
            Falls => 1.0 - 0.7 * u,
            Rises => 0.2 + 0.7 * (u / self.place).min(1.0),
            SawTooth => 0.4 + 0.4 * (u * self.teeth).fract(),
            Jumps if u < self.place => 0.4,
            Jumps => 0.8,
            Constant => 0.5,
            Square => 0.3 * u + 0.6 * u * u,
        }
    }

    /// The standard deviation between runs.
    fn deviation(&self, u: f64) -> f64 {
        self.between
            * match self.scatter {
                NoiseOnly => 0.0,
                Offset | Phase | Wander(_) => 1.0,
                Factor => self.curve(u),
                Drift => u,
                Walk => u.sqrt(),
            }
    }

    /// How far apart single values of different runs are from `from` on: the standard deviation
    /// of the scatter, the noise and the rounding together, where it is largest.
    fn spread(&self, from: f64) -> f64 {
        let points = (0..=POINTS).map(|i| i as f64 / POINTS as f64);
        let between = points.filter(|u| *u >= from).map(|u| self.deviation(u));
        let between = between.fold(0.0, f64::max);
        let quantum = self.quantum / self.scale;
        (between * between + self.noise * self.noise + quantum * quantum / 12.0).sqrt()
    }

    fn is_sum(&self) -> bool {
        self.kind != "level"
    }

    /// The figure in one run, at all points of the progress. `truth` counts from 0 to 1 here.
    fn points(&self, rng: &mut Rng, truth: Option<&Truth>) -> Vec<f64> {
        let (z, phase) = (normal(rng), within(rng, 0.0, 1.0));
        let (mut walk, mut wander, mut largest) = (0.0, z, 0.0f64);
        let point = |i: usize| {
            let u = i as f64 / POINTS as f64;
            let mut value = self.curve(u)
                + match self.scatter {
                    Walk => self.between * walk,
                    Wander(_) => self.between * wander,
                    Phase => {
                        let tooth = (u * self.teeth + phase).fract() - 0.5;
                        self.between * 12f64.sqrt() * tooth
                    }
                    _ => self.deviation(u) * z,
                };
            walk += normal(rng) / (POINTS as f64).sqrt();
            if let Wander(times) = self.scatter {
                let keeps = 1.0 - f64::from(times) / POINTS as f64;
                wander = keeps * wander + (1.0 - keeps * keeps).sqrt() * normal(rng);
            }
            if let Some(truth) = truth.filter(|t| (t.from..t.to).contains(&u)) {
                let grown = match truth.shape {
                    Shape::Growth => (u - truth.from) / (1.0 - truth.from),
                    _ => 1.0,
                };
                value += truth.sign * truth.size * grown;
            }
            if self.is_sum() {
                // It never falls, begins above 0, and its noise belongs to the progress.
                value += 6.0 * (self.between + self.noise) + self.noise * normal(rng);
                largest = largest.max(value);
                value = largest;
            }
            value * self.scale
        };
        (0..=POINTS * 5 / 4).map(point).collect()
    }
}

impl Program {
    /// All programs have the same figures, but everything about them is drawn.
    pub fn new(seed: u64) -> Self {
        let rng = &mut Rng::new(seed);
        let clean = rng.percent(50);
        let figures = [
            ("free", "level", Falls, 4000.0, 0.0, 1),
            ("used", "level", Rises, 6000.0, 0.0, 1),
            ("cache", "level", SawTooth, 900.0, 0.0, 1),
            ("entries", "level", Jumps, 50_000.0, 0.0, 2),
            ("queue length", "level", Constant, 200.0, 1.0, 1),
            ("handles", "level", Rises, 60.0, 1.0, 1),
            ("written", "total", Square, 3000.0, 0.0, 1),
            ("evicted", "amount", Square, 2000.0, 0.0, 3),
            ("requests", "amount", Square, 9000.0, 1.0, 1),
        ];
        let figures = figures.map(|(name, kind, curve, scale, quantum, every)| Figure {
            name,
            scatter: SCATTERS[rng.below(if kind == "level" { 10 } else { 5 }) as usize],
            kind,
            curve,
            place: within(rng, 0.3, 0.9),
            teeth: within(rng, 3.0, 12.0),
            scale: scale * within(rng, 0.7, 1.4),
            quantum,
            every,
            between: within(rng, 0.003, 0.02),
            noise: if clean {
                0.0
            } else {
                within(rng, 0.002, 0.015)
            },
        });
        Self {
            figures: figures.to_vec(),
            truth: None,
            speeds: [1.0, [1.0, within(rng, 0.5, 2.0)][rng.below(2) as usize]],
            pauses: true,
            clean,
            samples: within(rng, 200.0, 600.0),
            interval: within(rng, 0.2, 1.0),
            length: within(rng, 5e3, 5e4),
            seed,
        }
    }

    /// Lets one figure of B differ by `times` the spread of its values.
    pub fn differ(&mut self, times: f64, shape: Shape) {
        let rng = &mut Rng::new(self.seed ^ 0xb00);
        let passing = shape == Shape::Passing;
        // A sum cannot come back.
        let figures = if passing { 6 } else { self.figures.len() };
        let figure = rng.below(figures as u64) as usize;
        let from = within(rng, 0.1, if passing { 0.4 } else { 0.65 });
        let to = if passing { from + 1.0 / 3.0 } else { 9.0 };
        let it = &self.figures[figure];
        // If nothing scatters in a clean log, the smallest noise of the other logs counts.
        let size = times * it.spread(from).max(0.002);
        // A sum cannot become smaller, and no level less than nothing.
        let up = it.is_sum() || size > 0.2 || rng.percent(50);
        self.truth = Some(Truth {
            figure,
            from: from * self.length,
            to: to * self.length,
            percent: 100.0 * size / it.curve(1.0),
            sign: if up { 1.0 } else { -1.0 },
            shape,
            size,
        });
    }

    /// The text of one run of A (0) or B (1).
    pub fn run(&self, side: usize, number: u64) -> String {
        let rng = &mut Rng::new((self.seed << 8) + number * 2 + side as u64);
        let truth = self.truth.filter(|_| side == 1).map(|t| Truth {
            from: t.from / self.length,
            to: t.to / self.length,
            ..t
        });
        let mut curves = Vec::new();
        let mut about = r#""loaded":{"kind":"total","unit":"MiB"}"#.to_owned();
        for (i, figure) in self.figures.iter().enumerate() {
            curves.push(figure.points(rng, truth.as_ref().filter(|t| t.figure == i)));
            about += &format!(r#","{}":{{"kind":"{}"}}"#, figure.name, figure.kind);
        }
        let mut lines = Vec::new();

        let end = if self.clean {
            1.0
        } else {
            within(rng, 0.85, 1.15)
        };
        // Where the program waits, or the log or a figure has a gap, and for how long.
        let mut places = |most: u64, shortest: f64, longest: f64| -> Vec<(f64, f64)> {
            let count = rng.below(most + 1);
            let place = |_| {
                let seconds = within(rng, shortest, longest) * self.interval;
                (within(rng, 0.0, end), seconds)
            };
            (0..count).map(place).collect()
        };
        let mut pauses = places(if self.pauses { 3 } else { 0 }, 10.0, 120.0);
        let most = if self.clean { 0 } else { 2 };
        let mut gaps = places(most, 5.0, 25.0);
        let mut nulls = places(most, 2.0, 25.0);
        // At a place, `until` becomes the time at which it is over.
        let arrive = |places: &mut Vec<(f64, f64)>, u: f64, t: f64, until: &mut f64| {
            if let Some(i) = places.iter().position(|(at, _)| *at <= u) {
                *until = t + places.swap_remove(i).1;
            }
        };
        let unknown = rng.below(self.figures.len() as u64) as usize;

        let speed = self.speeds[side] * (1.0 + 0.05 * normal(rng)) / self.samples / self.interval;
        let (mut t, mut u) = (within(rng, 0.0, 100.0), within(rng, 0.0, 0.01));
        let (mut goes_on, mut heard, mut known, mut now) = (0.0, 0.0, 0.0, 1.0);
        let mut written = vec![0.0; curves.len()];
        for n in 0.. {
            let waits = t < goes_on;
            if t >= heard {
                let mut values = format!(r#""loaded":{:.3}"#, u * self.length);
                for (i, (figure, curve)) in self.figures.iter().zip(&curves).enumerate() {
                    if n % figure.every != 0 {
                        continue;
                    }
                    let left = (u * POINTS as f64) as usize;
                    let part = u * POINTS as f64 - left as f64;
                    let mut value = curve[left] + (curve[left + 1] - curve[left]) * part;
                    if !figure.is_sum() {
                        value += figure.noise * figure.scale * normal(rng);
                    }
                    if waits && figure.name == "queue length" {
                        value = 0.0;
                    }
                    if figure.quantum > 0.0 {
                        value = (value / figure.quantum).round() * figure.quantum;
                    }
                    if figure.kind == "amount" {
                        value -= std::mem::replace(&mut written[i], value);
                    } else if t < known && i == unknown {
                        values += &format!(r#","{}":null"#, figure.name);
                        continue;
                    }
                    values += &format!(r#","{}":{value:.3}"#, figure.name);
                }
                lines.push((t, format!(r#"{{"t":{t:.3},"values":{{{values}}}}}"#)));
            }
            if u >= end {
                break;
            }
            let passed = self.interval * within(rng, 0.5, 1.5);
            t += passed;
            if !waits {
                if rng.percent(5) {
                    now = within(rng, 0.5, 1.5);
                }
                u = (u + speed * now * passed).min(end);
                arrive(&mut pauses, u, t, &mut goes_on);
            }
            arrive(&mut gaps, u, t, &mut heard);
            arrive(&mut nulls, u, t, &mut known);
        }

        // Some logs have lines that are late, and some are cut off in the last line.
        let late = if rng.percent(20) { 5 } else { 0 };
        for i in (1..lines.len()).step_by(2) {
            if lines[i].0 - lines[i - 1].0 < 0.9 && rng.percent(late) {
                lines.swap(i, i - 1);
            }
        }
        let mut text = format!(r#"{{"ugv_run":1,"axis":"loaded","figures":{{{about}}}}}"#);
        for (_, line) in lines {
            text += "\n";
            text += &line;
        }
        text += &format!("\n{{\"t\":{t:.3},\"end\":\"done\"}}\n");
        if rng.percent(10) {
            text.truncate(text.len() - 9);
        }
        text
    }
}
