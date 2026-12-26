//! Finds out which passes of two frames belong together. Handles are never compared.

use crate::read::{Frames, Pass, Source};
use std::collections::{BTreeMap, BTreeSet};

/// Passes of A and B that belong together: one of each, several if nothing tells them apart, or
/// one that has no counterpart.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    /// Numbers in the list of all passes of A.
    pub a: Vec<usize>,
    pub b: Vec<usize>,
    pub how: &'static str,
    pub certain: bool,
}

impl Node {
    pub fn pair(&self) -> Option<(usize, usize)> {
        match (self.a.as_slice(), self.b.as_slice()) {
            ([a], [b]) => Some((*a, *b)),
            _ => None,
        }
    }

    pub fn side(&self, side: usize) -> &[usize] {
        [&self.a, &self.b][side]
    }
}

/// Which texture a read is for, in the words of both files.
pub(crate) type Slot = (Option<String>, usize);

/// The slot of read `i` of a pass: its name, or its place in the list.
pub(crate) fn slot(pass: &Pass, i: usize) -> Slot {
    match &pass.reads[i].slot {
        Some(name) => {
            let same = pass.reads[..i]
                .iter()
                .filter(|read| read.slot.as_ref() == Some(name));
            (Some(name.clone()), same.count())
        }
        None => (None, i),
    }
}

/// What one side says about its frame.
struct Side<'a> {
    frames: &'a Frames,
    /// The passes of the frame.
    passes: &'a [usize],
    /// For each pass of the frame, what it certainly reads: the slot and the pass that wrote it.
    reads: Vec<Vec<(Slot, usize)>>,
    /// For each pass of the frame, who certainly reads it, and where.
    readers: Vec<Vec<(Slot, usize)>>,
}

impl<'a> Side<'a> {
    fn new(frames: &'a Frames, passes: &'a [usize]) -> Self {
        let mut side = Self {
            frames,
            passes,
            reads: vec![Vec::new(); passes.len()],
            readers: vec![Vec::new(); passes.len()],
        };
        let first = passes.first().copied().unwrap_or(0);
        for (i, number) in passes.iter().enumerate() {
            let pass = &frames.passes[*number];
            let reads = pass.reads.iter().enumerate();
            let reads = reads.filter(|(_, read)| !read.possible && !read.last_frame);
            let mut all: Vec<(Slot, usize)> = Vec::new();
            for (at, read) in reads {
                let slot = slot(pass, at);
                all.extend(
                    read.inputs
                        .sources
                        .iter()
                        .filter_map(|s| within(*s, first))
                        .map(|p| (slot.clone(), p)),
                );
            }
            for (at, write) in pass
                .writes
                .iter()
                .enumerate()
                .filter(|(_, write)| write.keeps_old)
            {
                let slot = (Some("old content".to_owned()), at);
                all.extend(
                    write
                        .old
                        .sources
                        .iter()
                        .filter_map(|s| within(*s, first))
                        .map(|p| (slot.clone(), p)),
                );
            }
            for (slot, from) in &all {
                side.readers[*from].push((slot.clone(), i));
            }
            side.reads[i] = all;
        }
        side
    }

    fn pass(&self, i: usize) -> &'a Pass {
        &self.frames.passes[self.passes[i]]
    }

    /// The part that a pass writes, relative to the texture, in 1/64.
    fn place(&self, i: usize) -> Option<Vec<i64>> {
        let writes = self.pass(i).writes.iter();
        let place = writes.map(|write| relative(self.frames, write.texture, &write.part));
        place.collect::<Option<Vec<_>>>().map(|all| all.concat())
    }
}

fn within(source: Source, first: usize) -> Option<usize> {
    match source {
        Source::Pass(pass, _) => pass.checked_sub(first),
        Source::Outside(_) => None,
    }
}

/// A part relative to its texture: the mip, the layer and the rectangle in 1/64. Nothing if there
/// is a rectangle and the size of the texture is not known.
pub(crate) fn relative(
    frames: &Frames,
    texture: usize,
    part: &crate::read::Part,
) -> Option<Vec<i64>> {
    let number = |n: Option<u32>| n.map_or(-1, i64::from);
    let mut all = vec![number(part.mip), number(part.layer)];
    if let Some([x, y, w, h]) = part.rect {
        let size = frames.textures[texture].size?;
        let mip = part.mip.unwrap_or(0).min(31);
        let [width, height] = size.map(|size| i64::from((size >> mip).max(1)));
        let share = |value: u32, of: i64| (i64::from(value) * 64 + of / 2) / of;
        all.extend([
            share(x, width),
            share(y, height),
            share(w, width),
            share(h, height),
        ]);
    }
    Some(all)
}

/// The passes of one class: they have the same name, the same program or the same kind.
struct Class {
    members: [Vec<usize>; 2],
    how: [&'static str; 2],
    /// Whether two passes of this class are surely the same work.
    sure: bool,
}

/// What the neighbours say about two passes.
#[derive(Clone, Copy, Default)]
struct Evidence {
    /// Passes before them that belong together.
    before: usize,
    /// Passes after them.
    after: usize,
    place: usize,
    against: usize,
}

struct Matching<'a> {
    sides: [Side<'a>; 2],
    classes: Vec<Class>,
    class_of: [Vec<usize>; 2],
    partner: [Vec<Option<usize>>; 2],
    /// How often each place is written by the passes of a class.
    places: [Vec<Option<Vec<i64>>>; 2],
}

impl Matching<'_> {
    /// Asks the neighbours of `a` in A and `b` in B that have a partner.
    fn evidence(&self, a: usize, b: usize) -> Evidence {
        let mut evidence = Evidence::default();
        let ask = |mine: &[(Slot, usize)],
                   other: &[(Slot, usize)],
                   partner: &[Option<usize>],
                   for_all: bool| {
            let (mut agree, mut against) = (0, 0);
            for (slot, pass) in mine {
                let Some(partner) = partner[*pass] else {
                    continue;
                };
                if other.iter().any(|(s, p)| s == slot && *p == partner) {
                    agree += 1;
                } else if for_all || other.iter().any(|(s, _)| s == slot) {
                    against += 1;
                }
            }
            (agree, against)
        };
        let [x, y] = &self.sides;
        let [to_b, to_a] = &self.partner;
        let (before, against) = ask(&x.reads[a], &y.reads[b], to_b, false);
        let (_, also) = ask(&y.reads[b], &x.reads[a], to_a, false);
        evidence.before = before;
        evidence.against = against + also;
        // Somebody who reads `a` has to read `b`, unless its list in B is not complete.
        let complete = |side: &Side<'_>, partner: &[Option<usize>], pass: usize| {
            partner[pass].is_some_and(|p| side.pass(p).complete)
        };
        for (slot, reader) in &x.readers[a] {
            let one = [(slot.clone(), *reader)];
            let (agree, against) = ask(&one, &y.readers[b], to_b, complete(y, to_b, *reader));
            evidence.after += agree;
            evidence.against += against;
        }
        for (slot, reader) in &y.readers[b] {
            let one = [(slot.clone(), *reader)];
            evidence.against += ask(&one, &x.readers[a], to_a, complete(x, to_a, *reader)).1;
        }
        let places = [&self.places[0][a], &self.places[1][b]];
        if let [Some(p), Some(q)] = places
            && p.len() > 2 * self.sides[0].pass(a).writes.len()
        {
            if p == q {
                evidence.place += 1;
            } else {
                evidence.against += 1;
            }
        }
        evidence
    }

    /// The only pass of the other side that the neighbours speak for, if nothing speaks against
    /// it. With `both`, passes before and after it have to do that.
    fn only(&self, side: usize, i: usize, both: bool) -> Option<usize> {
        let class = self.class_of[side][i];
        let other = 1 - side;
        let mut candidates = BTreeSet::new();
        let (mine, theirs) = (&self.sides[side], &self.sides[other]);
        for (_, pass) in &mine.reads[i] {
            if let Some(partner) = self.partner[side][*pass] {
                candidates.extend(theirs.readers[partner].iter().map(|(_, p)| *p));
            }
        }
        for (_, pass) in &mine.readers[i] {
            if let Some(partner) = self.partner[side][*pass] {
                candidates.extend(theirs.reads[partner].iter().map(|(_, p)| *p));
            }
        }
        let members = &self.classes[class].members[other];
        if self.places[side][i]
            .as_ref()
            .is_some_and(|place| place.len() > 2 * mine.pass(i).writes.len())
        {
            let same = |j: &&usize| self.places[other][**j] == self.places[side][i];
            candidates.extend(members.iter().filter(same));
        }
        let mut found = None;
        for j in candidates {
            if self.class_of[other][j] != class || self.partner[other][j].is_some() {
                continue;
            }
            let evidence = if side == 0 {
                self.evidence(i, j)
            } else {
                self.evidence(j, i)
            };
            let enough = if both {
                evidence.before > 0 && evidence.after > 0
            } else {
                evidence.before + evidence.after + evidence.place > 0
            };
            if evidence.against == 0 && enough && found.replace(j).is_some() {
                return None;
            }
        }
        found
    }

    fn join(&mut self, a: usize, b: usize) {
        self.partner[0][a] = Some(b);
        self.partner[1][b] = Some(a);
    }
}

/// What tells the work of a pass: a kind and a text.
fn program(pass: &Pass) -> Option<String> {
    let programs: Vec<&str> = pass.programs.keys().map(String::as_str).collect();
    let program = pass.program.clone();
    program.or((!programs.is_empty()).then(|| programs.join(" ")))
}

/// Matches the passes of one frame. The result is sorted by the order in A, then in B.
pub(crate) fn matching(frames: [&Frames; 2], passes: [&[usize]; 2]) -> Vec<Node> {
    let sides = [0, 1].map(|s| Side::new(frames[s], passes[s]));
    let mut classes: Vec<Class> = Vec::new();
    let mut left = passes.map(|passes| (0..passes.len()).collect::<Vec<_>>());
    // Each step takes the passes for which both sides have the same key.
    type Key = (u8, String);
    let mut step = |key: &dyn Fn(&Side<'_>, &Pass) -> Option<Key>, how, sure| {
        let mut found: BTreeMap<Key, [Vec<usize>; 2]> = BTreeMap::new();
        for side in [0, 1] {
            for i in &left[side] {
                if let Some(key) = key(&sides[side], sides[side].pass(*i)) {
                    found.entry(key).or_default()[side].push(*i);
                }
            }
        }
        for members in found
            .into_values()
            .filter(|m| m.iter().all(|side| !side.is_empty()))
        {
            for side in [0, 1] {
                left[side].retain(|i| members[side].binary_search(i).is_err());
            }
            classes.push(Class { members, how, sure });
        }
    };
    step(
        &|_, pass| Some((0, pass.name.clone()?)),
        ["by name", "by name and neighbours"],
        true,
    );
    step(
        &|_, pass| Some((pass.kind as u8, program(pass)?)),
        ["by program", "by program and neighbours"],
        true,
    );
    let formats = |side: &Side<'_>, pass: &Pass| {
        let formats = pass.writes.iter().map(|write| {
            let format = side.frames.textures[write.texture].format.as_deref();
            format.unwrap_or("?")
        });
        Some((pass.kind as u8, formats.collect::<Vec<_>>().join(" ")))
    };
    let how = ["by kind and formats", "by kind, formats and neighbours"];
    step(&formats, how, false);
    step(
        &|_, pass| Some((pass.kind as u8, String::new())),
        ["by kind", "by kind and neighbours"],
        false,
    );
    let mut class_of = passes.map(|passes| vec![usize::MAX; passes.len()]);
    for (number, class) in classes.iter().enumerate() {
        for (side, class_of) in class_of.iter_mut().enumerate() {
            for i in &class.members[side] {
                class_of[*i] = number;
            }
        }
    }
    let places = [0, 1].map(|s| (0..passes[s].len()).map(|i| sides[s].place(i)).collect());
    let mut all = Matching {
        partner: passes.map(|passes| vec![None; passes.len()]),
        sides,
        classes,
        class_of,
        places,
    };
    // How each pass of A was matched, and whether that is certain.
    let mut how: BTreeMap<usize, (&'static str, bool)> = BTreeMap::new();
    for number in 0..all.classes.len() {
        let class = &all.classes[number];
        if let ([a], [b]) = (class.members[0].as_slice(), class.members[1].as_slice())
            && class.sure
        {
            let (a, b) = (*a, *b);
            how.insert(a, (class.how[0], true));
            all.join(a, b);
        }
    }
    // Neighbours help to match others, until nothing changes. A class in which they contradict
    // each other afterwards stays together.
    let mut together = BTreeSet::new();
    loop {
        let mut changed = true;
        while changed {
            changed = false;
            for a in 0..passes[0].len() {
                let class = all.class_of[0][a];
                if all.partner[0][a].is_some() || class == usize::MAX || together.contains(&class) {
                    continue;
                }
                let [of_a, of_b] = &all.classes[class].members;
                let (same, sure) = (of_a.len() == of_b.len(), all.classes[class].sure);
                // If one is missing, the ones after it would all be wrong.
                let both = !same;
                if let Some(b) = all.only(0, a, both)
                    && all.only(1, b, both) == Some(a)
                {
                    // Without a name or a program, all neighbours that there are have to agree.
                    let evidence = all.evidence(a, b);
                    let [x, y] = &all.sides;
                    let none =
                        |p: &[(Slot, usize)], q: &[(Slot, usize)]| p.is_empty() && q.is_empty();
                    let certain = sure
                        || evidence.before + evidence.after > 0
                            && (evidence.before > 0 || none(&x.reads[a], &y.reads[b]))
                            && (evidence.after > 0 || none(&x.readers[a], &y.readers[b]));
                    how.insert(a, (all.classes[class].how[1], certain));
                    all.join(a, b);
                    changed = true;
                }
            }
        }
        // The last one that is left in a class, if there are as many on both sides.
        for number in 0..all.classes.len() {
            let class = &all.classes[number];
            let free = |side: usize| {
                let free = |i: &&usize| all.partner[side][**i].is_none();
                class.members[side]
                    .iter()
                    .copied()
                    .filter(|i| free(&i))
                    .collect::<Vec<_>>()
            };
            if class.members[0].len() != class.members[1].len() || together.contains(&number) {
                continue;
            }
            if let ([a], [b]) = (free(0).as_slice(), free(1).as_slice()) {
                let (a, b) = (*a, *b);
                let others = class.members[0].len() > 1;
                let sure = class.sure && class.members[0].iter().all(|i| *i == a || how[i].1);
                let words = if others {
                    "as the last one left"
                } else {
                    class.how[0]
                };
                how.insert(a, (words, sure));
                all.join(a, b);
                changed = true;
            }
        }
        if changed {
            continue;
        }
        let mut wrong = BTreeSet::new();
        for (a, (words, _)) in &how {
            if let Some(b) = all.partner[0][*a]
                && words.ends_with("neighbours")
                && all.evidence(*a, b).against > 0
            {
                wrong.insert(all.class_of[0][*a]);
            }
        }
        if wrong.is_empty() {
            break;
        }
        for class in wrong {
            for side in [0, 1] {
                for i in &all.classes[class].members[side] {
                    all.partner[side][*i] = None;
                    if side == 0 {
                        how.remove(i);
                    }
                }
            }
            together.insert(class);
        }
    }
    nodes(&all, &how, passes)
}

fn nodes(
    all: &Matching<'_>,
    how: &BTreeMap<usize, (&'static str, bool)>,
    passes: [&[usize]; 2],
) -> Vec<Node> {
    let mut nodes = Vec::new();
    for (a, (words, certain)) in how {
        let b = all.partner[0][*a].expect("it has a partner");
        nodes.push(Node {
            a: vec![passes[0][*a]],
            b: vec![passes[1][b]],
            how: words,
            certain: *certain,
        });
    }
    for class in &all.classes {
        let free = [0, 1].map(|side| {
            let members = class.members[side].iter();
            let free = members.filter(|i| all.partner[side][**i].is_none());
            free.map(|i| passes[side][*i]).collect::<Vec<_>>()
        });
        let [a, b] = free;
        if a.is_empty() && b.is_empty() {
            continue;
        }
        let certain = class.sure && a.len() == b.len();
        nodes.push(Node {
            a,
            b,
            how: class.how[0],
            certain,
        });
    }
    for side in [0, 1] {
        for i in (0..passes[side].len()).filter(|i| all.class_of[side][*i] == usize::MAX) {
            let pass = all.sides[side].pass(i);
            // It is surely missing on the other side only if that side would have told.
            let others = &all.sides[1 - side];
            let others = (0..others.passes.len()).map(|i| others.pass(i));
            let others = others.filter(|other| other.kind == pass.kind);
            let (named, known) = others.fold((true, true), |(named, known), other| {
                (
                    named && other.name.is_some(),
                    known && program(other).is_some(),
                )
            });
            let mut node = Node {
                a: Vec::new(),
                b: Vec::new(),
                how: "no counterpart",
                certain: named && pass.name.is_some() || known && program(pass).is_some(),
            };
            [&mut node.a, &mut node.b][side].push(passes[side][i]);
            nodes.push(node);
        }
    }
    let end = usize::MAX;
    nodes.sort_by_key(|node| {
        let first = |side: &[usize]| side.first().copied().unwrap_or(end);
        (first(&node.a), first(&node.b))
    });
    nodes
}
