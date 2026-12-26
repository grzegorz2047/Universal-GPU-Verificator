//! Where a budget goes, when it is used up, and what a change would bring.

use crate::budget::{self, CELLS, FEWEST, Grid, Part, Seen, Wrong, inside, whole};
use crate::compare::TIME;
use crate::curve::{Curve, Point};
use crate::method::{LONGER, Path, counted, known_from_to, part, path, values};
use crate::read::{Limit, Run, Whole};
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

/// If a part is known only in a piece of the run that is smaller than this share of it, nobody knows
/// how it grows in the rest. If it is known in less than this share of the steps of the whole, it
/// says nothing about the rate of the whole.
const ALMOST: f64 = 0.9;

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
    /// From where on the program saves until the end of the file.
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
    /// From where to where it is known.
    pub known: Option<(f64, f64)>,
    /// Whether that is only a piece of what is known of all that is in use.
    pub in_a_piece: bool,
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

/// The file says that the program needs less than it would like to.
#[derive(Clone, Debug, Serialize)]
pub struct Saving {
    /// From where on.
    pub from: f64,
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
    /// Where its budget was used up. With another budget, this is where it would have been.
    pub used_up: Option<f64>,
    /// How large its budget was, if that was not the one of this run.
    pub other_budget: Option<f64>,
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

/// Everything that an end is worked out from.
struct Asked<'a> {
    seen: Seen<'a>,
    path: Result<Path, String>,
    parts: Vec<PartReport>,
    /// Where the known part begins and ends.
    known: (f64, f64),
    /// How far earlier runs show what comes.
    seen_to: f64,
    /// The figure that the limit is on, if that is not what counts the budget.
    other_limit: Option<String>,
    /// Where this run was saving.
    saving: Vec<(f64, f64)>,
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

    /// How much of the way up to here is growth, and was not taken while the program saved.
    fn grew_for(&self, at: f64) -> f64 {
        let (first, last) = self.known;
        let saved = self.saving.iter().map(|(from, to)| {
            let (from, to) = (from.max(first), to.min(last).min(at));
            (to - from).max(0.0)
        });
        at - first - saved.sum::<f64>()
    }

    /// Where the limit is reached if `more` is in use.
    fn end(&self, more: &dyn Fn(f64) -> f64) -> End {
        let got_to = self.seen.progress.last;
        // With what is in use now, or less, the run got as far as it did.
        let got_to = if more(got_to) <= 0.0 {
            got_to
        } else {
            self.known.1
        };
        let before = self.seen.before_limit.unwrap_or(0.0);
        // What the run survived is not its end.
        let survived_to = self.seen.used_up.unwrap_or(f64::INFINITY);
        let points = || self.seen.over.points.iter();
        let survived = |point: &&Point| point.y + before >= 0.0 && point.x < survived_to;
        let last = points().rfind(|point| !point.y.is_nan());
        if self.seen.used_up.is_none() && last.is_some_and(|last| survived(&last)) {
            return End::unknown(
                "the limit is reached at the end of the run, but the file says that the budget \
                 was not used up"
                    .to_owned(),
            );
        }
        let more = |at: f64| more(at) + before;
        let reached = points().find(|p| p.y + more(p.x) >= 0.0 && !survived(p));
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
        let saves = self.saving.last().is_some_and(|(_, to)| to.is_infinite());
        let to = path.end(-1.0, &more).filter(|_| !saves);
        if to.is_some_and(|to| to < got_to) {
            return End::unknown(
                "this run got further than to where the budget would be used up, but how much is \
                 in use is not known for its last part"
                    .to_owned(),
            );
        }
        let likely = likely.map(|likely| likely.max(got_to));
        let seconds = likely.zip(self.speed()).filter(|_| !self.by_time);
        End {
            reached: false,
            likely,
            from: Some(from.max(got_to)),
            to,
            line_from: Some(self.seen_to),
            seconds: seconds.map(|(likely, speed)| (likely - got_to) / speed),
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
        for (i, a) in changes.iter().enumerate() {
            for b in &changes[i + 1..] {
                for (part, whole) in [(a, b), (b, a)] {
                    if inside(self.seen.run, &part.name, &whole.name) {
                        unknown = Some(format!(
                            "{} is a part of {}, so nobody knows how much both take away together",
                            part.name, whole.name
                        ));
                    }
                }
            }
        }
        let more = |at: f64| {
            let each = found.iter().map(|(by, rate)| match by {
                By::Amount(amount) => *amount,
                By::Growth(percent) => rate * percent / 100.0 * self.grew_for(at),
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
    whole: Option<(f64, f64)>,
    other_limit: bool,
    saving: Option<&Saving>,
    slower: Option<f64>,
    at: &dyn Fn(f64) -> String,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(saving) = saving {
        warnings.push(format!(
            "The program saves from {} on. What happens there does not count as its growth, and \
             nobody knows how long it can do so: no upper end is named.",
            at(saving.from)
        ));
    }
    if let Some(from) = slower {
        warnings.push(format!(
            "It grows more slowly since {}. If it saves there, mark it with `saves`.",
            at(from)
        ));
    }
    let whole_now = whole.filter(|_| grid.wide > 0.0).map(|(_, whole)| whole);
    let wrong = whole_now.map(|whole| runs[0].wrong(whole, grid));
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
        if let Some((own, (_, asked))) = run.other_budget.zip(whole) {
            warnings.push(format!(
                "{} had a budget of {}, and this run has {}. {}",
                run.run.file,
                short(own),
                short(asked),
                if other_limit {
                    "Where it was used up does not count."
                } else if run.smaller && run.used_up.is_none() {
                    "It lasted at least that long."
                } else {
                    "What counts is where it reached the limit of this run, or was used up."
                }
            ));
        }
        if let Some(reached) = run.not_the_limit {
            warnings.push(format!(
                "{} reached the limit at {}, but says that the budget was not used up. If that is \
                 usual, give another limit with --used-up-at.",
                run.run.file,
                at(reached)
            ));
        }
        let left = run.before_limit;
        let left = left.filter(|left| !run.reached() && *left > run.usual_change() * NEAR);
        if let Some(left) = left {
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
    let mut seen = vec![Seen::new(own, budget, limit, axis, None)?];
    let whole = whole(own, budget);
    let its_end = seen[0].over.points.last();
    let its_end = its_end.map_or(seen[0].progress.last, |point| point.x);
    let asked = whole.map(|(_, last)| budget::Asked {
        whole: last,
        at: its_end,
        near: (its_end - seen[0].progress.first) / CELLS as f64,
    });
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
        seen.push(Seen::new(run, its, limit, axis, asked)?);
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
    // Otherwise what is over the limit is what is used, but for a constant.
    let other_limit = limit.map(|limit| &limit.figure);
    let other_limit = other_limit
        .filter(|figure| **figure != budget.figure)
        .cloned();

    let saving: Vec<Vec<(f64, f64)>> = seen.iter().map(Seen::marked).collect();
    let until_the_end = |saving: &Vec<(f64, f64)>| {
        let last = saving.last().filter(|(_, to)| to.is_infinite());
        last.map(|(from, _)| *from)
    };
    let now = until_the_end(&saving[0]).map(|from| Saving { from });
    // Only a hint. It changes no number.
    let slower = whole.filter(|_| enough && other_limit.is_none() && own.saves.is_empty());
    let slower = slower.and_then(|(_, whole)| seen[0].slower(whole, &grid));

    // A part can be written less often than the run, and says something all the same.
    let tells_rates = enough && values(&seen[0].over) >= FEWEST;
    let of_part = |of: &Part| {
        let covers = |curve: &Curve| known_from_to(curve).map_or(0.0, |(from, to)| to - from);
        let in_a_piece = covers(&of.curve) < ALMOST * covers(&seen[0].used);
        PartReport {
            name: of.name.clone(),
            part_of: of.of.clone(),
            in_a_piece,
            ..part(&of.curve, &grid, &saving[0], tells_rates)
        }
    };
    let parts = seen[0]
        .parts
        .iter()
        .map(|part| (of_part(part), &part.curve));
    let parts: Vec<(PartReport, &Curve)> = parts.collect();
    let mut order = Vec::new();
    sorted(&parts, None, &mut order);
    let curves = order.iter().map(|(_, curve)| (*curve).clone()).collect();
    let mut parts: Vec<PartReport> = order.iter().map(|(part, _)| part.clone()).collect();
    // What grows most is told also if that is known only in a piece of the run, but not how much it
    // grows in all of it.
    let rates: Vec<Option<f64>> = parts.iter().map(|part| part.rate).collect();
    for part in parts.iter_mut().filter(|part| part.in_a_piece) {
        (part.rate, part.once) = (None, None);
    }
    let first = || parts.iter().filter(|part| part.part_of.is_none());
    let mut together = part(&seen[0].used, &grid, &saving[0], tells_rates);
    // The parts add up to the whole, if they are known where it is.
    let steps = |curve: &Curve| grid.steps(curve).iter().flatten().count() as f64;
    let enough_of = ALMOST * steps(&seen[0].used);
    let complete = seen[0].top().all(|part| steps(&part.curve) >= enough_of);
    let rate = first()
        .map(|part| part.rate.filter(|_| complete))
        .sum::<Option<f64>>();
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
        let progress = &seen[0].progress;
        Err(if progress.first == progress.last {
            "the progress never changes in this run"
        } else {
            "how much of the budget is left is known at only one place"
        }
        .to_owned())
    };

    let axis_unit = if axis == TIME {
        Some("s".to_owned())
    } else {
        unit(own, axis)
    };
    let small = together.rate.unwrap_or(0.0).abs() * SMALL;
    let grow = |rates: &[Option<f64>]| {
        let parts = parts.iter().zip(rates);
        let grow = parts.filter(|(part, rate)| part.part_of.is_none() && **rate > Some(small));
        let largest = grow.take(LARGEST).map(|(part, _)| part.name.clone());
        largest.collect::<Vec<Option<String>>>()
    };
    let nameless_is_large = grow(&rates).contains(&None);
    let nameless = parts.iter().find(|part| part.name.is_none());
    let nameless_in_a_piece = nameless.is_some_and(|part| part.in_a_piece);
    let largest = grow(&parts.iter().map(|part| part.rate).collect::<Vec<_>>());
    let mut all_warnings = Vec::new();
    if parts.len() == 1 {
        all_warnings.push(format!(
            "The file names no parts, so all that is in use is {NAMELESS}."
        ));
    } else if nameless_is_large {
        all_warnings.push(format!(
            "What is {NAMELESS} is among the three parts that grow most{}.",
            if nameless_in_a_piece {
                ", as far as it is known"
            } else {
                ""
            }
        ));
    }
    all_warnings.extend(earlier.warnings);
    let at = |at: f64| place(at, known, axis_unit.as_deref());
    let others = other_limit.is_some();
    all_warnings.extend(warnings(
        &seen,
        &grid,
        whole,
        others,
        now.as_ref(),
        slower,
        &at,
    ));
    let path_of = path.as_ref().ok();
    let shown = path_of.is_some_and(|path| path.shown);
    if let Some(shared) = path_of.map(|path| path.shared)
        && shared < FEWEST
        && seen.len() > 1
    {
        let files = seen[1..].iter().map(|run| run.run.file.as_str());
        all_warnings.push(format!(
            "These are not used to say when it is used up: {}. Together, they show only {shared} of the \
             {CELLS} equal steps that are known here, and it takes {FEWEST}.",
            files.collect::<Vec<&str>>().join(", ")
        ));
    }
    let basis = seen.iter().zip(&saving).map(|(run, saving)| Basis {
        file: run.run.file.clone(),
        covers: (run.progress.first, run.progress.last),
        used_up: run.used_up,
        other_budget: run.other_budget,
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
            .fold(known.1, |a, b| if shown { a.max(b) } else { a }),
        saving: saving[0].clone(),
        seen: seen.swap_remove(0),
        path,
        parts,
        known,
        other_limit,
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
