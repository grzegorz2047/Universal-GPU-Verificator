//! How often the right pass is named, for faults that were planted in a small renderer.

mod renderer;

use renderer::pixels::hash;
use renderer::record::Recorder;
use renderer::{Fault, PASSES, Run, Setup, render, render_like};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use ugv_frames::{Format, FrameReport, Frames, Options, Report, compare};

/// How the good and the bad run differ, apart from the fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Clean,
    OtherTime,
    OtherMachine,
    NoNames,
    Gaps,
    LastFour,
}

const KINDS: [Kind; 6] = [
    Kind::Clean,
    Kind::OtherTime,
    Kind::OtherMachine,
    Kind::NoNames,
    Kind::Gaps,
    Kind::LastFour,
];

/// Two correct runs of a kind, and who records them.
fn pair(kind: Kind, seed: u64) -> ([Setup; 2], [Recorder; 2]) {
    let mut setups = [Setup::new(seed), Setup::new(seed)];
    let mut recorders = [Recorder::default(), Recorder::default()];
    let is = |other: Kind| kind == other || kind == Kind::LastFour;
    if is(Kind::OtherTime) {
        let luck = (hash(seed, 1, 2) % 100) as f32 / 100.0;
        setups[1].time += 0.1 + 0.4 * luck;
        setups[1].noise = seed + 2;
        setups[1].shift = 0.5;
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
    (setups, recorders)
}

fn report(runs: [&Run; 2], recorders: &[Recorder; 2]) -> Report {
    let [a, b] = [0, 1].map(|i| {
        let text = recorders[i].write(runs[i]);
        Frames::read(["a", "b"][i], text.as_bytes()).unwrap()
    });
    compare(&a, &b, &Options::default()).unwrap().report
}

/// Does all of it on several threads. The results have the order of the work.
fn each<T: Sync, R: Send>(work: &[T], what: impl Fn(&T) -> R + Sync) -> Vec<R> {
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

/// What a report says about a pass, from 0.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome {
    named: bool,
    five: bool,
    /// How long the range is that has it.
    range: Option<usize>,
    wrong: usize,
    nothing: bool,
}

fn numbers(frame: &FrameReport) -> impl Iterator<Item = Vec<usize>> {
    frame.begins.iter().map(ugv_frames::Finding::in_a)
}

fn outcome(report: &Report, pass: usize) -> Outcome {
    let mut outcome = Outcome {
        nothing: true,
        ..Outcome::default()
    };
    let number = pass + 1;
    for frame in &report.frames {
        for named in numbers(frame) {
            outcome.named |= named.contains(&number);
            outcome.wrong += usize::from(!named.contains(&number));
        }
        let mut five = frame.begins.iter().chain(&frame.worse).take(5);
        outcome.five |= five.any(|finding| finding.in_a().contains(&number));
        for range in &frame.ranges {
            let all = range.between.iter().chain(&range.earlier);
            if all.clone().any(|passes| passes.a.contains(&number)) {
                let length = all.map(|passes| passes.a.len().max(passes.b.len())).sum();
                outcome.range = Some(outcome.range.map_or(length, |other| other.min(length)));
            }
        }
        outcome.nothing &=
            frame.begins.is_empty() && frame.worse.is_empty() && frame.ranges.is_empty();
    }
    outcome
}

/// Plants one fault at a time in a scene. Faults that change nothing are only counted.
fn plant(kind: Kind, seed: u64, faults: &[Fault]) -> (Vec<(usize, Fault, Outcome)>, usize) {
    let (setups, recorders) = pair(kind, seed);
    let runs = setups.each_ref().map(render);
    let (mut outcomes, mut same) = (Vec::new(), 0);
    for pass in 0..PASSES.len() {
        for fault in faults
            .iter()
            .filter(|fault| setups[1].allows(pass, **fault, &runs[1]))
        {
            let bad = Setup {
                faults: vec![(pass, *fault)],
                ..setups[1].clone()
            };
            let bad = render_like(&bad, &runs[1]);
            let bytes = |run: &Run| {
                let passes = run
                    .passes
                    .iter()
                    .filter(|p| p.number == pass && p.frame > 0);
                passes
                    .flat_map(|p| p.writes.iter().map(|w| w.bytes))
                    .collect::<Vec<_>>()
            };
            if bytes(&bad) == bytes(&runs[1]) {
                same += 1;
                continue;
            }
            let report = report([&runs[0], &bad], &recorders);
            outcomes.push((pass, *fault, outcome(&report, pass)));
        }
    }
    (outcomes, same)
}

fn percent(part: usize, all: usize) -> String {
    format!("{:.1} %", part as f64 * 100.0 / all.max(1) as f64)
}

/// Prints a row for each kind, and returns how often a wrong pass was named.
fn table(seeds: std::ops::Range<u64>, faults: &[Fault]) -> usize {
    let work: Vec<(Kind, u64)> = KINDS
        .iter()
        .flat_map(|k| seeds.clone().map(|s| (*k, s)))
        .collect();
    let results = each(&work, |(kind, seed)| plant(*kind, *seed, faults));
    let mut wrong = 0;
    println!(
        "| | Faults | Named | Among five | In a range | Its length | Wrong | Nothing | No change |"
    );
    for kind in KINDS {
        let rows = || work.iter().zip(&results).filter(|((k, _), _)| *k == kind);
        let all: Vec<_> = rows()
            .flat_map(|((_, seed), (all, _))| all.iter().map(move |o| (seed, o)))
            .collect();
        let count =
            |what: &dyn Fn(&Outcome) -> bool| all.iter().filter(|(_, o)| what(&o.2)).count();
        let mut lengths: Vec<usize> = all.iter().filter_map(|(_, o)| o.2.range).collect();
        lengths.sort_unstable();
        println!(
            "| {kind:?} | {} | {} | {} | {} | {:?} | {} | {} | {} |",
            all.len(),
            percent(count(&|o| o.named), all.len()),
            percent(count(&|o| o.five), all.len()),
            percent(lengths.len(), all.len()),
            lengths.get(lengths.len() / 2),
            count(&|o| o.wrong > 0),
            percent(count(&|o| o.nothing), all.len()),
            rows().map(|(_, (_, same))| same).sum::<usize>(),
        );
        wrong += count(&|o| o.wrong > 0);
        if std::env::var("DETAILS").is_ok() {
            for (seed, (pass, fault, outcome)) in
                all.iter().filter(|(_, o)| o.2.wrong > 0 || !o.2.named)
            {
                println!(
                    "    {kind:?} scene {seed}: {} {} {fault:?}: {outcome:?}",
                    pass + 1,
                    PASSES[*pass]
                );
            }
        }
    }
    wrong
}

#[test]
fn the_right_pass_is_named_and_never_a_wrong_one() {
    assert_eq!(table(100..101, &Fault::ALL), 0);
}

/// Shows how far correct pairs are apart, to choose the tolerances.
#[test]
#[ignore = "only prints numbers"]
fn how_far_correct_pairs_are_apart() {
    for kind in [Kind::OtherTime, Kind::OtherMachine, Kind::LastFour] {
        let seeds: Vec<u64> = (0..60).collect();
        let reports = each(&seeds, |seed| {
            let (setups, mut recorders) = pair(kind, *seed);
            recorders
                .iter_mut()
                .for_each(|r| (r.gaps, r.names) = (0, true));
            let runs = setups.each_ref().map(render);
            report([&runs[0], &runs[1]], &recorders)
        });
        let mut all: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
        for content in reports
            .iter()
            .flat_map(|r| &r.frames)
            .flat_map(|f| &f.contents)
        {
            for figure in &content.figures {
                let pass = content.slot.split('"').nth(1).unwrap();
                let ratio = figure.ratio.unwrap_or(f64::INFINITY);
                for key in [pass, "any"] {
                    all.entry((figure.what.to_owned(), key.to_owned()))
                        .or_default()
                        .push(ratio);
                }
            }
        }
        println!("{kind:?}: the largest ratio, that of 99 %, 90 % and 50 %");
        for ((what, pass), mut ratios) in all {
            ratios.sort_by(f64::total_cmp);
            let at = |part: usize| ratios[(ratios.len() - 1) * part / 100];
            if at(100) > 0.4 {
                println!(
                    "  {what:14} {pass:14} {:6.2} {:6.2} {:6.2} {:6.2}",
                    at(100),
                    at(99),
                    at(90),
                    at(50)
                );
            }
        }
    }
}
