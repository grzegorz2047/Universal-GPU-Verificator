//! What a comparison found, as data.

use crate::diff::{Area, Figure, Tolerance};
use serde::Serialize;

/// What the caller can choose.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// How much two correct contents may differ.
    pub tolerance: Tolerance,
    /// Both frames show the same scene, whatever it looks like.
    pub same_scene: bool,
}

/// The result of [`crate::compare`].
#[derive(Clone, Debug)]
pub struct Comparison {
    /// All that the text says, as data.
    pub report: Report,
}

/// What was found.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// The good side.
    pub a: SideReport,
    /// The bad side.
    pub b: SideReport,
    /// One for each frame that both sides have.
    pub frames: Vec<FrameReport>,
    /// What else has to be known about the comparison.
    pub notes: Vec<String>,
    /// What was allowed.
    pub tolerance: Tolerance,
}

/// One of the two files.
#[derive(Clone, Debug, Serialize)]
pub struct SideReport {
    /// Its name.
    pub name: String,
    /// How many frames it has.
    pub frames: usize,
    /// How many passes it has.
    pub passes: usize,
    /// What was wrong with the file.
    pub notes: Vec<String>,
}

/// One frame on both sides.
#[derive(Clone, Debug, Default, Serialize)]
pub struct FrameReport {
    /// Its number in A and in B.
    pub frame: [u64; 2],
    /// Which passes belong together.
    pub matches: Vec<MatchReport>,
    /// Outputs, and how many of them are known on both sides.
    pub outputs: usize,
    /// See `outputs`.
    pub known: usize,
    /// All outputs that are known on both sides.
    pub contents: Vec<Compared>,
    /// Outputs whose size or format differs.
    pub other_shape: Vec<String>,
    /// What comes from outside and differs already.
    pub outside: Vec<Outside>,
    /// Passes whose known inputs show no difference, and how many of them have an output that
    /// differs.
    pub beginnings: [usize; 2],
    /// Whether both show the same scene. If not, or if that is not known, no pass is blamed.
    pub scene: Scene,
    /// Where the damage begins.
    pub begins: Vec<Finding>,
    /// Where it gets much worse. The most suspicious one comes first.
    pub worse: Vec<Finding>,
    /// Where too little is known to name a pass.
    pub ranges: Vec<Range>,
    /// Passes with an output that differs.
    pub differ: usize,
    /// What was not checked.
    pub unchecked: Vec<String>,
}

/// Whether two frames show the same scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    /// Nothing speaks against it, and something for it.
    #[default]
    Same,
    /// Too many passes differ that do not depend on each other.
    Another,
    /// Something differs, and there is no output that is the same.
    NotKnown,
}

/// Passes that belong together.
#[derive(Clone, Debug, Serialize)]
pub struct MatchReport {
    /// The passes.
    pub passes: PassNames,
    /// How it was found out.
    pub how: &'static str,
    /// Whether it is certain.
    pub certain: bool,
}

/// Passes of both sides that are judged together, by their numbers in the frame.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PassNames {
    /// In A.
    pub a: Vec<usize>,
    /// In B.
    pub b: Vec<usize>,
    /// The name, or what tells what it is.
    pub name: String,
}

/// What a finding is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum What {
    /// One pass on each side.
    Pass,
    /// Passes that nothing tells apart.
    Group,
    /// Passes that feed the picture back into itself.
    Loop,
    /// A pass that only one side has, and the one that reads something else because of it.
    Missing,
}

/// A pass that is named in the report.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// One or more passes.
    pub what: What,
    /// These passes. A loop has several, and a missing pass comes with the one that reads.
    pub passes: Vec<PassNames>,
    /// How the first one was matched.
    pub matched: &'static str,
    /// Why it is here.
    pub why: String,
    /// What is known about the inputs.
    pub inputs: Vec<Compared>,
    /// What is known about the outputs.
    pub outputs: Vec<Compared>,
    /// What it could be, as far as the file shows it.
    pub causes: Vec<String>,
    /// Why this is not certain.
    pub doubts: Vec<String>,
}

/// An input or an output on both sides.
#[derive(Clone, Debug, Serialize)]
pub struct Compared {
    /// The slot, or the pass and the number of the output.
    pub slot: String,
    /// The texture, and who wrote it.
    pub texture: String,
    /// `equal hash`, `empty on both sides`, `no difference seen`, `differs`, `other bytes`,
    /// `too few figures`, `not known`, or `not compared` if B gets something else there.
    pub state: &'static str,
    /// Whether the hashes tell that the bytes differ.
    pub other_bytes: bool,
    /// The largest difference in tolerances. Nothing if it is not known or never within it.
    pub ratio: Option<f64>,
    /// The figures that differ most.
    pub figures: Vec<Figure>,
    /// Where it differs.
    pub area: Option<Area>,
}

/// Something that no pass wrote, and that differs.
#[derive(Clone, Debug, Serialize)]
pub struct Outside {
    /// The texture and its figures.
    pub content: Compared,
    /// The passes of this frame that read it.
    pub read_by: Vec<PassNames>,
}

/// The pass that broke the picture is one of these, if the damage was not hidden.
#[derive(Clone, Debug, Serialize)]
pub struct Range {
    /// The last pass before that whose output shows no difference.
    pub last_good: Option<PassNames>,
    /// The first one whose output differs.
    pub first_bad: PassNames,
    /// All passes that can have caused it: those after `last_good`, up to `first_bad`.
    pub between: Vec<PassNames>,
    /// Others, before `last_good`.
    pub earlier: Vec<PassNames>,
    /// What to record next.
    pub next: Vec<Next>,
    /// Why no pass is named.
    pub doubts: Vec<String>,
}

/// Something to record, on both sides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Next {
    /// The pass.
    pub pass: PassNames,
    /// All that it reads, with its content, and not what it writes.
    pub reads: bool,
}
