//! The report as text.

use crate::compare::{Comparison, FigureReport, Gaps, Parting, Report, RunReport};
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
    "a difference that does not last until the end of the compared part is not reported as one; \
     look at the table and the curves for those",
];

/// So many decimals that a value of this size has about four digits.
pub(crate) fn decimals(size: f64) -> usize {
    let mut size = size.abs();
    let mut decimals = 0;
    while size > 0.0 && size < 1000.0 && decimals < 9 {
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

/// A number on its own in a sentence.
fn short(value: f64) -> String {
    let text = number(value, decimals(value));
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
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
            Some(Kind::Amount) => ", sum so far",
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
        if !self.judged {
            return "not enough was measured in both runs to tell".to_owned();
        }
        let within = match self.basis {
            Basis::BetweenRuns => "",
            Basis::WithinOneRun => " within one run",
        };
        let Some(parting) = &self.parting else {
            let noticeable = self.noticeable.map(short).unwrap_or_default();
            return format!(
                "no difference that can be told from the scatter{within}; one of more than \
                 {noticeable} that lasts would show"
            );
        };
        let Parting {
            from, difference, ..
        } = *parting;
        let mut text = if from <= report.compared.0 {
            "from the beginning".to_owned()
        } else {
            format!("from {} on", report.at(from))
        };
        if let Some(since) = parting.gap_since {
            let _ = write!(
                text,
                ", or earlier: nothing is known since {}",
                report.at(since)
            );
        }
        let side = if difference > 0.0 { "higher" } else { "lower" };
        let _ = write!(
            text,
            ": B is {side} by {} on average ({})",
            short(difference.abs()),
            percent(parting.percent)
        );
        if let Some(better) = self.better {
            let more = difference > 0.0;
            let good = more == (better == Better::More);
            text.push_str(if good {
                ", which is better"
            } else {
                ", which is worse"
            });
        }
        // As exact as the difference, and no more.
        let scatter = number(parting.scatter, decimals(difference));
        let _ = write!(
            text,
            ". A difference of more than {scatter} is more than the scatter{within}"
        );
        text
    }
}

impl Gaps {
    fn text(&self, report: &Report) -> Option<String> {
        let mut parts = Vec::new();
        if self.count > 0 {
            let (from, to) = self.longest.unwrap_or_default();
            let gaps = if self.count == 1 { "gap" } else { "gaps" };
            parts.push(format!(
                "{} {gaps}, {} of the compared part, the longest from {} to {}",
                self.count,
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
                "{} values at a time of unknown progress",
                self.nowhere
            ));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

impl RunReport {
    pub(crate) fn end(&self) -> &str {
        self.end.as_deref().unwrap_or("none, the log was cut off")
    }
}

impl Report {
    /// A point on the axis.
    pub(crate) fn at(&self, at: f64) -> String {
        let decimals = decimals(self.compared.1.abs().max(self.compared.0.abs()));
        let text = number(at, decimals.min(3));
        let text = match text.split_once('.') {
            Some((whole, part)) if part.bytes().all(|b| b == b'0') => whole,
            _ => &text,
        };
        match &self.axis_unit {
            Some(unit) => format!("{text} {unit}"),
            None => text.to_owned(),
        }
    }

    pub(crate) fn by_time(&self) -> bool {
        self.axis == "time"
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
        if self.settings.len() > 1 {
            warnings.push(format!(
                "{} settings differ. The causes of a difference cannot be told apart.",
                self.settings.len()
            ));
        }
        if self.settings_missing {
            warnings.push(
                "A run has no settings, so this report cannot say what was changed.".to_owned(),
            );
        }
        let within = |figure: &&FigureReport| figure.basis == Basis::WithinOneRun;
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
        let of = ["as A", "as B", "as both"];
        for (runs, of) in self.further.iter().zip(of) {
            if !runs.is_empty() {
                facts.push(format!(
                    "Further runs of the same kind {of}: {}",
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
        let without = self.figures.iter().filter(|f| f.kind.is_none());
        let without: Vec<&str> = without.map(|f| &*f.name).collect();
        if !without.is_empty() {
            facts.push(format!(
                "No kind is given, treated as a level: {}",
                without.join(", ")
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

    /// What section 3 is about if there are further runs.
    pub(crate) fn judged_by(&self) -> Option<String> {
        let [a, b, both] = self.further.each_ref().map(Vec::len);
        if a + b > 0 {
            let (a, b) = (a + 1, b + 1);
            return Some(format!(
                "By the averages of the runs of each side, {a} and {b}:"
            ));
        }
        (both > 0).then(|| "By A and B alone:".to_owned())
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
fn table(rows: &[Vec<String>]) -> String {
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
                cells.push(match (mark.progress[side], mark.after[side], t) {
                    (Some(at), ..) => self.at(at),
                    (None, Some(last), Some(_)) => format!("after {}", self.at(last)),
                    (None, None, Some(_)) => "unknown".to_owned(),
                    (None, _, None) => "not reached".to_owned(),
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
                lines.push(format!("{letter}: the progress never stood still for long"));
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
        if !r.settings.is_empty() {
            line("  Settings that differ:");
            line(table(&r.setting_table()).trim_end_matches('\n'));
        } else if !r.settings_missing {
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
        if let Some(judged) = r.judged_by() {
            line(&format!("  {judged}"));
        }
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
        line("\n5. WHAT WAS NOT MEASURED");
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
