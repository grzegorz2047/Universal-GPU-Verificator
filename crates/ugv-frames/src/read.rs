//! Reads the description of frames, and finds out which content each read depends on.

use crate::content::Content;
use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::error::Category;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;

/// What kind of work a pass does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Draws.
    Draw,
    /// Dispatches.
    Dispatch,
    /// Fills a texture with one value.
    Clear,
    /// Copies.
    Copy,
    /// Makes one sample of several.
    Resolve,
    /// Anything else.
    Other,
}

/// The value of a constant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Constant {
    /// `true` or `false`.
    Flag(bool),
    /// A number.
    Number(f64),
    /// Several of them, such as a direction.
    Numbers(Vec<f64>),
    /// Anything else.
    Text(String),
}

/// A part of a texture. What is not given means all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, PartialOrd, Ord)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct Part {
    pub mip: Option<u32>,
    pub layer: Option<u32>,
    /// Left, top, width, height.
    pub rect: Option<[u32; 4]>,
}

#[derive(Clone, Debug)]
pub(crate) struct Texture {
    pub handle: String,
    pub name: Option<String>,
    pub size: Option<[u32; 2]>,
    pub format: Option<String>,
    place: Option<Place>,
}

#[derive(Clone, Debug)]
struct Place {
    memory: String,
    from: u64,
    to: u64,
}

/// Where a content comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Source {
    /// A pass, and which of its writes.
    Pass(usize, usize),
    /// Something from outside.
    Outside(usize),
}

/// What a read depends on.
#[derive(Clone, Debug, Default)]
pub(crate) struct Inputs {
    pub sources: Vec<Source>,
    /// Whether the sources cover all that is read.
    pub described: bool,
    /// What was written last into the same memory since then, for another texture.
    pub overwritten: Option<Source>,
}

#[derive(Clone, Debug)]
pub(crate) struct Read {
    pub slot: Option<String>,
    /// Nothing if the slot is empty.
    pub texture: Option<usize>,
    pub part: Part,
    pub possible: bool,
    pub last_frame: bool,
    pub content: Option<Content>,
    pub inputs: Inputs,
}

#[derive(Clone, Debug)]
pub(crate) struct Write {
    pub texture: usize,
    pub part: Part,
    /// Whether the old content is an input.
    pub keeps_old: bool,
    pub content: Option<Content>,
    pub old: Inputs,
}

#[derive(Clone, Debug)]
pub(crate) struct Outside {
    pub texture: usize,
    pub part: Part,
    pub content: Option<Content>,
}

#[derive(Clone, Debug)]
pub(crate) struct Pass {
    pub frame: u64,
    /// The number in its frame, from 1.
    pub number: usize,
    pub kind: Kind,
    pub name: Option<String>,
    pub program: Option<String>,
    pub built: Option<String>,
    pub constants: BTreeMap<String, Constant>,
    pub programs: BTreeMap<String, u64>,
    pub reads: Vec<Read>,
    /// Whether `reads` are all of them.
    pub complete: bool,
    pub writes: Vec<Write>,
}

/// The description of one or more frames.
#[derive(Clone, Debug)]
pub struct Frames {
    /// What the report calls them.
    pub name: String,
    pub(crate) textures: Vec<Texture>,
    pub(crate) outside: Vec<Outside>,
    pub(crate) passes: Vec<Pass>,
    /// Two runs give the same bytes, unless something differs that the file lists.
    pub(crate) repeats: bool,
    pub(crate) notes: Vec<String>,
}

/// The first line.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    ugv_frames: Option<u64>,
    name: Option<String>,
    repeats: Option<bool>,
}

/// Any other line. Which fields go together is checked later.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    name: Option<String>,
    texture: Option<String>,
    size: Option<[u32; 2]>,
    format: Option<String>,
    memory: Option<String>,
    offset: Option<u64>,
    bytes: Option<u64>,
    outside: Option<String>,
    part: Option<Part>,
    content: Option<Content>,
    pass: Option<Kind>,
    frame: Option<u64>,
    program: Option<String>,
    built: Option<String>,
    constants: Option<Pairs<Constant>>,
    programs: Option<Pairs<u64>>,
    reads: Option<Vec<ReadLine>>,
    more_reads: Option<bool>,
    writes: Option<Vec<WriteLine>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadLine {
    texture: Option<String>,
    slot: Option<String>,
    #[serde(default)]
    part: Part,
    #[serde(default)]
    possible: bool,
    #[serde(default)]
    empty: bool,
    #[serde(default)]
    last_frame: bool,
    content: Option<Content>,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Replaces {
    All,
    Part,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteLine {
    texture: String,
    #[serde(default)]
    part: Part,
    replaces: Option<Replaces>,
    #[serde(default)]
    blends: bool,
    content: Option<Content>,
}

/// Names with something. One that occurs twice is an error; it would be lost in a map.
struct Pairs<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Pairs<T> {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct All<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for All<T> {
            type Value = Pairs<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<T>, A::Error> {
                let mut pairs = BTreeMap::new();
                while let Some((name, value)) = map.next_entry::<String, T>()? {
                    let name = one_line(name);
                    if pairs.contains_key(&name) {
                        return Err(A::Error::custom(format!("`{name}` occurs twice")));
                    }
                    pairs.insert(name, value);
                }
                Ok(Pairs(pairs))
            }
        }
        input.deserialize_map(All(PhantomData))
    }
}

/// Free text must not look like another line of the report.
fn one_line(text: String) -> String {
    if text.contains(char::is_control) {
        text.replace(char::is_control, " ")
    } else {
        text
    }
}

/// Whether two of `mip` or `layer` can be the same, and whether the first one includes the second.
fn index(a: Option<u32>, b: Option<u32>) -> (bool, bool) {
    (a.is_none() || b.is_none() || a == b, a.is_none() || a == b)
}

/// What is left of a rectangle without another one, or nothing if they do not overlap.
fn without([x, y, w, h]: [u32; 4], other: [u32; 4]) -> Option<Vec<[u32; 4]>> {
    let [right, bottom] = [x.saturating_add(w), y.saturating_add(h)];
    let left = other[0].max(x);
    let top = other[1].max(y);
    let end = other[0].saturating_add(other[2]).min(right);
    let below = other[1].saturating_add(other[3]).min(bottom);
    if left >= end || top >= below {
        return None;
    }
    let rest = [
        [x, y, w, top - y],
        [x, below, w, bottom - below],
        [x, top, left - x, below - top],
        [end, top, right - end, below - top],
    ];
    Some(rest.into_iter().filter(|r| r[2] > 0 && r[3] > 0).collect())
}

impl Part {
    /// The rectangle of this part, if it is known. `size` is that of the texture.
    pub fn area(&self, size: Option<[u32; 2]>) -> Option<[u32; 4]> {
        self.rect.or_else(|| self.level(size))
    }

    /// All of this mip.
    fn level(&self, size: Option<[u32; 2]>) -> Option<[u32; 4]> {
        let mip = self.mip.unwrap_or(0).min(31);
        size.map(|[w, h]| [0, 0, (w >> mip).max(1), (h >> mip).max(1)])
    }

    /// Whether the two have something in common.
    pub fn overlaps(&self, other: &Self) -> bool {
        let rects = match (self.rect, other.rect) {
            (Some(a), Some(b)) => without(a, b).is_some(),
            _ => true,
        };
        index(self.mip, other.mip).0 && index(self.layer, other.layer).0 && rects
    }

    /// What is left of the overlap with `read` after all parts of `newer` were written over it.
    fn is_hidden(&self, read: &Self, newer: &[Self], size: Option<[u32; 2]>) -> bool {
        let both = Self {
            mip: self.mip.or(read.mip),
            layer: self.layer.or(read.layer),
            rect: None,
        };
        let mut left = match (self.rect, read.rect) {
            (Some([x, y, w, h]), Some([u, v, wide, high])) => {
                let (left, top) = (x.max(u), y.max(v));
                let right = x.saturating_add(w).min(u.saturating_add(wide));
                let bottom = y.saturating_add(h).min(v.saturating_add(high));
                vec![[left, top, right - left, bottom - top]]
            }
            (Some(one), None) | (None, Some(one)) => vec![one],
            // If the size is not known, only a write of everything hides it.
            (None, None) => vec![both.level(size).unwrap_or([0, 0, u32::MAX, u32::MAX])],
        };
        for part in newer {
            if index(part.mip, both.mip).1 && index(part.layer, both.layer).1 {
                left = match part.rect {
                    None => Vec::new(),
                    Some(rect) => left
                        .into_iter()
                        .flat_map(|one| without(one, rect).unwrap_or_else(|| vec![one]))
                        .collect(),
                };
            }
        }
        left.is_empty()
    }
}

/// What happens to a texture, in the order of the file.
struct Event {
    source: Source,
    part: Part,
    time: usize,
}

/// Follows the contents of all textures through the file.
#[derive(Default)]
struct Books {
    events: Vec<Vec<Event>>,
    /// All textures in a piece of memory.
    memories: HashMap<String, Vec<usize>>,
    time: usize,
}

impl Books {
    fn write(&mut self, texture: usize, source: Source, part: Part) {
        self.time += 1;
        let time = self.time;
        self.events[texture].push(Event { source, part, time });
    }

    /// Finds what is in a part of a texture. `before` leaves out what was written in this frame
    /// or later.
    fn find(
        &self,
        textures: &[Texture],
        passes: &[Pass],
        texture: usize,
        part: Part,
        before: Option<u64>,
    ) -> Inputs {
        let size = textures[texture].size;
        let mut left = vec![part];
        // A part of what is left was written, but not how much of it is known: "all mips" are
        // those that the file knows.
        let mut touched = Vec::new();
        let (mut sources, mut oldest) = (Vec::new(), usize::MAX);
        // The parts of the newer writes. A write to one layer leaves a read of all layers open, but
        // it hides the older writes to the same layer.
        let mut newer: Vec<Part> = Vec::new();
        for event in self.events[texture].iter().rev() {
            if left.is_empty() {
                break;
            }
            if let (Source::Pass(pass, _), Some(before)) = (event.source, before)
                && passes[pass].frame >= before
            {
                continue;
            }
            if !event.part.overlaps(&part) || event.part.is_hidden(&part, &newer, size) {
                continue;
            }
            newer.push(event.part);
            let (mut rest, mut used) = (Vec::new(), false);
            for part in left {
                let (mip, all_mips) = index(event.part.mip, part.mip);
                let (layer, all_layers) = index(event.part.layer, part.layer);
                let all = all_mips && all_layers;
                let cut = match (part.area(size), event.part.rect) {
                    (_, None) => Some(Vec::new()),
                    (Some(area), Some(rect)) => without(area, rect),
                    // The size is not known, so something may be left.
                    (None, Some(_)) => Some(vec![[0, 0, u32::MAX, u32::MAX]]),
                };
                let Some(cut) = cut.filter(|_| mip && layer) else {
                    rest.push(part);
                    continue;
                };
                used = true;
                if all {
                    let area = |rect| Part {
                        rect: Some(rect),
                        ..part
                    };
                    rest.extend(cut.into_iter().map(area));
                } else {
                    if cut.is_empty() {
                        touched.push(part);
                    }
                    rest.push(part);
                }
            }
            left = rest;
            if used {
                sources.push(event.source);
                oldest = event.time;
            }
        }
        sources.reverse();
        let described = left.iter().all(|part| touched.contains(part));
        Inputs {
            overwritten: self.overwritten(textures, texture, oldest),
            described,
            sources,
        }
    }

    /// What was written last into the memory of `texture` after `time`, for another one.
    fn overwritten(&self, textures: &[Texture], texture: usize, time: usize) -> Option<Source> {
        let place = textures[texture].place.as_ref()?;
        let others = self.memories.get(&place.memory)?.iter();
        let events = others
            .filter(|other| **other != texture)
            .filter(|other| {
                let other = textures[**other].place.as_ref();
                other.is_some_and(|other| other.from < place.to && place.from < other.to)
            })
            .flat_map(|other| self.events[*other].iter().rev().take(1));
        let events = events.filter(|event| event.time > time);
        events
            .max_by_key(|event| event.time)
            .map(|event| event.source)
    }
}

/// Collects what the lines say.
#[derive(Default)]
struct Reader {
    handles: HashMap<String, usize>,
    /// What happens, in the order of the file: a pass, or something from outside.
    order: Vec<Source>,
    textures: Vec<Texture>,
    outside: Vec<Outside>,
    passes: Vec<Pass>,
    frame: u64,
    number: usize,
}

impl Reader {
    fn texture(&self, handle: &str) -> Result<usize, String> {
        self.handles.get(handle).copied().ok_or_else(|| {
            format!(
                "no line before this one describes the texture `{}`",
                one_line(handle.into())
            )
        })
    }

    fn new_texture(&mut self, handle: String, line: Line) -> Result<(), String> {
        let place = match (line.memory, line.offset, line.bytes) {
            (None, None, None) => None,
            (Some(memory), Some(from), Some(bytes)) => Some(Place {
                memory,
                from,
                to: from
                    .checked_add(bytes)
                    .ok_or("`offset` and `bytes` are too large")?,
            }),
            _ => return Err("`memory`, `offset` and `bytes` belong together".to_owned()),
        };
        if line.size.is_some_and(|size| size.contains(&0)) {
            return Err("`size` has to be more than 0".to_owned());
        }
        let number = self.textures.len();
        self.handles.insert(handle.clone(), number);
        self.textures.push(Texture {
            handle: one_line(handle),
            name: line.name.map(one_line),
            size: line.size,
            format: line.format.map(one_line),
            place,
        });
        Ok(())
    }

    fn check(part: &Part, content: Option<&Content>) -> Result<(), String> {
        if part.rect.is_some_and(|[_, _, w, h]| w == 0 || h == 0) {
            return Err("the width and height of a `rect` have to be more than 0".to_owned());
        }
        content.map_or(Ok(()), Content::check)
    }

    fn read(&self, read: ReadLine) -> Result<Read, String> {
        let texture = match (read.texture, read.empty) {
            (Some(handle), false) => Some(self.texture(&handle)?),
            (None, true) => None,
            _ => return Err("a read has either a `texture` or `\"empty\":true`".to_owned()),
        };
        Self::check(&read.part, read.content.as_ref())?;
        Ok(Read {
            slot: read.slot.map(one_line),
            inputs: Inputs::default(),
            texture,
            part: read.part,
            possible: read.possible,
            last_frame: read.last_frame,
            content: read.content,
        })
    }

    fn pass(&mut self, kind: Kind, line: Line) -> Result<(), String> {
        let frame = line.frame.unwrap_or(self.frame);
        if frame < self.frame && !self.passes.is_empty() {
            return Err(format!(
                "the number of the frame goes back from {} to {frame}",
                self.frame
            ));
        }
        if frame != self.frame {
            self.number = 0;
        }
        self.frame = frame;
        self.number += 1;
        let known = line.reads.is_some() || kind == Kind::Clear;
        let reads = line.reads.unwrap_or_default().into_iter();
        let reads = reads
            .map(|read| self.read(read))
            .collect::<Result<_, _>>()?;
        let mut writes = Vec::new();
        for write in line.writes.unwrap_or_default() {
            Self::check(&write.part, write.content.as_ref())?;
            let texture = self.texture(&write.texture)?;
            let keeps_old = write.blends || write.replaces != Some(Replaces::All);
            writes.push(Write {
                texture,
                part: write.part,
                keeps_old,
                content: write.content,
                old: Inputs::default(),
            });
        }
        self.order.push(Source::Pass(self.passes.len(), 0));
        self.passes.push(Pass {
            frame,
            number: self.number,
            kind,
            name: line.name.map(one_line),
            program: line.program.map(one_line),
            built: line.built.map(one_line),
            constants: line.constants.map(|pairs| pairs.0).unwrap_or_default(),
            programs: line.programs.map(|pairs| pairs.0).unwrap_or_default(),
            reads,
            complete: known && line.more_reads != Some(true),
            writes,
        });
        Ok(())
    }

    fn line(&mut self, mut line: Line) -> Result<(), String> {
        let of_texture = line.size.is_some()
            || line.format.is_some()
            || line.memory.is_some()
            || line.offset.is_some()
            || line.bytes.is_some();
        let of_outside = line.part.is_some() || line.content.is_some();
        let of_pass = line.frame.is_some()
            || line.program.is_some()
            || line.built.is_some()
            || line.constants.is_some()
            || line.programs.is_some()
            || line.reads.is_some()
            || line.more_reads.is_some()
            || line.writes.is_some();
        let (texture, outside) = (line.texture.take(), line.outside.take());
        match (texture, outside, line.pass) {
            (Some(handle), None, None) if !of_outside && !of_pass => self.new_texture(handle, line),
            (None, Some(handle), None) if !of_texture && !of_pass && line.name.is_none() => {
                let texture = self.texture(&handle)?;
                let part = line.part.unwrap_or_default();
                Self::check(&part, line.content.as_ref())?;
                self.order.push(Source::Outside(self.outside.len()));
                self.outside.push(Outside {
                    texture,
                    part,
                    content: line.content,
                });
                Ok(())
            }
            (None, None, Some(kind)) if !of_texture && !of_outside => self.pass(kind, line),
            _ => Err(
                "a line describes either a `texture`, or something from `outside`, or a \
                      `pass`, with the keys that belong to it"
                    .to_owned(),
            ),
        }
    }
}

impl Reader {
    /// Brings all parts to one form: what means all of a texture is no part. "All mips" and mip 0
    /// are the same if the file never speaks of another mip.
    fn one_form(&mut self) {
        let mut several = vec![[false; 2]; self.textures.len()];
        let mut parts: Vec<(usize, &mut Part)> = Vec::new();
        for pass in &mut self.passes {
            let reads = pass.reads.iter_mut();
            parts.extend(reads.filter_map(|read| Some((read.texture?, &mut read.part))));
            let writes = pass.writes.iter_mut();
            parts.extend(writes.map(|write| (write.texture, &mut write.part)));
        }
        let outside = self.outside.iter_mut();
        parts.extend(outside.map(|outside| (outside.texture, &mut outside.part)));
        for (texture, part) in &parts {
            several[*texture][0] |= part.mip.is_some_and(|mip| mip > 0);
            several[*texture][1] |= part.layer.is_some_and(|layer| layer > 0);
        }
        for (texture, part) in parts {
            let level = part.level(self.textures[texture].size);
            if let (Some([x, y, w, h]), Some([_, _, width, height])) = (part.rect, level)
                && [x, y] == [0, 0]
                && w >= width
                && h >= height
            {
                part.rect = None;
            }
            part.mip = part.mip.filter(|_| several[texture][0]);
            part.layer = part.layer.filter(|_| several[texture][1]);
        }
    }

    /// Finds out what every read depends on.
    fn follow(&mut self) {
        let mut books = Books::default();
        books.events.resize_with(self.textures.len(), Vec::new);
        for (number, texture) in self.textures.iter().enumerate() {
            if let Some(place) = &texture.place {
                let all = books.memories.entry(place.memory.clone()).or_default();
                all.push(number);
            }
        }
        for step in &self.order {
            let Source::Pass(number, _) = *step else {
                if let Source::Outside(number) = step {
                    let outside = &self.outside[*number];
                    books.write(outside.texture, *step, outside.part);
                }
                continue;
            };
            let find = |texture: usize, part: Part, before| {
                books.find(&self.textures, &self.passes, texture, part, before)
            };
            let pass = &self.passes[number];
            let reads = pass.reads.iter().map(|read| {
                let before = read.last_frame.then_some(pass.frame);
                let find = |texture| find(texture, read.part, before);
                read.texture.map(find).unwrap_or_default()
            });
            let reads: Vec<Inputs> = reads.collect();
            let writes = pass.writes.iter();
            let old: Vec<Inputs> = writes.map(|w| find(w.texture, w.part, None)).collect();
            let pass = &mut self.passes[number];
            for (read, inputs) in pass.reads.iter_mut().zip(reads) {
                read.inputs = inputs;
            }
            for (i, (write, old)) in pass.writes.iter_mut().zip(old).enumerate() {
                write.old = old;
                books.write(write.texture, Source::Pass(number, i), write.part);
            }
        }
    }
}

impl Frames {
    /// Reads a file. `file` is its name.
    ///
    /// # Errors
    ///
    /// Says what is wrong with the file, with the number of the line.
    pub fn read(file: &str, bytes: &[u8]) -> Result<Self, String> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let lines = bytes.split(|byte| *byte == b'\n').enumerate();
        let mut lines = lines
            .map(|(i, line)| (i + 1, line.trim_ascii()))
            .filter(|(_, line)| !line.is_empty())
            .peekable();
        let error = |number: usize, what: &str| format!("line {number}: {what}");
        let broken = |number: usize, e: &serde_json::Error| {
            error(
                number,
                &e.to_string().replace(" at line 1 column", " at column"),
            )
        };
        let (number, first) = lines.next().ok_or("the file is empty")?;
        let head: Head = serde_json::from_slice(first).map_err(|e| broken(number, &e))?;
        match head.ugv_frames {
            Some(1) => {}
            Some(version) => {
                return Err(error(
                    number,
                    &format!("version {version} is not known, only 1"),
                ));
            }
            None => {
                return Err(error(
                    number,
                    "the file has to begin with a line that has `\"ugv_frames\":1`; \
                     docs/FRAMES.md describes the format",
                ));
            }
        }
        let (mut reader, mut notes) = (Reader::default(), Vec::new());
        while let Some((number, text)) = lines.next() {
            match serde_json::from_slice(text) {
                Ok(line) => reader.line(line).map_err(|e| error(number, &e))?,
                Err(e) if e.classify() == Category::Eof && lines.peek().is_none() => {
                    notes.push(format!(
                        "the last line, {number}, is cut off and was ignored"
                    ));
                }
                Err(e) => return Err(broken(number, &e)),
            }
        }
        if reader.passes.is_empty() {
            return Err("there are no passes".to_owned());
        }
        reader.one_form();
        reader.follow();
        let short = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let short = short.strip_suffix(".jsonl").unwrap_or(short);
        Ok(Self {
            repeats: head.repeats == Some(true),
            name: head.name.map_or_else(|| short.to_owned(), one_line),
            textures: reader.textures,
            outside: reader.outside,
            passes: reader.passes,
            notes,
        })
    }
}
