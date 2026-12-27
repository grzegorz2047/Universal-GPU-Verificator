//! What is odd in one file by itself.

use crate::content::Content;
use crate::read::{Frames, Kind, Pass};
use serde::Serialize;
use std::fmt::Write as _;

/// Hints from one file. None of them has to be a fault.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Check {
    /// The name of the file.
    pub name: String,
    /// Frames and passes in it.
    pub size: [usize; 2],
    /// How many outputs there are, and how many of them have a content.
    pub outputs: [usize; 2],
    /// What was wrong with the file.
    pub notes: Vec<String>,
    /// Outputs with NaN or infinite values.
    pub not_finite: Vec<Hint>,
    /// Outputs in one single colour, without clears.
    pub one_colour: Vec<Hint>,
    /// Reads of something that was never written.
    pub never_written: Vec<Hint>,
}

/// One of them.
#[derive(Clone, Debug, Serialize)]
pub struct Hint {
    /// The frame.
    pub frame: u64,
    /// The number of the pass in it.
    pub pass: usize,
    /// Its name.
    pub name: Option<String>,
    /// The texture.
    pub texture: String,
    /// More about it.
    pub what: String,
}

/// Lists what is odd in a file.
pub fn check(frames: &Frames) -> Check {
    let mut check = Check {
        name: frames.name.clone(),
        notes: frames.notes.clone(),
        ..Check::default()
    };
    let mut last = None;
    for pass in &frames.passes {
        check.size[0] += usize::from(last.replace(pass.frame) != Some(pass.frame));
        check.size[1] += 1;
        for read in &pass.reads {
            let Some(texture) = read.texture.filter(|_| !read.inputs.described) else {
                continue;
            };
            let some = if read.inputs.sources.is_empty() {
                "nobody wrote it"
            } else {
                "only a part was written"
            };
            let mut what = match read.inputs.missing_words() {
                Some(missing) => format!("{missing}, and may have changed it"),
                None => format!("{some}, and it is not listed as coming from outside"),
            };
            if read.last_frame {
                what += ". It is from an earlier frame, which may be before the file begins";
            }
            if read.possible {
                what += ". The read is only possible";
            }
            check.never_written.push(hint(frames, pass, texture, what));
        }
        for write in &pass.writes {
            check.outputs[0] += 1;
            let Some(content) = &write.content else {
                continue;
            };
            check.outputs[1] += 1;
            if let Some(what) = not_finite(content) {
                check
                    .not_finite
                    .push(hint(frames, pass, write.texture, what));
            }
            // A single pixel has only one colour.
            let common = content.common.as_ref().filter(|common| common.share >= 1.0);
            if let Some(common) =
                common.filter(|_| content.pixels != Some(1) && pass.kind != Kind::Clear)
            {
                let value = common
                    .value
                    .iter()
                    .map(|v| v.map_or("not finite".to_owned(), |v| v.to_string()));
                let what = format!("every pixel is {}", value.collect::<Vec<_>>().join(", "));
                check
                    .one_colour
                    .push(hint(frames, pass, write.texture, what));
            }
        }
    }
    check
}

fn not_finite(content: &Content) -> Option<String> {
    let mut words = Vec::new();
    for (what, counts) in [("NaN", &content.nan), ("infinite", &content.infinite)] {
        let most = counts
            .as_ref()
            .and_then(|counts| counts.iter().max().copied())
            .unwrap_or(0);
        if most > 0 {
            words.push(format!(
                "{most} of {} pixels are {what}",
                content.pixels.unwrap_or(0)
            ));
        }
    }
    (!words.is_empty()).then(|| words.join(", "))
}

fn hint(frames: &Frames, pass: &Pass, texture: usize, what: String) -> Hint {
    let texture = &frames.textures[texture];
    Hint {
        frame: pass.frame,
        pass: pass.number,
        name: pass.name.clone(),
        texture: texture
            .name
            .clone()
            .unwrap_or_else(|| format!("texture {}", texture.handle)),
        what,
    }
}

impl Check {
    /// The hints as text.
    pub fn text(&self) -> String {
        let mut text = format!(
            "{}: frames: {}, passes: {}\n",
            self.name, self.size[0], self.size[1]
        );
        for note in &self.notes {
            let _ = writeln!(text, "warning: {note}");
        }
        let [all, known] = self.outputs;
        let _ = writeln!(
            text,
            "contents: {known} of {all} outputs are known, and only those were looked at"
        );
        text.push_str("These are hints, not faults: a mask may well be all 0.\n");
        for (title, hints) in [
            ("VALUES THAT ARE NOT FINITE", &self.not_finite),
            ("OUTPUTS IN ONE SINGLE COLOUR", &self.one_colour),
            (
                "READS OF SOMETHING THAT WAS NEVER WRITTEN",
                &self.never_written,
            ),
        ] {
            let _ = writeln!(text, "\n{title}: {}", hints.len());
            for hint in hints {
                let name = hint
                    .name
                    .as_ref()
                    .map_or(String::new(), |name| format!(" \"{name}\""));
                let _ = writeln!(
                    text,
                    "  frame {}, pass {}{name}, {}: {}",
                    hint.frame, hint.pass, hint.texture, hint.what
                );
            }
        }
        text
    }
}
