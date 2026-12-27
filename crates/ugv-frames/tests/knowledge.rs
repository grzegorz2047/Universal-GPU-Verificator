//! Whoever knows less may be less certain, but may never name another pass. This takes pairs in
//! which the right pass is named, and removes what the files know, bit by bit.

mod renderer;

use renderer::pairs::{KINDS, Kind, TOLD, Told, each, pair_that_tells};
use renderer::pixels::hash;
use renderer::{Fault, PASSES, Setup, render, render_like};
use serde_json::{Value, json};
use std::fmt::Write as _;
use ugv_frames::{Finding, Frames, Options, compare};

/// Two files. A line that is taken away stays as null, so that the others keep their numbers.
#[derive(Clone)]
struct Pair {
    files: [Vec<Value>; 2],
    /// The lines of A with the pass that has the fault.
    right: Vec<usize>,
    /// What was taken away until now.
    taken: Vec<Bit>,
}

/// Something that can be taken away: the side, the line and where it is in that. Or a frame.
type Bit = (usize, usize, String);

struct Luck(u64, u64);

impl Luck {
    fn below(&mut self, end: usize) -> usize {
        self.1 += 1;
        hash(self.0, self.1, 91) as usize % end.max(1)
    }
}

impl Pair {
    fn text(&self, side: usize) -> String {
        let mut text = String::new();
        for line in self.files[side].iter().filter(|line| !line.is_null()) {
            let mut line = line.clone();
            if let Some(reads) = line.get_mut("reads").and_then(Value::as_array_mut) {
                reads.retain(|read| !read.is_null());
            }
            let _ = writeln!(text, "{line}");
        }
        text
    }

    /// The findings that have the right pass, and those that have not.
    fn findings(&self) -> (Vec<Finding>, Vec<Finding>) {
        let [a, b] = [0, 1].map(|side| {
            let text = self.text(side);
            Frames::read("x", text.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"))
        });
        let Ok(comparison) = compare(&a, &b, &Options::default()) else {
            return (Vec::new(), Vec::new());
        };
        // Which number the pass has now in its frame.
        let numbers = self.right.iter().map(|line| {
            let frame = &self.files[0][*line]["frame"];
            let before = self.files[0][..=*line].iter();
            before
                .filter(|l| l["pass"].is_string() && l["frame"] == *frame)
                .count()
        });
        let numbers: Vec<usize> = numbers.collect();
        let findings = comparison
            .report
            .frames
            .into_iter()
            .flat_map(|frame| frame.begins);
        findings.partition(|finding| finding.in_a().iter().any(|n| numbers.contains(n)))
    }

    /// Everything that a line knows.
    fn bits(&self, side: usize, line: usize) -> Vec<Bit> {
        let mut bits = Vec::new();
        let mut add = |bit: String| bits.push((side, line, bit));
        let value = &self.files[side][line];
        let mut content = |at: &str, value: &Value| {
            if let Some(content) = value.get("content").and_then(Value::as_object) {
                add(format!("{at}/content"));
                content
                    .keys()
                    .for_each(|key| add(format!("{at}/content/{key}")));
            }
        };
        content("", value);
        for list in ["reads", "writes"] {
            for (i, one) in value[list].as_array().into_iter().flatten().enumerate() {
                content(&format!("/{list}/{i}"), one);
            }
        }
        for (i, read) in value["reads"].as_array().into_iter().flatten().enumerate() {
            if !read.is_null() {
                add(format!("/reads/{i}"));
                if read["possible"] != true {
                    add(format!("/reads/{i}/possible"));
                }
            }
        }
        for (i, write) in value["writes"].as_array().into_iter().flatten().enumerate() {
            if write.get("replaces").is_some() {
                add(format!("/writes/{i}/replaces"));
            }
        }
        if value.get("outside").is_some() {
            add("/outside".to_owned());
        }
        for key in [
            "name",
            "program",
            "built",
            "constants",
            "size",
            "format",
            "memory",
            "repeats",
        ] {
            if value.get(key).is_some() && value.get(key) != Some(&json!(false)) {
                add(format!("/{key}"));
            }
        }
        bits
    }

    fn take(&mut self, (side, line, bit): &Bit) {
        self.taken.push((*side, *line, bit.clone()));
        if bit == "frame" {
            return self.take_frame(*side, *line);
        }
        let value = &mut self.files[*side][*line];
        let (parent, key) = bit.rsplit_once('/').unwrap();
        match (parent, key) {
            (_, "outside") => *value = Value::Null,
            (_, "repeats") => value["repeats"] = false.into(),
            ("/reads", i) => {
                value["reads"][i.parse::<usize>().unwrap()] = Value::Null;
                value["more_reads"] = true.into();
            }
            (_, "possible") => {
                if let Some(read) = value.pointer_mut(parent).filter(|read| read.is_object()) {
                    read["possible"] = true.into();
                }
            }
            ("", "constants") => {
                // The promise says that all constants are listed.
                value.as_object_mut().unwrap().remove(key);
                self.files[*side][0]["repeats"] = false.into();
            }
            _ => {
                let Some(parent) = value.pointer_mut(parent).and_then(Value::as_object_mut) else {
                    return;
                };
                parent.remove(key);
                // Some mean nothing without another one.
                let with: &[&str] = match key {
                    "pixels" => &["nan", "infinite", "negative"],
                    "memory" => &["offset", "bytes"],
                    _ => &[],
                };
                with.iter().for_each(|key| _ = parent.remove(*key));
            }
        }
    }

    /// Takes a frame away. What was outside before frame 1 is not what there is before frame 2.
    fn take_frame(&mut self, side: usize, frame: usize) {
        let lines = &mut self.files[side];
        if !lines.iter().any(|line| line["frame"] == 3 - frame) {
            // A file without passes is none.
            return;
        }
        let mut written = Vec::new();
        for line in lines.iter_mut().filter(|line| line["frame"] == frame) {
            let writes = line["writes"].as_array().into_iter().flatten();
            written.extend(writes.map(|write| write["texture"].clone()));
            *line = Value::Null;
        }
        for line in lines.iter_mut().filter(|_| frame == 1) {
            if line
                .get("outside")
                .is_some_and(|texture| written.contains(texture))
            {
                *line = Value::Null;
            }
        }
    }

    /// Takes something away by chance. Half of it is near the pass that has the fault.
    fn step(&mut self, luck: &mut Luck) {
        let side = luck.below(2);
        let both = luck.below(2) == 0;
        if luck.below(60) == 0 {
            let frame = 1 + luck.below(2);
            self.take(&(side, frame, "frame".to_owned()));
            if both {
                self.take(&(1 - side, frame, "frame".to_owned()));
            }
            return;
        }
        let len = self.files[side].len();
        let line = if luck.below(2) == 0 {
            let right = self.right[luck.below(self.right.len())];
            (right + luck.below(20)).saturating_sub(6)
        } else {
            luck.below(len)
        };
        if line >= len {
            return;
        }
        let group = luck.below(4);
        let bits = self.bits(side, line).into_iter().filter(|(_, _, bit)| {
            let of = match bit {
                bit if bit.ends_with("/content") => 0,
                bit if bit.contains("/content/") => 1,
                bit if bit.starts_with("/reads") => 2,
                _ => 3,
            };
            of == group
        });
        let bits: Vec<Bit> = bits.collect();
        if bits.is_empty() {
            return;
        }
        let bit = bits[luck.below(bits.len())].clone();
        self.take(&bit);
        // The other file has the same lines, unless somebody wrote it in another way.
        let (_, line, bit) = bit;
        if both && self.files[0].len() == self.files[1].len() {
            let there = self.bits(1 - side, line).into_iter().find(|b| b.2 == bit);
            if let Some(bit) = there {
                self.take(&bit);
            }
        }
    }

    /// Whether nothing after this line needs what it wrote.
    fn is_unread(&self, side: usize, line: usize) -> bool {
        let lines = &self.files[side];
        let textures: Vec<&Value> = match &lines[line]["writes"] {
            Value::Array(writes) => writes.iter().map(|write| &write["texture"]).collect(),
            _ => vec![&lines[line]["outside"]],
        };
        !lines[line + 1..].iter().any(|later| {
            let reads = later["reads"].as_array().into_iter().flatten();
            let old = later["writes"].as_array().into_iter().flatten();
            let old = old.filter(|write| write["replaces"] != "all" || write["blends"] == true);
            reads
                .chain(old)
                .any(|one| textures.contains(&&one["texture"]))
        })
    }

    /// Makes the files smaller as long as a wrong pass is named.
    fn shrink(mut self) -> Self {
        let wrong = |pair: &Self| !pair.findings().1.is_empty();
        loop {
            let mut changed = false;
            for side in 0..2 {
                for line in (1..self.files[side].len()).rev() {
                    let value = &self.files[side][line];
                    let free = value.get("pass").is_some() || value.get("outside").is_some();
                    let mut less = self.clone();
                    less.files[side][line] = Value::Null;
                    let mine = side == 0 && self.right.contains(&line);
                    if free && !mine && self.is_unread(side, line) && wrong(&less) {
                        (self, changed) = (less, true);
                        continue;
                    }
                    for bit in self.bits(side, line) {
                        let mut less = self.clone();
                        less.take(&bit);
                        if less.text(side) != self.text(side) && wrong(&less) {
                            (self, changed) = (less, true);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // Textures that nobody speaks of.
        for lines in &mut self.files {
            for i in 0..lines.len() {
                let texture = lines[i]["texture"].to_string();
                let others = lines.iter().enumerate().filter(|(j, _)| *j != i);
                let used = others.map(|(_, line)| line.to_string());
                if lines[i].get("texture").is_some()
                    && !used.into_iter().any(|line| line.contains(&texture))
                {
                    lines[i] = Value::Null;
                }
            }
        }
        self
    }
}

/// Gives back everything whose loss is not needed to name a wrong pass.
fn fewest(first: &Pair, mut pair: Pair) -> Pair {
    let mut i = 0;
    while i < pair.taken.len() {
        let mut other = first.clone();
        let rest = pair.taken.iter().enumerate().filter(|(j, _)| *j != i);
        rest.for_each(|(_, bit)| other.take(bit));
        if other.findings().1.is_empty() {
            i += 1;
        } else {
            pair = other;
        }
    }
    pair
}

/// Follows a pair for some steps. Returns how many reports there were, how many still named the
/// pass, and the pair if a wrong one was named.
fn walk(mut pair: Pair, seed: u64, reports: usize) -> (usize, usize, Option<Pair>) {
    let first = pair.clone();
    let (mut luck, mut named) = (Luck(seed, 0), 0);
    for report in 0..reports {
        // More at once later on, or the files would stay nearly complete.
        for _ in 0..=report / 3 {
            pair.step(&mut luck);
        }
        let (right, wrong) = pair.findings();
        if !wrong.is_empty() {
            return (report + 1, named, Some(fewest(&first, pair)));
        }
        named += usize::from(!right.is_empty());
    }
    (reports, named, None)
}

/// A scene with a fault, and what is recorded of it.
type Case = (u64, usize, Fault, Kind, Told);

fn start((seed, pass, fault, kind, told): Case) -> Option<Pair> {
    let (setups, recorders) = pair_that_tells(kind, told, seed);
    let runs = setups.each_ref().map(render);
    if !setups[1].allows(pass, fault, &runs[1]) {
        return None;
    }
    let faults = vec![(pass, fault)];
    let bad = Setup {
        faults,
        ..setups[1].clone()
    };
    let bad = render_like(&bad, &runs[1]);
    let file = |i: usize, run: &renderer::Run| -> Vec<Value> {
        let text = recorders[i].write(run);
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let files = [file(0, &runs[0]), file(1, &bad)];
    let mut right = Vec::new();
    for frame in 1..=2 {
        let lines = files[0].iter().enumerate();
        let mut passes = lines.filter(|(_, l)| l["pass"].is_string() && l["frame"] == frame);
        right.push(passes.nth(pass).unwrap().0);
    }
    let pair = Pair {
        files,
        right,
        taken: Vec::new(),
    };
    let (right, wrong) = pair.findings();
    (!right.is_empty() && wrong.is_empty()).then_some(pair)
}

fn less_knowledge(first: u64, cases: u64, walks: u64, reports: usize) {
    // Chosen by the caller, as in `CASES=0..100`, to look for more.
    let given = std::env::var("CASES").ok().map(|text| {
        let (from, to) = text.split_once("..").expect("CASES=0..100");
        from.parse().unwrap()..to.parse().unwrap()
    });
    let work: Vec<u64> = given.unwrap_or(first..first + cases).collect();
    let results = each(&work, |seed| {
        let r = |i: u64, end: usize| hash(*seed, i, 90) as usize % end;
        // Gaps leave nothing to remove, as there the pass is hardly ever named.
        let kinds: Vec<Kind> = KINDS
            .into_iter()
            .filter(|kind| ![Kind::Gaps, Kind::LastFour].contains(kind))
            .collect();
        let case = (
            *seed,
            r(1, PASSES.len()),
            Fault::ALL[r(2, Fault::ALL.len())],
            kinds[r(3, kinds.len())],
            TOLD[r(4, 2)],
        );
        let pair = start(case);
        let walks = (0..walks).map(|i| walk(pair.clone()?, hash(*seed, i, 92), reports).into());
        (case, walks.collect::<Vec<Option<_>>>())
    });
    let (mut all, mut named, mut failed) = (0, 0, Vec::new());
    for (case, walks) in results {
        for (reports, right, wrong) in walks.into_iter().flatten() {
            all += reports;
            named += right;
            failed.extend(wrong.map(|pair| (case, pair)));
        }
    }
    println!("{all} reports with less knowledge, {named} still name the pass");
    println!("{} walks end with a wrong pass", failed.len());
    if std::env::var("DETAILS").is_ok() {
        for ((seed, pass, fault, kind, told), pair) in &failed {
            let words = pair.taken.iter().map(|(side, line, bit)| {
                let line = &pair.files[*side][*line];
                format!(
                    "{} {} {} {bit}",
                    ["A", "B"][*side],
                    line["frame"],
                    line["name"]
                )
            });
            let words: Vec<String> = words.collect();
            let named = pair.findings().1;
            let named = named.iter().flat_map(|finding| &finding.passes);
            let named: Vec<_> = named.map(|pass| (&pass.name, &pass.b)).collect();
            println!(
                "  scene {seed}: {} {} {fault:?} {kind:?} {told:?} {named:?} {words:?}",
                pass + 1,
                PASSES[*pass]
            );
        }
    }
    if let Some((case, pair)) = failed
        .into_iter()
        .min_by_key(|(_, pair)| pair.text(1).len())
    {
        let pair = pair.shrink();
        let names = |finding: &Finding| finding.passes.iter().map(|p| p.name.clone()).collect();
        let named: Vec<Vec<String>> = pair.findings().1.iter().map(names).collect();
        panic!(
            "{} has {:?}, but {named:?} is named with these two files:\n{}\n{}",
            PASSES[case.1],
            case.2,
            pair.text(0),
            pair.text(1)
        );
    }
    // It was about 86 of 100.
    assert!(named * 100 >= all * 75, "too little is named");
}

#[test]
fn who_knows_less_never_names_another_pass() {
    less_knowledge(90_000, 30, 1, 10);
}

#[test]
#[ignore = "takes minutes"]
fn full_less_knowledge() {
    less_knowledge(90_000, 300, 3, 12);
}
