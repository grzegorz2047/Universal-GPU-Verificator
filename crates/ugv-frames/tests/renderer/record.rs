//! Writes down what the renderer did, more or less completely.

use super::Run;
use super::pixels::{Image, hash};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use ugv_frames::{Content, Kind};

pub struct Texture {
    pub name: &'static str,
    pub image: Arc<Image>,
    pub offset: u64,
    pub bytes: u64,
}

#[derive(Clone)]
pub struct ReadRecord {
    pub slot: usize,
    /// The texture that the program says it reads.
    pub listed: usize,
    pub last_frame: bool,
    pub content: Option<Content>,
}

#[derive(Clone)]
pub struct WriteRecord {
    pub texture: usize,
    pub part: Option<[usize; 4]>,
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
        let free: Vec<usize> = (0..left.len().min(22)).filter(free).collect();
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
            let mut line = json!({
                "texture": handle(i),
                "size": [texture.image.width, texture.image.height],
                "format": format!("{:?}", texture.image.format).to_lowercase(),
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
                lines.push(json!({"outside": handle(i), "content": content}));
            }
        }
        for pass in &passes {
            lines.push(self.pass(pass, &handle));
        }
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn pass(&self, pass: &Pass, handle: &dyn Fn(usize) -> String) -> Value {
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
            let mut entry = json!({"slot": read.slot.to_string(), "texture": handle(read.listed)});
            if !complete && luck < 6 {
                entry["possible"] = true.into();
            }
            if read.last_frame {
                entry["last_frame"] = true.into();
            }
            if let Some(content) = &read.content {
                entry["content"] = json!(content);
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
            if let Some([x, y, w, h]) = write.part {
                entry["part"] = json!({"rect": [x, y, w, h]});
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
                entry["content"] = json!(write.content);
            }
            entry
        });
        line.insert("writes".into(), writes.collect());
        Value::Object(line)
    }
}
