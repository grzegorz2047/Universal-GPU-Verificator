//! Finds out which passes of two frames belong together. Handles are never compared.

use crate::read::{Frames, Part, Pass, Source, Write};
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
    /// Another pair would fit better crosswise, by the hashes or the constants.
    pub crossed: bool,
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
}

fn within(source: Source, first: usize) -> Option<usize> {
    match source {
        Source::Pass(pass, _) => pass.checked_sub(first),
        Source::Outside(_) => None,
    }
}

/// Whether two writes or reads go to the same place of their textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Same,
    /// The same corner, but another width or height, such as with a dynamic resolution.
    Resized,
    Elsewhere,
    /// The files do not say enough, or the part is so small that nobody can tell.
    Unclear,
}

/// Compares a part of a texture in A with one in B, relative to their sizes. If these are not the
/// same, the parts may differ by one pixel of the smaller texture, and by 1/64.
pub(crate) fn place(frames: [&Frames; 2], a: (usize, &Part), b: (usize, &Part)) -> Place {
    let other = |a: Option<u32>, b: Option<u32>| a.unwrap_or(0) != b.unwrap_or(0);
    if other(a.1.mip, b.1.mip) || other(a.1.layer, b.1.layer) {
        return Place::Elsewhere;
    }
    if a.1.rect == b.1.rect && a.1.rect.is_none() {
        return Place::Same;
    }
    let sizes = [frames[0].textures[a.0].size, frames[1].textures[b.0].size];
    let (Some(_), Some(_)) = (sizes[0], sizes[1]) else {
        return if sizes[0] == sizes[1] && a.1.rect == b.1.rect {
            Place::Same
        } else {
            Place::Unclear
        };
    };
    let ends = |part: &Part, size: Option<[u32; 2]>| {
        let whole = Part {
            rect: None,
            ..*part
        };
        let [x, y, w, h] = part.area(size).expect("the size is known").map(i128::from);
        let [_, _, width, height] = whole.area(size).expect("the size is known").map(i128::from);
        [[x, x + w, width], [y, y + h, height]]
    };
    let (mut unclear, mut resized) = (false, false);
    for (p, q) in ends(a.1, sizes[0]).into_iter().zip(ends(b.1, sizes[1])) {
        let (all, other) = (p[2], q[2]);
        // Both in units of 1 / (all * other).
        let p = [p[0].min(all) * other, p[1].min(all) * other];
        let q = [q[0].min(other) * all, q[1].min(other) * all];
        let allowed = if sizes[0] == sizes[1] {
            0
        } else {
            (all * other / 64).max(all.max(other))
        };
        if (p[0] - q[0]).abs() > allowed {
            return Place::Elsewhere;
        }
        if (p[1] - q[1]).abs() > allowed {
            resized = true;
            continue;
        }
        // Small neighbours are nearer to each other than that.
        let common = p[1].min(q[1]) - p[0].max(q[0]);
        unclear |= common * 2 <= (p[1] - p[0]).max(q[1] - q[0]);
    }
    match (unclear, resized) {
        (true, _) => Place::Unclear,
        (_, true) => Place::Resized,
        _ => Place::Same,
    }
}

/// Compares where two passes write to, if that tells anything: if they do not write everything.
fn places(frames: [&Frames; 2], a: &Pass, b: &Pass) -> Option<Place> {
    let whole = |pass: &Pass| pass.writes.iter().all(|w| w.part == Part::default());
    if a.writes.len() != b.writes.len() || whole(a) && whole(b) {
        return None;
    }
    let both = a.writes.iter().zip(&b.writes);
    let places = both.map(|(a, b)| place(frames, (a.texture, &a.part), (b.texture, &b.part)));
    places.reduce(|x, y| match (x, y) {
        (Place::Elsewhere, _) | (_, Place::Elsewhere) => Place::Elsewhere,
        (Place::Unclear, _) | (_, Place::Unclear) => Place::Unclear,
        (Place::Same, Place::Same) => Place::Same,
        _ => Place::Resized,
    })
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
        match self.places(a, b) {
            Some(Place::Same) => evidence.place += 1,
            Some(Place::Elsewhere) => evidence.against += 1,
            _ => {}
        }
        evidence
    }

    fn places(&self, a: usize, b: usize) -> Option<Place> {
        let [x, y] = &self.sides;
        places([x.frames, y.frames], x.pass(a), y.pass(b))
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
        let same = |j: &&usize| {
            let (a, b) = if side == 0 { (i, **j) } else { (**j, i) };
            self.places(a, b) == Some(Place::Same)
        };
        candidates.extend(members.iter().filter(same));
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

    /// Pairs all passes of a class by where they write to, if that tells all of them apart.
    fn by_place(&self, class: usize) -> Option<Vec<(usize, usize)>> {
        let class = &self.classes[class];
        let [a, b] = &class.members;
        if !class.sure || a.len() != b.len() || a.len() < 2 {
            return None;
        }
        let mut pairs = Vec::new();
        for a in a {
            let mut same = b
                .iter()
                .filter(|b| self.places(*a, **b) == Some(Place::Same));
            let (b, more) = (*same.next()?, same.next());
            if more.is_some() {
                return None;
            }
            pairs.push((*a, b));
        }
        let mut taken = BTreeSet::new();
        pairs.iter().all(|(_, b)| taken.insert(*b)).then_some(pairs)
    }

    /// The passes of A with a partner, if one of the two writes to a place to which not as many
    /// passes of this kind write on the other side. One of them went to a wrong place, and nobody
    /// knows which one.
    fn crowded(&self) -> BTreeSet<usize> {
        let mut all = BTreeSet::new();
        for side in 0..2 {
            let mut places: BTreeMap<_, Vec<usize>> = BTreeMap::new();
            for i in 0..self.partner[side].len() {
                let pass = self.sides[side].pass(i);
                let writes = pass.writes.iter().map(|write| (write.texture, write.part));
                let writes: Vec<_> = writes.collect();
                if writes.iter().any(|(_, part)| *part != Part::default()) {
                    places.entry((pass.kind as u8, writes)).or_default().push(i);
                }
            }
            for ((kind, _), here) in places.into_iter().filter(|(_, here)| here.len() > 1) {
                let there = (0..self.partner[1 - side].len()).filter(|j| {
                    let (a, b) = if side == 0 {
                        (here[0], *j)
                    } else {
                        (*j, here[0])
                    };
                    let place = self.places(a, b);
                    self.sides[1 - side].pass(*j).kind as u8 == kind
                        && matches!(place, Some(Place::Same | Place::Resized))
                });
                let there: Vec<usize> = there.collect();
                if here.len() != there.len() {
                    for (side, passes) in [(side, here), (1 - side, there)] {
                        let with = passes.iter().filter(|i| self.partner[side][**i].is_some());
                        all.extend(with.filter_map(|i| match side {
                            0 => Some(*i),
                            _ => self.partner[1][*i],
                        }));
                    }
                }
            }
        }
        all
    }

    /// The passes of A that were matched by their neighbours, although the hashes and the constants
    /// of two such pairs fit better crosswise. Perhaps who reads them has bound them in another
    /// order.
    fn crossed(&self, how: &BTreeMap<usize, (&'static str, bool)>) -> BTreeSet<usize> {
        // What a pass can be known by: its hashes, one by one, and all of its constants.
        let marks = |side: usize, i: usize| {
            let pass = self.sides[side].pass(i);
            let hash = |write: &Write| write.content.as_ref()?.hash.clone();
            let constants = &pass.constants;
            let mut marks = vec![(!constants.is_empty()).then(|| format!("{constants:?}"))];
            marks.extend(pass.writes.iter().map(hash));
            marks
        };
        let same = |p: &[Option<String>], q: &[Option<String>]| {
            let both = p.iter().zip(q);
            both.filter(|(p, q)| p.is_some() && p == q).count()
        };
        let mut all = BTreeSet::new();
        for class in &self.classes {
            let pairs = class.members[0].iter().filter_map(|a| {
                let (words, _) = how.get(a)?;
                let b = self.partner[0][*a].filter(|_| !words.ends_with("place"))?;
                Some((*a, marks(0, *a), marks(1, b)))
            });
            let pairs: Vec<_> = pairs.collect();
            let mut by_mark: BTreeMap<(usize, &str), Vec<usize>> = BTreeMap::new();
            for (i, (_, _, b)) in pairs.iter().enumerate() {
                for (at, mark) in b.iter().enumerate() {
                    if let Some(mark) = mark {
                        by_mark.entry((at, mark)).or_default().push(i);
                    }
                }
            }
            for (a, mine, own) in &pairs {
                // Only what its own partner does not have can speak for another one.
                let lost = (0..mine.len()).filter(|at| own.get(*at) != Some(&mine[*at]));
                let lost = lost.filter_map(|at| by_mark.get(&(at, mine[at].as_deref()?)));
                for other in lost.flatten() {
                    let (c, theirs, its) = &pairs[*other];
                    if same(mine, its) + same(theirs, own) > same(mine, own) + same(theirs, its) {
                        all.extend([*a, *c]);
                    }
                }
            }
        }
        all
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
        for (own, members) in found
            .into_iter()
            .filter(|(_, m)| m.iter().all(|side| !side.is_empty()))
        {
            // If both sides have passes of this kind without a key, one of several may be missing
            // here, and another one there.
            let kind = sides[0].pass(members[0][0]).kind;
            let nameless = |side: usize| {
                let passes = left[side].iter().map(|i| sides[side].pass(*i));
                let mut mine = passes.filter(|pass| pass.kind == kind);
                mine.any(|pass| key(&sides[side], pass).is_none())
            };
            let several = members.iter().any(|side| side.len() > 1);
            // These may also belong to those that were found in an earlier step.
            let earlier = |side: usize| {
                let taken =
                    (0..passes[side].len()).filter(|i| left[side].binary_search(i).is_err());
                let mut keys = taken.map(|i| key(&sides[side], sides[side].pass(i)));
                keys.any(|other| other.as_ref() == Some(&own))
            };
            let sure = sure && !(several && nameless(0) && nameless(1) || earlier(0) && earlier(1));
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
    let mut all = Matching {
        partner: passes.map(|passes| vec![None; passes.len()]),
        sides,
        classes,
        class_of,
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
    // Then those that share a place with nobody of their class, and have it on both sides. If the
    // reads of one contradict that, it is this one that reads something else.
    for number in 0..all.classes.len() {
        let Some(pairs) = all.by_place(number) else {
            continue;
        };
        let words = if all.classes[number].how[0] == "by name" {
            "by name and place"
        } else {
            "by program and place"
        };
        for (a, b) in pairs {
            how.insert(a, (words, true));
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
        let crowded = all.crowded();
        for a in &crowded {
            if let Some(b) = all.partner[0][*a].take() {
                all.partner[1][b] = None;
                together.extend([all.class_of[0][*a], all.class_of[1][b]]);
            }
            how.remove(a);
        }
        if wrong.is_empty() && crowded.is_empty() {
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
    let crossed = all.crossed(how);
    for (a, (words, certain)) in how {
        let b = all.partner[0][*a].expect("it has a partner");
        nodes.push(Node {
            a: vec![passes[0][*a]],
            b: vec![passes[1][b]],
            how: words,
            certain: *certain && !crossed.contains(a),
            crossed: crossed.contains(a),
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
            crossed: false,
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
                crossed: false,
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
