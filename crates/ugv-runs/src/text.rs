//! The report as text.

use crate::compare::{
    Comparison, FigureReport, Gaps, Judged, Report, RunReport, Stretch, TIME, Used,
};
use crate::curve::STEPS;
use crate::read::{Better, Kind};
use crate::scatter::Basis;
use std::fmt::Write as _;

/// What no comparison of this kind can tell.
const LIMITS: [&str; 5] = [
    "it says where two runs differ, not why",
    "it knows only what the program wrote down, and not what happened between two samples",
    "nothing is said about what comes after the end of the shorter run",
    "an equal picture or equal work is not checked, only equal progress on the axis",
    "of the differences that go away again, it names only the longest one, and none that is \
     shorter than 15 of 100 parts of what was compared",
];

/// So many places with fewer runs are listed for each figure.
const PLACES: usize = 4;

/// So many decimals that a value of this size has about four digits.
pub(crate) fn decimals(size: f64) -> usize {
    let mut size = size.abs();
    let mut decimals = 0;
    while size > 0.0 && size < 1000.0 && decimals < 20 {
        size *= 10.0;
        decimals += 1;
    }
    decimals
}

/// A number without a sign in front of 0, and without zeros at the end if it has decimals.
pub(crate) fn number(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let zero = text.bytes().all(|b| matches!(b, b'-' | b'0' | b'.'));
    if zero {
        text.trim_start_matches('-').to_owned()
    } else {
        text
    }
}

/// `1 value`, `2 values`.
pub(crate) fn count(number: usize, what: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {what}{s}")
}

/// One of two runs gives settings and the other none.
pub(crate) fn one_without_settings(names: [&str; 2], given: [usize; 2]) -> String {
    let (without, with) = if given[0] == 0 { (0, 1) } else { (1, 0) };
    format!(
        "{} gives no settings, {} gives {}",
        names[without], names[with], given[with]
    )
}

/// A number on its own in a sentence.
pub(crate) fn short(value: f64) -> String {
    without_zeros(number(value, decimals(value)))
}

fn without_zeros(text: String) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// A point on an axis that is shown from `from` to `to`.
pub(crate) fn place(at: f64, (from, to): (f64, f64), unit: Option<&str>) -> String {
    let size = decimals(to.abs().max(from.abs())).min(3);
    // A step between two points has to be visible.
    let step = decimals((to - from) / 10.0).saturating_sub(2);
    with_unit(without_zeros(number(at, size.max(step))), unit)
}

pub(crate) fn with_unit(text: String, unit: Option<&str>) -> String {
    match unit {
        Some(unit) => format!("{text} {unit}"),
        None => text,
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or("-".to_owned(), |value| {
        let text = number(value, 1);
        if value > 0.0 && text != "0.0" {
            format!("+{text}%")
        } else {
            format!("{text}%")
        }
    })
}

impl FigureReport {
    /// What it is, for a heading.
    pub(crate) fn title(&self) -> String {
        let mut title = self.name.clone();
        if let Some(unit) = &self.unit {
            let _ = write!(title, ", {unit}");
        }
        title.push_str(match self.kind {
            Some(Kind::Amount) => ", sum since the beginning of the compared part",
            _ => "",
        });
        title.push_str(match self.better {
            Some(Better::More) => ", more is better",
            Some(Better::Less) => ", less is better",
            None => "",
        });
        title
    }

    /// The decimals for all values of the figure.
    pub(crate) fn decimals(&self) -> usize {
        let values = self.rows.iter().flat_map(|row| row.values);
        let most = values
            .flatten()
            .fold(0.0, |most, v| f64::max(most, v.abs()));
        decimals(most)
    }

    /// Where the two part, in words.
    pub(crate) fn verdict(&self, report: &Report) -> String {
        if self.name == TIME {
            let end = self.rows.last().map(|row| row.values);
            let end = end.and_then(|[a, b]| Some((a?, b? - a?)));
            let took = end.map_or(String::new(), |(a, more)| {
                let side = if more < 0.0 { "less" } else { "more" };
                let part = (a > 0.0).then_some(more / a * 100.0);
                let more = short(more.abs());
                format!(
                    "Up to the end, B took {more} s {side} than A ({}). ",
                    percent(part)
                )
            });
            return format!(
                "not judged. {took}A few long pauses can make any two runs differ by that"
            );
        }
        let Some(judged) = &self.judged else {
            return "not enough was measured to tell a difference from the scatter".to_owned();
        };
        let within = match self.basis {
            Basis::BetweenRuns => "",
            Basis::WithinOneRun => " within one run",
        };
        let mut parts = Vec::new();
        if let Some(parting) = &self.parting {
            let from = if parting.from <= report.compared.0 {
                "from the beginning".to_owned()
            } else {
                format!("from {} on", report.at(parting.from))
            };
            parts.push(from + &self.difference(parting, report, "is", within));
        } else {
            let noticeable = self.noticeable.map(short).unwrap_or_default();
            let end = if judged.to_the_end {
                "the end".to_owned()
            } else {
                report.at(judged.to)
            };
            parts.push(format!(
                "no difference that can be told from the scatter{within} lasts until {end}; one \
                 of more than {noticeable} would show"
            ));
        }
        if let Some(passing) = &self.passing {
            let (from, to) = (report.at(passing.from), report.at(passing.to));
            let difference = self.difference(passing, report, "was", within);
            parts.push(format!(
                "from {from} to {to}{difference}. Later the two were together again"
            ));
        }
        let mut text = parts.join(". Also ");
        if !judged.to_the_end || judged.share < 0.95 {
            let _ = write!(
                text,
                ". Only {} of the compared part could be judged, from {} to {}. For the rest, a \
                 side or the scatter is not known",
                percent(Some(judged.share * 100.0)).trim_start_matches('+'),
                report.at(judged.from),
                report.at(judged.to)
            );
        }
        text.push_str(&judged.used(report));
        text
    }

    /// How much two runs differ in a stretch.
    fn difference(&self, stretch: &Stretch, report: &Report, is: &str, within: &str) -> String {
        let mut text = String::new();
        if let Some(since) = stretch.gap_since {
            let since = report.at(since);
            let _ = write!(text, ", or earlier: nothing is known since {since}");
        }
        let difference = stretch.difference;
        let side = if difference > 0.0 { "higher" } else { "lower" };
        let _ = write!(
            text,
            ": B {is} {side} by {} on average ({})",
            short(difference.abs()),
            percent(stretch.percent)
        );
        if let Some(better) = self.better {
            let good = (difference > 0.0) == (better == Better::More);
            text.push_str(if good {
                ", which is better"
            } else {
                ", which is worse"
            });
        }
        // As exact as the difference, and no more.
        let scatter = number(stretch.scatter, decimals(difference));
        let _ = write!(text, ". The scatter{within} explains up to {scatter}");
        text
    }
}

impl Judged {
    /// Where fewer runs were used than there are, if that is more than a few steps.
    fn used(&self, report: &Report) -> String {
        let all = report.further.each_ref().map(|runs| runs.len() + 1);
        let fewer = |used: &&Used| used.runs != all;
        let wide = self
            .used
            .iter()
            .filter(fewer)
            .map(|used| used.to - used.from);
        let (from, to) = report.compared;
        if wide.sum::<f64>() <= (to - from) * 0.05 {
            return String::new();
        }
        let parts = self.used.iter().filter(fewer).map(|used| {
            let [a, b] = used.runs;
            let (from, to) = (report.at(used.from), report.at(used.to));
            format!("{a} of A and {b} of B from {from} to {to}")
        });
        let mut parts: Vec<String> = parts.collect();
        if parts.len() > PLACES {
            let more = parts.len() - PLACES;
            parts.truncate(PLACES);
            parts.push(format!("and in {} more", count(more, "place")));
        }
        format!(". Fewer runs were used there: {}", parts.join(", "))
    }
}

impl Gaps {
    fn text(&self, report: &Report) -> Option<String> {
        let mut parts = Vec::new();
        if self.count > 0 {
            let (from, to) = self.longest.unwrap_or_default();
            parts.push(format!(
                "{}, {} of the compared part, the longest from {} to {}",
                count(self.count, "gap"),
                percent(Some(self.share * 100.0)).trim_start_matches('+'),
                short(from),
                report.at(to)
            ));
        }
        if self.sum_ends {
            parts.push("an amount is missing, so the sum is not known after that".to_owned());
        }
        if self.nowhere > 0 {
            parts.push(format!(
                "{} at a time of unknown progress",
                count(self.nowhere, "value")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

impl RunReport {
    pub(crate) fn end(&self) -> &str {
        self.end
            .as_deref()
            .unwrap_or("not written, the log may be cut off")
    }
}

impl Report {
    /// A point on the axis.
    pub(crate) fn at(&self, at: f64) -> String {
        place(at, self.compared, self.axis_unit.as_deref())
    }

    /// If one run gives no settings, all those of the other one would only be listed as missing.
    pub(crate) fn show_settings(&self) -> bool {
        !self.settings.is_empty() && !self.settings_given.contains(&0)
    }

    pub(crate) fn by_time(&self) -> bool {
        self.axis == TIME
    }

    /// What has to be known before anything else is read.
    pub(crate) fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.by_time() {
            warnings.push(
                "The two are compared at equal time. A slower run has done less by then, and so \
                 it looks as if it needed less."
                    .to_owned(),
            );
        }
        if self.show_settings() && self.settings.len() > 1 {
            warnings.push(format!(
                "{} settings differ. The causes of a difference cannot be told apart.",
                self.settings.len()
            ));
        }
        if self.settings_given.contains(&0) {
            let who = if self.settings_given == [0, 0] {
                "Neither run gives settings".to_owned()
            } else {
                one_without_settings(["A", "B"], self.settings_given)
            };
            warnings.push(format!("{who}. This report cannot say what was changed."));
        }
        let within =
            |figure: &&FigureReport| figure.basis == Basis::WithinOneRun && figure.name != TIME;
        if self.further.iter().all(Vec::is_empty) {
            warnings.push(
                "One run on each side proves little: two runs of the same program differ, too. \
                 Give more runs with --same."
                    .to_owned(),
            );
        } else {
            let names = self.figures.iter().filter(within).map(|f| &*f.name);
            let names: Vec<&str> = names.collect();
            if !names.is_empty() {
                warnings.push(format!(
                    "The further runs do not tell how much this differs between runs: {}.",
                    names.join(", ")
                ));
            }
        }
        let notes = self.further_notes.iter();
        warnings.extend(notes.map(|note| format!("{note}.")));
        let [a, b] = self.runs.each_ref().map(|run| run.progress.0);
        if (a - b).abs() > (self.compared.1 - self.compared.0) / STEPS as f64 {
            warnings.push(format!(
                "The logs begin at different points, {} and {}. Totals and sums miss what was \
                 before that.",
                self.at(a),
                self.at(b)
            ));
        }
        warnings
    }

    /// What is known about the files, apart from the warnings.
    pub(crate) fn facts(&self) -> Vec<String> {
        let mut facts = Vec::new();
        for (letter, run) in ["A", "B"].iter().zip(&self.runs) {
            facts.extend(run.notes.iter().map(|note| format!("{letter}: {note}")));
        }
        for (runs, of) in self.further.iter().zip(["A", "B"]) {
            if !runs.is_empty() {
                facts.push(format!(
                    "Further runs of the same kind as {of}: {}",
                    runs.join(", ")
                ));
            }
        }
        for (letter, names) in ["A", "B"].iter().zip(&self.only_in) {
            if !names.is_empty() {
                facts.push(format!("Only in {letter}: {}", names.join(", ")));
            }
        }
        for (name, why) in &self.not_compared {
            facts.push(format!("Not compared: {name}, because {why}"));
        }
        let [a, b] = &self.without_kind;
        let sides = if a == b {
            vec![("", a)]
        } else {
            vec![(" in A", a), (" in B", b)]
        };
        for (side, names) in sides.iter().filter(|(_, names)| !names.is_empty()) {
            facts.push(format!(
                "No kind is given{side}, treated as a level: {}",
                names.join(", ")
            ));
        }
        facts
    }

    /// What was not measured.
    pub(crate) fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for figure in &self.figures {
            for (letter, gaps) in ["A", "B"].iter().zip(&figure.gaps) {
                if let Some(text) = gaps.text(self) {
                    missing.push(format!("{} in {letter}: {text}", figure.name));
                }
            }
        }
        for (letter, names) in ["B", "A"].iter().zip(&self.only_in) {
            missing.extend(
                names
                    .iter()
                    .map(|name| format!("{name} in {letter}: nothing")),
            );
        }
        missing
    }

    /// How the figures were checked.
    pub(crate) fn checked(&self) -> String {
        let mut text = format!("{} checked. ", count(self.checked, "figure"));
        let [a, b] = self.further.each_ref().map(|runs| runs.len() + 1);
        let _ = match self.by_chance {
            Some(differences) => write!(
                text,
                "Each one is judged by the averages of the runs of its side, {a} of A and {b} of \
                 B where all are known. Chance alone would give about {} differences.",
                short(differences)
            ),
            None => write!(
                text,
                "This only shows where to look: the scatter between runs is not known, and \
                 without any change, nearly every report of this kind names a difference."
            ),
        };
        text
    }

    /// The last and the extreme values of a run, with their head.
    pub(crate) fn end_table(&self, side: usize) -> Vec<Vec<String>> {
        let head = ["", "last", "at", "lowest", "at", "highest", "at"];
        let mut rows = vec![head.map(str::to_owned).to_vec()];
        for end in &self.ends[side] {
            let extremes = [
                Some(end.last),
                end.range.map(|r| r[0]),
                end.range.map(|r| r[1]),
            ];
            let most = extremes.iter().flatten().map(|e| e.value.abs());
            let decimals = decimals(most.fold(0.0, f64::max));
            let mut cells = vec![end.name.clone()];
            for extreme in extremes.into_iter().flatten() {
                cells.push(number(extreme.value, decimals));
                cells.push(self.place(extreme.progress, extreme.after));
            }
            rows.push(cells);
        }
        rows
    }

    /// The progress at some moment, as far as it is known.
    fn place(&self, progress: Option<f64>, after: Option<f64>) -> String {
        match (progress, after) {
            (Some(at), _) => self.at(at),
            (None, Some(last)) => format!("after {}", self.at(last)),
            (None, None) => "unknown".to_owned(),
        }
    }

    /// How far apart two values can be.
    pub(crate) fn known_for(&self) -> String {
        let all = self.figures.iter().flat_map(|figure| &figure.gaps);
        let all = all.map(|gaps| gaps.known_for);
        let (low, high) = all.fold((f64::INFINITY, 0.0), |(low, high), v| {
            (f64::min(low, v), f64::max(high, v))
        });
        let time = if low == high {
            format!("{} s", short(high))
        } else {
            format!(
                "{} s to {} s, depending on the figure",
                short(low),
                short(high)
            )
        };
        format!("Between two values that are farther apart in time than {time}, nothing is known.")
    }

    /// The end of every report.
    pub(crate) fn limits() -> [&'static str; 5] {
        LIMITS
    }
}

/// Lines with columns of the same width, all but the first one to the right.
pub(crate) fn table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width = |i: usize| {
        let cells = rows.iter().filter_map(|row| row.get(i));
        cells.map(|cell| cell.chars().count()).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..columns).map(width).collect();
    let mut text = String::new();
    for row in rows {
        let mut line = String::from("  ");
        for (i, (cell, width)) in row.iter().zip(&widths).enumerate() {
            let _ = if i == 0 {
                write!(line, "  {cell:<width$}")
            } else {
                write!(line, "   {cell:>width$}")
            };
        }
        let _ = writeln!(text, "{}", line.trim_end());
    }
    text
}

impl FigureReport {
    /// The table at equal progress, with its head.
    pub(crate) fn table(&self, report: &Report) -> Vec<Vec<String>> {
        let decimals = self.decimals();
        let value = |v: Option<f64>| v.map_or("-".to_owned(), |v| number(v, decimals));
        // The lowest and highest values of something that only grows are its ends.
        let ranges = !matches!(self.kind, Some(Kind::Total | Kind::Amount));
        let mut head = vec![report.axis.clone()];
        head.extend(["A", "B", "B - A", "%"].map(str::to_owned));
        if ranges {
            head.extend(["A lowest", "A highest", "B lowest", "B highest"].map(str::to_owned));
        }
        let mut rows = vec![head];
        for row in &self.rows {
            let [a, b] = row.values;
            let difference = a.zip(b).map(|(a, b)| b - a);
            let part = |a: f64| difference.map(|d| d / a.abs() * 100.0);
            let part = a.filter(|a| *a != 0.0).and_then(part);
            let mut cells = vec![report.at(row.at), value(a), value(b), value(difference)];
            cells.push(percent(part));
            if ranges {
                for range in row.ranges {
                    cells.push(value(range.map(|(low, _)| low)));
                    cells.push(value(range.map(|(_, high)| high)));
                }
            }
            rows.push(cells);
        }
        rows
    }
}

impl Report {
    /// The marks and pauses, with their head.
    pub(crate) fn mark_table(&self) -> Vec<Vec<String>> {
        let head = ["", "A at", "after", "B at", "after"];
        let mut rows = vec![head.map(str::to_owned).to_vec()];
        for mark in &self.marks {
            let mut cells = vec![mark.name.clone()];
            for (side, t) in mark.seconds.iter().enumerate() {
                cells.push(match t {
                    Some(_) => self.place(mark.progress[side], mark.after[side]),
                    None => "not reached".to_owned(),
                });
                cells.push(t.map_or("-".to_owned(), |t| format!("{t:.1} s")));
            }
            rows.push(cells);
        }
        rows
    }

    pub(crate) fn pauses(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (letter, run) in ["A", "B"].iter().zip(&self.runs) {
            if self.by_time() {
                continue;
            }
            if run.pauses.is_empty() {
                lines.push(format!(
                    "{letter}: the progress never stood still for more than {} s",
                    short(run.usual)
                ));
            }
            if let Some((seconds, from, to)) = run.silence {
                lines.push(format!(
                    "{letter}: the progress is not known for up to {seconds:.1} s, between {} \
                     and {}",
                    self.at(from),
                    self.at(to)
                ));
            }
            // The values after that are at the end of the compared part, or beyond it.
            let ended = run.progress.1 <= self.compared.1;
            if let Some(seconds) = run.went_on.filter(|_| ended) {
                lines.push(format!(
                    "{letter}: went on for {seconds:.1} s after its progress had ended at {}. \
                     What happened then is only in the lowest and highest values and in part 5. \
                     --axis time compares it",
                    self.at(run.progress.1)
                ));
            }
            if run.pauses.is_empty() {
                continue;
            }
            let longest = run
                .pauses
                .iter()
                .map(|pause| format!("{:.1} s at {}", pause.seconds, self.at(pause.at)));
            let longest: Vec<String> = longest.collect();
            lines.push(format!(
                "{letter}: the progress stood still for {:.1} s in all, the longest: {}",
                run.paused_seconds,
                longest.join(", ")
            ));
        }
        if self.runs.iter().any(|run| !run.pauses.is_empty()) {
            let first = "Where it stood still, the first value counts: what the run had when it \
                         got there. The lowest and highest values include all.";
            lines.push(first.to_owned());
        }
        lines
    }

    pub(crate) fn run_table(&self) -> Vec<Vec<String>> {
        let head = ["", "from", "to", "after", "end"];
        let mut rows = vec![head.map(str::to_owned).to_vec()];
        for (letter, run) in ["A", "B"].iter().zip(&self.runs) {
            rows.push(vec![
                (*letter).to_owned(),
                self.at(run.progress.0),
                self.at(run.progress.1),
                format!("{:.1} s", run.seconds),
                run.end().to_owned(),
            ]);
        }
        rows
    }

    pub(crate) fn setting_table(&self) -> Vec<Vec<String>> {
        let head = ["", "A", "B"];
        let mut rows = vec![head.map(str::to_owned).to_vec()];
        for setting in &self.settings {
            let value = |v: &Option<serde_json::Value>| {
                v.as_ref()
                    .map_or("not given".to_owned(), ToString::to_string)
            };
            let [a, b] = setting.values.each_ref().map(value);
            rows.push(vec![setting.name.clone(), a, b]);
        }
        rows
    }

    /// The part of the axis that is compared.
    pub(crate) fn part(&self) -> String {
        let (from, to) = self.compared;
        let (from, to) = (self.at(from), self.at(to));
        format!("Compared from {from} to {to}. Nothing beyond the end of the shorter run is read.")
    }

    pub(crate) fn axis_title(&self) -> String {
        match &self.axis_unit {
            Some(unit) => format!("{}, {unit}", self.axis),
            None => self.axis.clone(),
        }
    }
}

impl Comparison {
    /// The report as text.
    pub fn text(&self) -> String {
        let r = &self.report;
        let mut text = String::new();
        let mut line = |line: &str| {
            text.push_str(line);
            text.push('\n');
        };
        for (letter, run) in ["A", "B"].iter().zip(&r.runs) {
            line(&format!("{letter} = {} ({})", run.name, run.file));
        }
        let equal = if r.by_time() { "time" } else { "progress" };
        line(&format!(
            "Everything is compared at equal {equal}: {}\n",
            r.axis_title()
        ));
        line("1. CAN THE TWO BE COMPARED?");
        for warning in r.warnings() {
            line(&format!("  WARNING: {warning}"));
        }
        if r.show_settings() {
            line("  Settings that differ:");
            line(table(&r.setting_table()).trim_end_matches('\n'));
        } else if r.settings.is_empty() && r.settings_given[0] > 0 {
            line("  No setting that is given differs.");
        }
        for fact in r.facts() {
            line(&format!("  {fact}"));
        }
        line("  How far they got:");
        line(table(&r.run_table()).trim_end_matches('\n'));
        line(&format!("  {}", r.part()));

        line("\n2. AT EQUAL PROGRESS");
        for figure in &r.figures {
            line(&format!("  {}", figure.title()));
            line(&table(&figure.table(r)));
        }
        line("3. WHERE THEY PART");
        line(&format!("  {}", r.checked()));
        for figure in &r.figures {
            line(&format!("  {}: {}", figure.name, figure.verdict(r)));
        }
        line("\n4. MARKS AND PAUSES");
        if r.marks.is_empty() {
            line("  There are no marks.");
        } else {
            line(table(&r.mark_table()).trim_end_matches('\n'));
        }
        for pause in r.pauses() {
            line(&format!("  {pause}"));
        }
        line("\n5. HOW EACH RUN ENDED");
        line("  Each run by itself, over its whole length. This is not compared.");
        for (side, letter) in ["A", "B"].iter().enumerate() {
            line(&format!("  {letter}: {}", r.runs[side].end()));
            line(table(&r.end_table(side)).trim_end_matches('\n'));
        }
        line("\n6. WHAT WAS NOT MEASURED");
        let missing = r.missing();
        if missing.is_empty() {
            line("  There are no gaps in the compared part.");
        }
        for missing in missing {
            line(&format!("  {missing}"));
        }
        line(&format!("  {}", r.known_for()));
        line("\nLIMITS");
        for limit in LIMITS {
            line(&format!("  - {limit}"));
        }
        text
    }
}
