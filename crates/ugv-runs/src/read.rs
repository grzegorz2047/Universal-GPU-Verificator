//! Reads the file of one run.

use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::error::Category;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;

/// How late a line can come and still be sorted, in seconds. If the time goes back by more, it
/// is not the same run.
const LATE: f64 = 1.0;

/// Larger numbers are not measured. Some programs write the largest one they know for "not set".
const LARGEST: f64 = 1e100;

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
    /// Another part of the budget, or `budget`.
    pub part_of: Option<String>,
}

/// The name of the budget for its parts.
pub(crate) const BUDGET: &str = "budget";
const THE_BUDGET: &str = "`budget` is the budget itself and no name for a figure";

/// What a file says about its budget.
#[derive(Clone, Debug)]
pub(crate) struct Budget {
    /// The figure that counts it.
    pub figure: String,
    /// Whether that figure is what is free, and not what is used.
    pub free: bool,
    pub whole: Whole,
    pub used_up_at: Option<Limit>,
}

/// How large a budget is.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Whole {
    Number(f64),
    /// A level, as it can change.
    Figure(String),
}

/// When a budget counts as used up: `free 100`.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub(crate) figure: String,
    pub(crate) value: f64,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.figure, self.value)
    }
}

impl std::str::FromStr for Limit {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parts = text.trim().rsplit_once(' ');
        let limit = parts.and_then(|(name, value)| Some((name.trim(), value.parse().ok()?)));
        match limit {
            Some((name, value)) if f64::abs(value) <= LARGEST && !name.is_empty() => Ok(Self {
                figure: name.to_owned(),
                value,
            }),
            _ => Err("write it like this: NAME 100".to_owned()),
        }
    }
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
    /// The time, the line and the name.
    pub(crate) marks: Vec<(f64, usize, String)>,
    pub(crate) end: Option<String>,
    pub(crate) budget: Option<Budget>,
    /// Whether the run ended because the budget was used up, if the file says so.
    pub(crate) used_up: Option<bool>,
    /// When the program began to save, or stopped it.
    pub(crate) saves: Vec<(f64, usize, bool)>,
    /// The time from the first line to the last one.
    pub(crate) length: f64,
    pub(crate) notes: Vec<String>,
}

/// The samples of a figure in the order of their times, which begin at 0.
#[derive(Clone, Debug, Default)]
pub(crate) struct Series {
    pub about: Figure,
    pub samples: Vec<Sample>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Sample {
    pub t: f64,
    /// Tells the order of samples with the same time, and which ones belong together.
    pub line: usize,
    /// Nothing if it is not known from here on.
    pub value: Option<f64>,
}

/// Any line. Which fields go together is checked later.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    ugv_run: Option<u64>,
    name: Option<String>,
    axis: Option<String>,
    settings: Option<Pairs<Value>>,
    known_for: Option<f64>,
    figures: Option<Pairs<Figure>>,
    budget: Option<BudgetLine>,
    t: Option<f64>,
    values: Option<Pairs<Option<f64>>>,
    mark: Option<String>,
    end: Option<String>,
    used_up: Option<bool>,
    saves: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetLine {
    used: Option<String>,
    free: Option<String>,
    whole: Whole,
    used_up_at: Option<String>,
}

/// Checks what the first line says about the budget.
fn budget(
    line: Option<BudgetLine>,
    figures: &mut [(String, Figure)],
) -> Result<Option<Budget>, String> {
    for (_, figure) in figures.iter_mut() {
        figure.part_of = figure.part_of.take().map(one_line);
    }
    let Some(line) = line else {
        return match figures.iter().find(|(_, about)| about.part_of.is_some()) {
            Some((name, _)) => Err(format!("`{name}` has `part_of`, but there is no `budget`")),
            None => Ok(None),
        };
    };
    let (figure, free) = match (line.used, line.free) {
        (Some(figure), None) => (one_line(figure), false),
        (None, Some(figure)) => (one_line(figure), true),
        _ => return Err("`budget` needs either `used` or `free`".to_owned()),
    };
    let whole = match line.whole {
        Whole::Number(whole) if whole > 0.0 && whole <= LARGEST => Whole::Number(whole),
        Whole::Number(_) => {
            return Err("the `whole` of the budget has to be more than 0".to_owned());
        }
        Whole::Figure(name) => Whole::Figure(one_line(name)),
    };
    let about = |name: &str| {
        figures
            .iter()
            .find(|(other, _)| other == name)
            .map(|(_, about)| about)
    };
    if about(BUDGET).is_some() {
        return Err(THE_BUDGET.to_owned());
    }
    let mut counted = vec![&figure];
    if let Whole::Figure(name) = &whole {
        counted.push(name);
    }
    let unit = about(&figure).and_then(|about| about.unit.as_ref());
    for name in &counted {
        let about = about(name);
        if about
            .and_then(|about| about.kind)
            .is_some_and(|kind| kind != Kind::Level)
        {
            return Err(format!(
                "`{name}` counts the budget, so it has to be a level"
            ));
        }
        if about.is_some_and(|about| about.part_of.is_some()) {
            return Err(format!(
                "`{name}` counts the budget, so it cannot be a part of it"
            ));
        }
    }
    let mut same_unit = counted.split_off(1);
    same_unit.extend(
        figures
            .iter()
            .filter(|(_, a)| a.part_of.is_some())
            .map(|(name, _)| name),
    );
    for name in same_unit {
        let other = about(name).and_then(|about| about.unit.as_ref());
        if let (Some(unit), Some(other)) = (unit, other)
            && unit != other
        {
            return Err(format!("`{name}` is in {other}, but `{figure}` in {unit}"));
        }
    }
    for (name, part) in figures.iter() {
        if part.kind == Some(Kind::Amount) && part.part_of.is_some() {
            return Err(format!(
                "`{name}` is an amount, and a part of the budget is a level or a total"
            ));
        }
        let (mut whole, mut above) = (&part.part_of, 0);
        while let Some(of) = whole.as_ref().filter(|of| *of != BUDGET) {
            let next = about(of).and_then(|about| about.part_of.as_ref().map(|_| &about.part_of));
            whole = next.ok_or_else(|| {
                format!("`{name}` is a part of `{of}`, which is no part of the budget")
            })?;
            above += 1;
            if above > figures.len() {
                return Err(format!("`{name}` is a part of itself"));
            }
        }
    }
    let used_up_at = line.used_up_at.map(|limit| {
        let limit = one_line(limit).parse::<Limit>();
        limit.map_err(|e| format!("`used_up_at`: {e}"))
    });
    Ok(Some(Budget {
        figure,
        free,
        whole,
        used_up_at: used_up_at.transpose()?,
    }))
}

/// Names with something. One that occurs twice is an error; it would be lost in a map.
struct Pairs<T>(Vec<(String, T)>);

impl<T> Default for Pairs<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Pairs<T> {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct All<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for All<T> {
            type Value = Pairs<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<T>, A::Error> {
                let mut pairs: Vec<(String, T)> = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, T>()? {
                    let name = one_line(name);
                    if pairs.iter().any(|(other, _)| *other == name) {
                        return Err(A::Error::custom(format!("`{name}` occurs twice")));
                    }
                    pairs.push((name, value));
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

#[derive(Default)]
struct Head {
    name: Option<String>,
    axis: Option<String>,
    settings: BTreeMap<String, Value>,
    known_for: Option<f64>,
    figures: BTreeMap<String, Figure>,
    budget: Option<Budget>,
}

enum What {
    Value(usize, Option<f64>),
    Mark(String),
    Saves(bool),
    /// Why, and whether the budget was used up.
    End(String, Option<bool>),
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
            || line.figures.is_some()
            || line.budget.is_some();
        let of_entry = line.t.is_some()
            || line.values.is_some()
            || line.mark.is_some()
            || line.end.is_some()
            || line.used_up.is_some()
            || line.saves.is_some();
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
            let mut figures = line.figures.unwrap_or_default().0;
            if figures.iter().any(|(name, _)| name == "time") {
                return Err(error("`time` is the time itself and no name for a figure"));
            }
            let budget = budget(line.budget, &mut figures).map_err(|e| error(&e))?;
            let why = "another first line".to_owned();
            parts.push(Part {
                head: heads.len(),
                entries: Vec::new(),
                why: (!heads.is_empty()).then_some((number, why)),
            });
            heads.push(Head {
                name: line.name.map(one_line),
                axis: line.axis,
                settings: line.settings.unwrap_or_default().0.into_iter().collect(),
                known_for: line.known_for,
                figures: figures.into_iter().collect(),
                budget,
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
        if t.abs() > LARGEST {
            return Err(error("`t` is too large to be a time"));
        }
        if line.used_up.is_some() && line.end.is_none() {
            return Err(error("`used_up` belongs next to `end`"));
        }
        let something = line.values.is_some() || line.mark.is_some() || line.end.is_some();
        if !something && line.saves.is_none() {
            return Err(error("neither `values` nor `mark` nor `end`"));
        }
        if t < latest - LATE {
            let why = format!("the time goes back from {latest} to {t}");
            let head = part.head;
            parts.push(Part {
                head,
                entries: Vec::new(),
                why: Some((number, why)),
            });
            part = parts.last_mut().expect("one was added");
            latest = t;
        }
        latest = latest.max(t);
        let has_budget = heads[part.head].budget.is_some();
        let mut add = |what| {
            part.entries.push(Entry {
                line: number,
                t,
                what,
            });
        };
        for (name, value) in line.values.unwrap_or_default().0 {
            if name == "time" {
                return Err(error("`time` is the time itself and no name for a figure"));
            }
            if name == BUDGET && has_budget {
                return Err(error(THE_BUDGET));
            }
            if value.is_some_and(|value| value.abs() > LARGEST) {
                return Err(error(&format!(
                    "the value of `{name}` is too large to be a measured one; write `null` if it \
                     is not known"
                )));
            }
            add(What::Value(names.number(name), value));
        }
        if let Some(mark) = line.mark {
            add(What::Mark(one_line(mark)));
        }
        if let Some(saves) = line.saves {
            add(What::Saves(saves));
        }
        if let Some(end) = line.end {
            add(What::End(one_line(end), line.used_up));
        }
    }
    if heads.is_empty() {
        return Err("the file is empty".to_owned());
    }
    Ok((heads, parts, false))
}

/// Sorts a part, and divides it where a total falls or something comes after the end.
fn split(mut part: Part, heads: &[Head], names: &[String], all: &mut Vec<Part>) {
    part.entries.sort_by(|a, b| a.t.total_cmp(&b.t));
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
            What::End(..) if end.is_some() => Some("a second `end`".to_owned()),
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
                why: Some((entry.line, why)),
            };
            all.push(std::mem::replace(&mut now, next));
        }
        match entry.what {
            What::Value(figure, Some(value)) => last[figure] = value,
            What::End(..) => end = Some(entry.t),
            _ => {}
        }
        line = entry.line;
        now.entries.push(entry);
    }
    all.push(now);
}

/// How many lines came after one with a later time.
fn late(sorted: &[Entry]) -> usize {
    let (mut first, mut late) = (usize::MAX, 0);
    let mut last = 0;
    for entry in sorted.iter().rev() {
        late += usize::from(entry.line > first && entry.line != last);
        first = first.min(entry.line);
        last = entry.line;
    }
    late
}

fn run(part: Part, heads: &[Head], names: &[String]) -> Result<Run, String> {
    let head = &heads[part.head];
    let Some(start) = part.entries.first().map(|entry| entry.t) else {
        return Err("there are no samples".to_owned());
    };
    let late = late(&part.entries);
    let length = part.entries.last().map_or(0.0, |entry| entry.t - start);
    let mut all: Vec<Series> = Vec::new();
    all.resize_with(names.len(), Series::default);
    let (mut marks, mut saves, mut end, mut used_up) = (Vec::new(), Vec::new(), None, None);
    for entry in part.entries {
        let (t, line) = (entry.t - start, entry.line);
        match entry.what {
            What::Value(figure, value) => all[figure].samples.push(Sample { t, line, value }),
            What::Mark(name) => marks.push((t, line, name)),
            What::Saves(saving) => saves.push((t, line, saving)),
            What::End(why, up) => (end, used_up) = (Some(why), up),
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
    if late > 0 {
        notes.push(format!("lines that came late and were sorted: {late}"));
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
        budget: head.budget.clone(),
        used_up,
        saves,
        length,
        notes,
    })
}
