//! Compares two frames and finds out where the damage begins.

use crate::diff::{GROWTH, LOUD, QUIET, State};
use crate::facts::{Facts, Frame, Input, NOTHING, Writers, same_built, show};
use crate::matching::matching;
use crate::read::{Frames, Kind, Pass};
use crate::report::{
    Compared, Comparison, Finding, FrameReport, MatchReport, Next, Options, Outside, PassNames,
    Range, Report, Scene, SideReport, What,
};
use std::collections::{BTreeMap, BTreeSet};

/// How often a difference has to grow in a pass to be called much worse.
const WORSE: f64 = 3.0;
/// So many outputs or reads are asked for at once.
const NEXT: usize = 4;
/// An output with no more pixels than this can jump, as a focus or a threshold does.
const FEW_PIXELS: u64 = 16;
/// If so many beginnings differ, and half of all, it is another scene.
const BEGINNINGS: usize = 3;
/// The report shows so many figures of each content.
const FIGURES: usize = 4;

/// Passes that are judged together: one node, or several in a loop.
struct Unit {
    nodes: Vec<usize>,
    /// It feeds the picture back into itself.
    turns: bool,
}

/// Why the output of a pass has other bytes.
#[derive(Clone)]
enum Bytes {
    /// It has another size or format, or comes from something that has.
    Shape,
    /// They begin here, in these words.
    Since(String),
}

/// What earlier frames left behind, by the numbers of the nodes.
#[derive(Default)]
struct Past {
    /// Loops that were named already.
    began: BTreeSet<usize>,
    /// Passes whose output has other bytes.
    bytes: BTreeMap<usize, Bytes>,
}

/// What came out for a unit.
#[derive(Default)]
struct Verdict {
    bad: bool,
    begins: bool,
    /// The first pass or content on the way that has other bytes.
    bytes: Option<Bytes>,
    /// That is a doubt.
    since: bool,
    /// All that read it are equal, so it does not matter for the picture.
    harmless: bool,
    /// A pass that is missing on one side, and causes this.
    instead: Option<usize>,
    /// A known input differs.
    explained: bool,
    /// How many inputs from outside of the unit are known.
    known: usize,
    doubts: Vec<String>,
    why: String,
    /// How suspicious it is: smaller numbers first, then larger growth.
    class: Option<(u8, f64)>,
}

/// Compares a good frame with a bad one, or several with the same numbers.
///
/// # Errors
///
/// If no frame is in both, or if hardly any pass can be matched.
pub fn compare(a: &Frames, b: &Frames, options: &Options) -> Result<Comparison, String> {
    let sides = [a, b];
    let frames = sides.map(|side| {
        let mut frames: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for (i, pass) in side.passes.iter().enumerate() {
            frames.entry(pass.frame).or_default().push(i);
        }
        frames
    });
    let mut notes = Vec::new();
    let mut pairs: Vec<[u64; 2]> = frames[0]
        .keys()
        .filter(|n| frames[1].contains_key(n))
        .map(|n| [*n, *n])
        .collect();
    if pairs.is_empty() {
        let first = frames
            .each_ref()
            .map(|frames| *frames.keys().next().expect("there is a pass"));
        if frames.iter().any(|frames| frames.len() > 1) {
            return Err(
                "no number of a frame is in both files, so nobody knows which ones belong \
                        together"
                    .to_owned(),
            );
        }
        notes.push(format!(
            "frame {} of A is compared with frame {} of B, as each file has only one",
            first[0], first[1]
        ));
        pairs.push(first);
    }
    let only = frames.each_ref().map(|frames| frames.len() - pairs.len());
    if only != [0, 0] {
        notes.push(format!(
            "frames that only one side has: {} in A, {} in B",
            only[0], only[1]
        ));
    }
    let mut frame = Frame {
        sides,
        tolerance: &options.tolerance,
        nodes: Vec::new(),
        node_of: sides.map(|side| vec![None; side.passes.len()]),
        exact: false,
        first: 0,
        contents: BTreeMap::new(),
        other_number: false,
    };
    let (mut reports, mut past) = (Vec::new(), Past::default());
    let (mut matched, mut all) = (0, 0);
    for pair in pairs {
        let passes = [0, 1].map(|side| frames[side][&pair[side]].as_slice());
        frame.first = frame.nodes.len();
        frame.nodes.extend(matching(sides, passes));
        for (number, node) in frame.nodes.iter().enumerate().skip(frame.first) {
            for side in [0, 1] {
                for pass in node.side(side) {
                    frame.node_of[side][*pass] = Some(number);
                }
            }
            if !node.a.is_empty() && !node.b.is_empty() {
                matched += node.a.len().min(node.b.len());
            }
        }
        all += passes[0].len().min(passes[1].len());
        frame.exact = frame.is_exact();
        let numbered = |side: usize| passes[side].iter().all(|p| sides[side].passes[*p].numbered);
        frame.other_number = pair[0] != pair[1] || !numbered(0) || !numbered(1);
        let mut report = judge(&mut frame, passes, options, &mut past);
        report.frame = pair;
        reports.push(report);
    }
    if matched * 5 < all {
        return Err(format!(
            "only {matched} of {all} passes can be matched, so nothing can be said. A `name` or a \
             `program` that is the same on both sides helps most"
        ));
    }
    let [a, b] = [0, 1].map(|i| SideReport {
        name: sides[i].name.clone(),
        frames: frames[i].len(),
        passes: sides[i].passes.len(),
        notes: sides[i].notes.clone(),
    });
    let tolerance = options.tolerance;
    Ok(Comparison {
        report: Report {
            a,
            b,
            frames: reports,
            notes,
            tolerance,
        },
    })
}

/// Finds loops, and puts the units into an order in which each comes after those that it reads.
fn units(facts: &[Facts], first: usize) -> Vec<Unit> {
    let next: Vec<Vec<usize>> = facts
        .iter()
        .map(|facts| {
            facts
                .before
                .iter()
                .chain(&facts.back)
                .map(|n| n - first)
                .collect()
        })
        .collect();
    let (mut number, mut low) = (vec![usize::MAX; facts.len()], vec![0; facts.len()]);
    let (mut stack, mut on, mut count) = (Vec::new(), vec![false; facts.len()], 0);
    let mut units = Vec::new();
    for start in 0..facts.len() {
        if number[start] != usize::MAX {
            continue;
        }
        // The nodes on the way, and how many of their neighbours were visited.
        let mut way = vec![(start, 0)];
        while let Some((node, at)) = way.pop() {
            if at == 0 {
                (number[node], low[node]) = (count, count);
                count += 1;
                stack.push(node);
                on[node] = true;
            } else {
                low[node] = low[node].min(low[next[node][at - 1]]);
            }
            let mut at = at;
            let mut deeper = None;
            while deeper.is_none() && at < next[node].len() {
                let other = next[node][at];
                at += 1;
                if number[other] == usize::MAX {
                    deeper = Some(other);
                } else if on[other] {
                    low[node] = low[node].min(number[other]);
                }
            }
            if let Some(other) = deeper {
                way.push((node, at));
                way.push((other, 0));
                continue;
            }
            if low[node] == number[node] {
                let from = stack
                    .iter()
                    .rposition(|n| *n == node)
                    .expect("it is on the stack");
                let mut nodes = stack.split_off(from);
                nodes.iter().for_each(|n| on[*n] = false);
                nodes.sort_unstable();
                let turns = nodes.len() > 1 || next[node].contains(&node);
                nodes.iter_mut().for_each(|n| *n += first);
                units.push(Unit { nodes, turns });
            }
        }
    }
    units
}

struct Judge<'a, 'b> {
    frame: &'b Frame<'a>,
    facts: Vec<Facts>,
    units: Vec<Unit>,
    /// The unit of each node.
    unit_of: Vec<usize>,
    /// The nodes of this frame that read what each node writes.
    read_by: Vec<BTreeSet<usize>>,
    /// The largest difference that is known in or before each unit, and where.
    trouble: Vec<(f64, usize)>,
}

fn judge(
    frame: &mut Frame<'_>,
    passes: [&[usize]; 2],
    options: &Options,
    past: &mut Past,
) -> FrameReport {
    let first = frame.first;
    let nodes = first..frame.nodes.len();
    let mut outputs: Vec<_> = nodes.map(|n| frame.outputs(n)).collect();
    frame.arranged(&mut outputs);
    let writers = Writers::new(frame.sides, passes);
    let numbered = outputs.into_iter().enumerate();
    let facts: Vec<Facts> = numbered
        .map(|(i, o)| frame.facts(first + i, o, &writers))
        .collect();
    let units = units(&facts, first);
    let mut unit_of = vec![0; facts.len()];
    for (i, unit) in units.iter().enumerate() {
        unit.nodes.iter().for_each(|n| unit_of[n - first] = i);
    }
    let mut read_by = vec![BTreeSet::new(); facts.len()];
    for (i, facts) in facts.iter().enumerate() {
        let from = facts.inputs.iter().flat_map(|input| &input.from);
        for from in from.filter(|from| **from >= first && **from != first + i) {
            read_by[from - first].insert(first + i);
        }
    }
    let mut all = Judge {
        read_by,
        frame,
        facts,
        units,
        unit_of,
        trouble: Vec::new(),
    };
    let mut verdicts: Vec<Verdict> = Vec::new();
    for i in 0..all.units.len() {
        let verdict = all.unit(i, past);
        if let Some(bytes) = &verdict.bytes {
            let nodes = all.units[i].nodes.iter();
            past.bytes.extend(nodes.map(|n| (*n, bytes.clone())));
        }
        verdicts.push(verdict);
    }
    let mut report = FrameReport::default();
    for (n, node) in frame.nodes.iter().enumerate().skip(first) {
        let (passes, how, certain) = (frame.names(n), node.how, node.certain);
        report.matches.push(MatchReport {
            passes,
            how,
            certain,
        });
    }
    for (i, facts) in all.facts.iter().enumerate() {
        report.outputs += facts.outputs.len();
        report.differ += usize::from(facts.bad());
        report.contents.extend(all.written(first + i));
    }
    report.known = report.contents.len();
    report.outside = all.outside();
    report.other_shape = all.shapes();
    for (unit, verdict) in all.units.iter().zip(&verdicts) {
        let clear = unit.nodes.iter().all(|n| all.kind(*n) == Kind::Clear);
        let known = unit
            .nodes
            .iter()
            .any(|n| all.facts(*n).output().ratio().is_some());
        let complete = unit
            .nodes
            .iter()
            .all(|n| all.facts(*n).complete == [true; 2]);
        let before = || unit.nodes.iter().flat_map(|n| &all.facts(*n).before);
        let mut before = before().filter(|n| !unit.nodes.contains(n));
        let good = before.all(|n| {
            // A small difference that a pass makes larger is no other beginning.
            let trouble = all.trouble[all.unit_of[n - first]].0;
            all.facts(*n).good() && trouble <= QUIET
        });
        if !clear && known && complete && good && !verdict.explained {
            report.beginnings[0] += 1;
            report.beginnings[1] += usize::from(verdict.bad && !verdict.harmless);
        }
    }
    let [beginnings, bad] = report.beginnings;
    report.scene = if options.same_scene || report.differ == 0 {
        Scene::Same
    } else if bad >= BEGINNINGS && bad * 2 >= beginnings {
        Scene::Another
    } else if !all.frame.witness() {
        Scene::NotKnown
    } else {
        Scene::Same
    };
    if report.scene != Scene::Another {
        all.findings(&verdicts, &mut report);
        for (unit, verdict) in all.units.iter().zip(&verdicts) {
            if verdict.begins && unit.turns {
                past.began.extend(&unit.nodes);
            }
        }
    }
    if report.scene == Scene::NotKnown {
        report.begins.clear();
        report.worse.clear();
        all.without_witness(&verdicts, &mut report);
    }
    all.unchecked(&mut report);
    report
}

impl Judge<'_, '_> {
    fn facts(&self, node: usize) -> &Facts {
        &self.facts[node - self.frame.first]
    }

    /// Both passes, if there is one on each side.
    fn pair(&self, node: usize) -> Option<(&Pass, &Pass)> {
        let (a, b) = self.frame.nodes[node].pair()?;
        Some((self.frame.pass(0, a), self.frame.pass(1, b)))
    }

    fn kind(&self, node: usize) -> Kind {
        let node = &self.frame.nodes[node];
        let side = usize::from(node.a.is_empty());
        self.frame.pass(side, node.side(side)[0]).kind
    }

    /// The inputs of a unit that do not come from the unit itself in this frame.
    fn entering(&self, unit: &Unit) -> Vec<&Input> {
        let inputs = unit.nodes.iter().flat_map(|n| &self.facts(*n).inputs);
        let inside = |input: &&Input| {
            input.by_passes
                && !input.from.is_empty()
                && input.from.iter().all(|n| unit.nodes.contains(n))
        };
        inputs.filter(|input| !inside(input)).collect()
    }

    /// Whether a loop got this from its own last turn, and that is where it began already.
    fn began_there(&self, unit: &Unit, input: &Input, began: &BTreeSet<usize>) -> bool {
        unit.turns
            && !input.back.is_empty()
            && input.back.iter().all(|n| unit.nodes.contains(n))
            && input.from.iter().all(|n| began.contains(n))
    }

    /// Where the other bytes of some inputs come from.
    fn bytes(&self, inputs: &[&Input], past: &Past) -> Option<Bytes> {
        let mut found = None;
        for input in inputs
            .iter()
            .filter(|input| !matches!(input.state, State::Equal))
        {
            let outside = input
                .outside
                .iter()
                .filter(|(_, state)| state.other_bytes());
            let outside = outside.map(|(number, _)| {
                Bytes::Since(format!("{} from outside", self.frame.outside_name(*number)))
            });
            let from = input.from.iter().filter_map(|n| past.bytes.get(n).cloned());
            for bytes in outside.chain(from) {
                if matches!(bytes, Bytes::Since(_)) {
                    return Some(bytes);
                }
                found = Some(bytes);
            }
        }
        found
    }

    /// The nodes of this frame that read what these write, and whether all of them are known to
    /// leave the same bytes as in A.
    fn readers(&self, unit: &Unit) -> (Vec<usize>, bool) {
        let all = unit
            .nodes
            .iter()
            .flat_map(|n| &self.read_by[n - self.frame.first]);
        let all: BTreeSet<usize> = all.copied().collect();
        let readers = all.into_iter().filter(|n| !unit.nodes.contains(n));
        let readers: Vec<usize> = readers.collect();
        let equal = readers.iter().all(|n| self.facts(*n).equal());
        let equal = equal && !readers.is_empty();
        (readers, equal)
    }

    fn unit(&mut self, number: usize, past: &Past) -> Verdict {
        let unit = &self.units[number];
        let mut verdict = Verdict::default();
        let mut doubts = Vec::new();
        let outputs = || unit.nodes.iter().map(|n| self.facts(*n));
        verdict.bad = outputs().any(Facts::bad);
        let output = outputs()
            .map(Facts::output)
            .reduce(State::worse)
            .unwrap_or(State::Unknown);
        let ratio = output.ratio().unwrap_or(0.0);
        // What happened before.
        let before = outputs().flat_map(|facts| &facts.before);
        let before: BTreeSet<usize> = before
            .map(|n| self.unit_of[n - self.frame.first])
            .filter(|u| *u != number)
            .collect();
        let worst = before.iter().map(|u| self.trouble[*u]);
        let worst = worst.fold((0.0, number), |x, y| if y.0 > x.0 { y } else { x });
        // Something in another place is far off, whatever its content is.
        let moved = outputs().any(Facts::moved);
        let own_ratio = if moved { f64::INFINITY } else { ratio };
        let trouble = if own_ratio > worst.0 {
            (own_ratio, number)
        } else {
            worst
        };
        // The inputs.
        let inputs = self.entering(unit).into_iter();
        let (own, inputs): (Vec<_>, Vec<_>) =
            inputs.partition(|input| self.began_there(unit, input, &past.began));
        let bytes_before = self.bytes(&inputs, past);
        let place = |input: &Input| format!("{} ({})", input.slot, input.texture);
        let (mut equal, mut most, mut not_finite, mut one_colour, mut dots) =
            (true, 0.0, 0.0, false, false);
        for input in &inputs {
            equal &= matches!(input.state, State::Equal);
            most = f64::max(most, input.state.ratio().unwrap_or(0.0));
            if input.state.ratio().is_some() && !input.possible {
                verdict.known += 1;
                verdict.explained |= input.state.differs();
                if let Some(diff) = input.state.diff() {
                    not_finite = f64::max(not_finite, share_not_finite(&input.state));
                    one_colour |= diff.one_colour;
                    dots |= other_neighbours(&input.state);
                }
            }
            if input.state.clean() && input.doubt.is_none() {
                verdict.instead = verdict
                    .instead
                    .or(input.wired.as_ref().and_then(|w| w.instead));
                continue;
            }
            doubts.push(match (&input.doubt, &input.state) {
                _ if input.possible => format!(
                    "{} is perhaps not used, and it is not known to be the same",
                    place(input)
                ),
                (Some(doubt), _) => format!("{}: {doubt}", place(input)),
                (None, State::Few(_)) if input.whole => format!(
                    "{} is a buffer or has whole numbers, and only an equal hash shows that it is \
                     the same",
                    place(input)
                ),
                (None, State::Few(_)) if input.state.other_bytes() => format!(
                    "{} has other bytes, and nobody knows how much it differs",
                    place(input)
                ),
                (None, State::Few(_)) => format!(
                    "too few figures of {} are known on both sides to say that it is the same",
                    place(input)
                ),
                (None, State::Unknown) => format!("nobody knows the content of {}", place(input)),
                (None, State::Differs(_)) => format!("{} differs, too", place(input)),
                _ => format!(
                    "{} differs a little, {:.1} of the tolerance",
                    place(input),
                    input.state.ratio().unwrap_or(0.0)
                ),
            });
        }
        for node in &unit.nodes {
            if self.frame.nodes[*node].crossed {
                let readers = self.readers(unit).0;
                let readers = readers.iter().take(2).map(|n| self.words(*n));
                doubts.push(format!(
                    "another pass of A fits better. Perhaps {} binds what they write in another order",
                    readers.collect::<Vec<_>>().join(" or ")
                ));
            } else if !self.frame.nodes[*node].certain {
                doubts.push("it is not certain that these passes belong together".to_owned());
            }
            for (side, complete) in ["A", "B"].iter().zip(self.facts(*node).complete) {
                if !complete {
                    doubts.push(format!(
                        "the list of what it reads is not complete in {side}"
                    ));
                }
            }
            if self
                .facts(*node)
                .outputs
                .iter()
                .any(|output| output.unclear)
            {
                doubts.push("nobody knows whether both write the same part".to_owned());
            }
            if let Some((a, b)) = self.pair(*node)
                && a.writes.len() != b.writes.len()
            {
                doubts.push("the two do not have the same number of outputs".to_owned());
            }
        }
        if let (Some(Bytes::Since(first)), false) = (&bytes_before, verdict.explained) {
            verdict.since = true;
            doubts.push(format!("the bytes differ already since {first}"));
        } else if worst.0 > QUIET && !verdict.explained {
            let node = self.units[worst.1].nodes[0];
            doubts.push(format!(
                "an earlier difference, in {}, may be the reason",
                self.words(node)
            ));
        }
        let loud = ratio >= LOUD || moved || self.frame.exact;
        let needed = LOUD + GROWTH * most;
        if verdict.bad && loud && !moved && !self.frame.exact && ratio < needed && doubts.is_empty()
        {
            doubts.push(format!(
                "an input differs by {most:.1} of the tolerance, and this pass may have made that larger"
            ));
        }
        let (readers, unharmed) = self.readers(unit);
        if verdict.bad && !equal && outputs().any(|facts| facts.can_jump(FEW_PIXELS)) {
            doubts.push(
                "an output with one value can jump if an input differs a little, such as a \
                 threshold or a focus"
                    .to_owned(),
            );
        }
        verdict.harmless = verdict.bad && unharmed;
        if verdict.harmless {
            doubts.push("all that read this leave the same bytes as in A".to_owned());
        } else if moved && !outputs().any(|facts| facts.differs()) {
            let knows = |n: &usize| {
                self.pair(*n)
                    .is_none_or(|(a, b)| a.constants != b.constants)
            };
            if let Some(reader) = readers.iter().find(|n| knows(n)) {
                doubts.push(format!(
                    "{} has other constants, too, and may know the other place",
                    self.words(*reader)
                ));
            }
        }
        doubts.dedup();
        // The verdict.
        let certain = doubts.is_empty() && !verdict.explained;
        let pairs = || unit.nodes.iter().map(|n| self.pair(*n));
        let same = pairs().all(|pair| {
            pair.is_some_and(|(a, b)| {
                a.constants == b.constants && a.program == b.program && a.programs == b.programs
            })
        });
        let bytes = same && equal && output.other_bytes();
        let built = self.frame.repeats() && pairs().flatten().all(|(a, b)| same_built(a, b));
        let shape = || outputs().any(Facts::other_shape);
        verdict.bytes = match bytes_before {
            Some(bytes) => Some(bytes),
            None if output.other_bytes() || outputs().any(Facts::other_bytes) => {
                Some(Bytes::Since(self.since(unit.nodes[0])))
            }
            None => shape().then_some(Bytes::Shape),
        };
        if certain && verdict.bad && loud {
            verdict.begins = true;
            verdict.why = if verdict.instead.is_some() {
                "only one side has the first of these passes. It gets the right content, and leaves \
                 another one than the second pass reads in the other file. One of the two is wrong"
                    .to_owned()
            } else if moved {
                "no input shows a difference, but the output goes to another place".to_owned()
            } else if own.iter().any(|input| !input.state.clean()) {
                "no input shows a difference but what it left itself in the last frame, where it \
                 began already"
                    .to_owned()
            } else {
                "no input shows a difference, but the output does".to_owned()
            };
        } else if certain && bytes && built {
            verdict.begins = true;
            verdict.why = "all inputs have equal bytes and the same program really runs, but the \
                           output has other bytes"
                .to_owned();
        } else if verdict.bad || verdict.known > 0 && bytes && built {
            let diff = output.diff();
            let grown = share_not_finite(&output) / not_finite;
            let (class, why) = if !verdict.bad {
                (Some((0, 0.0)), "the known inputs have equal bytes, but the output has others. No figure differs".to_owned())
            } else if !verdict.explained {
                let known = verdict.known > 0;
                (
                    known.then_some((0, 0.0)),
                    "no known input shows a difference, but the output does".to_owned(),
                )
            } else if not_finite == 0.0 && diff.is_some_and(|diff| diff.not_finite) {
                (
                    Some((1, f64::MAX)),
                    "the output has values that are not finite, and no known input has".to_owned(),
                )
            } else if !one_colour && diff.is_some_and(|diff| diff.one_colour) {
                (
                    Some((1, 1e9)),
                    "the output is one single colour in B, and no known input is".to_owned(),
                )
            } else if grown >= WORSE && grown.is_finite() {
                let why = format!(
                    "values that are not finite: {grown:.0} times as many of the output as of the inputs"
                );
                (Some((2, grown)), why)
            } else if !dots && other_neighbours(&output) {
                (
                    Some((2, ratio)),
                    "neighbours differ in the output as in no known input: dots or stripes"
                        .to_owned(),
                )
            } else if most.is_finite() && ratio / most >= WORSE {
                (
                    Some((2, ratio / most)),
                    format!(
                        "the output differs {:.0} times as much as any known input",
                        ratio / most
                    ),
                )
            } else {
                (None, String::new())
            };
            (verdict.class, verdict.why) = (class, why);
        }
        verdict.doubts = doubts;
        // Nothing gets through a pass that leaves the same bytes.
        let equal = outputs().all(Facts::equal);
        self.trouble
            .push(if equal { (0.0, number) } else { trouble });
        verdict
    }

    /// Like [`Self::words`], with the number of the frame, as later frames say it, too.
    fn since(&self, node: usize) -> String {
        let one = &self.frame.nodes[node];
        let side = usize::from(one.a.is_empty());
        let frame = self.frame.pass(side, one.side(side)[0]).frame;
        format!("{} of frame {frame}", self.words(node))
    }

    fn words(&self, node: usize) -> String {
        let names = self.frame.names(node);
        let numbers = if names.a.is_empty() {
            &names.b
        } else {
            &names.a
        };
        let numbers: Vec<String> = numbers.iter().map(usize::to_string).collect();
        format!("pass {} \"{}\"", numbers.join(", "), names.name)
    }

    /// Textures whose size or format differs.
    fn shapes(&self) -> Vec<String> {
        let mut all = Vec::new();
        for node in self.frame.first..self.frame.nodes.len() {
            let Some((a, b)) = self.pair(node) else {
                continue;
            };
            for (x, y) in a.writes.iter().zip(&b.writes) {
                let sides = self.frame.sides;
                let (p, q) = (&sides[0].textures[x.texture], &sides[1].textures[y.texture]);
                let mut words = Vec::new();
                if let (Some([w, h]), Some([v, g])) = (p.size, q.size)
                    && p.size != q.size
                {
                    words.push(format!("{w}x{h} and {v}x{g}"));
                }
                if let (Some(p), Some(q)) = (&p.format, &q.format)
                    && p != q
                {
                    words.push(format!("{p} and {q}"));
                }
                words.extend(self.frame.other_part(x, y));
                let text = format!("{}: {}", self.frame.texture(0, x.texture), words.join(", "));
                if !words.is_empty() && !all.contains(&text) {
                    all.push(text);
                }
            }
        }
        all
    }

    /// What comes from outside and differs, and who reads it.
    fn outside(&self) -> Vec<Outside> {
        let mut all: BTreeMap<usize, (State, Vec<usize>)> = BTreeMap::new();
        for node in self.frame.first..self.frame.nodes.len() {
            let certain = self.frame.nodes[node].certain;
            let inputs = self.facts(node).inputs.iter().filter(|_| certain);
            for (number, state) in inputs.flat_map(|input| &input.outside) {
                if state.differs() || state.other_bytes() && state.ratio().is_none() {
                    let (_, readers) = all
                        .entry(*number)
                        .or_insert_with(|| (state.clone(), Vec::new()));
                    readers.push(node);
                    readers.dedup();
                }
            }
        }
        let mut all: Vec<_> = all.into_iter().collect();
        all.sort_by(|(_, (p, _)), (_, (q, _))| {
            let order = q.rank().partial_cmp(&p.rank());
            order.expect("no ratio is NaN")
        });
        let outside = all.into_iter().map(|(number, (state, readers))| {
            let texture = self.frame.outside_name(number);
            Outside {
                content: compared("outside".to_owned(), texture, &state),
                read_by: readers.iter().map(|n| self.frame.names(*n)).collect(),
            }
        });
        outside.collect()
    }

    fn findings(&self, verdicts: &[Verdict], report: &mut FrameReport) {
        let mut worse = Vec::new();
        for (unit, verdict) in self.units.iter().zip(verdicts) {
            if verdict.begins {
                report.begins.push(self.finding(unit, verdict));
            } else if let Some(class) = verdict.class {
                worse.push((class, unit, verdict));
            }
        }
        // The one that is first in A comes first.
        let order = |finding: &Finding| {
            finding.passes[0]
                .a
                .first()
                .or(finding.passes[0].b.first())
                .copied()
        };
        report.begins.sort_by_key(order);
        worse.sort_by(|((x, p), a, _), ((y, q), b, _)| {
            x.cmp(y).then(q.total_cmp(p)).then(a.nodes.cmp(&b.nodes))
        });
        report.worse = worse
            .iter()
            .map(|(_, unit, verdict)| self.finding(unit, verdict))
            .collect();
        self.ranges(verdicts, report);
    }

    /// All outputs of a node that are known on both sides.
    fn written(&self, node: usize) -> impl Iterator<Item = Compared> {
        let outputs = self.facts(node).outputs.iter().enumerate();
        let known = outputs.filter(|(_, output)| output.state.ratio().is_some());
        known.map(move |(i, output)| {
            compared(
                format!("{}, output {i}", self.words(node)),
                output.texture.clone(),
                &output.state,
            )
        })
    }

    fn finding(&self, unit: &Unit, verdict: &Verdict) -> Finding {
        let mut nodes = unit.nodes.clone();
        let what = match verdict.instead {
            Some(node) if verdict.begins => {
                // Nobody knows which of the two is wrong.
                nodes.insert(0, node);
                What::Missing
            }
            _ if unit.turns && nodes.len() > 1 => What::Loop,
            _ if self.frame.nodes[nodes[0]].pair().is_none() => What::Group,
            _ => What::Pass,
        };
        let mut inputs = self.entering(unit);
        // The same content may enter several passes.
        let mut seen = BTreeSet::new();
        inputs.retain(|input| {
            unit.nodes.len() == 1 || seen.insert((input.texture.clone(), input.from.clone()))
        });
        let from = |input: &Input| {
            let mut from = input.from.clone();
            from.sort_unstable();
            from.dedup();
            let first = self.frame.first;
            let words = |n: &usize| {
                let when = if *n < first {
                    " of an earlier frame"
                } else {
                    ""
                };
                format!("{}{when}", self.words(*n))
            };
            let mut from: Vec<String> = from.iter().take(3).map(words).collect();
            if !input.outside.is_empty() {
                from.push("outside".to_owned());
            }
            if from.is_empty() {
                input.texture.clone()
            } else {
                format!("{}, from {}", input.texture, from.join(" and "))
            }
        };
        let inputs = inputs.iter().map(|input| {
            let shown = input.shown.as_ref().filter(|_| input.wired.is_some());
            let mut one = compared(
                input.slot.clone(),
                from(input),
                shown.unwrap_or(&input.state),
            );
            if matches!(shown, Some(State::Unknown)) {
                one.state = "not compared";
            }
            one
        });
        let outputs = unit.nodes.iter().flat_map(|n| {
            let name = if unit.nodes.len() > 1 {
                format!("{}, ", self.words(*n))
            } else {
                String::new()
            };
            let outputs = self.facts(*n).outputs.iter().enumerate();
            outputs.map(move |(i, output)| {
                compared(
                    format!("{name}output {i}"),
                    output.texture.clone(),
                    &output.state,
                )
            })
        });
        Finding {
            what,
            matched: self.frame.nodes[nodes[0]].how,
            passes: nodes.iter().map(|n| self.frame.names(*n)).collect(),
            why: verdict.why.clone(),
            inputs: inputs.collect(),
            outputs: outputs.collect(),
            causes: self.causes(unit),
            doubts: verdict.doubts.clone(),
        }
    }

    /// What the file shows about the reason.
    fn causes(&self, unit: &Unit) -> Vec<String> {
        let mut causes = Vec::new();
        for node in &unit.nodes {
            let name = if unit.nodes.len() > 1 {
                format!("{}: ", self.words(*node))
            } else {
                String::new()
            };
            let mut add = |text: String| causes.push(format!("{name}{text}"));
            let facts = self.facts(*node);
            for input in &facts.inputs {
                if let Some(wired) = &input.wired {
                    add(wired.text.clone());
                }
                if let Some(missing) = input.wired.as_ref().and_then(|wired| wired.instead) {
                    let side = if self.frame.nodes[missing].b.is_empty() {
                        "B"
                    } else {
                        "A"
                    };
                    add(format!("{} is missing in {side}", self.words(missing)));
                }
            }
            for output in &facts.outputs {
                if let Some(moved) = &output.moved {
                    add(moved.clone());
                }
            }
            causes.dedup();
            let mut add = |text: String| causes.push(format!("{name}{text}"));
            let Some((a, b)) = self.pair(*node) else {
                continue;
            };
            if let (Some(p), Some(q)) = (&a.program, &b.program)
                && p != q
            {
                add(format!("another program: {p} in A, {q} in B"));
            }
            for (program, times) in &a.programs {
                match b.programs.get(program) {
                    Some(other) if other != times => add(format!(
                        "program {program} ran {times} times in A, and {other} times in B"
                    )),
                    None if !b.programs.is_empty() => {
                        add(format!("program {program} did not run in B"))
                    }
                    _ => {}
                }
            }
            for program in b
                .programs
                .keys()
                .filter(|p| !a.programs.is_empty() && !a.programs.contains_key(*p))
            {
                add(format!("program {program} ran only in B"));
            }
            for (name, value) in &a.constants {
                match b.constants.get(name) {
                    Some(other) if other != value => add(format!(
                        "the constant `{name}` is {} in A, and {} in B",
                        show(value),
                        show(other)
                    )),
                    None if !b.constants.is_empty() => {
                        add(format!("the constant `{name}` is only in A"))
                    }
                    _ => {}
                }
            }
            if !a.constants.is_empty() {
                for name in b
                    .constants
                    .keys()
                    .filter(|name| !a.constants.contains_key(*name))
                {
                    add(format!("the constant `{name}` is only in B"));
                }
            }
            if let (Some(p), Some(q)) = (&a.built, &b.built)
                && p != q
            {
                add(format!(
                    "what really runs is another one: {p} in A, {q} in B. That is usual on another machine"
                ));
            }
        }
        causes
    }
}

fn compared(slot: String, texture: String, state: &State) -> Compared {
    let diff = state.diff();
    let ratio = state.ratio().filter(|ratio| ratio.is_finite());
    let figures = diff.map(|diff| diff.figures.iter().take(FIGURES).cloned().collect());
    Compared {
        slot,
        state: match state {
            State::Equal if texture == NOTHING => "empty on both sides",
            State::Equal => "equal hash",
            State::Unseen(_) => "no difference seen",
            State::Few(_) if state.other_bytes() => "other bytes",
            State::Few(_) => "too few figures",
            State::Differs(_) => "differs",
            State::Unknown => "not known",
        },
        texture,
        other_bytes: state.other_bytes(),
        ratio,
        figures: figures.unwrap_or_default(),
        area: diff.and_then(|diff| diff.area),
    }
}

/// The largest share of values in B that are not finite.
fn share_not_finite(state: &State) -> f64 {
    let figures = state
        .diff()
        .map(|diff| diff.figures.as_slice())
        .unwrap_or_default();
    let figures = figures
        .iter()
        .filter(|figure| ["NaN", "infinite"].contains(&figure.what));
    figures.filter_map(|figure| figure.b).fold(0.0, f64::max)
}

fn other_neighbours(state: &State) -> bool {
    let figures = state
        .diff()
        .map(|diff| diff.figures.as_slice())
        .unwrap_or_default();
    let more = |figure: &crate::diff::Figure| {
        figure.ratio.is_none_or(|ratio| ratio > 1.0) && figure.b > figure.a
    };
    figures
        .iter()
        .any(|figure| figure.what == "neighbours" && more(figure))
}

impl Judge<'_, '_> {
    /// The place of a node in the order of A and of B.
    fn places(&self, node: usize) -> [Option<usize>; 2] {
        let node = &self.frame.nodes[node];
        [node.a.last().copied(), node.b.last().copied()]
    }

    /// Finds the passes that can have caused what cannot be explained.
    fn ranges(&self, verdicts: &[Verdict], report: &mut FrameReport) {
        let first = self.frame.first;
        let nodes = first..self.frame.nodes.len();
        let mut explained = 0;
        for node in nodes.clone().filter(|n| self.facts(*n).bad()) {
            let verdict = &verdicts[self.unit_of[node - first]];
            if verdict.begins {
                continue;
            }
            // Walks back through everything whose content is not known.
            let mut seen = BTreeSet::from([node]);
            let mut way = vec![node];
            let mut bad_before = false;
            let mut limit: [Option<usize>; 2] = [None; 2];
            while let Some(at) = way.pop() {
                let facts = self.facts(at);
                // If one input certainly differs, the damage came that way.
                let sure = |input: &&Input| input.state.differs() && !input.possible;
                let one = facts.inputs.iter().any(|input| sure(&input));
                if facts.complete != [true; 2] && !one {
                    for (limit, place) in limit.iter_mut().zip(self.places(at)) {
                        *limit = (*limit).max(place);
                    }
                }
                // Where the bytes differ already, a figure clears nothing.
                let clean =
                    |state: &State| state.clean() && !(verdict.since && state.other_bytes());
                let good = |facts: &Facts| facts.good() && !(verdict.since && facts.other_bytes());
                let inputs = facts
                    .inputs
                    .iter()
                    .filter(|input| !clean(&input.state) || input.saw_other);
                // What it saw there is wrong, whatever the files say about those who wrote it.
                for input in inputs.filter(|input| !one || sure(input) || input.saw_other) {
                    let turns = input.back.iter();
                    let turns =
                        turns.filter(|n| self.unit_of[**n - first] == self.unit_of[at - first]);
                    let from = input.from.iter().filter(|n| **n >= first);
                    // It came from outside or from an earlier frame.
                    bad_before |=
                        sure(&input) && from.clone().next().is_none() && input.back.is_empty();
                    for from in from.chain(turns) {
                        let facts = self.facts(*from);
                        bad_before |= facts.bad() && *from != node && !input.back.contains(from);
                        if (input.saw_other || !good(facts)) && seen.insert(*from) {
                            way.push(*from);
                        }
                    }
                }
            }
            // Who does not say what it reads can have read everything that was written before.
            for other in nodes
                .clone()
                .filter(|n| !seen.contains(n))
                .collect::<Vec<_>>()
            {
                let earlier = self
                    .places(other)
                    .iter()
                    .zip(limit)
                    .any(|(p, limit)| p.is_some_and(|p| limit.is_some_and(|limit| p < limit)));
                let facts = self.facts(other);
                if earlier && !facts.good() {
                    bad_before |= facts.bad();
                    seen.insert(other);
                }
            }
            if bad_before {
                explained += 1;
                continue;
            }
            let doubted = !verdict.doubts.is_empty();
            if seen.len() == 1 && !doubted {
                continue;
            }
            let good = nodes.clone().filter(|n| {
                let facts = self.facts(*n);
                facts.good() && self.kind(*n) != Kind::Clear && *n < node
            });
            let last_good = good.max();
            let (between, earlier): (Vec<usize>, Vec<usize>) = seen
                .iter()
                .partition(|n| last_good.is_none_or(|good| **n > good));
            let names = |nodes: &[usize]| nodes.iter().map(|n| self.frame.names(*n)).collect();
            report.ranges.push(Range {
                last_good: last_good.map(|n| self.frame.names(n)),
                first_bad: self.frame.names(node),
                next: self.next(node, &between, &earlier),
                between: names(&between),
                earlier: names(&earlier),
                doubts: verdict.doubts.clone(),
            });
        }
        if explained > 0 {
            report.unchecked.push(format!(
                "{explained} more outputs differ and may only pass on an earlier difference"
            ));
        }
    }

    /// If nobody knows whether it is the same scene, passes that would be named otherwise are
    /// ranges. An output that does not depend on them can tell.
    fn without_witness(&self, verdicts: &[Verdict], report: &mut FrameReport) {
        for (unit, _) in self.units.iter().zip(verdicts).filter(|(_, v)| v.begins) {
            let mut after: BTreeSet<usize> = unit.nodes.iter().copied().collect();
            let nodes = self.frame.first..self.frame.nodes.len();
            // The units have the order in which they depend on each other.
            for other in &self.units {
                let needs = |n: &usize| !self.facts(*n).before.is_disjoint(&after);
                if other.nodes.iter().any(needs) {
                    after.extend(&other.nodes);
                }
            }
            let known = |n: &usize| self.facts(*n).output().ratio().is_some();
            let open = nodes.filter(|n| !after.contains(n) && !known(n));
            let next = open.take(NEXT).map(|n| Next {
                pass: self.frame.names(n),
                reads: false,
            });
            let between: Vec<PassNames> = unit.nodes.iter().map(|n| self.frame.names(*n)).collect();
            report.ranges.push(Range {
                last_good: None,
                first_bad: between[0].clone(),
                next: next.collect(),
                between,
                earlier: Vec::new(),
                doubts: vec!["it is not known whether both show the same scene".to_owned()],
            });
        }
    }

    /// What to record next, so that a range gets as small as possible.
    fn next(&self, bad: usize, between: &[usize], earlier: &[usize]) -> Vec<Next> {
        let mut next = Vec::new();
        let doubted = |input: &Input| !input.state.clean() && !input.seen && !input.told;
        let facts = self.facts(bad);
        // The passes of a loop are judged together, so the reads of all of them count.
        let loop_ = &self.units[self.unit_of[bad - self.frame.first]].nodes;
        for node in std::iter::once(&bad).chain(loop_.iter().filter(|n| **n != bad)) {
            let facts = self.facts(*node);
            if facts.complete != [true; 2] || facts.inputs.iter().any(doubted) {
                next.push(Next {
                    pass: self.frame.names(*node),
                    reads: true,
                });
            }
        }
        next.truncate(NEXT);
        let first = self.frame.first;
        // What a loop got from the last frame can have gone wrong there.
        let known = |n: usize| {
            let passes = self.frame.nodes[n].b.iter();
            let mut writes =
                passes.flat_map(|b| (0..self.frame.pass(1, *b).writes.len()).map(move |i| (*b, i)));
            writes.all(|write| {
                let state = self.frame.contents.get(&write);
                state.is_some_and(|state| state.ratio().is_some())
            })
        };
        let open = |nodes: &[usize]| -> Vec<usize> {
            let unknown = |n: &&usize| match **n >= first {
                true => {
                    let mut outputs = self.facts(**n).outputs.iter();
                    **n != bad && outputs.any(|output| output.state.ratio().is_none())
                }
                false => !known(**n),
            };
            nodes.iter().filter(unknown).copied().collect()
        };
        // If it is known through which input the damage came, whoever wrote that comes first.
        let one = facts.inputs.iter().any(|input| input.state.differs());
        let direct = facts.inputs.iter().filter(|input| match one {
            true => input.state.differs(),
            // To ask for what the pass sees is no use if that is there already.
            false => input.told && !input.state.clean(),
        });
        let mut direct = open(
            &direct
                .flat_map(|input| input.from.clone())
                .collect::<Vec<_>>(),
        );
        direct.sort_unstable();
        direct.dedup();
        next.extend(direct.iter().take(2.min(NEXT - next.len())).map(|n| Next {
            pass: self.frame.names(*n),
            reads: false,
        }));
        // Those in the middle divide the rest into equal pieces.
        let rest = |nodes: &[usize]| -> Vec<usize> {
            open(nodes)
                .into_iter()
                .filter(|n| !direct.contains(n))
                .collect()
        };
        let mut nodes = rest(between);
        if nodes.is_empty() {
            nodes = rest(earlier);
        }
        let pieces = NEXT - next.len();
        let mut chosen = BTreeSet::new();
        for i in 1..=pieces {
            let at = nodes.len() * i / (pieces + 1);
            chosen.extend(nodes.get(at));
        }
        next.extend(chosen.into_iter().map(|n| Next {
            pass: self.frame.names(n),
            reads: false,
        }));
        next
    }

    fn unchecked(&self, report: &mut FrameReport) {
        let mut add = |number: usize, one: &str, many: &str| match number {
            0 => {}
            1 => report.unchecked.push(format!("1 {one}")),
            _ => report.unchecked.push(format!("{number} {many}")),
        };
        let unknown = self.facts.iter().flat_map(|facts| &facts.outputs);
        let unknown = unknown
            .filter(|output| output.state.ratio().is_none())
            .count();
        add(
            unknown,
            "output is not known on both sides, or only a few of its figures",
            "outputs are not known on both sides, or only a few of their figures",
        );
        let nodes = self.frame.first..self.frame.nodes.len();
        let quiet = |n: &usize| {
            let outputs = self.facts(*n).outputs.iter();
            let quiet = outputs.filter(|o| o.state.other_bytes() && !o.state.differs());
            quiet.count()
        };
        if let Some(first) = nodes.clone().find(|n| quiet(n) > 0) {
            let count = nodes.map(|n| quiet(&n)).sum::<usize>();
            let first = self.words(first);
            let (one, many) = (
                format!(
                    "output has other bytes, but no difference was seen. The first one is that of {first}"
                ),
                format!(
                    "outputs have other bytes, but no difference was seen. The first one is that of {first}"
                ),
            );
            add(count, &one, &many);
        }
        let unclear = self.facts.iter().flat_map(|facts| &facts.outputs);
        let unclear = unclear.filter(|output| output.unclear).count();
        add(
            unclear,
            "output goes to a place that may be another one than in A",
            "outputs go to places that may be others than in A",
        );
        let open = self
            .facts
            .iter()
            .filter(|facts| facts.complete != [true; 2])
            .count();
        add(
            open,
            "pass does not say all that it reads",
            "passes do not say all that they read",
        );
        let inputs = || self.facts.iter().flat_map(|facts| &facts.inputs);
        let possible = inputs().filter(|input| input.possible).count();
        add(
            possible,
            "read is only possible. It clears no pass and blames none",
            "reads are only possible. They clear no pass and blame none",
        );
        let lost = inputs().filter(|input| input.doubt.is_some()).count();
        add(
            lost,
            "read could not be compared, as the files do not say where it comes from",
            "reads could not be compared, as the files do not say where they come from",
        );
        let nodes = || self.frame.nodes.iter().skip(self.frame.first);
        let alone = nodes()
            .filter(|node| node.a.is_empty() || node.b.is_empty())
            .count();
        add(
            alone,
            "pass has no counterpart",
            "passes have no counterpart",
        );
        let unsure = nodes()
            .filter(|node| !node.certain && !node.a.is_empty() && !node.b.is_empty())
            .count();
        add(unsure, "match is not certain", "matches are not certain");
    }
}

/// All names, for tests and for programs.
impl Finding {
    /// The numbers of the named passes in A.
    pub fn in_a(&self) -> Vec<usize> {
        self.passes
            .iter()
            .flat_map(|passes: &PassNames| passes.a.iter().copied())
            .collect()
    }
}
