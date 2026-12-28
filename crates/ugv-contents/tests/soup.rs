//! Random recordings of work that makes no sense, with everything that the format has. The checker
//! may say that it does not know, but it must never contradict the bytes.

mod machine;

use machine::{Machine, Part, Rng, Work, is_mistake, verdicts};
use std::collections::BTreeMap;
use ugv_contents::{Outcome, Rule};

/// What may occur.
#[derive(Clone, Copy)]
struct Spice {
    queues: usize,
    /// Work on the GPU that writes into the application's memory itself.
    memory_writes: bool,
    loose: bool,
}

fn cook(seed: u64, spice: Spice, steps: usize) -> Machine {
    let mut choice = Rng(seed ^ 0x5eed);
    let cells = 24;
    let moment = choice.one_in(4);
    let mut m = Machine::new(seed, cells, spice.queues, moment);
    let mut id = 0;
    let mut stage = 0;
    let mut submission = vec![0_u64; spice.queues];
    let mut list = 0_u64;
    // Lists that can be used: queue, number, submitted before.
    let mut lists: Vec<(usize, u64, bool)> = Vec::new();
    let mut hashed: Vec<(usize, usize)> = Vec::new();
    let mut stages: Vec<u64> = Vec::new();
    let mut read_backs: Vec<u64> = Vec::new();
    let mut waits: Vec<(usize, u64)> = Vec::new();
    for _ in 0..steps {
        let c = &mut choice;
        let live: Vec<usize> = (0..m.textures.len())
            .filter(|t| m.textures[*t].live)
            .collect();
        match c.below(30) {
            0 | 1 if live.len() < 5 => {
                let count = 1 + c.below(3);
                let mut levels: Vec<_> = (0..count).map(|_| c.range(cells)).collect();
                if c.one_in(2) {
                    // The same range as another texture.
                    if let Some(other) = live.first() {
                        levels = m.textures[*other].levels.clone();
                    }
                }
                let loose = spice.loose && c.one_in(3);
                let real = loose.then(|| levels.iter().map(|(a, b)| c.range(b - a)).collect());
                id += 1;
                m.texture(id, &levels, real, c.one_in(6));
            }
            2 if live.len() > 1 && c.one_in(3) => m.released(live[c.below(live.len())]),
            3..=5 => {
                let range = if c.one_in(2) && !live.is_empty() {
                    let levels = &m.textures[live[c.below(live.len())]].levels;
                    levels[c.below(levels.len())]
                } else {
                    c.range(cells)
                };
                match c.below(8) {
                    0 => m.written(range, true, false, false),
                    1 => m.written(range, c.one_in(4), false, true),
                    2 => {
                        // The same bytes again. Only a hash can tell that nothing changed.
                        m.hash(range, c.one_in(2));
                        m.written(range, false, true, c.one_in(2));
                        m.hash(range, c.one_in(2));
                        hashed.push(range);
                    }
                    _ => m.written(range, false, false, false),
                }
            }
            6 => {
                let range = if hashed.is_empty() || c.one_in(2) {
                    c.range(cells)
                } else {
                    hashed[c.below(hashed.len())]
                };
                m.hash(range, c.one_in(2));
                hashed.push(range);
            }
            7 => {
                stage += 1;
                let number = if stages.is_empty() || c.one_in(2) {
                    stage
                } else {
                    stages[c.below(stages.len())]
                };
                m.staged(number, c.range(cells));
                stages.push(number);
                read_backs.retain(|other| *other != number);
            }
            8..=21 if !live.is_empty() => {
                // Work in a list that is open, or in a new one.
                let queue = c.below(spice.queues);
                let number = if c.one_in(5) {
                    None
                } else {
                    let open: Vec<_> = lists.iter().filter(|(q, _, _)| *q == queue).collect();
                    let new = open.is_empty() || c.one_in(6);
                    if new {
                        list += 1;
                        lists.push((queue, list, false));
                        Some(list)
                    } else {
                        let (_, number, _) = *open[c.below(open.len())];
                        let entry = lists.iter_mut().find(|l| (l.0, l.1) == (queue, number));
                        entry.unwrap().2 = false;
                        Some(number)
                    }
                };
                let place = (queue, number);
                let texture = live[c.below(live.len())];
                let all = m.textures[texture].levels.len();
                let (first, end) = c.range(all);
                let size = |t: usize, l: usize| {
                    let (a, b) = m.textures[t].levels[l];
                    b - a
                };
                let mut levels = (first, end - first);
                let mut part = Part::All;
                if c.one_in(4) {
                    levels.1 = 1;
                    let (a, b) = c.range(size(texture, first));
                    part = Part::Cells(a, b);
                } else if c.one_in(8) {
                    part = Part::Some;
                }
                let work = match c.below(22) {
                    0..=7 => Work::Read {
                        possible: c.one_in(5),
                    },
                    8..=10 => Work::FillMemory,
                    11 => Work::FillWhenRun,
                    12 | 13 if !stages.is_empty() => Work::FillStage(stages[c.below(stages.len())]),
                    14 => Work::FillZeros,
                    15 if c.one_in(2) => Work::FillNothing,
                    16 | 17 => Work::GpuWrite,
                    18 if c.one_in(2) => Work::GpuZeros,
                    19 if spice.memory_writes => {
                        let (from, to) = c.range(cells);
                        part = Part::All;
                        Work::MemoryWrite(from, to, c.one_in(5), c.one_in(5))
                    }
                    20 => {
                        stage += 1;
                        read_backs.push(stage);
                        levels.1 = 1;
                        part = Part::All;
                        Work::ReadBack(stage)
                    }
                    _ => {
                        // A copy of one level. The sizes have to fit.
                        levels.1 = 1;
                        let source = live[c.below(live.len())];
                        let level = c.below(m.textures[source].levels.len());
                        let [a, b] = [size(source, level), size(texture, first)];
                        let converts = c.one_in(5);
                        let mut at = 0;
                        if part != Part::Some && !(converts && c.one_in(2)) {
                            let count = 1 + c.below(a.min(b));
                            at = c.below(a - count + 1);
                            let to = c.below(b - count + 1);
                            part = Part::Cells(to, to + count);
                        }
                        if c.one_in(2) {
                            Work::GpuCopy(source, level, at, converts)
                        } else {
                            Work::FillCopy(source, level, at, converts)
                        }
                    }
                };
                if matches!(work, Work::Read { .. }) && c.one_in(2) {
                    // Then most of these reads are right.
                    m.work(place, Work::FillMemory, texture, levels, Part::All);
                }
                m.work(place, work, texture, levels, part);
            }
            22 | 23 => {
                let queue = c.below(spice.queues);
                if spice.queues > 1 && c.one_in(2) {
                    // Sometimes for a submission that is still to come.
                    let other = (queue + 1 + c.below(spice.queues - 1)) % spice.queues;
                    let ahead = u64::from(c.one_in(6));
                    if submission[other] + ahead > 0 {
                        m.wait(queue, other, submission[other] + ahead);
                        waits.push((other, submission[other] + ahead));
                    }
                }
                let mine: Vec<_> = (0..lists.len()).filter(|i| lists[*i].0 == queue).collect();
                submission[queue] += 1;
                if mine.is_empty() || c.one_in(5) {
                    m.submit(queue, submission[queue], &[None], false);
                    continue;
                }
                let mut chosen = Vec::new();
                for i in mine {
                    let (_, number, before) = lists[i];
                    if !before && c.one_in(2) || before && c.one_in(6) {
                        chosen.push(Some(number));
                        lists[i].2 = true;
                    }
                }
                if chosen.is_empty() {
                    chosen.push(None);
                }
                m.submit(queue, submission[queue], &chosen, c.one_in(2));
            }
            24 if !lists.is_empty() && c.one_in(2) => {
                let (queue, number, _) = lists.swap_remove(c.below(lists.len()));
                m.discard(queue, Some(number));
            }
            25 | 26 => {
                m.fence(c.below(spice.queues));
            }
            27 => {
                if let Some(i) = read_backs.iter().position(|stage| m.is_copied(*stage)) {
                    // The program learns first that the copy is finished.
                    for queue in 0..spice.queues {
                        while m.fence(queue) {}
                    }
                    m.write_back(read_backs[i]);
                    if c.one_in(2) {
                        read_backs.swap_remove(i);
                    }
                }
            }
            _ => {
                for _ in 0..c.below(6) {
                    let queue = c.below(spice.queues);
                    m.step(queue);
                }
            }
        }
    }
    // What is waited for has to come, or nobody knows what the wait meant.
    for (queue, number) in waits {
        while submission[queue] < number {
            submission[queue] += 1;
            m.submit(queue, submission[queue], &[None], false);
        }
    }
    m.finish();
    m
}

/// Removes some lines and says what the others were called.
fn without(m: &Machine, gone: &dyn Fn(usize, &str) -> bool) -> (String, Vec<u32>) {
    let mut numbers = vec![0];
    let mut text = String::new();
    for (i, line) in m.lines.iter().enumerate() {
        if i == 0 || !gone(i, line) {
            text += line;
            text.push('\n');
            numbers.push(u32::try_from(i + 1).unwrap());
        }
    }
    let records = numbers.len() - 2;
    text += &format!("{{\"type\":\"end\",\"records\":{records},\"dropped\":0}}\n");
    (text, numbers)
}

fn count(seeds: std::ops::Range<u64>, spice: Spice) -> BTreeMap<String, u64> {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for seed in seeds {
        let steps = 20 + usize::try_from(seed % 60).unwrap();
        let m = cook(seed, spice, steps);
        let text = m.text();
        if std::env::var_os("SHOW").is_some() {
            println!("{text}");
        }
        let found = verdicts(&text, &m.truth, &|line| line);
        for read in &found.reads {
            if is_mistake(read) {
                let number = |line: usize, text: &str| format!("{:>4} {text}\n", line + 1);
                let all = text.lines().enumerate().map(|(i, text)| number(i, text));
                panic!("seed {seed}: {read:?}\n{}", all.collect::<String>());
            }
            let truth = if read.1 { "right" } else { "wrong" };
            let said = match read.0.outcome {
                Outcome::Right => "right".to_owned(),
                Outcome::Wrong(_) => "wrong".to_owned(),
                Outcome::Open(why) => format!("open: {why:?}"),
            };
            *counts.entry(format!("{truth}, said {said}")).or_default() += 1;
        }
        // Work that never ran is not checked, and all else is.
        let checked = found.reads.len();
        assert_eq!(checked, m.truth.len(), "seed {seed}\n{text}");
    }
    counts
}

fn seeds() -> std::ops::Range<u64> {
    let given = std::env::var("CASES").ok();
    let given = given.and_then(|given| {
        let (from, to) = given.split_once("..")?;
        Some(from.parse().ok()?..to.parse().ok()?)
    });
    given.unwrap_or(0..1000)
}

/// All that may occur, a little more each time.
const ALL: [Spice; 4] = [
    Spice {
        queues: 1,
        memory_writes: false,
        loose: false,
    },
    Spice {
        queues: 1,
        memory_writes: true,
        loose: true,
    },
    Spice {
        queues: 2,
        memory_writes: false,
        loose: false,
    },
    Spice {
        queues: 3,
        memory_writes: true,
        loose: true,
    },
];

#[test]
fn the_checker_never_contradicts_the_bytes() {
    for spice in ALL {
        let counts = count(seeds(), spice);
        println!("{} queues, {}", spice.queues, spice.memory_writes);
        for (what, count) in &counts {
            println!("  {count:>8}  {what}");
        }
        // It has to know most answers, or the test proves nothing.
        let programs = seeds().count() as u64;
        if programs < 100 {
            continue;
        }
        assert!(counts["wrong, said wrong"] * 5 > programs);
        assert!(counts["right, said right"] * 5 > programs);
    }
}

#[test]
fn a_kind_of_record_that_is_missing_never_makes_a_wrong_fault() {
    let kinds: [(&str, &[&str]); 8] = [
        ("writes", &["written"]),
        ("fills", &["filled"]),
        ("gpu-writes", &["gpu-written"]),
        ("write-backs", &["written-back", "read-back"]),
        ("reads", &["read"]),
        (
            "submissions",
            &["submitted", "discarded", "fence-completed"],
        ),
        ("waits", &["queue-waits"]),
        ("fences", &["fence-completed"]),
    ];
    let mut accidents = 0;
    for seed in seeds().take(if std::env::var_os("CASES").is_some() {
        usize::MAX
    } else {
        300
    }) {
        let m = cook(seed, ALL[usize::try_from(seed % 4).unwrap()], 60);
        for (kind, types) in kinds {
            // All of them, or only every second one.
            for half in [false, true] {
                let is_gone = |i: usize, line: &str| {
                    let mut types = types.iter();
                    let is_one = types.any(|name| line.contains(&format!("\"type\":\"{name}\"")));
                    is_one && (!half || i.is_multiple_of(2))
                };
                let (text, numbers) = without(&m, &is_gone);
                let text = text.replacen(&format!("\"{kind}\""), "\"textures\"", 1);
                let found = verdicts(&text, &m.truth, &|line| numbers[line as usize]);
                for read in &found.reads {
                    let is_fault = matches!(read.0.outcome, Outcome::Wrong(_));
                    if kind == "write-backs"
                        && read.0.outcome == Outcome::Wrong(Rule::Arrived)
                        && read.1
                    {
                        // What was in a level that nobody filled came into the memory, and the
                        // application wrote the same bytes again. It is right by accident.
                        accidents += 1;
                        continue;
                    }
                    assert!(
                        !is_fault || !is_mistake(read),
                        "seed {seed}, no {kind}: {read:?}\n{text}\nall:\n{}",
                        m.text()
                    );
                }
            }
        }
    }
    assert!(accidents <= seeds().count() / 200, "{accidents}");
}
