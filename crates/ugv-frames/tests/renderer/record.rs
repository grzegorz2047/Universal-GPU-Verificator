//! Writes down what the renderer did, more or less completely.

use super::pixels::{Image, hash};
use super::{COUNTS, HDR, KEPT, Run};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use ugv_frames::{Content, Kind};

pub struct Texture {
    pub name: &'static str,
    pub image: Arc<Image>,
    pub offset: u64,
    pub bytes: u64,
    /// Of the first mip of one layer.
    pub size: [usize; 2],
    /// Its tiles, layers or mips: where they are in the image, and how a file names them.
    pub parts: Vec<([usize; 4], Value)>,
}

#[derive(Clone)]
pub struct ReadRecord {
    pub slot: usize,
    /// The texture that the program says it reads.
    pub listed: usize,
    pub part: Option<usize>,
    pub last_frame: bool,
    pub content: Option<Content>,
}

#[derive(Clone)]
pub struct WriteRecord {
    pub texture: usize,
    pub part: Option<usize>,
    pub replaces: bool,
    pub blends: bool,
    pub content: Option<Content>,
    /// A hash of the whole texture, to see whether a fault changed anything.
    pub bytes: u64,
    pub image: Arc<Image>,
}

#[derive(Clone)]
pub struct Pass {
    pub frame: u64,
    pub number: usize,
    pub kind: Kind,
    pub name: &'static str,
    pub constants: Vec<(&'static str, Value)>,
    pub reads: Vec<ReadRecord>,
    pub writes: Vec<WriteRecord>,
}

/// What a recorder can do.
#[derive(Clone, Debug)]
pub struct Recorder {
    pub names: bool,
    /// Selects the handles and the order of passes that do not depend on each other. 0 keeps the
    /// order.
    pub order: u64,
    /// What really runs is different on another machine.
    pub machine: &'static str,
    /// Whether the file lists the constants, and promises that nothing else changes the bytes.
    pub constants: bool,
    pub repeats: bool,
    /// If this is not 0, nine of ten passes do not list all reads, and one output of ten is
    /// measured, and the last one of each frame.
    pub gaps: u64,
    /// Passes whose reads are complete and measured in spite of that.
    pub reads: BTreeSet<usize>,
    /// Passes whose outputs are measured in spite of that.
    pub outputs: BTreeSet<usize>,
    /// There are two passes more: a copy of the lit picture, which the others read, and a clear.
    pub extra: bool,
    /// Another way to write the same parts, if this is not 0.
    pub spelling: u64,
    /// If this is not 0, one of twelve figures is missing.
    pub figures: u64,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            names: true,
            order: 0,
            machine: "m1",
            constants: true,
            repeats: true,
            gaps: 0,
            reads: BTreeSet::new(),
            outputs: BTreeSet::new(),
            extra: false,
            spelling: 0,
            figures: 0,
        }
    }
}

/// Whether the second pass has to stay behind the first one.
fn depends(first: &Pass, second: &Pass, run: &Run) -> bool {
    let same = |a: usize, b: usize| {
        let (a, b) = (&run.textures[a], &run.textures[b]);
        a.offset < b.offset + b.bytes && b.offset < a.offset + a.bytes
    };
    let writes = |pass: &Pass, texture: usize| pass.writes.iter().any(|w| same(w.texture, texture));
    let touches = |pass: &Pass, texture: usize| {
        writes(pass, texture) || pass.reads.iter().any(|read| same(read.listed, texture))
    };
    first.frame != second.frame
        || first
            .writes
            .iter()
            .any(|write| touches(second, write.texture))
        || second
            .writes
            .iter()
            .any(|write| touches(first, write.texture))
}

/// The passes in another order, in which everything still comes after what it needs.
fn shuffled(run: &Run, seed: u64) -> Vec<Pass> {
    let mut left: Vec<&Pass> = run.passes.iter().filter(|pass| pass.frame > 0).collect();
    let mut order = Vec::new();
    while !left.is_empty() {
        let free = |i: &usize| {
            left[..*i]
                .iter()
                .all(|first| !depends(first, left[*i], run))
        };
        // Only near ones, as they are all in the same frame or wait for it.
        let free: Vec<usize> = (0..left.len().min(super::PASSES.len()))
            .filter(free)
            .collect();
        let chosen = hash(seed, order.len() as u64, 5) % free.len() as u64;
        order.push(left.remove(free[chosen as usize]).clone());
    }
    order
}

impl Recorder {
    /// The file for the frames 1 and 2.
    pub fn write(&self, run: &Run) -> String {
        let passes = if self.order == 0 {
            run.passes
                .iter()
                .filter(|pass| pass.frame > 0)
                .cloned()
                .collect()
        } else {
            shuffled(run, self.order)
        };
        let handle = |texture: usize| format!("{:x}", hash(self.order, texture as u64, 11) >> 44);
        let mut lines = vec![json!({"ugv_frames": 1, "repeats": self.repeats})];
        for (i, texture) in run.textures.iter().enumerate() {
            let format = match i {
                COUNTS => "r32_uint".to_owned(),
                _ => format!("{:?}", texture.image.format).to_lowercase(),
            };
            let mut line = json!({
                "texture": handle(i),
                "size": texture.size,
                "format": format,
                "memory": "heap",
                "offset": texture.offset,
                "bytes": texture.bytes,
            });
            if self.names {
                line["name"] = texture.name.into();
            }
            lines.push(line);
            if i < 2 {
                let content = texture.image.measure(texture.image.all());
                let content = self.content(&content, i as u64);
                lines.push(json!({"outside": handle(i), "content": content}));
            }
            // What was there before the file begins.
            if let Some(at) = KEPT.iter().position(|kept| *kept == i) {
                let mut line = json!({"outside": handle(i)});
                if self.gaps == 0 || hash(self.gaps, i as u64, 60).is_multiple_of(10) {
                    let image = &run.before[at];
                    let content = image.measure(image.all());
                    line["content"] = self.content(&content, i as u64);
                }
                lines.push(line);
            }
        }
        let copied = |frame: u64| format!("copy {frame}");
        for pass in &passes {
            let mut line = self.pass(pass, run, &handle);
            // The copy comes behind the last pass that writes it.
            let mut later = passes
                .iter()
                .skip_while(|p| !std::ptr::eq(*p, pass))
                .skip(1);
            let writes = |pass: &Pass| pass.writes.iter().any(|w| w.texture == HDR);
            let last = writes(pass) && !later.any(|p| p.frame == pass.frame && writes(p));
            if self.extra && !writes(pass) {
                for read in line["reads"].as_array_mut().into_iter().flatten() {
                    if read["texture"] == handle(HDR) {
                        read["texture"] = copied(pass.frame).into();
                    }
                }
            }
            let write = line["writes"][0].clone();
            lines.push(line);
            if self.extra && last {
                let name = copied(pass.frame);
                let image = &run.textures[HDR];
                let format = format!("{:?}", image.image.format).to_lowercase();
                lines.push(json!({"texture": name, "size": image.size, "format": format}));
                lines.push(json!({"texture": format!("unused {name}"), "size": [4, 4]}));
                let mut copy = json!({
                    "pass": "copy", "frame": pass.frame, "reads": [{"texture": handle(HDR)}],
                    "writes": [{"texture": name, "replaces": "all"}],
                });
                copy["writes"][0]["content"] = write["content"].clone();
                let mut clear = json!({
                    "pass": "clear", "frame": pass.frame,
                    "writes": [{"texture": format!("unused {name}"), "replaces": "all"}],
                });
                if self.names {
                    copy["name"] = "extra copy".into();
                    clear["name"] = "extra clear".into();
                }
                lines.extend([clear, copy]);
            }
        }
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    /// The content without some of its figures.
    fn content(&self, content: &Content, which: u64) -> Value {
        let mut content = json!(content);
        if self.figures != 0 {
            let all = content.as_object_mut().unwrap();
            let names: Vec<String> = all.keys().cloned().collect();
            for (i, name) in names.iter().enumerate() {
                let luck = hash(self.figures, which, i as u64) % 12;
                if name != "pixels" && luck == 0 {
                    all.remove(name);
                }
            }
        }
        content
    }

    /// How the file writes a part.
    fn part(&self, texture: &Texture, part: Option<usize>, which: u64) -> Option<Value> {
        let area = part.map(|part| texture.parts[part].0);
        let mut words = part.map(|part| texture.parts[part].1.clone());
        let way = hash(self.spelling, which, 9) % 4;
        // All mips are not the same as the first one.
        let mips = texture.parts.iter().any(|part| part.1.get("mip").is_some());
        if self.spelling == 0 || way == 0 || part.is_none() && mips {
            return words;
        }
        let [mut w, mut h] = texture.size;
        let all = words.get_or_insert_with(|| json!({}));
        if all.get("mip").is_none() && way != 2 {
            all["mip"] = 0.into();
        } else if let Some([_, _, wide, high]) = area.filter(|_| all.get("mip").is_some()) {
            (w, h) = (wide, high);
        }
        if all.get("rect").is_none() && way > 1 {
            all["rect"] = json!([0, 0, w, h]);
        }
        words
    }

    fn pass(&self, pass: &Pass, run: &Run, handle: &dyn Fn(usize) -> String) -> Value {
        let gaps = |what: u64| hash(self.gaps, pass.number as u64, what);
        let complete = self.gaps == 0 || gaps(1) % 10 == 0 || self.reads.contains(&pass.number);
        let mut line = Map::new();
        line.insert("pass".into(), json!(pass.kind));
        line.insert("frame".into(), pass.frame.into());
        if self.names {
            line.insert("name".into(), pass.name.into());
        }
        if pass.kind != Kind::Clear && pass.kind != Kind::Copy {
            let program = hash(
                1,
                pass.name.len() as u64,
                u64::from(pass.name.as_bytes()[0]),
            );
            line.insert("program".into(), format!("{:x}", program >> 40).into());
            line.insert(
                "built".into(),
                format!("{}-{:x}", self.machine, program >> 48).into(),
            );
        }
        if self.constants && !pass.constants.is_empty() {
            let constants = pass
                .constants
                .iter()
                .map(|(name, value)| ((*name).into(), value.clone()));
            line.insert("constants".into(), Value::Object(constants.collect()));
        }
        let mut reads = Vec::new();
        for read in &pass.reads {
            let luck = gaps(20 + read.slot as u64) % 10;
            if !complete && luck < 3 {
                continue;
            }
            let slot = match (pass.name, read.slot) {
                ("map", 1) => "indirect".to_owned(),
                (_, slot) => slot.to_string(),
            };
            let mut entry = json!({"slot": slot, "texture": handle(read.listed)});
            if !complete && luck < 6 {
                entry["possible"] = true.into();
            }
            if read.last_frame {
                entry["last_frame"] = true.into();
            }
            let which = pass.frame << 20 | (pass.number as u64) << 8 | read.slot as u64;
            if let Some(part) = self.part(&run.textures[read.listed], read.part, which) {
                entry["part"] = part;
            }
            if let Some(content) = &read.content {
                entry["content"] = self.content(content, which);
            }
            reads.push(entry);
        }
        if pass.kind != Kind::Clear {
            line.insert("reads".into(), reads.into());
        }
        if !complete {
            line.insert("more_reads".into(), true.into());
        }
        let writes = pass.writes.iter().enumerate().map(|(i, write)| {
            let mut entry = json!({"texture": handle(write.texture)});
            let which = (pass.frame << 20) | ((pass.number as u64) << 8) | (100 + i as u64);
            if let Some(part) = self.part(&run.textures[write.texture], write.part, which) {
                entry["part"] = part;
            }
            entry["replaces"] = if write.replaces { "all" } else { "part" }.into();
            if write.blends {
                entry["blends"] = true.into();
            }
            let measured = self.gaps == 0
                || pass.name == "final"
                || gaps(40 + i as u64) % 10 == 0
                || self.outputs.contains(&pass.number);
            if measured {
                entry["content"] = self.content(write.content.as_ref().unwrap(), which);
            }
            entry
        });
        line.insert("writes".into(), writes.collect());
        Value::Object(line)
    }
}
