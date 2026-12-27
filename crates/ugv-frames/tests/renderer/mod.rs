//! A small renderer for the CPU, only for the tests. It draws balls on a floor in about ten kinds
//! of passes, and faults can be planted in each of them.
//!
//! It uses only `+ - * /` and `sqrt`, so that every platform computes the same bytes.
#![allow(dead_code, clippy::cast_lossless)]

pub mod pairs;
pub mod pixels;
pub mod record;
pub mod unforeseen;

use pixels::{Image, hash, noise, norm, unit};
use record::{Pass, ReadRecord, Texture, WriteRecord};
use std::sync::Arc;
use ugv_frames::{Format, Kind};

/// What goes wrong in a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fault {
    /// One pixel is NaN.
    Nan,
    /// All 0.
    Zero,
    /// Twice as bright.
    Double,
    /// Red and blue are exchanged.
    Swapped,
    /// Every second pixel is missing.
    Dots,
    /// A square still has its old content.
    OldSquare,
    /// The rows are in the wrong order.
    UpsideDown,
    /// One of 64 parts is 0, which hardly shows in the figures of the whole.
    SmallPart,
    /// A wrong tile of the atlas, listed as it happened or as intended.
    WrongTile(Listed),
    /// A read of another texture.
    WrongRead(Listed),
    /// Nothing is written.
    NoWrite,
    /// The first texture that it reads was overwritten by one in the same memory.
    SharedMemory,
    /// One that a helper made up, who does not know the comparison.
    Unforeseen(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Listed {
    AsHappened,
    AsIntended,
}

impl Fault {
    pub const ALL: [Self; 14] = [
        Self::Nan,
        Self::Zero,
        Self::Double,
        Self::Swapped,
        Self::Dots,
        Self::OldSquare,
        Self::UpsideDown,
        Self::SmallPart,
        Self::WrongTile(Listed::AsHappened),
        Self::WrongTile(Listed::AsIntended),
        Self::WrongRead(Listed::AsHappened),
        Self::WrongRead(Listed::AsIntended),
        Self::NoWrite,
        Self::SharedMemory,
    ];
}

/// How a program is set up for a run.
#[derive(Clone, Debug)]
pub struct Setup {
    /// Selects the balls, the lights and the camera.
    pub scene: u64,
    /// Seconds since the program began.
    pub time: f32,
    /// Selects the noise.
    pub noise: u64,
    /// Moves the camera, in pixels.
    pub shift: f32,
    pub size: [usize; 2],
    /// How much of its target the haze uses in each direction.
    pub used: f32,
    /// The format of the lit picture.
    pub hdr: Format,
    /// The number of a pass in the frame, from 0, and its fault.
    pub faults: Vec<(usize, Fault)>,
    /// Passes for which the content of all reads is recorded.
    pub saw: Vec<usize>,
}

impl Setup {
    /// Whether a fault makes sense in a pass.
    pub fn allows(&self, pass: usize, fault: Fault, run: &Run) -> bool {
        let record = run
            .passes
            .iter()
            .find(|p| p.frame == 1 && p.number == pass)
            .unwrap();
        let format = run.textures[record.writes[0].texture].image.format;
        let float = matches!(format, Format::R11g11b10f | Format::Rgba16f | Format::R32f);
        let reads: Vec<usize> = record.reads.iter().map(|read| read.listed).collect();
        let writes: Vec<usize> = record.writes.iter().map(|write| write.texture).collect();
        match fault {
            Fault::Nan => float,
            Fault::Swapped => format.channels() > 2,
            Fault::WrongTile(_) => {
                ["shadow", "far shadow", "face", "light"].contains(&PASSES[pass])
            }
            Fault::WrongRead(_) => other_texture(&reads, &writes).is_some(),
            Fault::SharedMemory => sharing(&run.passes, pass).is_some(),
            _ => true,
        }
    }

    pub fn new(scene: u64) -> Self {
        Self {
            scene,
            time: 3.0,
            noise: 1,
            shift: 0.0,
            size: [160, 96],
            used: 1.0,
            hdr: Format::Rgba16f,
            faults: Vec::new(),
            saw: Vec::new(),
        }
    }
}

type Vec3 = [f32; 3];

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: Vec3, s: f32) -> Vec3 {
    a.map(|v| v * s)
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

struct Ball {
    at: Vec3,
    radius: f32,
    colour: Vec3,
    speed: Vec3,
}

struct Light {
    /// Towards the light.
    towards: Vec3,
    right: Vec3,
    up: Vec3,
    colour: Vec3,
}

pub struct Scene {
    balls: Vec<Ball>,
    lights: Vec<Light>,
    eye: Vec3,
    aim: Vec3,
    /// Where the sun is in the picture, from 0 to 1.
    sun: [f32; 2],
}

const MIPS: usize = 4;

/// Where a mip begins, if the mips lie below each other. `height` is that of the first one.
fn mip_top(height: usize, mip: usize) -> usize {
    (0..mip).map(|mip| height >> mip).sum()
}

/// The lights see this far to each side.
const REACH: f32 = 9.0;
pub const TILES: usize = 4;

impl Scene {
    fn new(seed: u64) -> Self {
        let r = |i: u64| unit(hash(seed, i, 77));
        let balls = (0..6 + hash(seed, 0, 1) % 5).map(|i| {
            let r = |j: u64| unit(hash(seed, 100 + i, j));
            let radius = 0.5 + r(0) * 0.9;
            Ball {
                at: [r(1) * 10.0 - 5.0, radius + r(2) * 1.2, r(3) * 8.0 - 2.0],
                radius,
                colour: [0.15 + 0.8 * r(4), 0.15 + 0.8 * r(5), 0.15 + 0.8 * r(6)],
                speed: [r(7) * 0.8 - 0.4, 0.0, r(8) * 0.8 - 0.4],
            }
        });
        let lights = (0..TILES as u64).map(|i| {
            let r = |j: u64| unit(hash(seed, 200 + i, j));
            let towards = norm([r(0) * 2.0 - 1.0, 0.9 + r(1), r(2) * 2.0 - 1.0]);
            let right = norm(cross([0.0, 0.0, 1.0], towards));
            let colour = [0.5 + r(3), 0.5 + r(4), 0.5 + r(5)];
            Light {
                towards,
                right,
                up: cross(towards, right),
                colour,
            }
        });
        Self {
            balls: balls.collect(),
            lights: lights.collect(),
            eye: [r(1) * 6.0 - 3.0, 2.2 + r(2) * 1.5, -8.5 - r(3) * 1.5],
            aim: [r(4) * 2.0 - 1.0, 0.8, 2.0],
            sun: [0.1 + 0.6 * r(5), 0.05 + 0.15 * r(6)],
        }
    }

    /// The nearest ball or the floor: the distance, the normal and the ball.
    fn hit(&self, time: f32, from: Vec3, ray: Vec3) -> Option<(f32, Vec3, Option<usize>)> {
        let mut best = None;
        if ray[1] < -1e-4 {
            let t = -from[1] / ray[1];
            let at = add(from, scale(ray, t));
            if t > 1e-3 && at[0] * at[0] < 144.0 && at[2] * at[2] < 144.0 {
                best = Some((t, [0.0, 1.0, 0.0], None));
            }
        }
        for (i, ball) in self.balls.iter().enumerate() {
            let at = add(ball.at, scale(ball.speed, time));
            let to = add(at, scale(from, -1.0));
            let along = dot(to, ray);
            let inside = ball.radius * ball.radius - (dot(to, to) - along * along);
            if inside <= 0.0 {
                continue;
            }
            let t = along - inside.sqrt();
            if t > 1e-3 && best.is_none_or(|(other, ..)| t < other) {
                let normal = norm(add(add(from, scale(ray, t)), scale(at, -1.0)));
                best = Some((t, normal, Some(i)));
            }
        }
        best
    }
}

/// The textures, by number.
pub const GEOMETRY: usize = 0;
pub const TILE_COLOURS: usize = 1;
pub const ATLAS: usize = 2;
pub const DEPTH: usize = 3;
pub const NORMAL: usize = 4;
pub const ALBEDO: usize = 5;
pub const OCCLUSION: usize = 6;
pub const HDR: usize = 7;
pub const BLOOM_A: usize = 8;
pub const BLOOM_B: usize = 9;
pub const EXPOSURE: usize = 10;
pub const HISTORY: usize = 11;
pub const SMOOTH: usize = 12;
pub const MAP: usize = 13;
pub const LDR: usize = 14;
pub const PICTURE: usize = 15;
/// An atlas of which each frame draws only one tile.
pub const FAR: usize = 16;
/// An array of four layers.
pub const SKY: usize = 17;
/// Four mips.
pub const CHAIN: usize = 18;
pub const LAST_DEPTH: usize = 19;
/// How many times each ball is drawn on the map: 0 or 1, between numbers that do not matter.
pub const COUNTS: usize = 20;
const OTHER_DRAWS: usize = 25;
/// One pass draws all 64 tiles, and one tile is read.
pub const COOKIES: usize = 21;
pub const LAMP: usize = 22;
/// Only a part of it is used, from the corner on.
pub const HAZE: usize = 23;
/// One pixel, which jumps if something passes a threshold.
pub const FOCUS: usize = 24;

/// What a frame gets from the one before it.
pub const KEPT: [usize; 4] = [EXPOSURE, HISTORY, FAR, LAST_DEPTH];

const NAMES: [&str; 25] = [
    "geometry",
    "floor",
    "shadow atlas",
    "depth",
    "normals",
    "colours",
    "occlusion",
    "light",
    "bloom a",
    "bloom b",
    "exposure",
    "history",
    "smooth",
    "map",
    "toned",
    "picture",
    "far atlas",
    "sky",
    "chain",
    "last depth",
    "counts",
    "cookies",
    "lamp",
    "haze",
    "focus",
];

/// The names of the passes of a frame, in their order.
pub const PASSES: [&str; 37] = [
    "clear shadows",
    "shadow",
    "shadow",
    "shadow",
    "shadow",
    "far shadow",
    "face",
    "face",
    "face",
    "face",
    "surfaces",
    "occlusion",
    "light",
    "fog",
    "down",
    "down",
    "down",
    "down",
    "bright",
    "blur",
    "blur",
    "blur",
    "blur",
    "blur",
    "blur",
    "exposure",
    "smooth",
    "keep",
    "keep depth",
    "count",
    "map",
    "cookies",
    "lamp",
    "haze",
    "focus",
    "tone",
    "final",
];

/// Everything that a run left: the textures and the passes, in the order of their submission.
pub struct Run {
    pub textures: Vec<Texture>,
    /// What [`KEPT`] had before the first frame that is recorded.
    pub before: Vec<Arc<Image>>,
    pub passes: Vec<Pass>,
}

struct Renderer<'a> {
    setup: &'a Setup,
    /// A run without faults. What does not depend on a fault is taken from it, to save time.
    like: Option<&'a Run>,
    /// Which textures have the same content as at this point of the other run.
    same: Vec<bool>,
    scene: Scene,
    textures: Vec<Texture>,
    passes: Vec<Pass>,
    frame: u64,
    number: usize,
}

/// What a pass gets: images in the order of its reads.
type In<'a> = &'a [Arc<Image>];

struct Spec<'a> {
    kind: Kind,
    reads: &'a [usize],
    /// These reads get what the last frame left.
    last_frame: &'a [usize],
    writes: &'a [usize],
    /// The tile, the layer or the mip that it writes.
    tile: Option<usize>,
    /// These reads get only one part of the texture.
    parts: &'a [(usize, usize)],
    replaces: bool,
    blends: bool,
    constants: Vec<(&'static str, serde_json::Value)>,
}

impl Default for Spec<'_> {
    fn default() -> Self {
        Self {
            kind: Kind::Draw,
            reads: &[],
            last_frame: &[],
            writes: &[],
            tile: None,
            parts: &[],
            replaces: true,
            blends: false,
            constants: Vec::new(),
        }
    }
}

/// Runs the program for three frames. The first one shows something else and is not recorded.
pub fn render(setup: &Setup) -> Run {
    draw(setup, None)
}

/// The same as [`render`], if `like` is the same run without the faults.
pub fn render_like(setup: &Setup, like: &Run) -> Run {
    draw(setup, Some(like))
}

fn draw(setup: &Setup, like: Option<&Run>) -> Run {
    let [w, h] = setup.size;
    let half = [w / 2, h / 2];
    // The atlas has the size of the picture on both sides, so it is smaller in a smaller run.
    let atlas = [w - w % 2, w - w % 2];
    let formats = [
        (Format::Rgba16f, [8, 8]),
        (Format::Rgba8, [64, 64]),
        (Format::R32f, atlas),
        (Format::R32f, [w, h]),
        (Format::Rgba8, [w, h]),
        (Format::Rgba8, [w, h]),
        (Format::R8, [w, h]),
        (setup.hdr, [w, h]),
        (Format::R11g11b10f, half),
        (Format::R11g11b10f, half),
        (Format::R32f, [1, 1]),
        (Format::Rgba16f, [w, h]),
        (Format::Rgba16f, [w, h]),
        (Format::Rgba8, [48, 48]),
        (Format::Rgba8, [w, h]),
        (Format::Rgba8, [w, h]),
        (Format::R32f, [64, 64]),
        (Format::Rgba16f, [24, 24 * TILES]),
        // The mips lie below each other.
        (Format::R11g11b10f, [w / 2, mip_top(h / 2, MIPS)]),
        (Format::R32f, [w, h]),
        (Format::R32f, [16, 16]),
        (Format::Rgba16f, [128, 128]),
        (Format::Rgba16f, [32, 32]),
        (Format::R32f, half),
        (Format::R32f, [1, 1]),
    ];
    let mut offset = 0;
    let numbered = NAMES.iter().zip(formats).enumerate();
    let textures = numbered.map(|(i, (name, (format, [w, h])))| {
        let size = match i {
            SKY => [w, h / TILES],
            CHAIN => half,
            _ => [w, h],
        };
        let parts = match i {
            ATLAS | FAR => (0..TILES)
                .map(|tile| {
                    let (w, h) = (w / 2, h / 2);
                    let area = [tile % 2 * w, tile / 2 * h, w, h];
                    (area, serde_json::json!({"rect": area}))
                })
                .collect(),
            SKY => (0..TILES)
                .map(|layer| {
                    let area = [0, layer * size[1], w, size[1]];
                    (area, serde_json::json!({"layer": layer}))
                })
                .collect(),
            CHAIN => (0..MIPS)
                .map(|mip| {
                    let area = [0, mip_top(size[1], mip), size[0] >> mip, size[1] >> mip];
                    (area, serde_json::json!({"mip": mip}))
                })
                .collect(),
            COOKIES => {
                let area = [48, 48, 16, 16];
                vec![(area, serde_json::json!({"rect": area}))]
            }
            HAZE => {
                let [w, h] = half.map(|v| (v as f32 * setup.used) as usize);
                let area = [0, 0, w, h];
                vec![(area, serde_json::json!({"rect": area}))]
            }
            _ => Vec::new(),
        };
        let bytes = (w * h * format.bytes()) as u64;
        offset += bytes;
        Texture {
            name,
            image: Arc::new(Image::new(format, w, h)),
            offset: offset - bytes,
            bytes,
            size,
            parts,
        }
    });
    let mut before = Vec::new();
    let mut renderer = Renderer {
        setup,
        like,
        same: vec![like.is_some(); NAMES.len()],
        scene: Scene::new(setup.scene ^ 0x5555),
        textures: textures.collect(),
        passes: Vec::new(),
        frame: 0,
        number: 0,
    };
    let tiles = Image::draw(Format::Rgba8, 64, 64, |x, y| {
        let light = if (x / 16 + y / 16) % 2 == 0 {
            0.75
        } else {
            0.35
        };
        let grain = 0.1 * unit(hash(9, x as u64, y as u64));
        [light + grain, light, light - grain, 1.0]
    });
    renderer.textures[TILE_COLOURS].image = Arc::new(tiles);
    renderer.textures[GEOMETRY].image = Image::draw(Format::Rgba16f, 8, 8, |x, y| {
        [x as f32, y as f32, (x * y) as f32, 1.0]
    })
    .into();
    renderer.textures[EXPOSURE].image = Image::draw(Format::R32f, 1, 1, |_, _| [0.8; 4]).into();
    for frame in 0..3 {
        // The first frame is from another place, so that old contents are really old.
        if frame == 1 {
            renderer.scene = Scene::new(setup.scene);
            before = KEPT.map(|t| renderer.textures[t].image.clone()).to_vec();
        }
        (renderer.frame, renderer.number) = (frame, 0);
        renderer.frame();
    }
    let memory = |fault: &&(usize, Fault)| fault.1 == Fault::SharedMemory;
    for (pass, _) in setup.faults.iter().filter(memory) {
        if let Some((lost, other)) = sharing(&renderer.passes, *pass) {
            renderer.textures[lost].offset = renderer.textures[other].offset;
        }
    }
    Run {
        before,
        textures: renderer.textures,
        passes: renderer.passes,
    }
}

impl Renderer<'_> {
    fn fault(&self, what: impl Fn(Fault) -> bool) -> Option<Fault> {
        let faults = self.setup.faults.iter();
        // The frame that is not recorded is a correct one.
        let mut faults = faults.filter(|(pass, _)| *pass == self.number && self.frame > 0);
        faults
            .find(|(_, fault)| what(*fault))
            .map(|(_, fault)| *fault)
    }

    fn pass(&mut self, spec: Spec<'_>, shader: impl Fn(In<'_>, usize, usize, usize) -> [f32; 4]) {
        let used = spec.reads.iter().chain(spec.writes);
        let saw = self.frame > 0 && self.setup.saw.contains(&self.number);
        if let Some(like) = self.like
            && self.fault(|_| true).is_none()
            && used.clone().all(|texture| self.same[*texture])
            && !saw
        {
            let pass = like.passes[self.passes.len()].clone();
            for write in &pass.writes {
                self.textures[write.texture].image = write.image.clone();
            }
            self.passes.push(pass);
            self.number += 1;
            return;
        }
        let listed_wrong = |fault: Fault| match fault {
            Fault::WrongRead(listed) => Some(listed),
            _ => None,
        };
        let mut reads = spec.reads.to_vec();
        let mut listed = reads.clone();
        if let Some(fault) = self.fault(|fault| listed_wrong(fault).is_some())
            && let Some(other) = other_texture(&reads, spec.writes)
        {
            reads[0] = other;
            if listed_wrong(fault) == Some(Listed::AsHappened) {
                listed[0] = other;
            }
        }
        let mut images: Vec<Arc<Image>> = reads
            .iter()
            .enumerate()
            .map(|(i, t)| {
                // Who reads a wrong texture gets all of it.
                let part = spec
                    .parts
                    .iter()
                    .find(|(read, _)| *read == i && *t == spec.reads[i]);
                let texture = &self.textures[*t];
                match part {
                    Some((_, part)) => texture.image.part(texture.parts[*part].0).into(),
                    None => texture.image.clone(),
                }
            })
            .collect();
        if self.fault(|fault| fault == Fault::SharedMemory).is_some() {
            let shared = self.sharing_now(spec.reads);
            if let Some((at, other)) = shared {
                images[at] = images[at].filled_from(&self.textures[other].image).into();
            }
        }
        let records = listed
            .iter()
            .zip(&images)
            .enumerate()
            .map(|(i, (texture, image))| ReadRecord {
                slot: i,
                listed: *texture,
                part: spec
                    .parts
                    .iter()
                    .find(|(read, _)| *read == i && *texture == spec.reads[i])
                    .map(|(_, part)| *part),
                last_frame: spec.last_frame.contains(&spec.reads[i]),
                content: saw.then(|| image.measure(image.all())),
            });
        let reads: Vec<ReadRecord> = records.collect();
        // Other faults come from a list that is made elsewhere.
        let unforeseen = self.fault(|fault| matches!(fault, Fault::Unforeseen(_)));
        let mut writes = Vec::new();
        for (output, texture) in spec.writes.iter().enumerate() {
            let old = &*self.textures[*texture].image;
            let mut tile = spec.tile;
            let parts = &self.textures[*texture].parts;
            let area = |tile: Option<usize>| tile.map_or(old.all(), |tile| parts[tile].0);
            let mut intended = tile;
            if let (Some(t), Some(Fault::WrongTile(listed))) = (
                tile,
                self.fault(|fault| matches!(fault, Fault::WrongTile(_))),
            ) {
                tile = Some((t + 1) % TILES);
                if listed == Listed::AsHappened {
                    intended = tile;
                }
            }
            let [left, top, w, h] = area(tile);
            let mut new = Image::clone(old);
            let part = Image::draw(old.format, w, h, |x, y| shader(&images, output, x, y));
            for y in 0..h {
                for x in 0..w {
                    new.put(left + x, top + y, part.at(x, y));
                }
            }
            if output == 0 && self.fault(|_| true).is_some() {
                self.damage(&mut new, [left, top, w, h], old);
            }
            if let Some(Fault::Unforeseen(number)) = unforeseen
                && output == 0
            {
                unforeseen::unforeseen(number, &mut new, [left, top, w, h], old);
            }
            let new = Arc::new(new);
            writes.push(WriteRecord {
                texture: *texture,
                part: intended,
                replaces: spec.replaces,
                blends: spec.blends,
                content: (self.frame > 0).then(|| new.measure(area(intended))),
                bytes: new.hash(),
                image: new.clone(),
            });
            self.textures[*texture].image = new;
        }
        for (i, write) in writes.iter().enumerate() {
            let like = self
                .like
                .map(|like| like.passes[self.passes.len()].writes[i].bytes);
            self.same[write.texture] = like == Some(write.bytes);
        }
        let (kind, name) = (spec.kind, PASSES[self.number]);
        self.passes.push(Pass {
            frame: self.frame,
            number: self.number,
            kind,
            name,
            constants: spec.constants,
            reads,
            writes,
        });
        self.number += 1;
    }

    /// Like `sharing`, but while the frame is drawn: the read, and the texture that is in its
    /// place.
    fn sharing_now(&self, reads: &[usize]) -> Option<(usize, usize)> {
        let start = self.passes.len() - self.number;
        let passes = &self.passes[start..];
        for (i, lost) in reads.iter().enumerate() {
            let writes = |pass: &Pass| pass.writes.iter().any(|write| write.texture == *lost);
            let Some(writer) = passes.iter().rposition(writes) else {
                continue;
            };
            let others = passes[writer + 1..].iter().rev();
            let mut others = others.flat_map(|pass| pass.writes.iter().map(|w| w.texture));
            if let Some(other) = others.find(|other| other != lost && !reads.contains(other)) {
                return Some((i, other));
            }
        }
        None
    }

    /// Changes what a pass has drawn.
    fn damage(&self, new: &mut Image, [left, top, w, h]: [usize; 4], old: &Image) {
        let right = new.clone();
        for y in 0..h {
            for x in 0..w {
                let (u, v) = (left + x, top + y);
                let mut pixel = right.at(u, v);
                let square = (w / 4).max(1);
                let inside = |at: usize, size: usize| at >= size / 3 && at < size / 3 + square;
                match self.fault(|_| true) {
                    Some(Fault::Nan) if (x, y) == (w / 2, h / 2) => pixel[0] = f32::NAN,
                    Some(Fault::Zero) => pixel = [0.0; 4],
                    Some(Fault::Double) => pixel = pixel.map(|v| v * 2.0),
                    Some(Fault::Swapped) if new.format.channels() > 2 => pixel.swap(0, 2),
                    Some(Fault::Dots) if (x + y) % 2 == 1 => pixel = [0.0; 4],
                    Some(Fault::OldSquare) if inside(x, w) && inside(y, h) => pixel = old.at(u, v),
                    Some(Fault::SmallPart) if x * 8 / w == 3 && y * 8 / h == 3 => pixel = [0.0; 4],
                    Some(Fault::UpsideDown) => pixel = right.at(u, top + h - 1 - y),
                    Some(Fault::NoWrite) => pixel = old.at(u, v),
                    _ => {}
                }
                new.put(u, v, pixel);
            }
        }
    }

    fn frame(&mut self) {
        let setup = self.setup.clone();
        let frame = self.frame;
        let time = setup.time + frame as f32 / 30.0;
        let [w, h] = setup.size;
        let scene = std::mem::replace(
            &mut self.scene,
            Scene {
                balls: Vec::new(),
                lights: Vec::new(),
                eye: [0.0; 3],
                aim: [0.0; 3],
                sun: [0.0; 2],
            },
        );
        // The ray through a pixel.
        let front = norm(add(scene.aim, scale(scene.eye, -1.0)));
        let right = norm(cross([0.0, 1.0, 0.0], front));
        let up = cross(front, right);
        let (width, height) = (w as f32, h as f32);
        let ray = |x: usize, y: usize| {
            let u = (x as f32 + 0.5 + setup.shift) / width * 2.0 - 1.0;
            let v = 1.0 - (y as f32 + 0.5) / height * 2.0;
            norm(add(front, add(scale(right, u * 0.9), scale(up, v * 0.54))))
        };
        let uv = |x: usize, y: usize| ((x as f32 + 0.5) / width, (y as f32 + 0.5) / height);
        self.pass(
            Spec {
                kind: Kind::Clear,
                writes: &[ATLAS],
                ..Spec::default()
            },
            |_, _, _, _| [1.0; 4],
        );
        let tile = self.textures[ATLAS].image.width / 2;
        for i in 0..TILES {
            let light = &scene.lights[i];
            self.pass(
                Spec {
                    reads: &[GEOMETRY],
                    writes: &[ATLAS],
                    tile: Some(i),
                    replaces: false,
                    constants: vec![
                        ("towards", serde_json::json!(light.towards)),
                        ("time", time.into()),
                    ],
                    ..Spec::default()
                },
                |images, _, x, y| {
                    let u = (x as f32 + 0.5) / tile as f32 * 2.0 - 1.0;
                    let v = (y as f32 + 0.5) / tile as f32 * 2.0 - 1.0;
                    let across = add(scale(light.right, u * REACH), scale(light.up, v * REACH));
                    let from = add(across, scale(light.towards, 20.0));
                    let hit = scene.hit(time, from, scale(light.towards, -1.0));
                    // The geometry has nothing but the size of everything.
                    let size = images[0].sample(0.99, 0.5)[3];
                    [hit.map_or(1.0, |(t, ..)| (t * size / 40.0).min(1.0)); 4]
                },
            );
        }
        let far = &scene.lights[self.frame as usize % TILES];
        self.pass(
            Spec {
                reads: &[GEOMETRY],
                writes: &[FAR],
                tile: Some(self.frame as usize % TILES),
                constants: vec![
                    ("towards", serde_json::json!(far.towards)),
                    ("time", time.into()),
                ],
                ..Spec::default()
            },
            |images, _, x, y| {
                let u = (x as f32 + 0.5) / 16.0 - 1.0;
                let v = (y as f32 + 0.5) / 16.0 - 1.0;
                let across = add(scale(far.right, u * 14.0), scale(far.up, v * 14.0));
                let from = add(across, scale(far.towards, 20.0));
                let hit = scene.hit(time, from, scale(far.towards, -1.0));
                let size = images[0].sample(0.99, 0.5)[3];
                [hit.map_or(1.0, |(t, ..)| (t * size / 40.0).min(1.0)); 4]
            },
        );
        for (i, light) in scene.lights.iter().enumerate().take(TILES) {
            self.pass(
                Spec {
                    reads: &[GEOMETRY],
                    writes: &[SKY],
                    tile: Some(i),
                    constants: vec![("colour", serde_json::json!(light.colour))],
                    ..Spec::default()
                },
                |images, _, x, y| {
                    let (u, v) = ((x as f32 + 0.5) / 24.0, (y as f32 + 0.5) / 24.0);
                    let near = (u - 0.3 - 0.1 * i as f32) * (u - 0.3) + (v - 0.5) * (v - 0.5);
                    let glow = images[0].sample(0.99, 0.5)[3] * 0.2 / (0.1 + near);
                    let [r, g, b] = light.colour;
                    [r * glow, g * glow * (1.0 - 0.5 * v), b * (0.2 + v), 1.0]
                },
            );
        }
        self.pass(
            Spec {
                reads: &[GEOMETRY, TILE_COLOURS],
                writes: &[DEPTH, NORMAL, ALBEDO],
                constants: vec![
                    ("time", time.into()),
                    ("eye", serde_json::json!(scene.eye)),
                    ("shift", setup.shift.into()),
                ],
                ..Spec::default()
            },
            |images, output, x, y| {
                let ray = ray(x, y);
                let size = images[0].sample(0.99, 0.5)[3];
                let Some((t, normal, ball)) = scene.hit(time, scene.eye, ray) else {
                    return [[1.0; 4], [0.5; 4], [0.35, 0.5, 0.8, 0.0]][output];
                };
                match output {
                    0 => [t * size / (t * size + 6.0); 4],
                    1 => [
                        normal[0] * 0.5 + 0.5,
                        normal[1] * 0.5 + 0.5,
                        normal[2] * 0.5 + 0.5,
                        1.0,
                    ],
                    _ => match ball {
                        Some(ball) => {
                            let [r, g, b] = scene.balls[ball].colour;
                            [r, g, b, 1.0]
                        }
                        None => {
                            let at = add(scene.eye, scale(ray, t));
                            let turn = |v: f32| (v + 12.0) / 8.0 - ((v + 12.0) / 8.0).floor();
                            let [r, g, b, _] = images[1].sample(turn(at[0]), turn(at[2]));
                            [r, g, b, 1.0]
                        }
                    },
                }
            },
        );
        let seed = setup.noise * 1000 + self.frame;
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[DEPTH, NORMAL],
                writes: &[OCCLUSION],
                constants: vec![("seed", seed.into())],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                let here = images[0].sample(u, v)[0];
                let up = images[1].sample(u, v)[1];
                let mut open = 0.0;
                for i in 0..8 {
                    let a = noise(seed, x, y, i * 2) - 0.5;
                    let b = noise(seed, x, y, i * 2 + 1) - 0.5;
                    let there = images[0].sample(u + a * 0.08, v + b * 0.08)[0];
                    let nearer = here - there;
                    open += if nearer > 0.004 && nearer < 0.1 {
                        0.0
                    } else {
                        0.125
                    };
                }
                [open * (0.6 + 0.4 * up); 4]
            },
        );
        let wrong_tile = self.fault(|fault| matches!(fault, Fault::WrongTile(_)));
        let shift = usize::from(wrong_tile.is_some());
        let listed = usize::from(wrong_tile == Some(Fault::WrongTile(Listed::AsHappened)));
        let tiles: Vec<usize> = (0..TILES).map(|i| (i + listed) % TILES).collect();
        self.pass(
            Spec {
                reads: &[DEPTH, NORMAL, ALBEDO, OCCLUSION, ATLAS, FAR, SKY],
                writes: &[HDR],
                constants: vec![
                    ("tiles", serde_json::json!(tiles)),
                    ("eye", serde_json::json!(scene.eye)),
                ],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                let depth = images[0].sample(u, v)[0];
                let [r, g, b, _] = images[2].sample(u, v);
                if depth >= 0.9999 {
                    let far = [(u - scene.sun[0]) * 1.6, v - scene.sun[1]];
                    let far = far[0] * far[0] + far[1] * far[1];
                    return if far < 0.002 {
                        [9000.0, 8000.0, 7000.0, 1.0]
                    } else if noise(7, x, y, 0) > 0.999 {
                        // An error of rounding, as such pixels have now and then.
                        [-0.001, -0.001, -0.001, 1.0]
                    } else {
                        [r, g, b, 1.0]
                    };
                }
                let at = add(scene.eye, scale(ray(x, y), depth * 6.0 / (1.0 - depth)));
                let normal = images[1].sample(u, v).map(|n| n * 2.0 - 1.0);
                let normal = [normal[0], normal[1], normal[2]];
                let open = images[3].sample(u, v)[0];
                let mut sum = [0.12 * open; 3];
                for (i, light) in scene.lights.iter().enumerate() {
                    let facing = dot(normal, light.towards);
                    if facing <= 0.0 {
                        continue;
                    }
                    let far = (20.0 - dot(at, light.towards)) / 40.0;
                    let a = dot(at, light.right) / REACH * 0.5 + 0.5;
                    let b = dot(at, light.up) / REACH * 0.5 + 0.5;
                    let tile = (i + shift) % TILES;
                    let inside = |v: f32| v.clamp(0.002, 0.998) * 0.5;
                    let a = inside(a) + 0.5 * (tile % 2) as f32;
                    let b = inside(b) + 0.5 * (tile / 2) as f32;
                    // A not-a-number is not nearer than anything.
                    let shaded = images[4].sample(a, b)[0] < far - 0.008;
                    let lit = !shaded;
                    let light = if lit { facing * open } else { 0.0 };
                    sum = add(sum, scale(scene.lights[i].colour, light));
                    let a = dot(at, scene.lights[i].right) / 28.0 + 0.5;
                    let b = dot(at, scene.lights[i].up) / 28.0 + 0.5;
                    let a = inside(a) + 0.5 * (i % 2) as f32;
                    let b = inside(b) + 0.5 * (i / 2) as f32;
                    let deep = images[5].sample(a, b)[0] < far - 0.02;
                    let sky = |c: f32| (c * 0.5 + 0.5).clamp(0.02, 0.98);
                    let v = (i as f32 + sky(normal[1])) / TILES as f32;
                    let [r, g, b, _] = images[6].sample(sky(normal[0]), v);
                    let part = if deep { 0.03 } else { 0.06 };
                    sum = add(sum, scale([r, g, b], part * open));
                }
                [r * sum[0], g * sum[1], b * sum[2], 1.0]
            },
        );
        self.pass(
            Spec {
                reads: &[DEPTH],
                writes: &[HDR],
                replaces: false,
                blends: true,
                constants: vec![("density", 0.25.into())],
                ..Spec::default()
            },
            {
                let old = self.old(HDR);
                move |images, _, x, y| {
                    let (u, v) = uv(x, y);
                    let far = images[0].sample(u, v)[0];
                    let fog = far * far * 0.25;
                    let [r, g, b, _] = old.at(x, y);
                    let mix = |c: f32, f: f32| c * (1.0 - fog) + f * fog;
                    [mix(r, 0.6), mix(g, 0.7), mix(b, 0.9), 1.0]
                }
            },
        );
        for i in 0..MIPS {
            let (from, parts): (usize, &[(usize, usize)]) = match i {
                0 => (HDR, &[]),
                _ => (CHAIN, &[(0, i - 1)]),
            };
            let size = [(w / 2) >> i, (h / 2) >> i];
            self.pass(
                Spec {
                    kind: Kind::Dispatch,
                    reads: &[from],
                    parts,
                    writes: &[CHAIN],
                    tile: Some(i),
                    ..Spec::default()
                },
                |images, _, x, y| {
                    let u = (x as f32 + 0.5) / size[0] as f32;
                    let v = (y as f32 + 0.5) / size[1] as f32;
                    images[0].smooth(u, v)
                },
            );
        }
        let half = |x: usize, y: usize| {
            let image = &[w / 2, h / 2];
            (
                (x as f32 + 0.5) / image[0] as f32,
                (y as f32 + 0.5) / image[1] as f32,
            )
        };
        self.pass(
            Spec {
                reads: &[HDR],
                writes: &[BLOOM_A],
                constants: vec![("from", 0.7.into())],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = half(x, y);
                images[0]
                    .smooth(u, v)
                    .map(|c| if c < 0.7 { 0.0 } else { c.min(6.0) - 0.7 })
            },
        );
        for i in 0..6 {
            let (from, to) = if i % 2 == 0 {
                (BLOOM_A, BLOOM_B)
            } else {
                (BLOOM_B, BLOOM_A)
            };
            let step = (1 + i / 2) as f32 / 80.0;
            let direction = if i % 2 == 0 {
                [step, 0.0]
            } else {
                [0.0, step * 1.6]
            };
            self.pass(
                Spec {
                    kind: Kind::Dispatch,
                    reads: &[from],
                    writes: &[to],
                    ..Spec::default()
                },
                |images, _, x, y| {
                    let (u, v) = half(x, y);
                    let mut sum = [0.0; 4];
                    for (at, weight) in
                        [(-2.0, 0.1), (-1.0, 0.2), (0.0, 0.4), (1.0, 0.2), (2.0, 0.1)]
                    {
                        let c = images[0].smooth(u + direction[0] * at, v + direction[1] * at);
                        (0..4).for_each(|i| sum[i] += c[i] * weight);
                    }
                    sum
                },
            );
        }
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[CHAIN, EXPOSURE],
                parts: &[(0, MIPS - 1)],
                last_frame: &[EXPOSURE],
                writes: &[EXPOSURE],
                ..Spec::default()
            },
            |images, _, _, _| {
                let (mut sum, mut count, image) = (0.0, 0.0, &images[0]);
                for y in 0..image.height {
                    for x in 0..image.width {
                        let [r, g, b, _] = image.at(x, y);
                        // A sun may not make everything else black.
                        if r > 4.0 {
                            continue;
                        }
                        count += 1.0;
                        sum += r * 0.3 + g * 0.6 + b * 0.1;
                    }
                }
                let mean = sum / count;
                [images[1].at(0, 0)[0] * 0.6 + 0.4 * 0.5 / (mean + 0.02); 4]
            },
        );
        self.pass(
            Spec {
                reads: &[HDR, HISTORY, LAST_DEPTH, DEPTH],
                last_frame: &[HISTORY, LAST_DEPTH],
                writes: &[SMOOTH],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                let (new, old) = (images[0].sample(u, v), images[1].sample(u, v));
                // What was at another distance is not the same thing.
                let moved = images[2].sample(u, v)[0] - images[3].sample(u, v)[0];
                let keep = if moved * moved < 0.0025 { 0.6 } else { 0.2 };
                [0, 1, 2, 3].map(|i| new[i] * (1.0 - keep) + old[i] * keep)
            },
        );
        self.pass(
            Spec {
                kind: Kind::Copy,
                reads: &[SMOOTH],
                writes: &[HISTORY],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                images[0].sample(u, v)
            },
        );
        self.pass(
            Spec {
                kind: Kind::Copy,
                reads: &[DEPTH],
                writes: &[LAST_DEPTH],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                images[0].sample(u, v)
            },
        );
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[GEOMETRY],
                writes: &[COUNTS],
                constants: vec![("balls", scene.balls.len().into())],
                ..Spec::default()
            },
            |images, _, x, y| {
                // Four numbers for each ball: how many corners, two offsets, and how many times.
                // What others draw comes first.
                let i = (y * 4 + x / 4).wrapping_sub(OTHER_DRAWS);
                let size = images[0].sample(0.99, 0.5)[3];
                if i >= scene.balls.len() {
                    return [0.0; 4];
                }
                [[36.0 * size, 36.0 * i as f32, 24.0 * i as f32, 1.0][x % 4]; 4]
            },
        );
        self.pass(
            Spec {
                reads: &[GEOMETRY, COUNTS],
                writes: &[MAP],
                constants: vec![("time", time.into())],
                ..Spec::default()
            },
            |images, _, x, y| {
                let size = images[0].sample(0.99, 0.5)[3];
                let at = [
                    (x as f32 + 0.5) / 4.0 - 6.0,
                    20.0,
                    7.0 - (y as f32 + 0.5) / 4.0,
                ];
                match scene.hit(time, at, [0.0, -1.0, 0.0]) {
                    Some((t, _, Some(ball)))
                        if images[1]
                            .at((ball + OTHER_DRAWS) % 4 * 4 + 3, (ball + OTHER_DRAWS) / 4)[0]
                            >= 1.0 =>
                    {
                        let [r, g, b] = scale(scene.balls[ball].colour, (24.0 - t * size) / 8.0);
                        [r, g, b, 1.0]
                    }
                    _ => [0.1, 0.15, 0.1, 1.0],
                }
            },
        );
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[TILE_COLOURS],
                writes: &[COOKIES],
                constants: vec![("turn", frame.into())],
                ..Spec::default()
            },
            |images, _, x, y| {
                // Each tile flickers a little, in its own way.
                let tile = (y / 16 * 8 + x / 16) as u64;
                let flicker = 0.06 * noise(frame, 0, 0, tile);
                let base = unit(hash(3, tile, 1)) * 0.7 + 0.2 + flicker;
                let [r, g, b, _] = images[0].at(x % 64, y % 64);
                [base + 0.05 * r, base + 0.05 * g, base + 0.05 * b, 1.0]
            },
        );
        self.pass(
            Spec {
                reads: &[COOKIES],
                parts: &[(0, 0)],
                writes: &[LAMP],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = ((x as f32 + 0.5) / 32.0, (y as f32 + 0.5) / 32.0);
                let base = unit(hash(3, 27, 1)) * 0.7 + 0.2;
                let c = images[0].sample(u, v).map(|c| (c - base) * 4.0);
                let edge = 1.0 - (u - 0.5) * (u - 0.5) - (v - 0.5) * (v - 0.5);
                [c[0] * edge, c[1] * edge, c[2] * edge, 1.0]
            },
        );
        let part = self.textures[HAZE].parts[0].0;
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[DEPTH],
                writes: &[HAZE],
                tile: Some(0),
                ..Spec::default()
            },
            |images, _, x, y| {
                let u = (x as f32 + 0.5) / part[2] as f32;
                let v = (y as f32 + 0.5) / part[3] as f32;
                let far = images[0].smooth(u, v)[0];
                [far * far * 0.1; 4]
            },
        );
        self.pass(
            Spec {
                kind: Kind::Dispatch,
                reads: &[DEPTH],
                writes: &[FOCUS],
                ..Spec::default()
            },
            |images, _, _, _| {
                let mut near = 1.0;
                for i in 0..9 {
                    let (u, v) = (0.4 + 0.1 * (i % 3) as f32, 0.45 + 0.1 * (i / 3) as f32);
                    let depth = images[0].sample(u, v)[0];
                    near = if depth < near { depth } else { near };
                }
                [if near < 0.55 { 1.0 } else { 0.6 }; 4]
            },
        );
        self.pass(
            Spec {
                reads: &[SMOOTH, BLOOM_A, EXPOSURE, CHAIN, HAZE, FOCUS],
                parts: &[(4, 0)],
                writes: &[LDR],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                let (light, glow) = (images[0].sample(u, v), images[1].smooth(u, v));
                let exposure = images[2].sample(0.5, 0.5)[0];
                // The second mip lies below the first one.
                let (top, low) = (mip_top(h / 2, 1), mip_top(h / 2, MIPS));
                let v = (top as f32 + (v * (h / 4) as f32).max(0.6)) / low as f32;
                let wide = images[3].sample(u * 0.49, v);
                let (u, v) = uv(x, y);
                let haze = images[4].smooth(u, v)[0] * images[5].at(0, 0)[0];
                let c = [0, 1, 2].map(|i| light[i] + glow[i] * 0.6 + wide[i] * 0.1 + haze);
                let c = c.map(|c| c * exposure);
                [
                    c[0] / (1.0 + c[0]),
                    c[1] / (1.0 + c[1]),
                    c[2] / (1.0 + c[2]),
                    1.0,
                ]
            },
        );
        self.pass(
            Spec {
                reads: &[LDR, MAP, LAMP],
                writes: &[PICTURE],
                ..Spec::default()
            },
            |images, _, x, y| {
                let (u, v) = uv(x, y);
                let (a, b) = ((u - 0.75) * 4.5, (v - 0.05) * 3.0);
                if (0.0..1.0).contains(&a) && (0.0..1.0).contains(&b) {
                    images[1].sample(a, b)
                } else if u < 0.2 && v > 0.8 {
                    images[2].sample(u * 5.0, (v - 0.8) * 5.0)
                } else {
                    images[0].sample(u, v)
                }
            },
        );
        self.scene = scene;
    }

    /// The old content of a texture that a pass blends with.
    fn old(&self, texture: usize) -> Arc<Image> {
        self.textures[texture].image.clone()
    }
}

/// The first texture that a pass reads in this frame, and one that is written in between.
fn sharing(passes: &[Pass], pass: usize) -> Option<(usize, usize)> {
    let of_frame = |pass: &&Pass| pass.frame == 1;
    let passes: Vec<&Pass> = passes.iter().filter(of_frame).collect();
    let reads = passes.get(pass)?.reads.iter();
    for lost in reads
        .filter(|read| !read.last_frame)
        .map(|read| read.listed)
    {
        let writes = |at: &usize, texture: usize| {
            passes[*at]
                .writes
                .iter()
                .any(|write| write.texture == texture)
        };
        let Some(writer) = (0..pass).rev().find(|at| writes(at, lost)) else {
            continue;
        };
        let between = passes[writer + 1..pass].iter().rev();
        let mut others = between.flat_map(|pass| pass.writes.iter().map(|w| w.texture));
        let used = |texture: &usize| {
            passes[pass]
                .reads
                .iter()
                .any(|read| read.listed == *texture)
        };
        if let Some(other) = others.find(|other| *other != lost && !used(other)) {
            return Some((lost, other));
        }
    }
    None
}

/// Another texture that a pass could read by mistake.
fn other_texture(reads: &[usize], writes: &[usize]) -> Option<usize> {
    let other = match *reads.first()? {
        GEOMETRY => TILE_COLOURS,
        DEPTH => OCCLUSION,
        HDR => ALBEDO,
        BLOOM_A => HDR,
        BLOOM_B => BLOOM_A,
        SMOOTH => HDR,
        LDR => ALBEDO,
        CHAIN => BLOOM_A,
        _ => return None,
    };
    let other = if writes.contains(&other) {
        NORMAL
    } else {
        other
    };
    Some(other)
}
