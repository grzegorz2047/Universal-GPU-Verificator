//! What two frames say about each pass, side by side.

use crate::diff::{Diff, Located, State, Tolerance, compare as difference};
use crate::matching::{Node, Place, Slot, place, slot};
use crate::read::{Constant, Frames, Inputs, Kind, Part, Pass, Read, Source, Write};
use crate::report::PassNames;
use std::collections::{BTreeMap, BTreeSet};

/// The name of an empty slot.
pub(crate) const NOTHING: &str = "nothing";

/// What enters a node.
pub(crate) struct Input {
    pub slot: String,
    pub texture: String,
    /// The nodes that wrote it, in this frame or in an earlier one.
    pub from: Vec<usize>,
    /// If all of it was left by earlier frames that were compared: the nodes of this frame that
    /// leave the same for the next one. A loop finds its own last turn with that.
    pub back: BTreeSet<usize>,
    /// What comes from outside: its number in B, and how it differs.
    pub outside: Vec<(usize, State)>,
    /// All of it was written by passes that were compared.
    pub by_passes: bool,
    pub state: State,
    pub possible: bool,
    /// B gets something else there than A, although all of it is known. That is a mistake of this
    /// pass, or of a pass that is missing.
    pub wired: Option<Wired>,
    pub doubt: Option<String>,
    /// The state is that of what the pass saw, and not of what was written.
    pub seen: bool,
    /// Both files say what the pass saw.
    pub told: bool,
}

/// What a read or the old content of a write depends on, and which part of which texture it is.
#[derive(Clone, Copy)]
struct Asked<'a> {
    inputs: &'a Inputs,
    part: Option<(usize, &'a Part)>,
}

/// What came out for the sources of an input.
struct Found {
    state: State,
    wired: Option<Wired>,
    doubt: Option<String>,
    outside: Vec<(usize, State)>,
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
    /// Nobody knows whether it was written to the same place.
    pub unclear: bool,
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
        let good = |output: &Output| {
            output.state.ratio().is_some() && !output.state.differs() && !output.unclear
        };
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
    /// The two frames do not have the same number.
    pub other_number: bool,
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

    /// The name of something that comes from outside in B.
    pub fn outside_name(&self, number: usize) -> String {
        self.texture(1, self.sides[1].outside[number].texture)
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
        self.strict(difference(a, b, self.tolerance))
    }

    /// What a comparison means if every byte counts. The last frame may have been judged without.
    fn strict(&self, state: State) -> State {
        match state {
            State::Unseen(diff) if self.exact && diff.equal_bytes == Some(false) => {
                State::Differs(diff)
            }
            State::Few(diff) if self.exact && diff.equal_bytes == Some(false) => {
                State::Differs(diff)
            }
            // Every byte counts, and nobody has compared them.
            State::Unseen(diff) if self.exact && diff.equal_bytes.is_none() => State::Few(diff),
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

    /// The texture and the part of it that has this content.
    fn part(&self, side: usize, source: Source) -> (usize, &'a Part) {
        let frames = self.sides[side];
        match source {
            Source::Pass(pass, write) => {
                let write = &frames.passes[pass].writes[write];
                (write.texture, &write.part)
            }
            Source::Outside(outside) => {
                let outside = &frames.outside[outside];
                (outside.texture, &outside.part)
            }
        }
    }

    /// Compares two parts. A frame with another number may be the turn of another part.
    fn places(&self, a: (usize, &Part), b: (usize, &Part)) -> Place {
        match place(self.sides, a, b) {
            Place::Elsewhere if self.other_number => Place::Unclear,
            place => place,
        }
    }

    fn same_place(&self, a: Source, b: Source) -> bool {
        self.places(self.part(0, a), self.part(1, b)) == Place::Same
    }

    /// Like [`Self::direct`], but only if both are the same part of their textures.
    fn direct_there(&self, a: Source, b: Source) -> State {
        if self.same_place(a, b) {
            self.direct(a, b)
        } else {
            State::Unknown
        }
    }

    fn node(&self, side: usize, source: Source) -> Option<usize> {
        match source {
            Source::Pass(pass, _) => self.node_of[side][pass],
            Source::Outside(_) => None,
        }
    }

    fn by_passes(&self, side: usize, inputs: &Inputs) -> bool {
        let mut sources = inputs.sources.iter();
        inputs.described && sources.all(|source| self.node(side, *source).is_some())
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
                known.map_or(State::Unknown, |state| self.strict(state))
            }
            Source::Outside(_) => {
                let all = 0..self.sides[0].outside.len();
                let states = all.map(|a| self.direct_there(Source::Outside(a), b));
                let best = states.min_by(|x, y| x.rank().partial_cmp(&y.rank()).expect("no NaN"));
                best.filter(State::clean).unwrap_or(State::Unknown)
            }
        }
    }

    /// Whether what one side has there is known, and like on the other side.
    fn is_good(&self, side: usize, source: Source) -> bool {
        let clean = |b: Source| self.own(b).clean();
        match (side, source) {
            (1, _) => clean(source),
            (_, Source::Pass(pass, write)) => {
                let node = self.node(0, source).map(|node| &self.nodes[node]);
                let pair = node.and_then(Node::pair).filter(|(a, _)| *a == pass);
                pair.is_some_and(|(_, b)| clean(Source::Pass(b, write)))
            }
            (_, Source::Outside(_)) => {
                let mut all = (0..self.sides[1].outside.len()).map(Source::Outside);
                all.any(|b| self.direct_there(source, b).clean())
            }
        }
    }

    /// Whether a pass that only one side has gets what is read directly on the other side.
    /// Otherwise the reader has just taken something else.
    fn stands_between(&self, node: usize, a: Source, b: Source) -> bool {
        let side = usize::from(self.nodes[node].a.is_empty());
        let other = [b, a][side];
        let same = |source: &Source| match (*source, other) {
            (Source::Pass(_, i), Source::Pass(_, j)) => {
                i == j && self.node(side, *source) == self.node(1 - side, other)
            }
            (Source::Outside(_), Source::Outside(_)) => {
                let [x, y] = [[*source, other], [other, *source]][side];
                self.direct_there(x, y).clean()
            }
            _ => false,
        };
        self.nodes[node].side(side).iter().any(|pass| {
            let pass = self.pass(side, *pass);
            let old = pass.writes.iter().map(|write| &write.old);
            let mut inputs = pass.reads.iter().map(|read| &read.inputs).chain(old);
            inputs.any(|inputs| inputs.sources.iter().any(same))
        })
    }

    /// Whether everything that a pass gets is known and good. Only one side has this pass.
    fn gets_good(&self, node: usize) -> bool {
        let side = usize::from(self.nodes[node].a.is_empty());
        self.nodes[node].side(side).iter().all(|pass| {
            let pass = self.pass(side, *pass);
            let old = pass.writes.iter().filter(|write| write.keeps_old);
            let reads = pass.reads.iter().filter(|read| read.texture.is_some());
            let mut inputs = reads.map(|read| &read.inputs).chain(old.map(|w| &w.old));
            pass.complete
                && inputs.all(|inputs| {
                    inputs.described
                        && inputs.overwritten.is_none()
                        && inputs.sources.iter().all(|s| self.is_good(side, *s))
                })
        })
    }

    /// Whether both sides ask for the same texture, and only the pass that wrote it last is
    /// another one. Then who reads it is not to blame.
    fn same_texture(&self, a: Asked<'_>, b: Asked<'_>, lost: &[Source], rest: &[Source]) -> bool {
        let (Some(x), Some(y)) = (a.part, b.part) else {
            return false;
        };
        if self.places(x, y) != Place::Same {
            return false;
        }
        let texture = [x.0, y.0];
        let one = lost.len() + rest.len();
        if a.inputs.sources.len() + b.inputs.sources.len() > one {
            return true;
        }
        // The other side has the pass, too, and there it writes what is read here.
        let writes = |side: usize, source: &Source| {
            let node = self.node(side, *source).map(|node| &self.nodes[node]);
            let passes = node.map(|node| node.side(1 - side)).unwrap_or_default();
            let same = |pass: &usize| match *source {
                Source::Pass(_, i) => self.pass(1 - side, *pass).writes.get(i),
                Source::Outside(_) => None,
            };
            let mut writes = passes.iter().filter_map(same);
            writes.any(|write| write.texture == texture[1 - side])
        };
        lost.iter().any(|x| writes(0, x)) || rest.iter().any(|y| writes(1, y))
    }

    fn origins(&self, side: usize, sources: &[Source]) -> String {
        let names = sources.iter().map(|source| self.origin(side, *source));
        let names: Vec<String> = names.collect();
        if names.is_empty() {
            "nothing more".to_owned()
        } else {
            names.join(" and ")
        }
    }

    /// Compares what a pass gets in both frames.
    fn sources(&self, a: Asked<'_>, b: Asked<'_>) -> Found {
        let mut found = Found {
            state: State::Equal,
            wired: None,
            doubt: None,
            outside: Vec::new(),
        };
        let mut rest: Vec<Source> = b.inputs.sources.clone();
        let mut lost = Vec::new();
        let same = |a: Source, b: Source| match (a, b) {
            (Source::Pass(_, i), Source::Pass(_, j)) => {
                i == j && self.node(0, a).is_some() && self.node(0, a) == self.node(1, b)
            }
            (Source::Outside(_), Source::Outside(_)) => true,
            _ => false,
        };
        for x in &a.inputs.sources {
            let there = |y: &Source| same(*x, *y) && self.same_place(*x, *y);
            let at = rest.iter().position(there);
            let Some(at) = at.or_else(|| rest.iter().position(|y| same(*x, *y))) else {
                lost.push(*x);
                continue;
            };
            let y = rest.remove(at);
            let single = |node: usize| self.nodes[node].pair().is_some();
            let one = match (self.node(0, *x), y) {
                (Some(node), _) if single(node) => self.own(y),
                (Some(_), _) => {
                    // Nothing tells the passes of a group apart, but here both are read in the
                    // same way. If they are not alike, two of them may be exchanged.
                    let (direct, own) = (self.direct_there(*x, y), self.own(y));
                    if direct.clean() || !own.clean() {
                        own
                    } else {
                        found.doubt = Some(
                            "it was written by one of several passes that nothing tells apart, \
                             and perhaps by another one than in A"
                                .to_owned(),
                        );
                        State::Unknown
                    }
                }
                (None, Source::Outside(number)) => {
                    let state = self.direct_there(*x, y);
                    found.outside.push((number, state.clone()));
                    state
                }
                (None, _) => State::Unknown,
            };
            found.state = found.state.worse(one);
        }
        // What is left was written by other passes. That matters only if the content differs.
        let direct = match (lost.as_slice(), rest.as_slice()) {
            ([], []) => State::Equal,
            ([x], [y]) => self.direct_there(*x, *y),
            _ => State::Unknown,
        };
        if direct.clean() {
            found.state = found.state.worse(direct);
        } else {
            self.others(a, b, (&lost, &rest), &direct, &mut found);
        }
        match (a.inputs.overwritten, b.inputs.overwritten) {
            (None, Some(source)) => {
                let who = match source {
                    Source::Pass(pass, _) => {
                        let pass = self.pass(1, pass);
                        let name = pass
                            .name
                            .as_ref()
                            .map_or(String::new(), |name| format!(" \"{name}\""));
                        format!("pass {}{name}", pass.number)
                    }
                    Source::Outside(_) => "something from outside".to_owned(),
                };
                let texture = self.texture(1, self.part(1, source).0);
                let text = format!(
                    "in B, {who} wrote another texture, {texture}, into the same memory before \
                     this pass read it"
                );
                match &mut found.wired {
                    Some(wired) => wired.text = format!("{text}; {}", wired.text),
                    None => {
                        found.wired = Some(Wired {
                            text,
                            instead: None,
                        });
                    }
                }
            }
            (Some(_), _) => {
                found.state = State::Unknown;
                found.doubt =
                    Some("the memory was overwritten before it was read, in A, too".to_owned());
            }
            (None, None) => {}
        }
        if !a.inputs.described || !b.inputs.described {
            found.state = found.state.worse(State::Unknown);
            let side = match (a.inputs.described, b.inputs.described) {
                (false, false) => "on both sides",
                (false, true) => "in A",
                _ => "in B",
            };
            found.doubt = Some(format!("nobody says who wrote it {side}"));
        }
        found
    }

    /// Judges sources that belong to other passes than on the other side, and whose content is
    /// not known to be the same.
    fn others(
        &self,
        a: Asked<'_>,
        b: Asked<'_>,
        (lost, rest): (&[Source], &[Source]),
        direct: &State,
        found: &mut Found,
    ) {
        let certain = |side: usize, source: &Source| match self.node(side, *source) {
            Some(node) => self.nodes[node].certain,
            None => matches!(source, Source::Outside(_)),
        };
        let mut doubt = |text: String| {
            found.state = found.state.clone().worse(State::Unknown);
            found.doubt = Some(text);
        };
        if !lost.iter().all(|x| certain(0, x)) || !rest.iter().all(|y| certain(1, y)) {
            return doubt("it is not certain that both sides read the same there".to_owned());
        }
        let alone = |side: usize, sources: &[Source]| {
            let nodes = sources.iter().filter_map(|source| self.node(side, *source));
            let mut alone = nodes.filter(|node| self.nodes[*node].side(1 - side).is_empty());
            alone.next()
        };
        let instead = alone(0, lost).or_else(|| alone(1, rest));
        let texts = [self.origins(0, lost), self.origins(1, rest)];
        let text = format!("in A it reads {}, in B {}", texts[0], texts[1]);
        if let Some(node) = instead {
            // The pass that only one side has is the reason only if it got the right content, and
            // left another one than there is on the other side.
            let between = match (lost, rest) {
                ([x], [y]) => self.stands_between(node, *x, *y),
                _ => false,
            };
            if !direct.differs() || !between || !self.gets_good(node) {
                return doubt(format!(
                    "{text}. Only one side has one of these passes, and nobody knows whether that \
                     changed anything"
                ));
            }
        } else if self.same_texture(a, b, lost, rest) {
            return doubt(format!(
                "both sides read the same texture, but another pass wrote it last: {text}"
            ));
        } else {
            for y in rest {
                found.state = found.state.clone().worse(self.own(*y));
            }
        }
        found.wired = Some(Wired { text, instead });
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

    fn input(&self, slot: String, a: &'a Read, b: &'a Read, writers: &Writers) -> Input {
        let texture = |side: usize, read: &Read| read.texture.map(|t| self.texture(side, t));
        let name = texture(0, a)
            .or_else(|| texture(1, b))
            .unwrap_or_else(|| NOTHING.to_owned());
        let mut input = Input {
            slot,
            texture: name,
            from: Vec::new(),
            by_passes: self.by_passes(0, &a.inputs) && self.by_passes(1, &b.inputs),
            back: self.left_for_next([Some(a), Some(b)], writers),
            outside: Vec::new(),
            state: State::Unknown,
            possible: a.possible || b.possible,
            told: a.content.is_some() && b.content.is_some(),
            wired: None,
            doubt: None,
            seen: false,
        };
        for (side, read) in [(0, a), (1, b)] {
            let sources = read.inputs.sources.iter();
            input
                .from
                .extend(sources.filter_map(|s| self.node(side, *s)));
        }
        let wired = |text: String| {
            Some(Wired {
                text,
                instead: None,
            })
        };
        match (a.texture, b.texture) {
            (None, None) => input.state = State::Equal,
            (Some(_), None) => {
                input.state = State::Equal;
                input.wired = wired(format!("{} is empty in B, but not in A", input.place()));
            }
            (None, Some(_)) => {
                let sources = b.inputs.sources.iter();
                input.state = sources.fold(State::Equal, |s, y| s.worse(self.own(*y)));
                if !b.inputs.described {
                    input.state = State::Unknown;
                    input.doubt = Some("nobody says who wrote it in B".to_owned());
                }
                input.wired = wired(format!("{} is empty in A, but not in B", input.place()));
            }
            (Some(x), Some(y)) => {
                let asked = |texture: usize, read: &'a Read| Asked {
                    inputs: &read.inputs,
                    part: Some((texture, &read.part)),
                };
                let found = self.sources(asked(x, a), asked(y, b));
                (input.state, input.wired, input.doubt) = (found.state, found.wired, found.doubt);
                input.outside = found.outside;
                match self.places((x, &a.part), (y, &b.part)) {
                    Place::Same => self.saw((x, a), (y, b), &mut input),
                    Place::Elsewhere if input.wired.is_none() => {
                        let words = [
                            self.part_words(0, x, &a.part),
                            self.part_words(1, y, &b.part),
                        ];
                        input.wired =
                            wired(format!("it reads {} in A, but {} in B", words[0], words[1]));
                    }
                    Place::Elsewhere => {}
                    Place::Unclear => {
                        input.state = input.state.worse(State::Unknown);
                        input.doubt =
                            Some("nobody knows whether both sides read the same part".to_owned());
                    }
                }
            }
        }
        input
    }

    /// What a pass saw counts more than what was written.
    fn saw(&self, a: (usize, &'a Read), b: (usize, &'a Read), input: &mut Input) {
        let located = |side: usize, (texture, read): (usize, &'a Read)| {
            let texture = &self.sides[side].textures[texture];
            Located {
                content: read.content.as_ref(),
                size: read.part.area(texture.size).map(|[_, _, w, h]| [w, h]),
                format: texture.format.as_deref(),
            }
        };
        let seen = self.compare(located(0, a), located(1, b));
        if matches!(seen, State::Unknown | State::Few(_)) {
            return;
        }
        // What was written is only good for the part that is read if the bytes are equal, or if it
        // is the same part. A small part of a large texture can be wrong, and the whole of it
        // within the tolerance.
        let whole = [(0, a), (1, b)].iter().all(|(side, (texture, read))| {
            let sources = &read.inputs.sources;
            let same = |source: &Source| *self.part(*side, *source).1 == read.part;
            sources.len() == 1 && self.part(*side, sources[0]).0 == *texture && same(&sources[0])
        });
        let good = matches!(input.state, State::Equal) || whole && input.state.clean();
        input.doubt = None;
        if seen.clean() {
            input.wired = None;
        }
        if input.wired.is_some() {
            return;
        }
        if seen.differs() && good {
            input.wired = Some(Wired {
                text: format!(
                    "{}: it saw something else there than what was written, so another texture is \
                     bound, or the content was overwritten",
                    input.place()
                ),
                instead: None,
            });
        } else {
            input.state = seen;
            input.seen = true;
        }
    }

    /// The nodes that leave for the next frame what these reads got from earlier ones. Nothing if
    /// something in them is not from an earlier frame that was compared.
    fn left_for_next(&self, reads: [Option<&Read>; 2], writers: &Writers) -> BTreeSet<usize> {
        let mut all = BTreeSet::new();
        for (side, read) in reads.into_iter().enumerate() {
            let Some((texture, read)) = read.and_then(|read| Some((read.texture?, read))) else {
                continue;
            };
            match self.last_turn(side, (texture, &read.part), &read.inputs, writers) {
                Some(back) => all.extend(back),
                None => return BTreeSet::new(),
            }
        }
        all
    }

    fn last_turn(
        &self,
        side: usize,
        part: (usize, &Part),
        inputs: &Inputs,
        writers: &Writers,
    ) -> Option<Vec<usize>> {
        let old = |source: &Source| self.node(side, *source).is_some_and(|n| n < self.first);
        if !inputs.described || inputs.sources.is_empty() || !inputs.sources.iter().all(old) {
            return None;
        }
        let back = writers.back(self, side, part, &inputs.sources);
        (!back.is_empty()).then(|| {
            back.into_iter()
                .filter_map(|p| self.node_of[side][p])
                .collect()
        })
    }

    /// Whether a write goes to another place of the texture than in A.
    fn moved(&self, a: &Pass, b: &Pass, i: usize) -> (Option<String>, bool) {
        let (x, y) = (&a.writes[i], &b.writes[i]);
        match self.places((x.texture, &x.part), (y.texture, &y.part)) {
            Place::Same => (None, false),
            Place::Unclear => (None, true),
            Place::Elsewhere => {
                let words = [self.place(0, x), self.place(1, y)];
                let text = format!("it writes {} in A, but {} in B", words[0], words[1]);
                (Some(text), false)
            }
        }
    }

    /// Where a write goes, in words.
    fn place(&self, side: usize, write: &Write) -> String {
        self.part_words(side, write.texture, &write.part)
    }

    fn part_words(&self, side: usize, texture: usize, part: &Part) -> String {
        let mut words = Vec::new();
        words.extend(part.mip.map(|mip| format!("mip {mip}")));
        words.extend(part.layer.map(|layer| format!("layer {layer}")));
        let rect = part.rect;
        words.extend(rect.map(|[x, y, w, h]| format!("{w}x{h} at {x}, {y}")));
        let part = if words.is_empty() {
            "all".to_owned()
        } else {
            words.join(", ")
        };
        format!("{part} of {}", self.texture(side, texture))
    }

    /// If most of the parts of a texture are in other places in B, its tiles may be arranged in
    /// another way there. Then nobody can tell whether one is in the wrong place. Afterwards,
    /// all that is known about the outputs is written down for the passes that read them.
    pub fn arranged(&mut self, outputs: &mut [Vec<Output>]) {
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
            let counts = texture(node).and_then(|texture| textures.get(&texture));
            if counts.is_some_and(|[same, moved]| moved > same) {
                for output in outputs {
                    output.unclear |= output.moved.take().is_some();
                }
            }
        }
        for (node, outputs) in outputs.iter().enumerate() {
            let passes = self.nodes[self.first + node].b.clone();
            let writes = passes.iter().flat_map(|b| {
                let writes = 0..self.pass(1, *b).writes.len();
                writes.map(move |i| (*b, i))
            });
            let writes: Vec<_> = writes.collect();
            let moved = outputs.iter().any(|output| output.moved.is_some());
            let unclear = outputs.iter().any(|output| output.unclear);
            for write in writes.into_iter().filter(|_| moved || unclear) {
                let Some(state) = self.contents.get_mut(&write) else {
                    continue;
                };
                if moved {
                    // Whoever reads it gets something else, whatever this content is.
                    *state = State::Differs(Diff {
                        ratio: f64::INFINITY,
                        ..Diff::default()
                    });
                } else if !state.differs() {
                    *state = State::Unknown;
                }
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
                    unclear: false,
                });
                continue;
            };
            let state = self.direct(Source::Pass(a, i), Source::Pass(b, i));
            self.contents.insert((b, i), state.clone());
            let (moved, unclear) = self.moved(x, y, i);
            outputs.push(Output {
                texture: self.texture(0, p.texture),
                state,
                moved,
                unclear,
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
                facts.inputs.push(self.input(words(&slot), a, b, writers));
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
                    back: BTreeSet::new(),
                    outside: Vec::new(),
                    by_passes: false,
                    slot,
                    state: State::Unknown,
                    possible: read.possible,
                    told: false,
                    seen: false,
                    wired: None,
                });
            }
            for (p, q) in x.writes.iter().zip(&y.writes) {
                if p.keeps_old || q.keeps_old {
                    facts.inputs.push(self.old(p, q, writers));
                }
            }
        } else {
            self.group(node, number, writers, &mut facts);
        }
        for input in &facts.inputs {
            from.extend(input.from.iter().copied().filter(|n| *n >= self.first));
        }
        from.remove(&number);
        facts.before = from;
        for side in [0, 1] {
            for pass in node.side(side) {
                let pass = self.pass(side, *pass);
                let old = pass.writes.iter().filter(|write| write.keeps_old);
                let old = old.map(|write| ((write.texture, &write.part), &write.old, false));
                let reads = pass.reads.iter();
                let reads =
                    reads.filter_map(|r| Some(((r.texture?, &r.part), &r.inputs, r.last_frame)));
                for (part, inputs, marked) in reads.chain(old) {
                    let earlier = inputs.sources.iter().filter(|source| {
                        self.node(side, **source)
                            .is_some_and(|node| node < self.first)
                    });
                    let earlier: Vec<Source> = earlier.copied().collect();
                    if marked || !earlier.is_empty() {
                        let back = writers.back(self, side, part, &earlier);
                        facts
                            .back
                            .extend(back.into_iter().filter_map(|p| self.node_of[side][p]));
                    }
                }
            }
        }
        facts
    }

    fn old(&self, a: &Write, b: &Write, writers: &Writers) -> Input {
        let sides = [(0, a), (1, b)];
        let nodes = sides.into_iter().flat_map(|(side, write)| {
            let sources = write.old.sources.iter();
            sources.filter_map(move |s| self.node(side, *s))
        });
        fn asked(write: &Write) -> Asked<'_> {
            Asked {
                inputs: &write.old,
                part: Some((write.texture, &write.part)),
            }
        }
        let found = self.sources(asked(a), asked(b));
        let turns = sides.map(|(side, write)| {
            self.last_turn(side, (write.texture, &write.part), &write.old, writers)
        });
        let back = match turns {
            [Some(p), Some(q)] => p.into_iter().chain(q).collect(),
            _ => BTreeSet::new(),
        };
        Input {
            slot: "old content".to_owned(),
            texture: self.texture(0, a.texture),
            from: nodes.collect(),
            by_passes: self.by_passes(0, &a.old) && self.by_passes(1, &b.old),
            back,
            outside: found.outside,
            state: found.state,
            possible: false,
            seen: false,
            told: false,
            wired: found.wired,
            doubt: found.doubt,
        }
    }

    /// Facts for several passes that nothing tells apart, or for one without a counterpart.
    fn group(&self, node: &Node, number: usize, writers: &Writers, facts: &mut Facts) {
        let mut inputs = [Inputs::default(), Inputs::default()];
        let mut possible = false;
        // What all of them got from the last frame, as long as there is nothing else.
        let mut back = Some(BTreeSet::new());
        facts.complete = [true; 2];
        for (side, inputs) in inputs.iter_mut().enumerate() {
            inputs.described = true;
            for pass in node.side(side) {
                let pass = self.pass(side, *pass);
                facts.complete[side] &= pass.complete;
                let reads = pass.reads.iter().filter(|read| read.texture.is_some());
                possible |= reads.clone().any(|read| read.possible);
                let reads = reads.filter_map(|r| Some(((r.texture?, &r.part), &r.inputs)));
                let old = pass.writes.iter().filter(|w| w.keeps_old);
                let old = old.map(|w| ((w.texture, &w.part), &w.old));
                for (part, from) in reads.chain(old) {
                    match (&mut back, self.last_turn(side, part, from, writers)) {
                        (Some(back), Some(more)) => back.extend(more),
                        _ => back = None,
                    }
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
        let found = if alone {
            Found {
                state: State::Unknown,
                wired: None,
                doubt: Some("only one side has this pass".to_owned()),
                outside: Vec::new(),
            }
        } else {
            let asked = |side: usize| Asked {
                inputs: &inputs[side],
                part: None,
            };
            self.sources(asked(0), asked(1))
        };
        facts.inputs.push(Input {
            slot: "all inputs".to_owned(),
            texture: "what the passes read".to_owned(),
            from,
            by_passes: [0, 1]
                .iter()
                .all(|side| self.by_passes(*side, &inputs[*side])),
            back: back.unwrap_or_default(),
            outside: found.outside,
            state: found.state,
            possible,
            seen: false,
            told: false,
            wired: found.wired,
            doubt: found.doubt,
        });
    }

    /// How many of several passes write to other places than in A, in whatever order. If nobody
    /// can tell, there are no words.
    fn group_moved(&self, node: &Node) -> (usize, Option<String>) {
        let places = |side: usize| -> Vec<&'a Write> {
            let passes = node.side(side).iter();
            passes.flat_map(|p| &self.pass(side, *p).writes).collect()
        };
        let (mut a, mut b) = (places(0), places(1));
        if a.len() != b.len() {
            return (0, None);
        }
        let place = |x: &Write, y: &Write| self.places((x.texture, &x.part), (y.texture, &y.part));
        // What is left if the same places are taken away on both sides.
        a.retain(
            |x| match b.iter().position(|y| place(x, y) == Place::Same) {
                Some(at) => {
                    b.remove(at);
                    false
                }
                None => true,
            },
        );
        if a.iter()
            .any(|x| b.iter().any(|y| place(x, y) == Place::Unclear))
        {
            return (a.len(), None);
        }
        let list = |side: usize, writes: &[&Write]| {
            let words = writes.iter().take(3).map(|write| self.place(side, write));
            words.collect::<Vec<_>>().join(" and ")
        };
        let words = || {
            let (from, to) = (list(0, &a), list(1, &b));
            format!("one of them writes {from} in A, but {to} in B")
        };
        (a.len(), (!a.is_empty()).then(words))
    }

    /// Whether the content differs from all that it can belong to. In a group, nobody knows which
    /// one of A that is, and those that cannot be compared may be the right one.
    fn differs_from_all(&self, node: &Node, b: Source, write: usize) -> bool {
        let there = |a: &usize| {
            let source = Source::Pass(*a, write);
            let has = write < self.pass(0, *a).writes.len();
            (has && self.same_place(source, b)).then_some(source)
        };
        let mut can = node.a.iter().filter_map(there);
        can.all(|a| self.direct(a, b).ratio().is_some())
    }

    /// Each content of B goes with the one of A that is most like it.
    fn group_outputs(&mut self, node: &Node, outputs: &mut Vec<Output>) {
        let (count, moved) = self.group_moved(node);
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
            // Another place is another content.
            let elsewhere = |a: usize| {
                let writes = 0..writes.min(self.pass(0, a).writes.len());
                let mut both = writes.map(|i| (Source::Pass(a, i), Source::Pass(*b, i)));
                both.any(|(a, b)| !self.same_place(a, b))
            };
            let all = free
                .iter()
                .enumerate()
                .map(|(at, a)| (at, elsewhere(*a), states(*a)));
            let best = all.min_by(|(_, p, x), (_, q, y)| {
                let order = worst(x).partial_cmp(&worst(y)).expect("no ratio is NaN");
                p.cmp(q).then(order)
            });
            let best = best.map(|(at, _, states)| (at, states));
            let Some((at, states)) = best else {
                continue;
            };
            let a = free.remove(at);
            for (i, state) in states.into_iter().enumerate() {
                let state = match state {
                    State::Differs(diff)
                        if !self.differs_from_all(node, Source::Pass(*b, i), i) =>
                    {
                        State::Few(diff)
                    }
                    state => state,
                };
                self.contents.insert((*b, i), state.clone());
                outputs.push(Output {
                    texture: self.texture(0, self.pass(0, a).writes[i].texture),
                    state,
                    moved: moved.clone().filter(|_| outputs.len() < count),
                    unclear: count > 0 && moved.is_none(),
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
    of: [BTreeMap<usize, Vec<(usize, Part)>>; 2],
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
                    let writers = all.of[side].entry(write.texture).or_default();
                    writers.push((*number, write.part));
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
        (texture, part): (usize, &Part),
        sources: &[Source],
    ) -> Vec<usize> {
        if let Some(writers) = self.of[side].get(&texture) {
            let same = writers.iter().filter(|(_, other)| other.overlaps(part));
            return same.map(|(pass, _)| *pass).collect();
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
