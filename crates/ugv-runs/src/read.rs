//! Reads the file of one run.

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::error::Category;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// How late a line can come and still be sorted, in seconds. If the time goes back by more, it
/// is not the same run.
const LATE: f64 = 5.0;

/// What the values of a figure are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// How much there is now.
    Level,
    /// A sum that only grows.
    Total,
    /// How much was added since the last sample.
    Amount,
}

/// Which direction is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Better {
    /// The larger value.
    More,
    /// The smaller value.
    Less,
}

/// What the file says about a figure.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Figure {
    /// Without it, the figure is treated as a level.
    pub kind: Option<Kind>,
    /// Free text.
    pub unit: Option<String>,
    /// Without it, nothing is called better or worse.
    pub better: Option<Better>,
}

/// One run of a program.
#[derive(Clone, Debug)]
pub struct Run {
    /// What the report calls it.
    pub name: String,
    /// The file, with the number of the part if one was chosen.
    pub file: String,
    /// What was set for this run.
    pub settings: BTreeMap<String, Value>,
    pub(crate) axis: Option<String>,
    pub(crate) known_for: Option<f64>,
    pub(crate) figures: BTreeMap<String, Series>,
    pub(crate) marks: Vec<(f64, String)>,
    pub(crate) end: Option<String>,
    /// The time from the first line to the last one.
    pub(crate) length: f64,
    pub(crate) notes: Vec<String>,
}

/// The samples of a figure in the order of their times, which begin at 0.
#[derive(Clone, Debug, Default)]
pub(crate) struct Series {
    pub about: Figure,
    pub samples: Vec<(f64, Option<f64>)>,
}

/// Any line. Which fields go together is checked later.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    ugv_run: Option<u64>,
    name: Option<String>,
    axis: Option<String>,
    settings: Option<BTreeMap<String, Value>>,
    known_for: Option<f64>,
    figures: Option<BTreeMap<String, Figure>>,
    t: Option<f64>,
    values: Option<Values>,
    mark: Option<String>,
    end: Option<String>,
}

/// The samples of a line. A name that occurs twice would be lost in a map.
struct Values(Vec<(String, Option<f64>)>);

impl<'de> Deserialize<'de> for Values {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Pairs;
        impl<'de> Visitor<'de> for Pairs {
            type Value = Values;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("names with numbers")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Values, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Values(pairs))
            }
        }
        input.deserialize_map(Pairs)
    }
}

#[derive(Default)]
struct Head {
    name: Option<String>,
    axis: Option<String>,
    settings: BTreeMap<String, Value>,
    known_for: Option<f64>,
    figures: BTreeMap<String, Figure>,
}

enum What {
    Value(usize, Option<f64>),
    Mark(String),
    End(String),
}

struct Entry {
    line: usize,
    t: f64,
    what: What,
}

/// The lines from one start of the program to the next.
struct Part {
    /// The first line of the file that applies here.
    head: usize,
    entries: Vec<Entry>,
    late: usize,
    /// Why it is not the same run as before, with the number of the line.
    why: Option<(usize, String)>,
}

/// The names of the figures, by number.
#[derive(Default)]
struct Names {
    numbers: HashMap<String, usize>,
    names: Vec<String>,
}

impl Names {
    fn number(&mut self, name: String) -> usize {
        if let Some(number) = self.numbers.get(&name) {
            return *number;
        }
        self.names.push(name.clone());
        self.numbers.insert(name, self.names.len() - 1);
        self.names.len() - 1
    }
}

impl Run {
    /// Reads a file. `part` selects one of several runs in it, from 1. Without it, a file with
    /// more than one is refused.
    ///
    /// # Errors
    ///
    /// Says what is wrong with the file, with the number of the line.
    pub fn read(file: &str, bytes: &[u8], part: Option<usize>) -> Result<Self, String> {
        let mut names = Names::default();
        let (heads, parts, broken_end) = lines(bytes, &mut names)?;
        let mut all = Vec::new();
        for part in parts {
            split(part, &heads, &names.names, &mut all);
        }
        let count = all.len();
        let chosen = match part {
            None => {
                if let Some((line, why)) = all.iter().find_map(|part| part.why.as_ref()) {
                    return Err(format!(
                        "line {line}: {why}. Either the program started again, or two logs were \
                         mixed. If it started again, add the number of the part to the name of \
                         the file, from `{file}#1` to `{file}#{count}`"
                    ));
                }
                1
            }
            Some(part) => part,
        };
        if chosen == 0 || chosen > count {
            return Err(format!("there is no part {chosen}, only {count}"));
        }
        let found = all.swap_remove(chosen - 1);
        let mut run = run(found, &heads, &names.names)?;
        if broken_end && chosen == count {
            run.notes
                .push("the last line is broken and was ignored".to_owned());
        }
        run.file = file.to_owned();
        if part.is_some() {
            run.file = format!("{file}#{chosen}");
            run.notes.push(format!("part {chosen} of {count}"));
        }
        if run.name.is_empty() {
            let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
            run.name = name.strip_suffix(".jsonl").unwrap_or(name).to_owned();
        }
        Ok(run)
    }
}

/// Reads all lines, up to a broken one at the end. A new part begins where that can be seen
/// from the order in the file.
fn lines(bytes: &[u8], names: &mut Names) -> Result<(Vec<Head>, Vec<Part>, bool), String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let lines = bytes.split(|byte| *byte == b'\n').enumerate();
    let mut lines = lines
        .map(|(i, line)| (i + 1, line.trim_ascii()))
        .filter(|(_, line)| !line.is_empty())
        .peekable();
    let (mut heads, mut parts): (Vec<Head>, Vec<Part>) = Default::default();
    let mut latest = f64::NEG_INFINITY;
    while let Some((number, line)) = lines.next() {
        let error = |what: &str| format!("line {number}: {what}");
        let line: Line = match serde_json::from_slice(line) {
            Ok(line) => line,
            Err(e) => {
                let broken = matches!(e.classify(), Category::Syntax | Category::Eof);
                if broken && lines.peek().is_none() && !heads.is_empty() {
                    return Ok((heads, parts, true));
                }
                let e = e.to_string().replace(" at line 1 column", " at column");
                return Err(error(&e));
            }
        };
        let of_head = line.name.is_some()
            || line.axis.is_some()
            || line.settings.is_some()
            || line.known_for.is_some()
            || line.figures.is_some();
        let of_entry =
            line.t.is_some() || line.values.is_some() || line.mark.is_some() || line.end.is_some();
        if let Some(version) = line.ugv_run {
            if of_entry {
                return Err(error("the first line of a run has no `t` and no values"));
            }
            if version != 1 {
                return Err(error(&format!("version {version} is not known, only 1")));
            }
            if line.known_for.is_some_and(|known_for| known_for <= 0.0) {
                return Err(error("`known_for` has to be more than 0"));
            }
            let figures = line.figures.unwrap_or_default();
            if figures.contains_key("time") {
                return Err(error("`time` is the time itself and no name for a figure"));
            }
            let why = "another first line".to_owned();
            parts.push(Part {
                head: heads.len(),
                entries: Vec::new(),
                late: 0,
                why: (!heads.is_empty()).then_some((number, why)),
            });
            heads.push(Head {
                name: line.name,
                axis: line.axis,
                settings: line.settings.unwrap_or_default(),
                known_for: line.known_for,
                figures,
            });
            latest = f64::NEG_INFINITY;
            continue;
        }
        let Some(mut part) = parts.last_mut() else {
            return Err(error(
                "the file has to begin with a line that has `\"ugv_run\":1`; docs/RUNS.md \
                 describes the format",
            ));
        };
        if of_head {
            return Err(error("this belongs into the first line, next to `ugv_run`"));
        }
        let Some(t) = line.t else {
            return Err(error("`t` is missing"));
        };
        if line.values.is_none() && line.mark.is_none() && line.end.is_none() {
            return Err(error("neither `values` nor `mark` nor `end`"));
        }
        if t < latest - LATE {
            let why = format!("the time goes back from {latest} to {t}");
            let head = part.head;
            parts.push(Part {
                head,
                entries: Vec::new(),
                late: 0,
                why: Some((number, why)),
            });
            part = parts.last_mut().expect("one was added");
            latest = t;
        }
        part.late += usize::from(t < latest);
        latest = latest.max(t);
        let mut add = |what| {
            part.entries.push(Entry {
                line: number,
                t,
                what,
            });
        };
        let values = line.values.map_or(Vec::new(), |values| values.0);
        for (i, (name, _)) in values.iter().enumerate() {
            if name == "time" {
                return Err(error("`time` is the time itself and no name for a figure"));
            }
            if values[..i].iter().any(|(other, _)| other == name) {
                return Err(error(&format!("`{name}` has two values")));
            }
        }
        for (name, value) in values {
            add(What::Value(names.number(name), value));
        }
        if let Some(mark) = line.mark {
            add(What::Mark(mark));
        }
        if let Some(end) = line.end {
            add(What::End(end));
        }
    }
    if heads.is_empty() {
        return Err("the file is empty".to_owned());
    }
    Ok((heads, parts, false))
}

/// Sorts a part, and divides it where a total falls or something comes after the end.
fn split(mut part: Part, heads: &[Head], names: &[String], all: &mut Vec<Part>) {
    if part.late > 0 {
        part.entries.sort_by(|a, b| a.t.total_cmp(&b.t));
    }
    let figures = &heads[part.head].figures;
    let kind = |name: &String| figures.get(name).and_then(|figure| figure.kind);
    let total: Vec<bool> = names
        .iter()
        .map(|name| kind(name) == Some(Kind::Total))
        .collect();
    let mut last = vec![f64::NEG_INFINITY; names.len()];
    let mut end = None;
    let mut now = Part {
        entries: Vec::with_capacity(part.entries.len()),
        ..part
    };
    let mut line = 0;
    for entry in part.entries {
        let falls = match entry.what {
            What::Value(figure, Some(value)) if total[figure] && value < last[figure] => {
                let (name, before) = (&names[figure], last[figure]);
                Some(format!("the total `{name}` falls from {before} to {value}"))
            }
            What::End(_) if end.is_some() => Some("a second `end`".to_owned()),
            _ if end.is_some_and(|end| entry.t > end + LATE) => {
                Some("the log goes on after its `end`".to_owned())
            }
            _ => None,
        };
        if let Some(why) = falls {
            last.fill(f64::NEG_INFINITY);
            end = None;
            // The other values of the same line belong to the new part, too.
            let same = now.entries.iter().rev();
            let same = same.take_while(|other| other.line == entry.line).count();
            let keep = if entry.line == line { same } else { 0 };
            let entries = now.entries.split_off(now.entries.len() - keep);
            for entry in &entries {
                if let What::Value(figure, Some(value)) = entry.what {
                    last[figure] = value;
                }
            }
            let next = Part {
                head: now.head,
                entries,
                late: 0,
                why: Some((entry.line, why)),
            };
            all.push(std::mem::replace(&mut now, next));
        }
        match entry.what {
            What::Value(figure, Some(value)) => last[figure] = value,
            What::End(_) => end = Some(entry.t),
            _ => {}
        }
        line = entry.line;
        now.entries.push(entry);
    }
    all.push(now);
}

fn run(part: Part, heads: &[Head], names: &[String]) -> Result<Run, String> {
    let head = &heads[part.head];
    let Some(start) = part.entries.first().map(|entry| entry.t) else {
        return Err("there are no samples".to_owned());
    };
    let length = part.entries.last().map_or(0.0, |entry| entry.t - start);
    let mut all: Vec<Series> = Vec::new();
    all.resize_with(names.len(), Series::default);
    let (mut marks, mut end) = (Vec::new(), None);
    for entry in part.entries {
        let t = entry.t - start;
        match entry.what {
            What::Value(figure, value) => all[figure].samples.push((t, value)),
            What::Mark(name) => marks.push((t, name)),
            What::End(why) => end = Some(why),
        }
    }
    let mut figures: BTreeMap<String, Series> = BTreeMap::new();
    for (name, about) in &head.figures {
        figures.entry(name.clone()).or_default().about = about.clone();
    }
    for (name, series) in names.iter().zip(all) {
        if !series.samples.is_empty() {
            figures.entry(name.clone()).or_default().samples = series.samples;
        }
    }
    let mut notes = Vec::new();
    if part.late > 0 {
        notes.push(format!(
            "lines that came late and were sorted: {}",
            part.late
        ));
    }
    Ok(Run {
        name: head.name.clone().unwrap_or_default(),
        file: String::new(),
        settings: head.settings.clone(),
        axis: head.axis.clone(),
        known_for: head.known_for,
        figures,
        marks,
        end,
        length,
        notes,
    })
}
