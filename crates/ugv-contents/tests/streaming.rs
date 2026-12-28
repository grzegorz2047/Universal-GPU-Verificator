//! The check against a simulated streaming program whose real bytes are known.
//!
//! `cargo test -p ugv-contents --test streaming -- --nocapture` prints the tables.
//! `CASES=1000..3000` takes these seeds instead of the first ones.

mod machine;
mod streamer;

use machine::{Notice, verdicts};
use std::collections::BTreeMap;
use streamer::{MISTAKES, MORE, Mistake, Program, STRATEGIES, Strategy, run, run_with};
use ugv_contents::Outcome;

const FRAMES: usize = 12;

/// Of 100 wrong reads, this many can be open because only one of the two states has a hash.
const NO_HASH: u64 = 25;

fn seeds(count: u64) -> std::ops::Range<u64> {
    let Ok(range) = std::env::var("CASES") else {
        return 0..count;
    };
    let (from, to) = range.split_once("..").expect("CASES=from..to");
    from.parse().unwrap()..to.parse().unwrap()
}

/// What became of the reads of some programs.
#[derive(Default)]
struct Tally {
    programs: u64,
    /// How many of them had a wrong read.
    changed: u64,
    /// In how many of these a fault was found.
    noticed: u64,
    /// Certain reads.
    reads: u64,
    /// Certain reads that got wrong bytes, and what the checker said about them.
    wrong: u64,
    exact: u64,
    other_reason: u64,
    open: BTreeMap<String, u64>,
    called_right: u64,
    /// Reads that are only possible, and those of them that would have got wrong bytes.
    all_possible: u64,
    possible: u64,
    possible_called_right: u64,
    /// Right reads that were called faults, and those that were left open.
    false_faults: u64,
    right_open: BTreeMap<String, u64>,
    possible_right_open: u64,
}

impl Tally {
    fn add(&mut self, program: &Program) {
        let machine = &program.m;
        let found = verdicts(machine);
        assert!(found.report.notes.is_empty(), "{:?}", found.report.notes);
        self.programs += 1;
        let (mut is_changed, mut is_noticed) = (false, false);
        for (read, is_right) in &found.reads {
            if read.possible {
                self.all_possible += 1;
            } else {
                self.reads += 1;
            }
            if *is_right {
                match read.outcome {
                    Outcome::Right => {}
                    Outcome::Wrong(_) => self.false_faults += 1,
                    Outcome::Open(_) if read.possible => self.possible_right_open += 1,
                    Outcome::Open(why) => {
                        *self.right_open.entry(format!("{why:?}")).or_default() += 1;
                    }
                }
                continue;
            }
            if read.possible {
                self.possible += 1;
                self.possible_called_right += u64::from(read.outcome == Outcome::Right);
                continue;
            }
            is_changed = true;
            self.wrong += 1;
            let key = (read.line, read.submitted, read.level);
            match read.outcome {
                Outcome::Right => self.called_right += 1,
                Outcome::Wrong(rule) => {
                    is_noticed = true;
                    if machine.reasons[&key].contains(&rule) {
                        self.exact += 1;
                    } else {
                        self.other_reason += 1;
                        if std::env::var_os("SHOW").is_some() {
                            println!("{read:?} {:?}\n{}", machine.reasons[&key], machine.text());
                        }
                    }
                }
                Outcome::Open(why) => *self.open.entry(format!("{why:?}")).or_default() += 1,
            }
        }
        self.changed += u64::from(is_changed);
        self.noticed += u64::from(is_noticed);
    }

    fn row(&self, name: &str) -> String {
        format!(
            "{name:<36} {:>4} {:>4} {:>4} {:>7} {:>6} {:>6} {:>6} {:>5} {:>5}  {:?}",
            self.programs,
            self.changed,
            self.noticed,
            self.reads,
            self.wrong,
            self.exact,
            self.other_reason,
            self.open.values().sum::<u64>(),
            self.called_right + self.possible_called_right,
            self.open,
        ) + &format!(
            "; right, but open: {} {:?}; only possible: {}, wrong {}, right, but open {}",
            self.right_open.values().sum::<u64>(),
            self.right_open,
            self.all_possible,
            self.possible,
            self.possible_right_open,
        )
    }

    /// How many of 100 wrong reads were named.
    fn named(&self) -> u64 {
        (self.exact + self.other_reason) * 100 / self.wrong.max(1)
    }

    /// Almost all wrong reads have to be named. The only other reason that can be more
    /// common is that a hash covers one of the two states and not the other one. `limit` says for
    /// how many of 100 wrong reads.
    fn is_enough(&self, limit: u64) -> bool {
        let no_hash = self.open.get("NoHash").copied().unwrap_or(0);
        let named = self.exact + self.other_reason;
        (named + no_hash) * 100 >= self.wrong * 95 && no_hash * 100 <= self.wrong * limit + 500
    }

    fn check(&self, name: &str) {
        assert_eq!(
            self.false_faults, 0,
            "{name}: a right read was called a fault"
        );
        assert_eq!(
            self.called_right, 0,
            "{name}: a wrong read was called right"
        );
        assert_eq!(
            self.possible_called_right, 0,
            "{name}: a wrong read was called right"
        );
    }
}

const HEAD: &str = "                                     runs wrong found   reads  wrong  exact  other  open right";

fn tally(strategy: Strategy, mistake: Option<Mistake>, seeds: std::ops::Range<u64>) -> Tally {
    tally_with(strategy, mistake, Notice::Exact, seeds)
}

fn tally_with(
    strategy: Strategy,
    mistake: Option<Mistake>,
    notice: Notice,
    seeds: std::ops::Range<u64>,
) -> Tally {
    let mut tally = Tally::default();
    for seed in seeds {
        tally.add(&run_with(seed, strategy, mistake, notice, FRAMES));
    }
    tally
}

#[test]
fn a_correct_program_has_no_faults() {
    println!("{HEAD}");
    for strategy in STRATEGIES {
        let tally = tally(strategy, None, seeds(300));
        let name = format!("{strategy:?}");
        println!("{}", tally.row(&name));
        tally.check(&name);
        assert_eq!(
            tally.wrong, 0,
            "{name}: the simulated program is not correct"
        );
        let open: u64 = tally.right_open.values().sum();
        assert!(
            open * 100 < tally.reads,
            "{name}: {open} of {} are open",
            tally.reads
        );
    }
}

#[test]
fn only_one_strategy_shares() {
    let copies = |strategy| {
        let programs = (0..20).map(|seed| run(seed, strategy, None, FRAMES));
        let lines = programs.flat_map(|program| program.m.lines);
        let is_copy = |line: &String| {
            line.contains("\"type\":\"filled\"") && line.contains("\"from\":{\"texture\"")
        };
        lines.filter(is_copy).count()
    };
    let [late, share] = [Strategy::Late, Strategy::Share].map(copies);
    assert!(share > late + 5, "{late} {share}");
}

#[test]
fn planted_mistakes_are_found() {
    println!("{HEAD}");
    for mistake in MISTAKES {
        // With uploads on a queue of their own, and with one queue only.
        for strategy in [Strategy::Needed, Strategy::Late] {
            let tally = tally(strategy, Some(mistake), seeds(60));
            let name = format!("{mistake:?}, {strategy:?}");
            println!("{}", tally.row(&name));
            tally.check(&name);
            assert!(
                tally.changed * 10 > tally.programs,
                "{name}: it hardly ever matters"
            );
            assert!(tally.is_enough(NO_HASH), "{name}: too much is open");
            assert!(
                tally.other_reason * 100 <= tally.wrong * 5,
                "{name}: too many other reasons"
            );
        }
    }
}

#[test]
fn a_mistake_is_named_together_with_the_decision() {
    let program = run(3, Strategy::Late, Some(Mistake::ReplacedByOverlap), FRAMES);
    let found = verdicts(&program.m);
    let faults = &found.report.faults;
    let why = "decided: ended, because another texture lies on it";
    let mut events = faults.iter().flat_map(|fault| &fault.events);
    assert!(
        events.any(|event| event.text == why),
        "{}",
        found.report.text()
    );
}

/// A program that knows only that a page was written, and hashes what it sends.
#[test]
fn without_exact_writes_more_is_open_but_nothing_is_called_right() {
    println!("{HEAD}");
    for notice in [Notice::HashWhenSent, Notice::HashWhenRead] {
        for mistake in std::iter::once(None).chain(MISTAKES.map(Some)) {
            let tally = tally_with(Strategy::Late, mistake, notice, seeds(20));
            let name = mistake.map_or("no mistake".to_owned(), |mistake| format!("{mistake:?}"));
            let name = format!("{name}, {notice:?}");
            println!("{}", tally.row(&name));
            tally.check(&name);
            if mistake.is_some() {
                assert!(tally.changed > 0, "{name}: it never matters");
            }
            if mistake == Some(Mistake::OldOverGpuWrite) {
                // The old state has a hash, and what the GPU wrote has none. So nothing shows that
                // the bytes differ.
                assert_eq!(tally.named(), 0, "{name}");
            } else if mistake.is_some() {
                assert!(tally.named() >= 30, "{name}: too much is open");
            }
        }
    }
}

/// Somebody who knew only the simulated program, and not the checker, made these up. The checker was
/// finished before. Whatever is not found is in the table, and only a wrong answer is an error.
#[test]
fn mistakes_that_nobody_had_thought_of() {
    println!("{HEAD}");
    for mistake in MORE {
        let mut changed = 0;
        for strategy in [Strategy::Needed, Strategy::Late] {
            let tally = tally(strategy, Some(mistake), seeds(30));
            let name = format!("{mistake:?}, {strategy:?}");
            println!("{}", tally.row(&name));
            tally.check(&name);
            changed += tally.changed;
            // With a wait that is missing, the read can get the right bytes, too.
            let is_race = matches!(
                mistake,
                Mistake::DrawsDoNotWait | Mistake::UploadsDoNotWait | Mistake::ReadWhenRun
            );
            // The level is then a mixture of two states, and no hash covers that. As soon as one
            // covers what should be there, nobody can tell. Measured: 44 of 100.
            let is_mixed = mistake == Mistake::OnlyTheLastWrite;
            let limit = if is_mixed { 50 } else { NO_HASH };
            assert!(
                is_race || tally.is_enough(limit),
                "{name}: too much is open"
            );
        }
        assert!(changed > 0, "{mistake:?}: it never matters");
    }
}
