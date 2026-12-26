//! The second set of programs that was kept apart. It decided after the method was fixed, but was
//! read again after two later changes. So other seeds of the same kinds decide now.
//!
//! What differs between the runs of a program is drawn first, as it decides which method has an
//! easy life: nearly nothing, the pace, the beginning, the places and the order of things, or
//! that the program was changed before the run that is asked about.

use super::*;

/// These programs begin with this seed.
pub const FIRST: u64 = 31_000_000;

/// How the runs of a program differ. Each is as likely as the others.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Differ {
    /// Hardly at all, as in a test that always does the same.
    Hardly,
    /// The whole run is faster or slower, as with other settings of the user.
    Pace,
    /// More or less is there at the beginning, as with other files.
    Beginning,
    /// The same things happen, but at other places.
    Places,
    /// The runs are alike, but the last one is of a changed program.
    Changed,
}

/// Nothing at first, then steady growth from a place that differs from run to run by `moves`.
fn begins_later(rng: &mut Rng, moves: f64, cells: &mut [f64]) {
    let shift = (moves * normal(rng) * CELLS as f64) as i64;
    let old = cells.to_vec();
    for (cell, value) in cells.iter_mut().enumerate() {
        let from = (cell as i64 - shift).clamp(0, old.len() as i64 - 1);
        *value = old[from as usize];
    }
}

fn part(rng: &mut Rng, place: usize, planned: f64, differ: Differ) -> (Part, f64) {
    let mut part = Part::new(NAMES[place]);
    let moves = if differ == Differ::Places {
        within(rng, 0.03, 0.2)
    } else {
        0.0
    };
    part.between = match differ {
        Differ::Pace => within(rng, 0.0, 0.15),
        _ => within(rng, 0.0, 0.02),
    };
    if rng.percent(60) {
        part.noise = planned * within(rng, 0.0001, 0.003);
    }
    part.every = [1, 1, 3][rng.below(3) as usize];
    let mut weight = within(rng, 0.2, 1.0);
    let phase = within(rng, 0.0, 1.0);
    // The first one always grows for as long as the program runs.
    match rng.below(if place == 0 { 4 } else { 9 }) {
        0 | 1 => part.growth = growth(1.0, |_| 1.0),
        // Faster and slower again and again, like day and night.
        2 => {
            let period = within(rng, 0.15, 0.6);
            let depth = within(rng, 0.3, 0.9);
            part.growth = growth(1.0, |u| {
                let at = (u / period + phase).fract();
                let wave = (4.0 * at - 2.0).abs() - 1.0;
                1.0 + depth * wave
            });
        }
        // Collected from time to time, but a little more stays each time.
        3 => {
            part.growth = growth(1.0, |_| 1.0);
            part.swing = Some(Swing {
                size: planned * within(rng, 0.02, 0.08),
                period: within(rng, 0.04, 0.25),
                rise: within(rng, 0.9, 0.98),
                phase,
                own_phase: differ == Differ::Places || rng.percent(30),
            });
        }
        // A table that doubles whenever it is full.
        4 => {
            let first = within(rng, 0.03, 0.06);
            let mut at = first;
            while at < LAST as f64 {
                // All that comes before the progress 1 is about 1.
                part.steps.push(Step { at, size: at });
                at *= 2.0;
            }
            part.steps_move = moves / 2.0;
            weight *= 0.5;
        }
        // It fills quickly at first and is nearly full after that.
        5 => {
            let bend = within(rng, 3.0, 10.0);
            part.growth = growth(1.0, |u| {
                let slower = 1.0 + bend * u;
                1.0 / (slower * slower)
            });
            weight *= 0.7;
        }
        // Something is only used from some place on.
        6 => {
            let at = within(rng, 0.2, 0.7);
            part.growth = growth(1.0, |u| if u < at { 0.0 } else { 1.0 });
            part.own = Some((begins_later, moves));
            weight *= 0.7;
        }
        // Each scene has what it needs, more or less than the one before.
        7 => {
            let (mut at, mut has) = (within(rng, 0.05, 0.3), 0.0);
            while at < LAST as f64 {
                let next = planned * within(rng, 0.0, 0.1);
                part.steps.push(Step {
                    at,
                    size: next - has,
                });
                has = next;
                at += within(rng, 0.1, 0.4);
            }
            // Steps that change places would add up to something else, so only a little.
            part.steps_move = moves / 4.0;
            weight = 0.0;
        }
        _ => weight = 0.0,
    }
    (part, weight)
}

pub fn case(seed: u64, reacts: bool) -> Case {
    let rng = &mut Rng::new(seed);
    let differ = [
        Differ::Hardly,
        Differ::Pace,
        Differ::Beginning,
        Differ::Places,
        Differ::Changed,
    ][rng.below(5) as usize];
    let whole = within(rng, 500.0, 30_000.0).round();
    let mut program = Program::frame(rng, whole, seed);
    program.between = match differ {
        Differ::Pace => within(rng, 0.04, 0.2),
        _ => within(rng, 0.0, 0.02),
    };
    program.between_once = match differ {
        Differ::Beginning => within(rng, 0.05, 0.25),
        _ => within(rng, 0.0, 0.01),
    };
    program.wander.0 = match differ {
        Differ::Places => within(rng, 0.2, 0.5),
        _ => within(rng, 0.0, 0.2),
    };
    if rng.percent(20) {
        program.samples = within(rng, 60.0, 150.0);
    }
    let planned = program.planned();
    let count = rng.between(2, 6) as usize;
    let mut parts: Vec<(Part, f64)> = (0..count)
        .map(|place| part(rng, place, planned, differ))
        .collect();
    // Scenes have their size already, and `fill` multiplies by the weight.
    let mut scenes = Vec::new();
    for (part, weight) in &mut parts {
        let fixed = *weight == 0.0;
        scenes.push(if fixed {
            std::mem::take(&mut part.steps)
        } else {
            Vec::new()
        });
    }
    program.fill(rng, parts);
    for (part, scenes) in program.parts.iter_mut().zip(scenes) {
        part.total &= scenes.is_empty();
        part.steps.extend(scenes);
    }
    if program.parts.iter().any(|part| part.part_of.is_some()) {
        program.parts[0].total = false;
    }
    if reacts {
        program.react();
    }
    let mut case = Case::new(program);
    if differ == Differ::Changed {
        // One part of the last run needs more or less than before.
        let part = &mut case.program.parts[0];
        if rng.percent(50) {
            part.times(within(rng, 0.6, 1.6));
        } else {
            part.once *= within(rng, 0.5, 1.8);
        }
        case.now = case.program.run(0, &[]);
    }
    case
}
