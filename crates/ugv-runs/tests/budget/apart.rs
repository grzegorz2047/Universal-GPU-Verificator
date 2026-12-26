//! Programs that were kept apart while the first method of the forecast was chosen. The method was
//! not better than "it ends where the earlier runs ended" for them. So it was revised once, with
//! these programs and the open ones: they are for development now. The set that decided after
//! that is another one. These have other seeds than the open ones, and kinds of parts that those
//! do not have.

use super::*;

/// These programs begin with this seed.
pub const FIRST: u64 = 7_000_000;

/// So many cells of the growth belong together and change places in each run.
const SCENE: usize = CELLS / 10;

/// The same scenes in another order, within each progress of 1.
fn in_another_order(rng: &mut Rng, _: f64, cells: &mut [f64]) {
    for unit in cells.chunks_mut(CELLS) {
        for scene in (1..CELLS / SCENE).rev() {
            let other = rng.below(scene as u64 + 1) as usize;
            for cell in 0..SCENE {
                unit.swap(scene * SCENE + cell, other * SCENE + cell);
            }
        }
    }
}

fn part(rng: &mut Rng, place: usize, planned: f64) -> (Part, f64) {
    let mut part = Part::new(NAMES[place]);
    part.between = within(rng, 0.0, 0.12);
    if rng.percent(50) {
        part.noise = planned * within(rng, 0.0002, 0.005);
    }
    part.every = [1, 2, 7][rng.below(3) as usize];
    let mut weight = within(rng, 0.2, 1.0);
    let kind = rng.below(if place == 0 { 5 } else { 8 });
    match kind {
        // It suddenly grows faster or more slowly.
        0 => {
            let (at, times) = (within(rng, 0.2, 0.85), within(rng, 1.8, 4.0));
            let times = if rng.percent(50) { times } else { 1.0 / times };
            part.growth = growth(1.0, |u| if u < at { 1.0 } else { times });
        }
        // It only grows in some scenes, and each run has them in another order.
        1 => {
            let busy: Vec<f64> = (0..10 * LAST)
                .map(|_| [0.0, 0.3, 1.0, 2.5][rng.below(4) as usize])
                .collect();
            part.growth = growth(1.0, |u| busy[(u * 10.0) as usize] + 0.02);
            part.own = Some((in_another_order, 0.0));
        }
        // Equal steps at equal distances, and nothing in between.
        2 => {
            let count = rng.between(4, 9);
            for i in 0..count * LAST as u64 {
                let at = (i as f64 + 0.5) / count as f64;
                part.steps.push(Step {
                    at,
                    size: 1.0 / count as f64,
                });
            }
        }
        // It grows with the square of the progress.
        3 => part.growth = growth(1.0, |u| 0.1 + 3.0 * u * u),
        // It is full after a while, and much later it goes on.
        4 => {
            let (full, on) = (within(rng, 0.2, 0.5), within(rng, 0.7, 0.9));
            part.growth = growth(1.0, |u| if u < full || u > on { 1.0 } else { 0.03 });
        }
        // A large piece is given back.
        5 => {
            let size = planned * within(rng, 0.03, 0.12);
            let at = within(rng, 0.05, 0.4);
            part.steps.push(Step { at, size });
            let at = at + within(rng, 0.1, 0.5);
            part.steps.push(Step { at, size: -size });
            part.steps_move = [0.0, 0.05][rng.below(2) as usize];
            weight = 0.0;
        }
        // It rises and falls, more each time.
        6 => {
            let (period, size) = (within(rng, 0.1, 0.4), planned * within(rng, 0.03, 0.12));
            let has = |u: f64| {
                let place = (u / period).fract();
                size * u.min(1.5) * (2.0 * place).min(2.0 - 2.0 * place)
            };
            let cells = (0..CELLS * LAST).map(|cell| {
                let at = |cell: usize| has(cell as f64 / CELLS as f64);
                at(cell + 1) - at(cell)
            });
            part.growth = cells.collect();
            weight = 0.0;
        }
        _ => weight = 0.0,
    }
    (part, weight)
}

pub fn program(seed: u64) -> Program {
    let rng = &mut Rng::new(seed);
    let whole = within(rng, 300.0, 50_000.0).round();
    let mut program = Program::frame(rng, whole, seed);
    program.gaps = 4;
    if rng.percent(30) {
        program.samples = within(rng, 50.0, 150.0);
    }
    let planned = program.planned();
    let count = rng.between(2, 8) as usize;
    let parts = (0..count).map(|place| {
        let (mut part, weight) = part(rng, place, planned);
        // These have their size already, and `fill` multiplies with the weight.
        if weight == 0.0 {
            let fixed = std::mem::replace(&mut part.growth, vec![0.0; CELLS * LAST]);
            let steps = std::mem::take(&mut part.steps);
            return (part, weight, Some((fixed, steps)));
        }
        (part, weight, None)
    });
    let parts: Vec<_> = parts.collect();
    let fixed: Vec<_> = parts.iter().map(|(_, _, fixed)| fixed.clone()).collect();
    program.fill(
        rng,
        parts
            .into_iter()
            .map(|(part, weight, _)| (part, weight))
            .collect(),
    );
    for (part, fixed) in program.parts.iter_mut().zip(fixed) {
        if let Some((growth, steps)) = fixed {
            part.growth = growth;
            part.steps.extend(steps);
            part.total = false;
        }
    }
    // What a part has falls if one in it falls.
    if program.parts.iter().any(|part| part.part_of.is_some()) {
        program.parts[0].total = false;
    }
    program
}
