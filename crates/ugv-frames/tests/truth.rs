//! How often the right pass is named, for faults that were planted in a small renderer.

mod renderer;

use renderer::pixels::hash;
use renderer::record::Recorder;
use renderer::unforeseen::NAMES;
use renderer::{Fault, Listed, PASSES, Run, Setup, render, render_like};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use ugv_frames::{Format, FrameReport, Frames, Options, Report, Scene, compare};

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

/// What the files say about bytes that do not repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Told {
    /// All constants, and that nothing else changes the bytes.
    All,
    /// Neither the constants, nor such a promise.
    Nothing,
}

const TOLD: [Told; 2] = [Told::All, Told::Nothing];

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

fn pair_that_tells(kind: Kind, told: Told, seed: u64) -> ([Setup; 2], [Recorder; 2]) {
    let (setups, mut recorders) = pair(kind, seed);
    for recorder in &mut recorders {
        recorder.repeats = told == Told::All;
        recorder.constants = told == Told::All;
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
fn plant(
    kind: Kind,
    told: Told,
    seed: u64,
    faults: &[Fault],
) -> (Vec<(usize, Fault, Outcome)>, usize) {
    let (setups, recorders) = pair_that_tells(kind, told, seed);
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
fn table(told: Told, seeds: std::ops::Range<u64>, faults: &[Fault]) -> usize {
    let work: Vec<(Kind, u64)> = KINDS
        .iter()
        .flat_map(|k| seeds.clone().map(|s| (*k, s)))
        .collect();
    let results = each(&work, |(kind, seed)| plant(*kind, told, *seed, faults));
    let mut wrong = 0;
    println!("What the files tell: {told:?}");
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

/// Runs all six kinds of correct pairs for a seed. `other` selects another scene for B.
fn correct(told: Told, seed: u64, other: u64) -> Vec<Report> {
    let mut like: Vec<(Setup, Run)> = Vec::new();
    let run = |setup: &Setup, like: &mut Vec<(Setup, Run)>| {
        let same = |(old, _): &(Setup, Run)| format!("{old:?}") == format!("{setup:?}");
        like.iter().position(same).unwrap_or_else(|| {
            like.push((setup.clone(), render(setup)));
            like.len() - 1
        })
    };
    let one = |kind: &Kind| {
        let (mut setups, recorders) = pair_that_tells(*kind, told, seed);
        setups[1].scene += other;
        let [a, b] = setups.each_ref().map(|setup| run(setup, &mut like));
        report([&like[a].1, &like[b].1], &recorders)
    };
    KINDS.iter().map(one).collect()
}

/// Counts the pairs of each kind for which something is true in a frame.
fn count(reports: &[Vec<Report>], kind: usize, what: impl Fn(&FrameReport) -> bool) -> usize {
    reports
        .iter()
        .filter(|all| all[kind].frames.iter().any(&what))
        .count()
}

fn no_false_alarm(told: Told, seeds: std::ops::Range<u64>) {
    let seeds: Vec<u64> = seeds.collect();
    let reports = each(&seeds, |seed| correct(told, *seed, 0));
    println!(
        "What the files tell: {told:?}\n| {} correct pairs of each kind | Begins | Much worse | Range | Another scene |",
        seeds.len()
    );
    for (i, kind) in KINDS.iter().enumerate() {
        let begins = count(&reports, i, |frame| !frame.begins.is_empty());
        println!(
            "| {kind:?} | {begins} | {} | {} | {} |",
            count(&reports, i, |frame| !frame.worse.is_empty()),
            count(&reports, i, |frame| !frame.ranges.is_empty()),
            count(&reports, i, |frame| frame.scene != Scene::Same),
        );
        assert!(begins * 100 <= seeds.len(), "{kind:?}");
    }
}

fn another_scene(told: Told, seeds: std::ops::Range<u64>) {
    let seeds: Vec<u64> = seeds.collect();
    let reports = each(&seeds, |seed| correct(told, *seed, 100_000));
    println!(
        "What the files tell: {told:?}\n| {} pairs with another scene | Noticed | Begins | Much worse | Range |",
        seeds.len()
    );
    for (i, kind) in KINDS.iter().enumerate() {
        let begins = count(&reports, i, |frame| !frame.begins.is_empty());
        println!(
            "| {kind:?} | {} | {begins} | {} | {} |",
            count(&reports, i, |frame| frame.scene != Scene::Same),
            count(&reports, i, |frame| !frame.worse.is_empty()),
            count(&reports, i, |frame| !frame.ranges.is_empty()),
        );
        assert_eq!(begins, 0, "{kind:?}");
    }
}

/// Two faults in passes of which none needs the other.
fn two_at_once(seeds: std::ops::Range<u64>) {
    let faults = [Fault::Zero, Fault::Dots, Fault::UpsideDown, Fault::Double];
    // The map needs nothing, and the shadows do not need the surfaces.
    let mut places = vec![(1, 2), (2, 4), (1, 5), (3, 5), (2, 6), (4, 6)];
    places.extend((1..=18).map(|pass| (pass, 19)));
    let mut work = Vec::new();
    for kind in KINDS {
        work.extend(seeds.clone().map(|seed| (kind, seed)));
    }
    let results = each(&work, |(kind, seed)| {
        let (setups, recorders) = pair(*kind, *seed);
        let runs = setups.each_ref().map(render);
        let mut found = [0; 4];
        for (i, (a, b)) in places.iter().enumerate() {
            let mut faults = [faults[i % 4], faults[(i / 4 + *seed as usize) % 4]];
            if *a == 16 {
                // The exposure is a single pixel.
                faults[0] = Fault::Zero;
            }
            let bad = Setup {
                faults: vec![(*a, faults[0]), (*b, faults[1])],
                ..setups[1].clone()
            };
            let report = report([&runs[0], &render_like(&bad, &runs[1])], &recorders);
            let named: Vec<Vec<usize>> = report.frames.iter().flat_map(numbers).collect();
            let has = |pass: usize| named.iter().any(|passes| passes.contains(&(pass + 1)));
            let wrong = named
                .iter()
                .any(|p| !p.contains(&(a + 1)) && !p.contains(&(b + 1)));
            found[usize::from(has(*a)) + usize::from(has(*b))] += 1;
            found[3] += usize::from(wrong);
            if (wrong || *kind == Kind::Clean && !(has(*a) && has(*b)))
                && std::env::var("DETAILS").is_ok()
            {
                println!("    {kind:?} {seed}: {a} {b} {faults:?} {named:?}");
            }
        }
        found
    });
    println!("| Two faults at once | Pairs | Both named | One | None | A wrong one |");
    for kind in KINDS {
        let mut sum = [0; 4];
        for (_, found) in work.iter().zip(&results).filter(|((k, _), _)| *k == kind) {
            (0..4).for_each(|i| sum[i] += found[i]);
        }
        let all = sum[..3].iter().sum::<usize>();
        println!(
            "| {kind:?} | {all} | {} | {} | {} | {} |",
            sum[2], sum[1], sum[0], sum[3]
        );
        assert_eq!(sum[3], 0);
        assert!(kind != Kind::Clean || sum[2] == all);
    }
}

/// Records what the report asks for, until the pass is named. Returns how often that took, and
/// whether a wrong pass was named on the way.
fn rounds(seed: u64, pass: usize, fault: Fault, good: [&Run; 2]) -> (Option<usize>, bool) {
    let (setups, mut recorders) = pair(Kind::Gaps, seed);
    let mut saw = std::collections::BTreeSet::new();
    for round in 0..12 {
        let mut a = setups[0].clone();
        let mut b = Setup {
            faults: vec![(pass, fault)],
            ..setups[1].clone()
        };
        a.saw = saw.iter().copied().collect();
        b.saw.clone_from(&a.saw);
        let runs = [render_like(&a, good[0]), render_like(&b, good[1])];
        let report = report([&runs[0], &runs[1]], &recorders);
        let outcome = outcome(&report, pass);
        if outcome.named || outcome.wrong > 0 {
            return (Some(round), outcome.wrong > 0);
        }
        if round == 0 && outcome.nothing {
            return (Some(usize::MAX), false);
        }
        let mut changed = false;
        for next in report
            .frames
            .iter()
            .flat_map(|f| &f.ranges)
            .flat_map(|r| &r.next)
        {
            for number in &next.pass.a {
                for recorder in &mut recorders {
                    let set = if next.reads {
                        &mut recorder.reads
                    } else {
                        &mut recorder.outputs
                    };
                    changed |= set.insert(number - 1);
                }
                if next.reads {
                    saw.insert(number - 1);
                }
            }
        }
        if !changed {
            if std::env::var("LAST").is_ok_and(|last| last == format!("{seed} {}", pass + 1)) {
                let text =
                    |i: usize| Frames::read("x", recorders[i].write(&runs[i]).as_bytes()).unwrap();
                println!(
                    "{fault:?}\n{}",
                    compare(&text(0), &text(1), &Options::default())
                        .unwrap()
                        .text()
                );
            }
            break;
        }
    }
    (None, false)
}

fn record_next(seeds: std::ops::Range<u64>) {
    let seeds: Vec<u64> = seeds.collect();
    let results = each(&seeds, |seed| {
        let (setups, _) = pair(Kind::Gaps, *seed);
        let good = setups.each_ref().map(render);
        let mut all = Vec::new();
        for pass in 0..PASSES.len() {
            // Not all faults, to save time.
            let faults = Fault::ALL
                .iter()
                .filter(|fault| setups[1].allows(pass, **fault, &good[1]));
            for (_, fault) in faults
                .enumerate()
                .filter(|(i, _)| (i + pass) % 4 == *seed as usize % 4)
            {
                all.push((
                    pass,
                    *fault,
                    rounds(*seed, pass, *fault, [&good[0], &good[1]]),
                ));
            }
        }
        all
    });
    let mut times: BTreeMap<Option<usize>, usize> = BTreeMap::new();
    for (seed, (pass, fault, (round, wrong))) in seeds
        .iter()
        .zip(results)
        .flat_map(|(s, all)| all.into_iter().map(move |r| (s, r)))
    {
        *times.entry(round).or_default() += 1;
        if round.is_none() && std::env::var("DETAILS").is_ok() {
            println!("    {seed}: {} {} {fault:?}", pass + 1, PASSES[pass]);
        }
        assert!(!wrong, "a wrong pass was named");
        assert!(round.is_some(), "it does not say what to record next");
    }
    let nothing = times.remove(&Some(usize::MAX)).unwrap_or(0);
    println!("Faults of which no known output shows anything: {nothing}");
    println!("Rounds of \"record next\" until the pass is named, and how often: {times:?}");
}

/// Chosen by the caller, as in `SEEDS=0..3`, to look for better tolerances. The seeds that count
/// begin at 3000, as earlier ones have shown mistakes that were corrected.
fn seeds(count: u64) -> std::ops::Range<u64> {
    seeds_from(3000, count)
}

fn seeds_from(first: u64, count: u64) -> std::ops::Range<u64> {
    let given = std::env::var("SEEDS").ok();
    let given = given.map(|text| {
        let (from, to) = text.split_once("..").expect("SEEDS=0..3");
        from.parse().unwrap()..to.parse().unwrap()
    });
    given.unwrap_or(first..first + count)
}

fn tables(scenes: u64) {
    for told in TOLD {
        assert_eq!(table(told, seeds(scenes), &Fault::ALL), 0);
    }
}

fn correct_pairs(pairs: u64) {
    for told in TOLD {
        no_false_alarm(told, seeds(pairs));
    }
}

fn other_scenes(pairs: u64) {
    for told in TOLD {
        another_scene(told, seeds(pairs));
    }
}

/// Faults that somebody planted who did not know the comparison. Nothing was changed because of
/// them. A wrong pass is counted here, and is no failure of the test, so that the table stays what
/// it is: one was named in scene 1002 on the first try. That is why it still uses those scenes.
fn unforeseen() {
    for told in TOLD {
        for (number, name) in NAMES.iter().enumerate() {
            println!("{name}");
            table(told, 1000..1003, &[Fault::Unforeseen(number)]);
        }
    }
}

#[test]
fn the_right_pass_is_named_and_never_a_wrong_one() {
    tables(1);
}

/// These once named a wrong pass: a tile in a group of passes that nothing tells apart, and small
/// damage in the depth that the next pass made larger.
#[test]
fn what_once_named_a_wrong_pass_does_not_do_it_again() {
    let (tile, old) = (Fault::WrongTile(Listed::AsHappened), Fault::OldSquare);
    let cases = [
        (Kind::NoNames, 2000, 4, tile),
        (Kind::OtherTime, 12, 5, old),
        (Kind::OtherTime, 13, 5, old),
        (Kind::OtherTime, 15, 5, old),
        (Kind::OtherMachine, 12, 5, old),
        (Kind::OtherMachine, 15, 5, old),
    ];
    let wrong = each(&cases, |(kind, seed, pass, fault)| {
        let (setups, recorders) = pair_that_tells(*kind, Told::Nothing, *seed);
        let runs = setups.each_ref().map(render);
        let bad = Setup {
            faults: vec![(*pass, *fault)],
            ..setups[1].clone()
        };
        let report = report([&runs[0], &render_like(&bad, &runs[1])], &recorders);
        outcome(&report, *pass).wrong
    });
    assert_eq!(wrong, [0; 6]);
}

#[test]
fn correct_pairs_blame_no_pass() {
    correct_pairs(8);
}

#[test]
fn another_scene_blames_no_pass() {
    other_scenes(6);
}

#[test]
fn both_of_two_faults_are_named() {
    two_at_once(seeds(1));
}

#[test]
fn recording_what_the_report_asks_for_leads_to_the_pass() {
    record_next(seeds_from(4000, 1));
}

// The same with more seeds. The numbers in docs/FRAMES.md come from these.

#[test]
#[ignore = "takes minutes"]
fn full_tables() {
    tables(5);
}

#[test]
#[ignore = "takes minutes"]
fn full_unforeseen() {
    unforeseen();
}

#[test]
#[ignore = "takes minutes"]
fn full_correct_pairs() {
    correct_pairs(200);
}

#[test]
#[ignore = "takes minutes"]
fn full_other_scenes() {
    other_scenes(50);
}

#[test]
#[ignore = "takes minutes"]
fn full_two_faults() {
    two_at_once(seeds(5));
}

#[test]
#[ignore = "takes minutes"]
fn full_record_next() {
    // Those from 3000 have shown a mistake with loops, which was corrected.
    record_next(seeds_from(4000, 5));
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
