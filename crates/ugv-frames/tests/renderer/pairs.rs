//! Pairs of runs, and who records them.

use super::Setup;
use super::pixels::hash;
use super::record::Recorder;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use ugv_frames::Format;

/// How the good and the bad run differ, apart from the fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Clean,
    OtherTime,
    OtherMachine,
    NoNames,
    Gaps,
    /// Other time, other machine, no names and gaps at once.
    LastFour,
    /// B has a copy and a clear that A does not have.
    MorePasses,
    /// Both write the same parts of textures in other words.
    OtherWords,
    /// One of twelve figures is missing in B.
    FewerFigures,
}

pub const KINDS: [Kind; 9] = [
    Kind::Clean,
    Kind::OtherTime,
    Kind::OtherMachine,
    Kind::NoNames,
    Kind::Gaps,
    Kind::LastFour,
    Kind::MorePasses,
    Kind::OtherWords,
    Kind::FewerFigures,
];

/// Kinds that differ only in what is recorded, so that the pictures are drawn only once.
pub const DRAWN: [&[Kind]; 4] = [
    &[
        Kind::Clean,
        Kind::NoNames,
        Kind::Gaps,
        Kind::MorePasses,
        Kind::OtherWords,
        Kind::FewerFigures,
    ],
    &[Kind::OtherTime],
    &[Kind::OtherMachine],
    &[Kind::LastFour],
];

/// What the files say about bytes that do not repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Told {
    /// All constants, and that nothing else changes the bytes.
    All,
    /// Neither the constants, nor such a promise.
    Nothing,
}

pub const TOLD: [Told; 2] = [Told::All, Told::Nothing];

/// Two correct runs of a kind, and who records them.
pub fn pair(kind: Kind, seed: u64) -> ([Setup; 2], [Recorder; 2]) {
    let mut setups = [Setup::new(seed), Setup::new(seed)];
    let mut recorders = [Recorder::default(), Recorder::default()];
    let is = |other: Kind| kind == other || kind == Kind::LastFour;
    if is(Kind::OtherTime) {
        let luck = (hash(seed, 1, 2) % 100) as f32 / 100.0;
        setups[1].time += 0.1 + 0.4 * luck;
        setups[1].noise = seed + 2;
        setups[1].shift = 0.5;
        setups[1].used = 0.75;
    }
    if is(Kind::OtherMachine) {
        setups[1].size = [106, 64];
        setups[1].hdr = Format::R11g11b10f;
        recorders[1].machine = "m2";
    }
    if is(Kind::NoNames) {
        recorders
            .iter_mut()
            .for_each(|recorder| recorder.names = false);
        recorders[1].order = seed + 1;
    }
    if is(Kind::Gaps) {
        recorders
            .iter_mut()
            .for_each(|recorder| recorder.gaps = seed + 1);
    }
    recorders[1].extra = kind == Kind::MorePasses;
    if kind == Kind::OtherWords {
        (recorders[0].spelling, recorders[1].spelling) = (2 * seed + 1, 2 * seed + 2);
    }
    if kind == Kind::FewerFigures {
        recorders[1].figures = seed + 1;
    }
    (setups, recorders)
}

pub fn pair_that_tells(kind: Kind, told: Told, seed: u64) -> ([Setup; 2], [Recorder; 2]) {
    let (setups, mut recorders) = pair(kind, seed);
    for recorder in &mut recorders {
        recorder.repeats = told == Told::All;
        recorder.constants = told == Told::All;
    }
    (setups, recorders)
}

/// Does all of it on several threads. The results have the order of the work.
pub fn each<T: Sync, R: Send>(work: &[T], what: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let (next, done) = (AtomicUsize::new(0), Mutex::new(BTreeMap::new()));
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = work.get(i) else {
                        break;
                    };
                    let result = what(item);
                    done.lock().unwrap().insert(i, result);
                }
            });
        }
    });
    done.into_inner().unwrap().into_values().collect()
}
