//! Programs that take most of their budget at the beginning, for their first scene, and then grow
//! slowly for the rest of the run. Nothing is saved there.

use super::*;

/// These programs begin with this seed. They are for development.
pub const FIRST: u64 = 53_000_000;

/// How much of what can be used is taken at the beginning, at least and at most.
const MOST: (f64, f64) = (0.65, 0.92);

/// The first scene is complete after at most so much of the planned run.
pub const LATEST: f64 = 0.15;

pub fn program(seed: u64) -> Program {
    // The parts, their noise and what differs between the runs are those of the open programs.
    let mut program = Program::open(seed);
    let rng = &mut Rng::new(seed ^ 0xea51);
    let planned = program.planned();
    let first = planned * within(rng, MOST.0, MOST.1);
    let over = within(rng, 0.02, LATEST);
    // What an open program takes a little after its beginning belongs to the beginning.
    let begins = |part: &Part| {
        let soon = part.steps.iter().filter(|step| step.at < 0.05);
        part.once + soon.map(|step| step.size).sum::<f64>()
    };
    let grows = |part: &Part| {
        let steps = part.steps.iter().filter(|s| (0.05..1.0).contains(&s.at));
        part.growth[..CELLS].iter().sum::<f64>() + steps.map(|step| step.size).sum::<f64>()
    };
    let all_begin: f64 = program.parts.iter().map(begins).sum();
    let all_grow: f64 = program.parts.iter().map(grows).sum();
    for part in &mut program.parts {
        let own = first * begins(part) / all_begin;
        part.times((planned - first) / all_grow);
        if let Some(swing) = &mut part.swing {
            swing.size *= (planned - first) / planned;
        }
        part.once = own * within(rng, 0.02, 0.3);
        part.steps.retain(|step| step.at >= 0.05);
        // The scene is loaded piece by piece.
        let pieces = rng.between(2, 12);
        for _ in 0..pieces {
            part.steps.push(Step {
                at: within(rng, 0.0, over),
                size: (own - part.once) / pieces as f64,
            });
        }
    }
    program.settled = LATEST;
    program
}

pub fn case(seed: u64, reacts: bool) -> Case {
    super::case(program(seed), reacts)
}
