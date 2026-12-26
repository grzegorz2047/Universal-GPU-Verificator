//! Where a budget goes, when it is used up, and what a change would bring.

use crate::budget::{CELLS, FEWEST, Grid, Part, Seen, Wrong};
use crate::compare::TIME;
use crate::curve::Curve;
use crate::method::{LONGER, MOST_STEPS, Path, counted, part, path, values};
use crate::read::{Budget, Limit, Run, Whole};
use crate::text::{one_without_settings, place, short};
use serde::Serialize;

/// What the part without a name is called.
pub(crate) const NAMELESS: &str = "without a name";

/// How often the interval is meant to hold, in per cent.
pub(crate) const HOLDS: u32 = 80;

/// A program that fails writes no last value. If so many of its usual changes were missing, the
/// limit is not the right one.
const NEAR: f64 = 3.0;

/// So many parts are looked at first.
const LARGEST: usize = 3;

/// What the smallest part of all growth is that is worth a warning.
const SMALL: f64 = 0.01;

/// What to forecast.
#[derive(Clone, Debug, Default)]
pub struct ForecastOptions {
    /// The total that measures the progress, or `time`. Without it, the files have to name one.
    pub axis: Option<String>,
    /// When the budget counts as used up, in place of what the files say.
    pub used_up_at: Option<Limit>,
    /// What would be different.
    pub what_if: Vec<Change>,
    /// Whether to use earlier runs with other settings, too.
    pub mix_settings: bool,
}

/// A change to a part: `NAME -200` or `NAME growth -50%`.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    name: String,
    by: By,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Amount(f64),
    /// In per cent.
    Growth(f64),
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.by {
            By::Amount(amount) => write!(f, "{} {amount:+}", self.name),
            By::Growth(percent) => write!(f, "{} growth {percent:+}%", self.name),
        }
    }
}

impl std::str::FromStr for Change {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |text: &str| {
            let signed = text.starts_with(['+', '-']);
            let number = text.parse::<f64>().ok().filter(|v| signed && v.is_finite());
            number.ok_or(())
        };
        let change = || {
            let (name, by) = text.trim().rsplit_once(' ').ok_or(())?;
            let name = name.trim_end();
            let (name, by) = match by.strip_suffix('%') {
                Some(by) => (
                    name.strip_suffix(" growth").ok_or(())?,
                    By::Growth(number(by)?),
                ),
                None => (name, By::Amount(number(by)?)),
            };
            Ok::<_, ()>(Self {
                name: name.trim_end().to_owned(),
                by,
            })
        };
        change().map_err(|()| "write it like this: 'NAME -200' or 'NAME growth -50%'".to_owned())
    }
}

/// A forecast, and the curves that belong to it.
pub struct Forecast {
    /// Everything that the report says.
    pub report: ForecastReport,
    pub(crate) curves: Curves,
}

/// What the page draws.
pub(crate) struct Curves {
    /// How far the limit is exceeded: this run, and the earlier ones.
    pub over: Vec<Curve>,
    pub path: Option<Path>,
    /// Each part, in the order of the report.
    pub parts: Vec<Curve>,
}

/// Everything that a report says.
#[derive(Debug, Serialize)]
pub struct ForecastReport {
    /// What the run is called that this is about.
    pub name: String,
    /// Its file.
    pub file: String,
    /// What was noticed when the files were read.
    pub notes: Vec<String>,
    /// What has to be known before anything else is read.
    pub warnings: Vec<String>,
    /// What measures the progress.
    pub axis: String,
    /// The unit of the axis.
    pub axis_unit: Option<String>,
    /// The unit of the budget.
    pub unit: Option<String>,
    /// Where the known part of this run begins and ends.
    pub known: (f64, f64),
    /// How large the budget is at the beginning and at the end.
    pub whole: Option<(f64, f64)>,
    /// When it counts as used up.
    pub limit: String,
    /// The parts, those that grow most first. Parts of a part come after it.
    pub parts: Vec<PartReport>,
    /// All that is in use.
    pub together: PartReport,
    /// From where on the program saves.
    pub saving: Option<Saving>,
    /// When the budget is used up.
    pub end: End,
    /// How often the interval is meant to hold, in per cent.
    pub holds: u32,
    /// What a change would bring.
    pub what_if: Vec<WhatIfReport>,
    /// The runs that this rests on, this one first.
    pub runs: Vec<Basis>,
    /// Earlier runs that were not used, and why.
    pub not_used: Vec<(String, String)>,
}

/// A part of the budget.
#[derive(Clone, Debug, Serialize)]
pub struct PartReport {
    /// Nothing for what has no name.
    pub name: Option<String>,
    /// The part that this is a part of. Nothing for a part of the budget itself.
    pub part_of: Option<String>,
    /// The first value.
    pub beginning: Option<f64>,
    /// The last value.
    pub end: Option<f64>,
    /// The highest value.
    pub highest: Option<Highest>,
    /// How much was taken once.
    pub once: Option<f64>,
    /// How much it grows for each unit of the axis.
    pub rate: Option<f64>,
    /// What was taken or given back at once.
    pub steps: Vec<StepReport>,
}

/// The highest value of a figure.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Highest {
    /// The value.
    pub value: f64,
    /// Where.
    pub at: f64,
}

/// Something that was taken at once.
#[derive(Clone, Debug, Serialize)]
pub struct StepReport {
    /// Where.
    pub at: f64,
    /// How much. Less than 0 if it was given back.
    pub size: f64,
}

/// The program needs less than it would like to.
#[derive(Clone, Debug, Serialize)]
pub struct Saving {
    /// From where on.
    pub from: f64,
    /// Whether the file says so. Otherwise it only looks like that.
    pub marked: bool,
}

/// When the budget is used up.
#[derive(Clone, Debug, Default, Serialize)]
pub struct End {
    /// Whether this has already happened, and is no forecast.
    pub reached: bool,
    /// The most likely progress.
    pub likely: Option<f64>,
    /// Where the interval begins.
    pub from: Option<f64>,
    /// Where it ends. If only this is missing, no upper end can be named.
    pub to: Option<f64>,
    /// From here on, no run shows what comes, and this is only a line made longer.
    pub line_from: Option<f64>,
    /// How many seconds from the end of this run to `likely`, at its average speed.
    pub seconds: Option<f64>,
    /// Why it cannot be said.
    pub why: Option<String>,
}

/// What a change would bring.
#[derive(Clone, Debug, Serialize)]
pub struct WhatIfReport {
    /// The change.
    pub change: String,
    /// The part. Nothing for all changes together.
    pub part: Option<String>,
    /// The new end.
    pub end: End,
    /// What is odd about the change.
    pub note: Option<String>,
}

/// A run that the forecast rests on.
#[derive(Clone, Debug, Serialize)]
pub struct Basis {
    /// Its file.
    pub file: String,
    /// The part of the axis that it covers.
    pub covers: (f64, f64),
    /// Where its budget was used up.
    pub used_up: Option<f64>,
    /// Why it ended.
    pub end: Option<String>,
    /// From where on it saved until its end.
    pub saves_from: Option<f64>,
}

impl PartReport {
    /// What the part is called in a report.
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(NAMELESS)
    }
}

/// The parts of `of`, those that grow most first, each one followed by its own parts.
fn sorted<'a>(
    parts: &'a [(PartReport, &'a Curve)],
    of: Option<&str>,
    all: &mut Vec<&'a (PartReport, &'a Curve)>,
) {
    let mut own: Vec<_> = parts
        .iter()
        .filter(|(part, _)| part.part_of.as_deref() == of)
        .collect();
    let rate = |part: &PartReport| part.rate.unwrap_or(f64::NEG_INFINITY);
    own.sort_by(|(a, _), (b, _)| rate(b).total_cmp(&rate(a)));
    for part in own {
        all.push(part);
        if let Some(name) = &part.0.name {
            sorted(parts, Some(name), all);
        }
    }
}

/// Settings that differ, with both values.
fn differing(a: &Run, b: &Run) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> =
        a.settings.keys().chain(b.settings.keys()).collect();
    let value = |run: &Run, name: &String| {
        run.settings
            .get(name)
            .map_or("not given".to_owned(), ToString::to_string)
    };
    let names = names
        .into_iter()
        .filter(|name| a.settings.get(*name) != b.settings.get(*name));
    names
        .map(|name| format!("{name} is {} and here {}", value(b, name), value(a, name)))
        .collect()
}

/// Earlier runs that can be used, and what there is to say about the settings of all.
#[derive(Default)]
struct Earlier<'a> {
    runs: Vec<&'a Run>,
    not_used: Vec<(String, String)>,
    warnings: Vec<String>,
}

fn by_settings<'a>(own: &Run, others: &'a [Run], mix: bool) -> Earlier<'a> {
    let mut earlier = Earlier::default();
    for run in others {
        let differing = differing(own, run);
        let given = [own.settings.len(), run.settings.len()];
        if given.contains(&0) && given != [0, 0] {
            let text = one_without_settings([&own.file, &run.file], given);
            earlier.warnings.push(format!("{text}."));
        } else if !differing.is_empty() && !mix {
            earlier
                .not_used
                .push((run.file.clone(), differing.join(", ")));
            continue;
        } else if !differing.is_empty() {
            let text = format!("{} has other settings: {}.", run.file, differing.join(", "));
            earlier.warnings.push(text);
        }
        earlier.runs.push(run);
    }
    earlier
}

fn unit(run: &Run, figure: &str) -> Option<String> {
    run.figures.get(figure)?.about.unit.clone()
}

/// How large the budget is at the beginning and at the end.
fn whole(run: &Run, budget: &Budget) -> Option<(f64, f64)> {
    match &budget.whole {
        Whole::Number(whole) => Some((*whole, *whole)),
        Whole::Figure(name) => {
            let samples = run.figures.get(name)?.samples.iter();
            let mut known = samples.filter_map(|sample| sample.value);
            let first = known.next()?;
            Some((first, known.next_back().unwrap_or(first)))
        }
    }
}

/// Everything that an end is worked out from.
struct Asked<'a> {
    seen: Seen<'a>,
    path: Result<Path, String>,
    parts: Vec<PartReport>,
    /// Where the known part begins and ends.
    known: (f64, f64),
    /// How far any run got.
    seen_to: f64,
    /// The figure that the limit is on, if that is not what counts the budget.
    other_limit: Option<String>,
    saves: bool,
    by_time: bool,
}

impl Asked<'_> {
    /// How much progress the run made in each second.
    fn speed(&self) -> Option<f64> {
        let (progress, points) = (&self.seen.progress, &self.seen.progress.curve.points);
        let there = points.iter().find(|point| point.y == progress.last)?;
        let took = there.x - points.first()?.x;
        (took > 0.0).then_some((progress.last - progress.first) / took)
    }

    /// Where the limit is reached if `more` is in use.
    fn end(&self, more: &dyn Fn(f64) -> f64) -> End {
        let more = |at: f64| more(at) + self.seen.before_limit.unwrap_or(0.0);
        let mut points = self.seen.over.points.iter();
        let reached = points.find(|point| point.y + more(point.x) >= 0.0);
        if let Some(point) = reached {
            let at = Some(point.x);
            return End {
                reached: true,
                likely: at,
                from: at,
                to: at,
                ..End::default()
            };
        }
        let path = match &self.path {
            Ok(path) => path,
            Err(why) => return End::unknown(why.clone()),
        };
        let Some(from) = path.end(1.0, &more) else {
            return End::unknown(if path.over.last() > path.over.first() {
                format!("at this rate it is not used up within {LONGER} times what is known")
            } else {
                "what is in use does not grow".to_owned()
            });
        };
        let likely = path.end(0.0, &more);
        let seconds = likely.zip(self.speed()).filter(|_| !self.by_time);
        End {
            reached: false,
            likely,
            from: Some(from),
            to: path.end(-1.0, &more).filter(|_| !self.saves),
            line_from: Some(self.seen_to),
            seconds: seconds.map(|(likely, speed)| (likely - self.known.1) / speed),
            why: None,
        }
    }

    /// What these changes would bring together.
    fn what_if(&self, changes: &[Change]) -> Result<WhatIfReport, String> {
        let mut found = Vec::new();
        let (mut note, mut unknown) = (None, None);
        for change in changes {
            let part = self.parts.iter().find(|part| part.title() == change.name);
            let part = part.ok_or_else(|| {
                format!(
                    "`{}` is no part of the budget in {}",
                    change.name, self.seen.run.file
                )
            })?;
            match change.by {
                By::Amount(amount) if part.once.is_some_and(|once| once < -amount) => {
                    note = Some(format!(
                        "{} took only {} at once, so there is not so much to take away",
                        part.title(),
                        part.once.map(short).unwrap_or_default()
                    ));
                }
                By::Growth(_) if part.rate.is_none() => {
                    unknown = Some(format!("the growth of {} is not known", part.title()));
                }
                _ => {}
            }
            found.push((change.by, part.rate.unwrap_or(0.0)));
        }
        if let Some(name) = &self.other_limit {
            unknown = Some(format!(
                "the limit is on `{name}`, and nobody knows how it depends on the parts"
            ));
        }
        let more = |at: f64| {
            let each = found.iter().map(|(by, rate)| match by {
                By::Amount(amount) => *amount,
                By::Growth(percent) => rate * percent / 100.0 * (at - self.known.0),
            });
            each.sum()
        };
        let names: Vec<String> = changes.iter().map(ToString::to_string).collect();
        Ok(WhatIfReport {
            change: names.join(", and "),
            part: (changes.len() == 1).then(|| changes[0].name.clone()),
            end: unknown.map_or_else(|| self.end(&more), End::unknown),
            note,
        })
    }
}

impl End {
    fn unknown(why: String) -> Self {
        Self {
            why: Some(why),
            ..Self::default()
        }
    }
}

/// All that has to be known before the report is read. `at` writes a place on the axis.
fn warnings(
    runs: &[Seen<'_>],
    grid: &Grid,
    whole: Option<f64>,
    saving: Option<&Saving>,
    at: &dyn Fn(f64) -> String,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(saving) = saving {
        let (saves, why) = if saving.marked {
            ("saves", "")
        } else {
            (
                "seems to save",
                ": little is left, and it takes less than half of what is usual, while its parts \
                 still change",
            )
        };
        warnings.push(format!(
            "The program {saves} from {} on{why}. What happens there does not count as its \
             growth, and nobody knows how long it can do so: no upper end is named.",
            at(saving.from)
        ));
    }
    let wrong = whole.map(|whole| runs[0].wrong(whole, grid));
    warnings.extend(wrong.into_iter().flatten().map(|wrong| match wrong {
        Wrong::Larger { of, at: from, by } => format!(
            "The parts of {} are larger than it, first at {} and by up to {}. Something is \
             counted twice, or is no part of it.",
            of.as_deref().unwrap_or("what is in use"),
            at(from),
            short(by)
        ),
        Wrong::Twice(a, b) => format!(
            "{a} and {b} always have the same values. If they are the same, it is counted twice."
        ),
    }));
    for run in runs {
        let left = run.before_limit;
        if let Some(left) = left.filter(|left| *left > run.usual_change() * NEAR) {
            warnings.push(format!(
                "{} was used up {} before the limit. If that is usual, give the limit with \
                 --used-up-at.",
                run.run.file,
                short(left)
            ));
        }
    }
    warnings
}

/// Says when the budget of the first run is used up. The others are earlier runs of the same
/// program, and show what comes later.
///
/// # Errors
///
/// If the files do not fit together, or say nothing about a budget. That nothing can be said
/// about the end is not an error.
pub fn forecast(runs: &[Run], options: &ForecastOptions) -> Result<Forecast, String> {
    let (own, others) = runs.split_first().ok_or("there is no run")?;
    let file = &own.file;
    let budget = own.budget.as_ref().ok_or_else(|| {
        format!("{file}: the first line says nothing about a `budget`; docs/RUNS.md describes how")
    })?;
    let axis = options.axis.as_ref().or(own.axis.as_ref());
    let axis =
        axis.ok_or_else(|| format!("{file}: name what measures the progress with --axis"))?;
    let limit = options.used_up_at.as_ref().or(budget.used_up_at.as_ref());
    let earlier = by_settings(own, others, options.mix_settings);
    // This run is the first one.
    let mut seen = vec![Seen::new(own, budget, limit, axis)?];
    for run in earlier.runs {
        let its = run.budget.as_ref().unwrap_or(budget);
        for (name, other) in [(axis, axis), (&budget.figure, &its.figure)] {
            if unit(own, name) != unit(run, other) {
                return Err(format!(
                    "{}: `{other}` has another unit than in {file}",
                    run.file
                ));
            }
        }
        seen.push(Seen::new(run, its, limit, axis)?);
    }
    let points = &seen[0].over.points;
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return Err(format!(
            "{file}: nothing is known about the budget at any progress"
        ));
    };
    let known = (first.x, last.x);
    let grid = Grid {
        from: known.0,
        wide: (known.1 - known.0) / CELLS as f64,
        count: CELLS,
    };
    let enough = grid.wide > 0.0;
    let whole = whole(own, budget);
    // Otherwise what is over the limit is what is used, but for a constant.
    let other_limit = limit.map(|limit| &limit.figure);
    let other_limit = other_limit
        .filter(|figure| **figure != budget.figure)
        .cloned();

    // Where each run was saving.
    let saving = seen.iter().map(|run| -> Vec<(f64, f64)> {
        let mut saving = run.marked();
        let to = run.over.points.last().map_or(known.1, |last| last.x);
        let count = ((to - known.0) / grid.wide).floor().min(MOST_STEPS as f64) as usize;
        if let Some((_, whole)) = whole
            && other_limit.is_none()
            && enough
            && saving.is_empty()
        {
            let from = run.flat(whole, &Grid { count, ..grid });
            saving.extend(from.map(|from| (from, f64::INFINITY)));
        }
        saving
    });
    let saving: Vec<Vec<(f64, f64)>> = saving.collect();
    let until_the_end = |saving: &Vec<(f64, f64)>| {
        let last = saving.last().filter(|(_, to)| to.is_infinite());
        last.map(|(from, _)| *from)
    };
    let now = until_the_end(&saving[0]).map(|from| Saving {
        from,
        marked: !seen[0].marked().is_empty(),
    });

    // A part can be written less often than the run, and says something all the same.
    let tells_rates = enough && values(&seen[0].over) >= FEWEST;
    let of_part = |of: &Part| PartReport {
        name: of.name.clone(),
        part_of: of.of.clone(),
        ..part(&of.curve, &grid, &saving[0], tells_rates)
    };
    let parts = seen[0]
        .parts
        .iter()
        .map(|part| (of_part(part), &part.curve));
    let parts: Vec<(PartReport, &Curve)> = parts.collect();
    let mut order = Vec::new();
    sorted(&parts, None, &mut order);
    let curves = order.iter().map(|(_, curve)| (*curve).clone()).collect();
    let parts: Vec<PartReport> = order.iter().map(|(part, _)| part.clone()).collect();
    let first = || parts.iter().filter(|part| part.part_of.is_none());
    let mut together = part(&seen[0].used, &grid, &saving[0], tells_rates);
    // The parts add up to the whole.
    let rate: Option<f64> = first().map(|part| part.rate).sum();
    if let Some((rate, grown)) = rate.zip(together.rate) {
        let wide = grid.wide * counted(&grid, &saving[0]);
        together.once = together.once.map(|once| once + (grown - rate) * wide);
        together.rate = Some(rate);
    }
    let fixed = other_limit.is_none() && matches!(budget.whole, Whole::Number(_));
    let path = if enough {
        path(
            &seen[0],
            &seen[1..],
            &grid,
            &saving,
            together.rate.filter(|_| fixed),
        )
    } else {
        Err("the progress never changes in this run".to_owned())
    };

    let axis_unit = if axis == TIME {
        Some("s".to_owned())
    } else {
        unit(own, axis)
    };
    let small = together.rate.unwrap_or(0.0).abs() * SMALL;
    let largest = first().filter(|part| part.rate > Some(small)).take(LARGEST);
    let largest: Vec<Option<String>> = largest.map(|part| part.name.clone()).collect();
    let mut all_warnings = Vec::new();
    if parts.len() == 1 {
        all_warnings.push(format!(
            "The file names no parts, so all that is in use is {NAMELESS}."
        ));
    } else if largest.contains(&None) {
        all_warnings.push(format!(
            "What is {NAMELESS} is among the three parts that grow most."
        ));
    }
    all_warnings.extend(earlier.warnings);
    let at = |at: f64| place(at, known, axis_unit.as_deref());
    let whole_now = whole.map(|(_, whole)| whole).filter(|_| enough);
    all_warnings.extend(warnings(&seen, &grid, whole_now, now.as_ref(), &at));
    let basis = seen.iter().zip(&saving).map(|(run, saving)| Basis {
        file: run.run.file.clone(),
        covers: (run.progress.first, run.progress.last),
        used_up: run.used_up,
        end: run.run.end.clone(),
        saves_from: until_the_end(saving),
    });
    let basis: Vec<Basis> = basis.collect();
    let notes = seen.iter().flat_map(|run| {
        let notes = run.run.notes.iter();
        notes.map(|note| format!("{}: {note}", run.run.file))
    });
    let notes: Vec<String> = notes.collect();
    let over = seen.iter().map(|run| run.over.clone()).collect();

    let asked = Asked {
        seen_to: seen
            .iter()
            .map(|run| run.progress.last)
            .fold(known.1, f64::max),
        seen: seen.swap_remove(0),
        path,
        parts,
        known,
        other_limit,
        saves: now.is_some(),
        by_time: axis == TIME,
    };
    let mut end = asked.end(&|_| 0.0);
    if let Some(at) = asked.seen.used_up {
        // The file says so, and the limit was not always reached.
        end = End {
            reached: true,
            likely: Some(at),
            from: Some(at),
            to: Some(at),
            ..End::default()
        };
    }
    let mut what_if = Vec::new();
    for change in &options.what_if {
        what_if.push(asked.what_if(std::slice::from_ref(change))?);
    }
    if options.what_if.len() > 1 {
        what_if.push(asked.what_if(&options.what_if)?);
    }
    if options.what_if.is_empty() && asked.other_limit.is_none() && end.why.is_none() {
        for name in largest {
            let name = name.unwrap_or_else(|| NAMELESS.to_owned());
            for by in [By::Amount(-100.0), By::Growth(-10.0)] {
                let name = name.clone();
                what_if.push(asked.what_if(&[Change { name, by }])?);
            }
        }
    }
    Ok(Forecast {
        report: ForecastReport {
            name: own.name.clone(),
            file: file.clone(),
            notes,
            warnings: all_warnings,
            axis: axis.clone(),
            axis_unit,
            unit: unit(own, &budget.figure),
            known,
            whole,
            limit: limit.map_or_else(|| "nothing is free".to_owned(), ToString::to_string),
            parts: asked.parts,
            together,
            saving: now,
            end,
            holds: HOLDS,
            what_if,
            runs: basis,
            not_used: earlier.not_used,
        },
        curves: Curves {
            over,
            path: asked.path.ok(),
            parts: curves,
        },
    })
}
