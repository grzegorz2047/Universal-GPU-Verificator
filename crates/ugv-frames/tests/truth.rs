//! How often the right pass is named, for faults that were planted in a small renderer.

mod renderer;

use renderer::pairs::{DRAWN, KINDS, Kind, TOLD, Told, each, pair, pair_that_tells};
use renderer::record::Recorder;
use renderer::unforeseen::NAMES;
use renderer::{Fault, Listed, PASSES, Run, Setup, render, render_like};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use ugv_frames::{Finding, FrameReport, Frames, Options, Report, Scene, compare};

fn report(runs: [&Run; 2], recorders: &[Recorder; 2]) -> Report {
    let [a, b] = [0, 1].map(|i| {
        let text = recorders[i].write(runs[i]);
        Frames::read(["a", "b"][i], text.as_bytes()).unwrap()
    });
    compare(&a, &b, &Options::default()).unwrap().report
}

/// What a report says about a pass, from 0.
#[derive(Clone, Debug, Default)]
struct Outcome {
    named: bool,
    five: bool,
    /// How long the range is that has it.
    range: Option<usize>,
    wrong: usize,
    /// How many findings there are, and how many of them name a single pass.
    findings: usize,
    single: usize,
    nothing: bool,
    /// Why a wrong pass was named, and why the right one was not.
    words: String,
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
        for finding in &frame.begins {
            let named = finding.in_a();
            outcome.named |= named.contains(&number);
            if !named.contains(&number) {
                outcome.wrong += 1;
                let passes = finding
                    .passes
                    .iter()
                    .map(|pass| (&pass.name, &pass.a, &pass.b));
                let passes: Vec<_> = passes.collect();
                let _ = write!(
                    outcome.words,
                    "{:?} {passes:?} {}; ",
                    frame.frame, finding.why
                );
            }
            outcome.findings += 1;
            outcome.single += usize::from(named.len() == 1);
        }
        for finding in frame.worse.iter().filter(|f| f.in_a().contains(&number)) {
            let _ = write!(outcome.words, "{:?}; ", finding.doubts);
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

/// What a table has a row for.
type Row = (Told, Kind);

/// A scene, and the kinds that share its pictures.
type Drawn = (u64, &'static [Kind]);

/// Plants one fault at a time in a scene. Faults that change nothing are only counted. Only one of
/// `every` faults is taken, and other ones in each scene.
fn plant((seed, kinds): Drawn, faults: &[Fault], every: usize) -> Planted {
    let (setups, _) = pair(kinds[0], seed);
    let runs = setups.each_ref().map(render);
    let mut planted = Planted::default();
    for pass in 0..PASSES.len() {
        let allowed = faults
            .iter()
            .filter(|fault| setups[1].allows(pass, **fault, &runs[1]));
        let chosen = allowed.enumerate();
        let chosen = chosen.filter(|(i, _)| (i + pass + seed as usize).is_multiple_of(every));
        for (_, fault) in chosen {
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
                planted.same += 1;
                continue;
            }
            for told in TOLD {
                for kind in kinds {
                    let (_, recorders) = pair_that_tells(*kind, told, seed);
                    let outcome = outcome(&report([&runs[0], &bad], &recorders), pass);
                    planted.rows.push(((told, *kind), pass, *fault, outcome));
                }
            }
        }
    }
    planted
}

#[derive(Default)]
struct Planted {
    rows: Vec<(Row, usize, Fault, Outcome)>,
    same: usize,
}

fn percent(part: usize, all: usize) -> String {
    format!("{:.1} %", part as f64 * 100.0 / all.max(1) as f64)
}

/// What a row says.
struct Sums {
    /// Of a hundred faults, how many have their pass named.
    named: f64,
    /// And how many have it in a range.
    range: f64,
    /// How many reports name a wrong pass.
    wrong: usize,
}

/// Prints the tables.
fn table(seeds: std::ops::Range<u64>, faults: &[Fault], every: usize) -> BTreeMap<Row, Sums> {
    let work = DRAWN
        .iter()
        .flat_map(|kinds| seeds.clone().map(|s| (s, *kinds)));
    let work: Vec<Drawn> = work.collect();
    let results = each(&work, |drawn| plant(*drawn, faults, every));
    let mut sums = BTreeMap::new();
    for told in TOLD {
        println!("What the files tell: {told:?}");
        println!(
            "| | Faults | Named | Findings with one pass | Among five | In a range | Its length | Wrong | Nothing | No change |"
        );
        for kind in KINDS {
            let mine = || {
                work.iter()
                    .zip(&results)
                    .filter(|((_, k), _)| k.contains(&kind))
            };
            let all = mine().flat_map(|((seed, _), planted)| {
                let rows = planted.rows.iter().filter(|row| row.0 == (told, kind));
                rows.map(move |(_, pass, fault, outcome)| (seed, pass, fault, outcome))
            });
            let all: Vec<_> = all.collect();
            let count = |what: &dyn Fn(&Outcome) -> bool| all.iter().filter(|o| what(o.3)).count();
            let sum = |what: &dyn Fn(&Outcome) -> usize| all.iter().map(|o| what(o.3)).sum();
            let mut lengths: Vec<usize> = all.iter().filter_map(|o| o.3.range).collect();
            lengths.sort_unstable();
            let (named, wrong) = (count(&|o| o.named), count(&|o| o.wrong > 0));
            println!(
                "| {kind:?} | {} | {} | {} | {} | {} | {} | {wrong} | {} | {} |",
                all.len(),
                percent(named, all.len()),
                percent(sum(&|o| o.single), sum(&|o| o.findings)),
                percent(count(&|o| o.five), all.len()),
                percent(lengths.len(), all.len()),
                lengths.get(lengths.len() / 2).copied().unwrap_or(0),
                percent(count(&|o| o.nothing), all.len()),
                mine().map(|(_, planted)| planted.same).sum::<usize>(),
            );
            let share = |part: usize| part as f64 * 100.0 / all.len().max(1) as f64;
            let row = Sums {
                named: share(named),
                range: share(lengths.len()),
                wrong,
            };
            sums.insert((told, kind), row);
            let details = std::env::var("DETAILS").unwrap_or_default();
            for (seed, pass, fault, outcome) in &all {
                let number = *pass + 1;
                if outcome.wrong > 0 && !details.is_empty() || details == "all" && !outcome.named {
                    println!(
                        "    {told:?} {kind:?} scene {seed}: {number} {} {fault:?}: {outcome:?}",
                        PASSES[**pass]
                    );
                }
            }
        }
    }
    sums
}

/// Runs all kinds of correct pairs for a seed. `other` selects another scene for B.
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
        if std::env::var("DETAILS").is_ok() {
            for (seed, all) in seeds.iter().zip(&reports) {
                for frame in &all[i].frames {
                    let named = |all: &[Finding]| -> Vec<String> {
                        let words = all
                            .iter()
                            .map(|f| (&f.passes[0].name, &f.outputs[0], &f.doubts));
                        let words = words.map(|(name, out, doubts)| {
                            format!(
                                "{name} {:?} {:?}, {doubts:?}",
                                out.ratio,
                                out.figures.first()
                            )
                        });
                        words.collect()
                    };
                    if !frame.begins.is_empty() || !frame.worse.is_empty() {
                        let all = [named(&frame.begins), named(&frame.worse)];
                        println!("    {seed}: {all:?}");
                    }
                }
            }
        }
        assert_eq!(begins, 0, "{kind:?}");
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
        // Some passes look the same in every scene. If hardly anything else is recorded, they seem to
        // show that it is the same scene. docs/FRAMES.md says so.
        let few = matches!(kind, Kind::Gaps | Kind::LastFour);
        let most = if few { seeds.len() / 10 } else { 0 };
        assert!(begins <= most, "{kind:?}");
    }
}

/// Two faults in passes of which none needs the other.
fn two_at_once(told: Told, seeds: std::ops::Range<u64>) -> BTreeMap<Kind, [usize; 4]> {
    let faults = [Fault::Zero, Fault::Dots, Fault::UpsideDown, Fault::Double];
    // The map needs only what counts for it, and the shadows do not need the surfaces.
    let mut places = vec![
        (1, 2),
        (2, 4),
        (1, 10),
        (3, 10),
        (2, 11),
        (4, 11),
        (5, 7),
        (6, 9),
    ];
    places.extend((1..=28).map(|pass| (pass, 30)));
    let mut work = Vec::new();
    for kind in KINDS {
        work.extend(seeds.clone().map(|seed| (kind, seed)));
    }
    let results = each(&work, |(kind, seed)| {
        let (setups, recorders) = pair_that_tells(*kind, told, *seed);
        let runs = setups.each_ref().map(render);
        let mut found = [0; 4];
        for (i, (a, b)) in places.iter().enumerate() {
            let mut faults = [faults[i % 4], faults[(i / 4 + *seed as usize) % 4]];
            if PASSES[*a] == "exposure" {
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
    let mut sums = BTreeMap::new();
    println!("What the files tell: {told:?}");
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
        sums.insert(kind, sum);
    }
    sums
}

/// How recording what the report asks for ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    /// The pass is named after so many rounds.
    Named(usize),
    /// Nothing is left to ask for, but the pass is a suspicion or in a range.
    Suspected,
    Lost,
    Wrong,
    /// No known content showed anything at first.
    Nothing,
}

/// Records what the report asks for, until the pass is named.
fn rounds(told: Told, (seed, pass, fault): (u64, usize, Fault), good: [&Run; 2]) -> End {
    let (setups, mut recorders) = pair_that_tells(Kind::Gaps, told, seed);
    let (mut saw, mut near) = (std::collections::BTreeSet::new(), false);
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
        if outcome.wrong > 0 {
            return End::Wrong;
        }
        if outcome.named {
            return End::Named(round);
        }
        if round == 0 && outcome.nothing {
            return End::Nothing;
        }
        near = outcome.five || outcome.range.is_some();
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
    if near { End::Suspected } else { End::Lost }
}

fn record_next(told: Told, seeds: std::ops::Range<u64>) -> BTreeMap<End, usize> {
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
                    rounds(told, (*seed, pass, *fault), [&good[0], &good[1]]),
                ));
            }
        }
        all
    });
    let mut ends: BTreeMap<End, usize> = BTreeMap::new();
    let results = seeds.iter().zip(results);
    for (seed, (pass, fault, end)) in
        results.flat_map(|(s, all)| all.into_iter().map(move |r| (s, r)))
    {
        *ends.entry(end).or_default() += 1;
        if !matches!(end, End::Named(_) | End::Nothing) && std::env::var("DETAILS").is_ok() {
            println!(
                "    {seed}: {} {} {fault:?} {end:?}",
                pass + 1,
                PASSES[pass]
            );
        }
    }
    println!("What the files tell: {told:?}\nHow \"record next\" ends, and how often: {ends:?}");
    ends
}

/// Chosen by the caller, as in `SEEDS=0..3`, to look for better tolerances. The scenes that count
/// begin at 8000, as earlier ones have shown mistakes that were corrected.
fn seeds(count: u64) -> std::ops::Range<u64> {
    let given = std::env::var("SEEDS").ok();
    let given = given.map(|text| {
        let (from, to) = text.split_once("..").expect("SEEDS=0..3");
        from.parse().unwrap()..to.parse().unwrap()
    });
    given.unwrap_or(8000..8000 + count)
}

/// How many of a hundred have to be right at least: a little less than what was measured. The
/// kinds have the order of `KINDS`. Without these, a comparison that names nothing would pass.
type Limits = [(Told, [f64; 9]); 2];

const NAMED: Limits = [
    (Told::All, [89., 34., 36., 87., 0., 0., 88., 89., 83.]),
    (Told::Nothing, [70., 31., 36., 68., 0., 0., 69., 70., 68.]),
];
/// With few contents, hardly any pass is named, but it is in a range.
const IN_RANGE: Limits = [
    (Told::All, [0., 53., 0., 0., 91., 34., 0., 0., 0.]),
    (Told::Nothing, [0., 53., 0., 0., 34., 34., 0., 0., 0.]),
];
/// Pairs with two faults, of which both have to be named.
const BOTH_NAMED: Limits = [
    (Told::All, [95., 39., 53., 95., 0., 0., 95., 95., 91.]),
    (Told::Nothing, [86., 39., 53., 86., 0., 0., 86., 86., 84.]),
];
/// Faults that show something at first, after all that the report asks for.
const NAMED_AT_LAST: [(Told, f64); 2] = [(Told::All, 92.0), (Told::Nothing, 86.0)];

fn at_least(what: &str, limits: &Limits, (told, kind): Row, share: f64) {
    let (_, limits) = limits.iter().find(|(other, _)| *other == told).unwrap();
    let limit = limits[KINDS.iter().position(|other| *other == kind).unwrap()];
    println!("{told:?} {kind:?}: {share:.1} % {what}, and at least {limit} % have to be");
    assert!(share >= limit, "{told:?} {kind:?}: {share:.1} % {what}");
}

fn tables(scenes: u64, every: usize) {
    for (row, sums) in table(seeds(scenes), &Fault::ALL, every) {
        assert_eq!(sums.wrong, 0, "{row:?}: a wrong pass was named");
        at_least("are named", &NAMED, row, sums.named);
        at_least("are in a range", &IN_RANGE, row, sums.range);
    }
}

fn two_faults(scenes: u64) {
    for told in TOLD {
        for (kind, [none, one, both, wrong]) in two_at_once(told, seeds(scenes)) {
            assert_eq!(wrong, 0, "{told:?} {kind:?}: a wrong pass was named");
            let named = both as f64 * 100.0 / (none + one + both) as f64;
            at_least("are both named", &BOTH_NAMED, (told, kind), named);
        }
    }
}

fn what_to_record(scenes: u64) {
    for (told, limit) in NAMED_AT_LAST {
        let ends = record_next(told, seeds(scenes));
        assert!(!ends.contains_key(&End::Wrong), "{told:?}: {ends:?}");
        let count = |what: fn(&End) -> bool| -> usize {
            let ends = ends.iter().filter(|(end, _)| what(end));
            ends.map(|(_, count)| count).sum()
        };
        let named = count(|end| matches!(end, End::Named(_)));
        let named = named as f64 * 100.0 / count(|end| *end != End::Nothing) as f64;
        println!("{told:?}: {named:.1} % are named at last, and at least {limit} % have to be");
        assert!(named >= limit, "{told:?}: {named:.1} %");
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
/// them.
fn unforeseen(scenes: u64, every: usize) {
    let mut all = Vec::new();
    for (number, name) in NAMES.iter().enumerate() {
        println!("{name}");
        for (row, sums) in table(seeds(scenes), &[Fault::Unforeseen(number)], every) {
            if sums.wrong > 0 {
                all.push((*name, row, sums.wrong));
            }
        }
    }
    println!("Reports on unforeseen faults that name a wrong pass: {all:?}");
    assert_eq!(all, []);
}

#[test]
fn the_right_pass_is_named_and_never_a_wrong_one() {
    tables(1, 3);
}

/// These once named a wrong pass: a tile in a group of passes that nothing tells apart, and small
/// damage in the depth that the next pass made larger.
#[test]
fn what_once_named_a_wrong_pass_does_not_do_it_again() {
    let (tile, old) = (Fault::WrongTile(Listed::AsHappened), Fault::OldSquare);
    let cases = [
        (Kind::NoNames, 2000, 4, tile),
        (Kind::OtherTime, 12, 10, old),
        (Kind::OtherTime, 13, 10, old),
        (Kind::OtherTime, 15, 10, old),
        (Kind::OtherMachine, 12, 10, old),
        (Kind::OtherMachine, 15, 10, old),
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
fn unforeseen_faults_do_not_name_a_wrong_pass() {
    unforeseen(1, 8);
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
    two_faults(1);
}

#[test]
fn recording_what_the_report_asks_for_leads_to_the_pass() {
    what_to_record(1);
}

// The same with more seeds. The numbers in docs/FRAMES.md come from these.

#[test]
#[ignore = "takes minutes"]
fn full_tables() {
    tables(20, 5);
}

#[test]
#[ignore = "takes minutes"]
fn full_unforeseen() {
    unforeseen(3, 1);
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
    two_faults(5);
}

#[test]
#[ignore = "takes minutes"]
fn full_record_next() {
    what_to_record(5);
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
