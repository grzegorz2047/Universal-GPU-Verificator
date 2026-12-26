//! Small files that are written by hand.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::fmt::Write as _;
use ugv_frames::{Finding, FrameReport, Frames, Options, Report, compare};

/// A file, line by line.
#[derive(Clone)]
pub struct File(pub Vec<Value>);

impl File {
    pub fn new() -> Self {
        Self(vec![json!({"ugv_frames": 1})])
    }

    pub fn texture(mut self, name: &str, memory: Option<u64>) -> Self {
        let mut line = json!({"texture": name, "name": name, "size": [64, 64], "format": "r32f"});
        if let Some(offset) = memory {
            line["memory"] = "heap".into();
            line["offset"] = offset.into();
            line["bytes"] = 16384.into();
        }
        self.0.push(line);
        self
    }

    pub fn outside(mut self, name: &str, value: f64) -> Self {
        self.0
            .push(json!({"outside": name, "content": content(value)}));
        self
    }

    /// A pass that replaces everything. A name with `<` in front is a read of the last frame.
    pub fn pass(mut self, frame: u64, name: &str, reads: &[&str], write: &str, value: f64) -> Self {
        let reads = reads.iter().map(|read| match read.strip_prefix('<') {
            Some(read) => json!({"texture": read, "last_frame": true}),
            None if read.is_empty() => json!({"empty": true}),
            None => json!({"texture": read}),
        });
        let reads: Vec<Value> = reads.collect();
        self.0.push(json!({
            "pass": "draw", "frame": frame, "name": name, "program": name, "reads": reads,
            "writes": [{"texture": write, "replaces": "all", "content": content(value)}],
        }));
        self
    }

    /// Changes the last pass with this name.
    pub fn change(mut self, name: &str, what: impl Fn(&mut Value)) -> Self {
        let mut lines = self.0.iter_mut().rev();
        what(
            lines
                .find(|line| line["name"] == name && line["pass"].is_string())
                .unwrap(),
        );
        self
    }

    pub fn text(&self) -> String {
        self.0.iter().fold(String::new(), |mut text, line| {
            let _ = writeln!(text, "{line}");
            text
        })
    }

    pub fn read(&self) -> Frames {
        Frames::read("x.jsonl", self.text().as_bytes()).unwrap()
    }
}

/// A content whose figures all follow from one value.
pub fn content(value: f64) -> Value {
    json!({
        "pixels": 4096, "lowest": [value / 2.0], "highest": [value * 2.0], "mean": [value],
        "nan": [0], "infinite": [0], "negative": [0], "hash": format!("h{value}"),
    })
}

pub fn report(a: &File, b: &File) -> Report {
    compare(&a.read(), &b.read(), &Options::default())
        .unwrap()
        .report
}

pub fn names(findings: &[Finding]) -> Vec<Vec<String>> {
    let names = |finding: &Finding| finding.passes.iter().map(|p| p.name.clone()).collect();
    findings.iter().map(names).collect()
}

pub fn begins(frame: &FrameReport) -> Vec<Vec<String>> {
    names(&frame.begins)
}

/// Shadow and depth, then light, then a picture.
pub fn frame(light: f64, picture: f64) -> File {
    File::new()
        .texture("geometry", None)
        .texture("shadow", Some(0))
        .texture("depth", Some(16384))
        .texture("light", Some(32768))
        .texture("picture", Some(49152))
        .outside("geometry", 1.0)
        .pass(1, "shadow", &["geometry"], "shadow", 0.3)
        .pass(1, "depth", &["geometry"], "depth", 0.5)
        .pass(1, "light", &["shadow", "depth"], "light", light)
        .pass(1, "tone", &["light"], "picture", picture)
}

/// Like [`content`], with a grid that has the same value in all cells.
pub fn full(value: f64) -> Value {
    let mut content = content(value);
    content["grid"] = json!([vec![value; 256]]);
    content
}

/// The names of all passes in all frames of which the report says that it begins there.
pub fn named(report: &Report) -> Vec<String> {
    let begins = report.frames.iter().flat_map(|frame| &frame.begins);
    let passes = begins.flat_map(|finding| &finding.passes);
    passes.map(|pass| pass.name.clone()).collect()
}
