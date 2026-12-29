//! What a check found, as data and as text.

use serde::Serialize;
use std::fmt;

/// The rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    /// The level got something that belongs there.
    Arrived,
    /// It does not hold an earlier state.
    UpToDate,
    /// Nothing was written over the right state.
    NotOverwritten,
}

impl Rule {
    /// All of them.
    pub const ALL: [Self; 3] = [Self::Arrived, Self::UpToDate, Self::NotOverwritten];

    /// Its name in the report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Arrived => "arrived",
            Self::UpToDate => "up-to-date",
            Self::NotOverwritten => "not-overwritten",
        }
    }
}

/// What became of the upload that should have been.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Missed {
    /// There was none.
    Never,
    /// Its list was thrown away.
    Discarded,
    /// Its list was never submitted.
    NotSubmitted,
    /// It did not run before the read.
    TooLate,
}

impl Missed {
    /// How the report says it, after "but".
    pub fn words(self) -> &'static str {
        match self {
            Self::Never => "there was none",
            Self::Discarded => "its list was thrown away",
            Self::NotSubmitted => "its list was never submitted",
            Self::TooLate => "it did not run before the read",
        }
    }
}

/// Whether a rule was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "is")]
pub enum Status {
    /// No read broke it for certain.
    Kept,
    /// Some did.
    Broken {
        /// How many.
        reads: u64,
    },
    /// It was not checked.
    Skipped {
        /// The reason.
        why: String,
    },
}

/// One of the rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RuleReport {
    /// Which one.
    pub rule: Rule,
    /// What became of it.
    pub status: Status,
    /// Reads that broke it, if they really happened or if the recording is complete.
    pub open: u64,
}

/// A level of a texture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Place {
    /// The `id` of the texture.
    pub texture: u64,
    /// Its name.
    pub name: Option<String>,
    /// The level.
    pub level: u32,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "texture {}", self.texture)?;
        if let Some(name) = &self.name {
            write!(f, " \"{name}\"")?;
        }
        write!(f, ", level {}", self.level)
    }
}

/// Something that happened to a level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Event {
    /// The line.
    pub line: u32,
    /// The number of the frame, if the recording has any.
    pub frame: Option<u64>,
    /// What happened.
    pub text: String,
}

/// One cause of wrong reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fault {
    /// The rule that is broken.
    pub rule: Rule,
    /// What became of the upload that should have been.
    pub missed: Missed,
    /// The first level that shows it. The next keys are about this one.
    pub place: Place,
    /// The line of the first write that is missing.
    pub since: Option<u32>,
    /// The line of what was written over the right state.
    pub overwritten: Option<u32>,
    /// How many bytes are wrong for certain.
    pub wrong_bytes: u64,
    /// The size of the level.
    pub bytes: u64,
    /// What the program decided about it.
    pub decision: Option<String>,
    /// And its reason.
    pub why: Option<String>,
    /// How many reads of a level this explains.
    pub reads: u64,
    /// In how many textures.
    pub textures: usize,
    /// In how many levels.
    pub levels: usize,
    /// The last events about the first level.
    pub events: Vec<Event>,
}

/// Reads about which nobody can tell, by reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Open {
    /// The reason.
    pub why: &'static str,
    /// How many.
    pub reads: u64,
    /// The first one.
    pub place: Place,
    /// And its line.
    pub line: u32,
}

/// How many reads there were. A read of three levels counts three times.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reads {
    /// Those that got the right bytes.
    pub right: u64,
    /// Those that got other bytes.
    pub wrong: u64,
    /// Those about which nobody can tell.
    pub open: u64,
    /// Those that are only possible, and would have got the right bytes.
    pub possible_right: u64,
}

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The name of the recording.
    pub name: String,
    /// What has to be known about the file.
    pub notes: Vec<String>,
    /// How many textures it has.
    pub textures: usize,
    /// How many levels they have.
    pub levels: usize,
    /// The rules.
    pub rules: Vec<RuleReport>,
    /// What was found, the most frequent cause first.
    pub faults: Vec<Fault>,
    /// The same for reads that are only possible. They are open cases.
    pub possible: Vec<Fault>,
    /// How many reads were checked.
    pub reads: Reads,
    /// Those about which nobody can tell.
    pub open: Vec<Open>,
    /// What was not checked.
    pub unchecked: Vec<String>,
}

/// So many faults are shown as text. The JSON has all of them.
const SHOWN: usize = 20;

/// `1 read`, `2 reads`
fn count(number: u64, what: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {what}{s}")
}

impl Fault {
    /// `old since line 14`
    fn words(&self) -> String {
        match (self.rule, self.since, self.overwritten) {
            (Rule::Arrived, Some(line), _) => format!("never arrived; written in line {line}"),
            (Rule::Arrived, None, _) => "never arrived".to_owned(),
            (Rule::UpToDate, Some(line), _) => format!("old since line {line}"),
            (Rule::UpToDate, None, _) => "old".to_owned(),
            (Rule::NotOverwritten, _, Some(line)) => format!("overwritten by line {line}"),
            (Rule::NotOverwritten, _, None) => "overwritten".to_owned(),
        }
    }

    fn show(&self, number: usize, lines: &mut Vec<String>) {
        let mut line = format!("  {number}. {}: {}", self.place, self.words());
        line += &format!(". {}", count(self.reads, "read"));
        line += &format!(" of {}", count(self.levels as u64, "level"));
        if self.textures > 1 {
            line += &format!(" in {} textures", self.textures);
        }
        lines.push(line);
        for event in &self.events {
            let frame = event.frame.map(|frame| format!("frame {frame}: "));
            let frame = frame.unwrap_or_default();
            lines.push(format!(
                "       line {:>3}  {frame}{}",
                event.line, event.text
            ));
        }
    }
}

impl Report {
    /// Whether a rule was broken for certain.
    pub fn is_broken(&self) -> bool {
        !self.faults.is_empty()
    }

    /// The report as text.
    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "{}: {}, {}",
            self.name,
            count(self.textures as u64, "texture"),
            count(self.levels as u64, "level")
        )];
        lines.extend(self.notes.iter().map(|note| format!("WARNING: {note}")));
        lines.push("\nRULES".to_owned());
        for rule in &self.rules {
            let mut line = format!("  {:<16} ", rule.rule.name());
            line += &match &rule.status {
                Status::Kept => "kept".to_owned(),
                Status::Broken { reads } => format!("BROKEN, {}", count(*reads, "read")),
                Status::Skipped { why } => format!("SKIPPED: {why}"),
            };
            if rule.open > 0 {
                line += &format!(", {} perhaps", rule.open);
            }
            lines.push(line);
        }
        let faults = [
            ("FAULTS", &self.faults),
            (
                "WRONG IF THEY ARE READ (only possible reads, no faults)",
                &self.possible,
            ),
        ];
        for (title, faults) in faults.iter().filter(|(_, faults)| !faults.is_empty()) {
            lines.push(format!("\n{title}"));
            for (i, fault) in faults.iter().take(SHOWN).enumerate() {
                fault.show(i + 1, &mut lines);
            }
            if faults.len() > SHOWN {
                let rest = faults.len() - SHOWN;
                lines.push(format!("  and {rest} more, see --json"));
            }
        }
        let Reads {
            right,
            wrong,
            open,
            possible_right,
        } = self.reads;
        let all = right + wrong + open + possible_right;
        let all = if all == 1 {
            "1 level was".to_owned()
        } else {
            format!("{all} levels were")
        };
        let mut line = format!("\n{all} read: {right} right, {wrong} wrong, {open} open");
        if possible_right > 0 {
            line += &format!(", {possible_right} right if they were read at all");
        }
        lines.push(line);
        if !self.open.is_empty() {
            lines.push("\nOPEN CASES (nobody can tell; no faults)".to_owned());
        }
        for open in &self.open {
            let first = format!("first in line {}, {}", open.line, open.place);
            lines.push(format!("  {:>7}  {}; {first}", open.reads, open.why));
        }
        if !self.unchecked.is_empty() {
            lines.push("\nNOT CHECKED".to_owned());
            lines.extend(self.unchecked.iter().map(|what| format!("  - {what}")));
        }
        lines.push("\nLIMITS".to_owned());
        lines.extend(LIMITS.map(|limit| format!("  - {limit}")));
        lines.push(String::new());
        lines.join("\n")
    }
}

const LIMITS: [&str; 3] = [
    "it knows only what the file says; a write that nobody recorded is not noticed",
    "it follows names of writes, not bytes, and does not check how they are decoded",
    "each level counts as if it had memory of its own",
];
