//! Compares the checker with an exact judge of small recordings. A certain answer that some run
//! contradicts is a failure, without any exception.
//!
//! `CASES=0..100000 cargo test --release -p ugv-contents --test small -- --nocapture`
//!
//! `FILES=some/folder cargo test -p ugv-contents --test small files -- --ignored --nocapture`

mod exact;

use exact::{Judged, Unjudged, judge};
use std::collections::BTreeMap;
use std::path::Path;
use ugv_contents::{Outcome, Recording, check_each};

/// What the checker says that is not so in every run.
fn complaints(text: &str) -> Result<Vec<String>, Unjudged> {
    let recording = Recording::read("t", text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let mut said = Vec::new();
    check_each(recording, &mut |read| said.push(read));
    let mut found = Vec::new();
    let judged = match judge(text, true) {
        Err(Unjudged::Incomplete) => {
            // Without these records, nothing is wrong for certain.
            for read in said {
                if let Outcome::Wrong(_) = read.outcome {
                    let what = format!("{:?}, but the recording is incomplete", read.outcome);
                    found.push(format!("line {}: {what}", read.line));
                }
            }
            return Ok(found);
        }
        judged => judged?,
    };
    for read in said {
        let key = (read.line, read.submitted, read.texture, read.level);
        let Some(all) = judged.get(&key) else {
            continue;
        };
        let is_wrong = match read.outcome {
            Outcome::Right => all.not_right,
            Outcome::Wrong(_) => all.not_wrong,
            Outcome::Open(_) => false,
        };
        if is_wrong {
            found.push(format!(
                "line {}, texture {}, level {}: {:?}, but {all:?}",
                read.line, read.texture, read.level, read.outcome
            ));
        }
    }
    Ok(found)
}

/// What the judge says about each read.
fn words(all: Judged) -> &'static str {
    match (all.not_right, all.not_wrong) {
        (false, _) => "right",
        (true, false) => "wrong",
        (true, true) => "open",
    }
}

/// Judges all recordings in a folder.
#[test]
#[ignore = "needs a folder"]
fn files() {
    let folder = std::env::var("FILES").expect("FILES=folder");
    let mut open = vec![Path::new(&folder).to_owned()];
    while let Some(path) = open.pop() {
        if path.is_dir() {
            let mut inside: Vec<_> = std::fs::read_dir(&path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            inside.sort();
            inside.reverse();
            open.extend(inside);
            continue;
        }
        if path.extension().is_none_or(|end| end != "jsonl") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy();
        let text = std::fs::read_to_string(&path).unwrap();
        let recording = match Recording::read("t", text.as_bytes()) {
            Ok(recording) => recording,
            Err(e) => {
                println!("        {name}: refused: {e}");
                continue;
            }
        };
        let mut said = Vec::new();
        check_each(recording, &mut |read| said.push(read));
        let judged = judge(&text, true);
        let is_bad = complaints(&text).is_ok_and(|all| !all.is_empty());
        let said: Vec<String> = said
            .iter()
            .map(|read| format!("{:?}", read.outcome))
            .collect();
        let judged = match judged {
            Ok(all) => all
                .values()
                .map(|all| words(*all))
                .collect::<Vec<_>>()
                .join(", "),
            Err(why) => format!("{why:?}"),
        };
        let mark = if is_bad { "FOUND  " } else { "       " };
        println!(
            "{mark} {name}: says {}; the judge: {judged}",
            said.join(", ")
        );
    }
}

/// Numbers that look random and are the same each time.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d_4c95_7f2d)
    }

    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((x ^ x >> 31) % end as u64).unwrap()
    }

    fn one<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

const ALL: [&str; 9] = [
    "textures",
    "writes",
    "fills",
    "gpu-writes",
    "submissions",
    "write-backs",
    "reads",
    "waits",
    "fences",
];

/// Writes a recording from lines without braces, with `'` for `"`.
fn recording(lines: &[String], contains: &[&str], has_an_end: bool) -> String {
    let names: Vec<String> = contains.iter().map(|name| format!("\"{name}\"")).collect();
    let mut text = format!(
        "{{\"ugv_contents\":1,\"contains\":[{}]}}\n",
        names.join(",")
    );
    for line in lines {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        let comma = if rest.is_empty() { "" } else { "," };
        let rest = rest.replace('\'', "\"");
        text += &format!("{{\"type\":\"{kind}\"{comma}{rest}}}\n");
    }
    if has_an_end {
        text += &format!("{{\"type\":\"end\",\"records\":{}}}\n", lines.len());
    }
    text
}

/// What was looked at, and what was found.
#[derive(Default)]
struct Tally {
    judged: u64,
    skipped: BTreeMap<String, u64>,
    /// For each kind of complaint: how many, and the shortest recording.
    bad: BTreeMap<String, (u64, String)>,
}

impl Tally {
    fn look(&mut self, name: &str, text: &str) {
        match complaints(text) {
            Err(why) => *self.skipped.entry(format!("{why:?}")).or_default() += 1,
            Ok(found) => {
                self.judged += 1;
                for what in found {
                    let kind = what.split_once(": ").unwrap().1.to_owned();
                    let entry = self.bad.entry(kind).or_default();
                    entry.0 += 1;
                    if entry.1.is_empty() || text.len() < entry.1.len() {
                        entry.1 = format!("{name}: {what}\n{text}");
                    }
                }
            }
        }
    }

    fn finish(self, name: &str) {
        println!(
            "{name}: {} judged, not judged: {:?}",
            self.judged, self.skipped
        );
        let all: Vec<String> = self
            .bad
            .iter()
            .map(|(kind, (count, text))| format!("CONTRADICTION {count}: {kind}\n{text}"))
            .collect();
        assert!(all.is_empty(), "{}", all.join("\n"));
        assert!(self.judged > 0);
    }
}

/// The short ones: each step is a few lines that belong together. All textures but the third lie
/// on the same range.
const STEPS: [&str; 15] = [
    "written 'start':0,'bytes':100",
    "written 'start':0,'bytes':100,'possible':true",
    "written 'start':0,'bytes':100,'zeros':true",
    "hash 'start':0,'bytes':100,'hash':'a'",
    "hash 'start':0,'bytes':100,'hash':'b'",
    "hash 'start':0,'bytes':100,'zeros':true",
    "filled 'texture':1,'levels':[0,0],'from':'memory','queue':0",
    "gpu-written 'texture':2,'levels':[0,0],'queue':0",
    "read-back 'texture':2,'level':0,'stage':1,'queue':0;S;written-back 'stage':1",
    "filled 'texture':1,'levels':[0,0],'from':'zeros','queue':0",
    "filled 'texture':1,'levels':[0,0],'from':{'texture':3,'level':0},'queue':0",
    "filled 'texture':3,'levels':[0,0],'from':'memory','queue':0",
    "written 'start':200,'bytes':100",
    "hash 'start':200,'bytes':100,'hash':'a'",
    "written 'start':0,'bytes':100,'queue':0;S",
];

fn short(steps: &[usize], contains: &[&str]) -> String {
    let mut lines = vec![
        "texture 'id':1,'levels':[[0,100]]".to_owned(),
        "texture 'id':2,'levels':[[0,100]]".to_owned(),
        "texture 'id':3,'levels':[[200,100]]".to_owned(),
    ];
    let mut submission = 0;
    let mut submit = |lines: &mut Vec<String>| {
        submission += 1;
        lines.push(format!("submitted 'queue':0,'submission':{submission}"));
        lines.push(format!(
            "fence-completed 'queue':0,'submission':{submission}"
        ));
    };
    for step in steps {
        for line in STEPS[*step].split(';') {
            if line == "S" {
                submit(&mut lines);
            } else {
                lines.push(line.to_owned());
            }
        }
    }
    lines.push("read 'texture':1,'levels':[0,0],'queue':0".to_owned());
    submit(&mut lines);
    recording(&lines, contains, true)
}

fn seeds(standard: u64) -> std::ops::Range<u64> {
    let given = std::env::var("CASES").ok();
    let given = given.and_then(|given| {
        let (from, to) = given.split_once("..")?;
        Some(from.parse().ok()?..to.parse().ok()?)
    });
    given.unwrap_or(0..standard)
}

/// All recordings with so many steps, or only one in some.
fn all_short(length: usize, one_in: u64, contains: &[&str], tally: &mut Tally) {
    let count = STEPS.len().pow(u32::try_from(length).unwrap());
    let mut c = Rng::new(length as u64);
    for number in 0..count {
        if one_in > 1 && c.below(usize::try_from(one_in).unwrap()) > 0 {
            continue;
        }
        let mut rest = number;
        let steps: Vec<usize> = (0..length)
            .map(|_| {
                let step = rest % STEPS.len();
                rest /= STEPS.len();
                step
            })
            .collect();
        tally.look(&format!("{steps:?}"), &short(&steps, contains));
    }
}

#[test]
fn all_short_recordings() {
    let more = std::env::var_os("LONG").is_some();
    for lacks in ["", "write-backs"] {
        let contains: Vec<&str> = ALL.into_iter().filter(|name| *name != lacks).collect();
        let mut tally = Tally::default();
        for length in 1..=3 {
            all_short(length, if more { 1 } else { 3 }, &contains, &mut tally);
        }
        all_short(4, if more { 1 } else { 100 }, &contains, &mut tally);
        all_short(5, if more { 20 } else { 3000 }, &contains, &mut tally);
        tally.finish(&format!("short ones, lacks '{lacks}'"));
    }
}

/// A recording that is still written.
struct Script {
    lines: Vec<String>,
    submissions: [u64; 3],
    /// Work that was not submitted yet.
    waiting: [bool; 3],
    /// Submissions without a fence, for each queue.
    open: [Vec<u64>; 3],
    /// Stages with a copy of a level that was finished.
    backs: Vec<u64>,
    staged: bool,
}

impl Script {
    fn add(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    fn work(&mut self, line: &str, queue: usize) {
        self.lines.push(format!("{line},'queue':{queue}"));
        self.waiting[queue] = true;
    }

    fn submit(&mut self, queue: usize) {
        self.submissions[queue] += 1;
        let submission = self.submissions[queue];
        self.add(format!(
            "submitted 'queue':{queue},'submission':{submission}"
        ));
        self.open[queue].push(submission);
        self.waiting[queue] = false;
    }

    /// All before one submission is finished.
    fn fence(&mut self, queue: usize) {
        if let Some(submission) = self.open[queue].pop() {
            self.open[queue].clear();
            self.add(format!(
                "fence-completed 'queue':{queue},'submission':{submission}"
            ));
        }
    }
}

/// A random recording of a few steps.
fn random(seed: u64) -> String {
    let mut c = Rng::new(seed);
    let queues = c.one(&[1, 1, 1, 2, 2, 3]);
    let mut s = Script {
        lines: Vec::new(),
        submissions: [0; 3],
        waiting: [false; 3],
        open: Default::default(),
        backs: Vec::new(),
        staged: false,
    };
    // Up to three textures. Halves of ranges make it slower, so they are not in all.
    let has_halves = c.below(3) == 0;
    let loose = c.below(5) == 0;
    let ranges: &[&str] = if has_halves {
        &["[0,100]", "[0,50]", "[50,50]", "[200,100]", "[200,50]"]
    } else {
        &["[0,100]", "[0,100]", "[200,100]"]
    };
    let count = c.below(3) + 1;
    let mut sizes = Vec::new();
    for id in 1..=count {
        let range = c.one(ranges);
        sizes.push(range.ends_with(",50]"));
        let loose = if loose && c.below(3) > 0 {
            ",'loose':true"
        } else {
            ""
        };
        let older = if c.below(12) == 0 {
            ",'older':true"
        } else {
            ""
        };
        s.add(format!(
            "texture 'id':{id},'levels':[{range}]{loose}{older}"
        ));
    }
    let taste: Vec<usize> = (0..16).map(|_| c.one(&[0, 1, 1, 3])).collect();
    let steps = c.below(9) + 2;
    let hashes = c.one(&[1, 2, 2, 3]);
    for _ in 0..steps {
        let range = c.one(ranges);
        let (start, bytes) = range[1..range.len() - 1].split_once(',').unwrap();
        let place = format!("'start':{start},'bytes':{bytes}");
        let queue = c.below(queues);
        let texture = c.below(count) + 1;
        let level = format!("'texture':{texture},'levels':[0,0]");
        let part = if c.below(12) == 0 {
            ",'part':'some'"
        } else {
            ""
        };
        let total: usize = taste.iter().sum();
        let mut at = c.below(total.max(1));
        let step = taste.iter().position(|weight| {
            let is_here = at < *weight;
            at = at.saturating_sub(*weight);
            is_here
        });
        match step.unwrap_or(0) {
            0 | 1 => s.add(format!("written {place}")),
            2 => s.add(format!("written {place},'possible':true")),
            3 => s.add(format!("written {place},'zeros':true")),
            4 | 5 => {
                let hash = &["'a'", "'b'", "'c'"][c.below(hashes)];
                s.add(format!("hash {place},'hash':{hash}"));
            }
            6 => {
                let zeros = c.below(3) > 0;
                s.add(format!("hash {place},'zeros':{zeros}"));
            }
            7 | 8 => s.work(&format!("filled {level}{part},'from':'memory'"), queue),
            9 => {
                let from = c.one(&["'zeros'", "'nothing'", "'memory-when-run'"]);
                s.work(&format!("filled {level},'from':{from}"), queue);
            }
            10 => {
                let from = c.one(&["", "", ",'from':'zeros'"]);
                s.work(&format!("gpu-written {level}{part}{from}"), queue);
            }
            11 => {
                let source = c.below(count) + 1;
                if sizes[source - 1] == sizes[texture - 1] && source != texture {
                    let kind = c.one(&["filled", "filled", "gpu-written"]);
                    let from = format!("'from':{{'texture':{source},'level':0}}");
                    s.work(&format!("{kind} {level}{part},{from}"), queue);
                }
            }
            12 => {
                let stage = s.lines.len() as u64;
                let back = format!("read-back 'texture':{texture},'level':0,'stage':{stage}");
                s.work(&back, queue);
                s.submit(queue);
                if c.below(6) > 0 {
                    s.fence(queue);
                }
                if c.below(3) > 0 {
                    s.add(format!("written-back 'stage':{stage}"));
                } else {
                    s.backs.push(stage);
                }
            }
            13 => {
                if let Some(stage) = s.backs.pop() {
                    s.add(format!("written-back 'stage':{stage}"));
                } else if s.staged {
                    s.work(&format!("filled {level},'from':{{'stage':0}}"), queue);
                } else {
                    s.add(format!("staged 'stage':0,{place}"));
                    s.staged = true;
                }
            }
            14 => {
                let more = c.one(&["", "", ",'possible':true", ",'zeros':true"]);
                s.work(&format!("written {place}{more}"), queue);
                if c.below(3) > 0 {
                    s.submit(queue);
                }
                if c.below(2) == 0 {
                    s.fence(queue);
                }
            }
            _ => {
                let other = c.below(queues);
                if other != queue && s.waiting[other] {
                    s.submit(other);
                }
                if other != queue && s.submissions[other] > 0 {
                    let submission = s.submissions[other];
                    // The last one can be missing.
                    let submission = submission + u64::from(c.below(12) == 0);
                    s.add(format!(
                        "queue-waits 'queue':{queue},'for':{other},'submission':{submission}"
                    ));
                } else if s.waiting[queue] {
                    s.submit(queue);
                } else {
                    s.fence(queue);
                }
            }
        }
    }
    let queue = c.below(queues);
    for id in 1..=count {
        s.work(&format!("read 'texture':{id},'levels':[0,0]"), queue);
    }
    if c.below(3) == 0 {
        s.add("written 'start':0,'bytes':100".to_owned());
    }
    for other in 0..queues {
        if s.waiting[other] {
            s.submit(other);
        }
    }
    if c.below(4) == 0 {
        s.fence(queue);
        s.add("hash 'start':0,'bytes':100,'hash':'a'".to_owned());
    }
    let lacks = c.one(&[
        "",
        "",
        "",
        "",
        "write-backs",
        "write-backs",
        "waits",
        "fences",
    ]);
    let contains: Vec<&str> = ALL.into_iter().filter(|name| *name != lacks).collect();
    let end = c.below(8) > 0;
    if c.below(10) == 0 {
        // It was cut off.
        let keep = s.lines.len() - c.below(3);
        s.lines.truncate(keep);
    }
    recording(&s.lines, &contains, end)
}

#[test]
fn random_recordings() {
    let mut tally = Tally::default();
    for seed in seeds(400) {
        tally.look(&format!("seed {seed}"), &random(seed));
    }
    tally.finish("random ones");
}
