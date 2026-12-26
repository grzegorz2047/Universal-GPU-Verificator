//! What two frames say about each pass, side by side.

use crate::diff::{Diff, Located, State, Tolerance, compare as difference};
use crate::matching::{Node, Slot, relative, slot};
use crate::read::{Constant, Frames, Inputs, Kind, Part, Pass, Read, Source, Write};
use crate::report::PassNames;
use std::collections::{BTreeMap, BTreeSet};

/// The name of an empty slot.
pub(crate) const NOTHING: &str = "nothing";

/// What enters a node.
pub(crate) struct Input {
    pub slot: String,
    pub texture: String,
    /// The nodes that wrote it.
    pub from: Vec<usize>,
    pub state: State,
    pub possible: bool,
    /// It was left by an earlier frame.
    pub earlier: bool,
    /// B gets something else there than A, although all of it is known. That is a mistake of this
    /// pass, or of a pass that is missing.
    pub wired: Option<Wired>,
    pub doubt: Option<String>,
    /// The state is that of what the pass saw, and not of what was written.
    pub seen: bool,
}

impl Input {
    fn place(&self) -> String {
        if self.slot.starts_with("read ") {
            self.slot.clone()
        } else {
            format!("slot {}", self.slot)
        }
    }
}

pub(crate) struct Wired {
    pub text: String,
    /// The pass that only one side has.
    pub instead: Option<usize>,
}

pub(crate) struct Output {
    pub texture: String,
    pub state: State,
    /// It was written to another place of the texture.
    pub moved: Option<String>,
}

/// All that is known about a node.
#[derive(Default)]
pub(crate) struct Facts {
    pub inputs: Vec<Input>,
    pub outputs: Vec<Output>,
    /// Certain or possible producers in the same frame.
    pub before: BTreeSet<usize>,
    /// The nodes in this frame that write what this one reads in the next one.
    pub back: BTreeSet<usize>,
    /// Whether A and B list all reads.
    pub complete: [bool; 2],
}

impl Facts {
    /// The worst that is known about the outputs.
    pub fn output(&self) -> State {
        let states = self
            .outputs
            .iter()
            .filter(|output| !matches!(output.state, State::Unknown));
        states.fold(State::Unknown, |worst, output| {
            if matches!(worst, State::Unknown) {
                output.state.clone()
            } else {
                worst.worse(output.state.clone())
            }
        })
    }

    pub fn moved(&self) -> bool {
        self.outputs.iter().any(|output| output.moved.is_some())
    }

    /// Whether an output differs, or is in another place.
    pub fn bad(&self) -> bool {
        self.outputs.iter().any(|output| output.state.differs()) || self.moved()
    }

    /// Whether all outputs are known and none differs.
    pub fn good(&self) -> bool {
        let good = |output: &Output| output.state.ratio().is_some() && !output.state.differs();
        !self.outputs.is_empty() && self.outputs.iter().all(good) && !self.moved()
    }
}

/// A read that is only on one side: the side, its slot, and the read.
type Single<'a> = (usize, Slot, &'a Read);

/// Everything about one frame.
pub(crate) struct Frame<'a> {
    pub sides: [&'a Frames; 2],
    pub tolerance: &'a Tolerance,
    /// The same programs really run on both sides, with the same constants and sizes, and both
    /// files say that this repeats the bytes. Then every other byte is a difference.
    pub exact: bool,
    pub nodes: Vec<Node>,
    /// The nodes of all passes, also in earlier frames, by the number of the pass.
    pub node_of: [Vec<Option<usize>>; 2],
    /// Where the nodes of this frame begin.
    pub first: usize,
    /// How each content in B differs from its counterpart, for nodes with several passes.
    pub contents: BTreeMap<(usize, usize), State>,
}

pub(crate) fn show(value: &Constant) -> String {
    match value {
        Constant::Flag(flag) => flag.to_string(),
        Constant::Number(number) => number.to_string(),
        Constant::Numbers(numbers) => {
            let numbers: Vec<String> = numbers.iter().map(f64::to_string).collect();
            format!("[{}]", numbers.join(", "))
        }
        Constant::Text(text) => format!("\"{text}\""),
    }
}

/// Whether the same program really ran.
pub(crate) fn same_built(a: &Pass, b: &Pass) -> bool {
    a.built == b.built && (a.built.is_some() || matches!(a.kind, Kind::Clear | Kind::Copy))
}

impl<'a> Frame<'a> {
    pub fn pass(&self, side: usize, number: usize) -> &'a Pass {
        &self.sides[side].passes[number]
    }

    pub fn names(&self, node: usize) -> PassNames {
        let node = &self.nodes[node];
        let numbers = |side: usize| {
            let passes = node.side(side).iter();
            passes.map(|p| self.pass(side, *p).number).collect()
        };
        let both = [0, 1]
            .into_iter()
            .flat_map(|side| node.side(side).iter().map(move |p| (side, *p)));
        let passes: Vec<&Pass> = both.map(|(side, p)| self.pass(side, p)).collect();
        let name = passes.iter().find_map(|pass| pass.name.clone());
        let name = name.unwrap_or_else(|| {
            let pass = passes[0];
            let kind = match pass.kind {
                Kind::Draw => "draw",
                Kind::Dispatch => "dispatch",
                Kind::Clear => "clear",
                Kind::Copy => "copy",
                Kind::Resolve => "resolve",
                Kind::Other => "pass",
            };
            match &pass.program {
                Some(program) => format!("{kind} {program}"),
                None => kind.to_owned(),
            }
        });
        PassNames {
            a: numbers(0),
            b: numbers(1),
            name,
        }
    }

    pub fn texture(&self, side: usize, texture: usize) -> String {
        let texture = &self.sides[side].textures[texture];
        texture
            .name
            .clone()
            .unwrap_or_else(|| format!("texture {}", texture.handle))
    }

    fn located(&self, side: usize, source: Source) -> Located<'a> {
        let frames = self.sides[side];
        let (texture, part, content) = match source {
            Source::Pass(pass, write) => {
                let write = &frames.passes[pass].writes[write];
                (write.texture, write.part, &write.content)
            }
            Source::Outside(outside) => {
                let outside = &frames.outside[outside];
                (outside.texture, outside.part, &outside.content)
            }
        };
        let texture = &frames.textures[texture];
        Located {
            content: content.as_ref(),
            size: part.area(texture.size).map(|[_, _, w, h]| [w, h]),
            format: texture.format.as_deref(),
        }
    }

    fn compare(&self, a: Located<'_>, b: Located<'_>) -> State {
        match difference(a, b, self.tolerance) {
            State::Unseen(diff) if self.exact && diff.equal_bytes == Some(false) => {
                State::Differs(diff)
            }
            State::Bytes if self.exact => State::Differs(Diff::default()),
            state => state,
        }
    }

    /// Finds out whether equal inputs have to give equal bytes in this frame.
    pub fn is_exact(&self) -> bool {
        let pairs = self.nodes[self.first..].iter().filter_map(Node::pair);
        if !self.repeats() {
            return false;
        }
        for (a, b) in pairs {
            let (x, y) = (self.pass(0, a), self.pass(1, b));
            let shape = |side: usize, pass: &Pass| {
                let writes = pass.writes.iter().enumerate();
                let source = |i| Source::Pass([a, b][side], i);
                let shape = |i| {
                    (
                        self.located(side, source(i)).size,
                        self.located(side, source(i)).format,
                    )
                };
                writes.map(|(i, _)| shape(i)).collect::<Vec<_>>()
            };
            if !same_built(x, y) || x.constants != y.constants || shape(0, x) != shape(1, y) {
                return false;
            }
        }
        true
    }

    /// Whether both files say that a second run gives the same bytes.
    pub fn repeats(&self) -> bool {
        self.sides.iter().all(|side| side.repeats)
    }

    /// Whether something was drawn that is the same on both sides and could show another scene. A
    /// clear, a single pixel and one single colour look alike in many scenes.
    pub fn witness(&self) -> bool {
        let passes = self.nodes[self.first..].iter().flat_map(|node| &node.b);
        let drawn = passes.filter(|pass| self.pass(1, **pass).kind != Kind::Clear);
        let mut writes =
            drawn.flat_map(|b| (0..self.pass(1, *b).writes.len()).map(move |i| (*b, i)));
        writes.any(|(b, i)| {
            let content = self.pass(1, b).writes[i].content.as_ref();
            let flat = content.is_some_and(|content| {
                let one = content.common.as_ref();
                content.pixels == Some(1) || one.is_some_and(|common| common.share >= 1.0)
            });
            !flat && self.contents.get(&(b, i)).is_some_and(State::clean)
        })
    }

    fn direct(&self, a: Source, b: Source) -> State {
        self.compare(self.located(0, a), self.located(1, b))
    }

    fn node(&self, side: usize, source: Source) -> Option<usize> {
        match source {
            Source::Pass(pass, _) => self.node_of[side][pass],
            Source::Outside(_) => None,
        }
    }

    /// Who wrote it, for the report.
    fn origin(&self, side: usize, source: Source) -> String {
        match source {
            Source::Pass(pass, write) => {
                let pass = self.pass(side, pass);
                let texture = self.texture(side, pass.writes[write].texture);
                let name = pass
                    .name
                    .as_ref()
                    .map_or(String::new(), |name| format!(" \"{name}\""));
                format!("{texture} from pass {}{name}", pass.number)
            }
            Source::Outside(outside) => {
                let texture = self.texture(side, self.sides[side].outside[outside].texture);
                format!("{texture} from outside")
            }
        }
    }

    /// How the content that B has there differs from the same content in A, whoever reads it.
    fn own(&self, b: Source) -> State {
        match b {
            Source::Pass(pass, write) => {
                let known = self.contents.get(&(pass, write)).cloned();
                known.unwrap_or(State::Unknown)
            }
            Source::Outside(_) => {
                let all = 0..self.sides[0].outside.len();
                let states = all.map(|a| self.direct(Source::Outside(a), b));
                let best = states.min_by(|x, y| x.rank().partial_cmp(&y.rank()).expect("no NaN"));
                best.filter(State::clean).unwrap_or(State::Unknown)
            }
        }
    }

    /// Compares what a pass gets in both frames.
    fn sources(&self, a: &Inputs, b: &Inputs) -> (State, Option<Wired>, Option<String>) {
        let mut state = State::Equal;
        let (mut wired, mut doubt) = (None, None);
        let mut rest: Vec<Source> = b.sources.clone();
        let mut lost = Vec::new();
        let same = |a: Source, b: Source| match (a, b) {
            (Source::Pass(_, i), Source::Pass(_, j)) => {
                i == j && self.node(0, a).is_some() && self.node(0, a) == self.node(1, b)
            }
            (Source::Outside(_), Source::Outside(_)) => true,
            _ => false,
        };
        for x in &a.sources {
            let Some(at) = rest.iter().position(|y| same(*x, *y)) else {
                lost.push(*x);
                continue;
            };
            let y = rest.remove(at);
            let single = |node: usize| self.nodes[node].pair().is_some();
            let one = match self.node(0, *x) {
                Some(node) if !single(node) => self.own(y),
                _ => self.direct(*x, y),
            };
            state = state.worse(one);
        }
        // What is left was written by other passes. That matters only if the content differs.
        if let ([x], [y]) = (lost.as_slice(), rest.as_slice()) {
            let direct = self.direct(*x, *y);
            if direct.clean() {
                return (state.worse(direct), None, None);
            }
        }
        if !lost.is_empty() || !rest.is_empty() {
            let certain = |side: usize, source: &Source| match self.node(side, *source) {
                Some(node) => self.nodes[node].certain,
                None => matches!(source, Source::Outside(_)),
            };
            if lost.iter().all(|x| certain(0, x)) && rest.iter().all(|y| certain(1, y)) {
                let alone = |side: usize, sources: &[Source]| {
                    let nodes = sources.iter().filter_map(|source| self.node(side, *source));
                    let mut alone =
                        nodes.filter(|node| self.nodes[*node].side(1 - side).is_empty());
                    alone.next()
                };
                let instead = alone(0, &lost).or_else(|| alone(1, &rest));
                for y in &rest {
                    if instead.is_none() || self.node(1, *y) != instead {
                        state = state.worse(self.own(*y));
                    }
                }
                let list = |side: usize, sources: &[Source]| {
                    let names = sources.iter().map(|source| self.origin(side, *source));
                    let names: Vec<String> = names.collect();
                    if names.is_empty() {
                        "nothing more".to_owned()
                    } else {
                        names.join(" and ")
                    }
                };
                let text = format!("in A it reads {}, in B {}", list(0, &lost), list(1, &rest));
                wired = Some(Wired { text, instead });
            } else {
                state = State::Unknown;
                doubt = Some("it is not certain that both sides read the same there".to_owned());
            }
        }
        match (a.overwritten, b.overwritten) {
            (None, Some(pass)) => {
                let pass = self.pass(1, pass);
                let name = pass
                    .name
                    .as_ref()
                    .map_or(String::new(), |name| format!(" \"{name}\""));
                let text = format!(
                    "in B, pass {}{name} wrote another texture into the same memory before this \
                     pass read it",
                    pass.number
                );
                wired = Some(Wired {
                    text,
                    instead: None,
                });
            }
            (Some(_), _) => {
                state = State::Unknown;
                doubt = Some("the memory was overwritten before it was read, in A, too".to_owned());
            }
            (None, None) => {}
        }
        if !a.described || !b.described {
            state = state.worse(State::Unknown);
            let side = match (a.described, b.described) {
                (false, false) => "on both sides",
                (false, true) => "in A",
                _ => "in B",
            };
            doubt = Some(format!("nobody says who wrote it {side}"));
        }
        (state, wired, doubt)
    }

    /// Which reads of two passes belong together. The second list has those that are only on one
    /// side.
    fn slots(
        &self,
        a: &'a Pass,
        b: &'a Pass,
    ) -> (Vec<(Slot, &'a Read, &'a Read)>, Vec<Single<'a>>) {
        let slots = |pass: &'a Pass| -> Vec<(Slot, &'a Read)> {
            pass.reads
                .iter()
                .enumerate()
                .map(|(i, read)| (slot(pass, i), read))
                .collect()
        };
        let (mut one, mut two) = (slots(a), slots(b));
        // Without names, places can only be compared if nothing is missing.
        let places = one.iter().chain(&two).any(|(slot, _)| slot.0.is_none());
        if places && (one.len() != two.len() || !a.complete || !b.complete) {
            one.iter_mut()
                .for_each(|(slot, _)| slot.1 += 1000 * usize::from(slot.0.is_none()));
        }
        let mut pairs = Vec::new();
        one.retain(|(slot, read)| {
            let Some(at) = two.iter().position(|(other, _)| other == slot) else {
                return true;
            };
            pairs.push((slot.clone(), *read, two.remove(at).1));
            false
        });
        let single = |side: usize, reads: Vec<(Slot, &'a Read)>| {
            reads
                .into_iter()
                .map(move |(slot, read)| (side, slot, read))
        };
        let singles = single(0, one).chain(single(1, two)).collect();
        (pairs, singles)
    }

    fn input(&self, slot: String, a: &'a Read, b: &'a Read) -> Input {
        let texture = |side: usize, read: &Read| read.texture.map(|t| self.texture(side, t));
        let name = texture(0, a)
            .or_else(|| texture(1, b))
            .unwrap_or_else(|| NOTHING.to_owned());
        let mut input = Input {
            slot,
            texture: name,
            from: Vec::new(),
            state: State::Unknown,
            possible: a.possible || b.possible,
            earlier: a.last_frame || b.last_frame,
            wired: None,
            doubt: None,
            seen: false,
        };
        for (side, read) in [(0, a), (1, b)] {
            input.from.extend(
                read.inputs
                    .sources
                    .iter()
                    .filter_map(|s| self.node(side, *s)),
            );
        }
        let old = input.from.iter().any(|node| *node < self.first);
        input.earlier |= old;
        match (a.texture, b.texture) {
            (None, None) => input.state = State::Equal,
            (Some(_), None) => {
                input.state = State::Equal;
                let text = format!("{} is empty in B, but not in A", input.place());
                input.wired = Some(Wired {
                    text,
                    instead: None,
                });
            }
            (None, Some(_)) => {
                input.state = b
                    .inputs
                    .sources
                    .iter()
                    .fold(State::Equal, |s, y| s.worse(self.own(*y)));
                let text = format!("{} is empty in A, but not in B", input.place());
                input.wired = Some(Wired {
                    text,
                    instead: None,
                });
            }
            (Some(x), Some(y)) => {
                (input.state, input.wired, input.doubt) = self.sources(&a.inputs, &b.inputs);
                // What the pass saw there counts more than what was written.
                if let (Some(_), Some(_)) = (&a.content, &b.content) {
                    let located = |side: usize, texture: usize, read: &'a Read| {
                        let texture = &self.sides[side].textures[texture];
                        Located {
                            content: read.content.as_ref(),
                            size: read.part.area(texture.size).map(|[_, _, w, h]| [w, h]),
                            format: texture.format.as_deref(),
                        }
                    };
                    let seen = self.compare(located(0, x, a), located(1, y, b));
                    if !matches!(seen, State::Unknown) {
                        input.doubt = None;
                        if seen.clean() {
                            input.wired = None;
                        }
                        let text = "it saw something else there than what was written, so another \
                                    texture is bound, or the content was overwritten";
                        if input.wired.is_none() && seen.differs() && input.state.clean() {
                            input.wired = Some(Wired {
                                text: format!("{}: {text}", input.place()),
                                instead: None,
                            });
                        } else if input.wired.is_none() {
                            input.state = seen;
                            input.seen = true;
                        }
                    }
                }
            }
        }
        input
    }

    /// Whether a write goes to another place of the texture than in A.
    fn moved(&self, a: &Pass, b: &Pass, i: usize) -> Option<String> {
        let place = |side: usize, pass: &Pass| {
            let write = &pass.writes[i];
            relative(self.sides[side], write.texture, &write.part)
        };
        let (x, y) = (place(0, a)?, place(1, b)?);
        if x == y {
            return None;
        }
        let words = [self.place(0, &a.writes[i]), self.place(1, &b.writes[i])];
        Some(format!(
            "it writes {} in A, but {} in B",
            words[0], words[1]
        ))
    }

    /// Where a write goes, in words.
    fn place(&self, side: usize, write: &Write) -> String {
        let mut words = Vec::new();
        words.extend(write.part.mip.map(|mip| format!("mip {mip}")));
        words.extend(write.part.layer.map(|layer| format!("layer {layer}")));
        words.extend(
            write
                .part
                .rect
                .map(|[x, y, w, h]| format!("{w}x{h} at {x}, {y}")),
        );
        let part = if words.is_empty() {
            "all".to_owned()
        } else {
            words.join(", ")
        };
        format!("{part} of {}", self.texture(side, write.texture))
    }

    /// If most of the parts of a texture are in other places in B, its tiles are arranged in
    /// another way there. Then the places say nothing.
    pub fn arranged(&self, outputs: &mut [Vec<Output>]) {
        let mut textures: BTreeMap<usize, [usize; 2]> = BTreeMap::new();
        let texture = |node: usize| {
            let a = self.nodes[self.first + node].a.first()?;
            let first = self.pass(0, *a).writes.first()?;
            (first.part != Part::default()).then_some(first.texture)
        };
        for (node, outputs) in outputs.iter().enumerate() {
            if let Some(texture) = texture(node) {
                for output in outputs {
                    let moved = output.moved.is_some();
                    textures.entry(texture).or_default()[usize::from(moved)] += 1;
                }
            }
        }
        for (node, outputs) in outputs.iter_mut().enumerate() {
            if texture(node).is_some_and(|texture| textures[&texture][1] > textures[&texture][0]) {
                outputs.iter_mut().for_each(|output| output.moved = None);
            }
        }
    }

    /// Compares what a node wrote.
    pub fn outputs(&mut self, number: usize) -> Vec<Output> {
        let node = self.nodes[number].clone();
        let mut outputs = Vec::new();
        let Some((a, b)) = node.pair() else {
            self.group_outputs(&node, &mut outputs);
            return outputs;
        };
        let (x, y) = (self.pass(0, a), self.pass(1, b));
        for i in 0..x.writes.len().max(y.writes.len()) {
            let (Some(p), Some(_)) = (x.writes.get(i), y.writes.get(i)) else {
                outputs.push(Output {
                    texture: format!("output {i}, which only one side has"),
                    state: State::Unknown,
                    moved: None,
                });
                continue;
            };
            let state = self.direct(Source::Pass(a, i), Source::Pass(b, i));
            self.contents.insert((b, i), state.clone());
            outputs.push(Output {
                texture: self.texture(0, p.texture),
                state,
                moved: self.moved(x, y, i),
            });
        }
        outputs
    }

    /// Collects what is known about a node. All outputs of the frame are compared already.
    pub fn facts(&self, number: usize, outputs: Vec<Output>, writers: &Writers) -> Facts {
        let node = &self.nodes[number];
        let mut facts = Facts {
            outputs,
            ..Facts::default()
        };
        let mut from = BTreeSet::new();
        if let Some((a, b)) = node.pair() {
            let (x, y) = (self.pass(0, a), self.pass(1, b));
            facts.complete = [x.complete, y.complete];
            let (pairs, singles) = self.slots(x, y);
            for (slot, a, b) in pairs {
                facts.inputs.push(self.input(words(&slot), a, b));
            }
            for (side, slot, read) in singles {
                let (name, slot) = (["A", "B"][side], words(&slot));
                facts.inputs.push(Input {
                    doubt: Some(format!("only {name} says what is bound at {slot}")),
                    texture: read
                        .texture
                        .map_or("nothing".to_owned(), |t| self.texture(side, t)),
                    from: read
                        .inputs
                        .sources
                        .iter()
                        .filter_map(|s| self.node(side, *s))
                        .collect(),
                    slot,
                    state: State::Unknown,
                    possible: read.possible,
                    seen: false,
                    earlier: read.last_frame,
                    wired: None,
                });
            }
            for (p, q) in x.writes.iter().zip(&y.writes) {
                if p.keeps_old || q.keeps_old {
                    facts.inputs.push(self.old(p.texture, &p.old, &q.old));
                }
            }
        } else {
            self.group(node, number, &mut facts);
        }
        for input in &facts.inputs {
            from.extend(
                input
                    .from
                    .iter()
                    .copied()
                    .filter(|n| *n >= self.first && !input.earlier),
            );
        }
        from.remove(&number);
        facts.before = from;
        for side in [0, 1] {
            for pass in node.side(side) {
                let pass = self.pass(side, *pass);
                let old = pass.writes.iter().filter(|write| write.keeps_old);
                let old = old.map(|write| (write.texture, &write.old, false));
                let reads = pass.reads.iter();
                let reads = reads.filter_map(|r| Some((r.texture?, &r.inputs, r.last_frame)));
                for (texture, inputs, marked) in reads.chain(old) {
                    let earlier = inputs.sources.iter().filter(|source| {
                        self.node(side, **source)
                            .is_some_and(|node| node < self.first)
                    });
                    let earlier: Vec<Source> = earlier.copied().collect();
                    if marked || !earlier.is_empty() {
                        let back = writers.back(self, side, texture, &earlier);
                        facts
                            .back
                            .extend(back.into_iter().filter_map(|p| self.node_of[side][p]));
                    }
                }
            }
        }
        facts
    }

    fn old(&self, texture: usize, a: &Inputs, b: &Inputs) -> Input {
        let nodes = [(0, a), (1, b)].into_iter().flat_map(|(side, inputs)| {
            inputs
                .sources
                .iter()
                .filter_map(move |s| self.node(side, *s))
        });
        let from: Vec<usize> = nodes.collect();
        let (state, wired, doubt) = self.sources(a, b);
        Input {
            slot: "old content".to_owned(),
            texture: self.texture(0, texture),
            earlier: from.iter().any(|node| *node < self.first),
            from,
            state,
            possible: false,
            seen: false,
            wired,
            doubt,
        }
    }

    /// Facts for several passes that nothing tells apart, or for one without a counterpart.
    fn group(&self, node: &Node, number: usize, facts: &mut Facts) {
        let mut inputs = [Inputs::default(), Inputs::default()];
        let mut possible = false;
        facts.complete = [true; 2];
        for (side, inputs) in inputs.iter_mut().enumerate() {
            inputs.described = true;
            for pass in node.side(side) {
                let pass = self.pass(side, *pass);
                facts.complete[side] &= pass.complete;
                let reads = pass.reads.iter().filter(|read| read.texture.is_some());
                possible |= reads.clone().any(|read| read.possible);
                let old = pass.writes.iter().filter(|w| w.keeps_old).map(|w| &w.old);
                for from in reads.map(|read| &read.inputs).chain(old) {
                    inputs.described &= from.described;
                    inputs.overwritten = inputs.overwritten.or(from.overwritten);
                    for source in &from.sources {
                        if self.node(side, *source) != Some(number)
                            && !inputs.sources.contains(source)
                        {
                            inputs.sources.push(*source);
                        }
                    }
                }
            }
        }
        let from = [0, 1].into_iter().flat_map(|side| {
            inputs[side]
                .sources
                .iter()
                .map(move |s| (side, *s))
                .collect::<Vec<_>>()
        });
        let from: Vec<usize> = from.filter_map(|(side, s)| self.node(side, s)).collect();
        let alone = node.a.is_empty() || node.b.is_empty();
        let (state, wired, doubt) = if alone {
            (
                State::Unknown,
                None,
                Some("only one side has this pass".to_owned()),
            )
        } else {
            self.sources(&inputs[0], &inputs[1])
        };
        facts.inputs.push(Input {
            slot: "all inputs".to_owned(),
            texture: "what the passes read".to_owned(),
            earlier: from.iter().any(|node| *node < self.first),
            from,
            state,
            possible,
            seen: false,
            wired,
            doubt,
        });
    }

    /// How many of several passes write to other places than in A, in whatever order.
    fn group_moved(&self, node: &Node) -> Option<(usize, String)> {
        let places = |side: usize| {
            let writes = node
                .side(side)
                .iter()
                .flat_map(|pass| &self.pass(side, *pass).writes);
            let places = writes.map(|w| {
                Some((
                    relative(self.sides[side], w.texture, &w.part)?,
                    self.place(side, w),
                ))
            });
            let mut places = places.collect::<Option<Vec<_>>>()?;
            places.sort();
            Some(places)
        };
        let (mut a, mut b) = (places(0)?, places(1)?);
        if a.len() != b.len() {
            return None;
        }
        // What is left if the same places are taken away on both sides.
        a.retain(
            |(place, _)| match b.iter().position(|(other, _)| other == place) {
                Some(at) => {
                    b.remove(at);
                    false
                }
                None => true,
            },
        );
        let list = |places: &[(Vec<i64>, String)]| {
            let words: Vec<&str> = places
                .iter()
                .take(3)
                .map(|(_, words)| words.as_str())
                .collect();
            words.join(" and ")
        };
        (!a.is_empty()).then(|| {
            let (from, to) = (list(&a), list(&b));
            (
                a.len(),
                format!("one of them writes {from} in A, but {to} in B"),
            )
        })
    }

    /// Each content of B goes with the one of A that is most like it.
    fn group_outputs(&mut self, node: &Node, outputs: &mut Vec<Output>) {
        let moved = self.group_moved(node);
        let mut free = node.a.clone();
        for b in &node.b {
            let writes = self.pass(1, *b).writes.len();
            let states = |a: usize| -> Vec<State> {
                let writes = 0..writes.min(self.pass(0, a).writes.len());
                writes
                    .map(|i| self.direct(Source::Pass(a, i), Source::Pass(*b, i)))
                    .collect()
            };
            let worst = |states: &[State]| {
                states
                    .iter()
                    .map(State::rank)
                    .fold((0, 0.0), |x, y| if y > x { y } else { x })
            };
            let all = free.iter().enumerate().map(|(at, a)| (at, states(*a)));
            let best = all
                .min_by(|(_, x), (_, y)| worst(x).partial_cmp(&worst(y)).expect("no ratio is NaN"));
            let Some((at, states)) = best else {
                continue;
            };
            let a = free.remove(at);
            for (i, state) in states.into_iter().enumerate() {
                self.contents.insert((*b, i), state.clone());
                outputs.push(Output {
                    texture: self.texture(0, self.pass(0, a).writes[i].texture),
                    state,
                    moved: moved
                        .as_ref()
                        .filter(|(count, _)| outputs.len() < *count)
                        .map(|(_, words)| words.clone()),
                });
            }
        }
    }
}

/// A slot in words.
fn words(slot: &Slot) -> String {
    match slot {
        (Some(name), 0) => name.clone(),
        (Some(name), more) => format!("{name} ({})", more + 1),
        (None, place) => format!("read {}", place % 1000 + 1),
    }
}

/// Which passes of this frame write each texture.
pub(crate) struct Writers {
    of: [BTreeMap<usize, Vec<usize>>; 2],
    /// The passes of this frame with the same name, program and kind.
    same: [BTreeMap<Key, Vec<usize>>; 2],
}

type Key = (Kind, Option<String>, Option<String>);

fn key(pass: &Pass) -> Key {
    (pass.kind, pass.name.clone(), pass.program.clone())
}

impl Writers {
    pub fn new(sides: [&Frames; 2], passes: [&[usize]; 2]) -> Self {
        let mut all = Self {
            of: Default::default(),
            same: Default::default(),
        };
        for side in [0, 1] {
            for number in passes[side] {
                let pass = &sides[side].passes[*number];
                for write in &pass.writes {
                    all.of[side].entry(write.texture).or_default().push(*number);
                }
                all.same[side].entry(key(pass)).or_default().push(*number);
            }
        }
        all
    }

    /// The passes of this frame that leave for the next one what this one got from the last one.
    fn back(
        &self,
        frame: &Frame<'_>,
        side: usize,
        texture: usize,
        sources: &[Source],
    ) -> Vec<usize> {
        if let Some(writers) = self.of[side].get(&texture) {
            return writers.clone();
        }
        // Two textures may take turns. Then the pass that wrote it does the same in this frame.
        let passes = &frame.sides[side].passes;
        let mut all = Vec::new();
        for source in sources {
            let Source::Pass(number, _) = source else {
                continue;
            };
            let (before, key) = (&passes[*number], key(&passes[*number]));
            let same = passes[..*number].iter().rev();
            let same = same.take_while(|pass| pass.frame == before.frame);
            let place = same.filter(|pass| self::key(pass) == key).count();
            all.extend(
                self.same[side]
                    .get(&key)
                    .and_then(|passes| passes.get(place)),
            );
        }
        all
    }
}
