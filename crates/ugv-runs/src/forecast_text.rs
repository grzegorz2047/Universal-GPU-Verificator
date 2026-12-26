//! The forecast as text, and the words and tables that the page shares with it.

use crate::compare::TIME;
use crate::forecast::{End, Forecast, ForecastReport, PartReport, WhatIfReport};
use crate::text::{count, decimals, number, place, short, table, with_unit};

/// What no forecast of this kind can tell.
const LIMITS: [&str; 4] = [
    "it knows only what the program wrote down: how much is in use, not what for, nor whether it \
     is needed",
    "it says when the budget is used up if the program goes on as before, or as in the earlier \
     runs; a program that then loads something else is not foreseen",
    "a part that shrinks while another one grows by as much is seen as both, not as one that moved",
    "the interval was measured on programs from a generator, not on yours",
];

/// The three sentences on a change.
const PROMISE: &str = "This is arithmetic and not a promise: a program that has more may also \
                       load more.";

type Table = Vec<Vec<String>>;

fn row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(ToString::to_string).collect()
}

/// `+150`, `-150`.
fn signed(value: f64) -> String {
    let text = short(value);
    if value > 0.0 {
        format!("+{text}")
    } else {
        text
    }
}

impl ForecastReport {
    pub(crate) fn by_time(&self) -> bool {
        self.axis == TIME
    }

    pub(crate) fn axis_title(&self) -> String {
        match &self.axis_unit {
            Some(unit) => format!("{}, {unit}", self.axis),
            None => self.axis.clone(),
        }
    }

    pub(crate) fn at(&self, at: f64) -> String {
        place(at, self.known, self.axis_unit.as_deref())
    }

    fn amount(&self, value: f64) -> String {
        with_unit(short(value), self.unit.as_deref())
    }

    pub(crate) fn title(&self) -> String {
        format!(
            "{} ({}), up to {}",
            self.name,
            self.file,
            self.at(self.known.1)
        )
    }

    /// How large the budget is, and how much of it is in use.
    pub(crate) fn budget(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some((first, last)) = self.whole {
            lines.push(if first == last {
                format!("The budget is {}.", self.amount(first))
            } else {
                format!(
                    "The budget is {} at first, and {} at the end.",
                    self.amount(first),
                    self.amount(last)
                )
            });
        }
        lines.push(format!(
            "It counts as used up when this is reached: {}.",
            self.limit
        ));
        lines
    }

    pub(crate) fn part_table(&self) -> Table {
        let mut head = row(&[
            "",
            "beginning",
            "end",
            "highest",
            "at",
            "taken once",
            "grows by",
        ]);
        let left = self
            .end
            .likely
            .filter(|_| !self.end.reached)
            .map(|end| end - self.known.1);
        if left.is_some() {
            head.push("until the end".to_owned());
        }
        let all = || self.parts.iter().chain([&self.together]);
        let sizes =
            all().flat_map(|part| [part.beginning, part.end, part.highest.map(|h| h.value)]);
        let size = decimals(sizes.flatten().fold(0.0, |most, v| f64::max(most, v.abs())));
        let rates = all().filter_map(|part| part.rate);
        let rate = decimals(rates.fold(0.0, |most, v| f64::max(most, v.abs())));
        let value = |v: Option<f64>, decimals| v.map_or("-".to_owned(), |v| number(v, decimals));
        let mut rows = vec![head];
        for (i, part) in all().enumerate() {
            let name = if i == self.parts.len() {
                "in use, together".to_owned()
            } else {
                format!("{}{}", "  ".repeat(self.depth(part)), part.title())
            };
            let highest = part.highest;
            let mut cells = vec![
                name,
                value(part.beginning, size),
                value(part.end, size),
                value(highest.map(|highest| highest.value), size),
                highest.map_or("-".to_owned(), |highest| self.at(highest.at)),
                value(part.once, size),
                value(part.rate, rate),
            ];
            if let Some(left) = left {
                let more = part.rate.map(|rate| rate * left);
                cells.push(more.map_or("-".to_owned(), |more| {
                    let text = number(more, size);
                    if more > 0.0 { format!("+{text}") } else { text }
                }));
            }
            rows.push(cells);
        }
        rows
    }

    /// How many parts this one is inside of.
    fn depth(&self, part: &PartReport) -> usize {
        let mut depth = 0;
        let mut of = &part.part_of;
        while let Some(name) = of {
            depth += 1;
            let whole = self
                .parts
                .iter()
                .find(|part| part.name.as_ref() == Some(name));
            of = whole.map_or(&None, |whole| &whole.part_of);
        }
        depth
    }

    pub(crate) fn below_parts(&self) -> Vec<String> {
        let unit = self.unit.as_deref().unwrap_or("units");
        let of_axis = match &self.axis_unit {
            Some(of) if self.by_time() => of.clone(),
            Some(of) => format!("{of} of {}", self.axis),
            None => self.axis.clone(),
        };
        let mut lines = vec![format!("\"grows by\" is in {unit} for each {of_axis}.")];
        for part in self.parts.iter().filter(|part| !part.steps.is_empty()) {
            let steps: Vec<String> = part
                .steps
                .iter()
                .map(|step| format!("{} at {}", signed(step.size), self.at(step.at)))
                .collect();
            lines.push(format!(
                "At once, and not counted as growth: {}, {}.",
                part.title(),
                steps.join(", ")
            ));
        }
        for part in self.parts.iter().filter(|part| part.in_a_piece) {
            if let Some((from, to)) = part.known {
                lines.push(format!(
                    "Known only from {} to {}: {}.",
                    self.at(from),
                    self.at(to),
                    part.title()
                ));
            }
        }
        let unknown: Vec<&str> = self
            .parts
            .iter()
            .filter(|part| part.rate.is_none())
            .map(PartReport::title)
            .collect();
        if !unknown.is_empty() {
            lines.push(format!(
                "How much this grows cannot be said, as too little of it is known: {}.",
                unknown.join(", ")
            ));
        }
        lines
    }

    /// `11680 MiB to 12385 MiB`
    fn interval(&self, end: &End) -> String {
        match (end.from, end.to) {
            _ if end.reached => String::new(),
            (Some(from), Some(to)) => format!("{} to {}", self.at(from), self.at(to)),
            (Some(from), None) => format!("{} or later", self.at(from)),
            _ => "-".to_owned(),
        }
    }

    /// When the budget is used up, in sentences.
    pub(crate) fn when(&self) -> Vec<String> {
        let end = &self.end;
        if let Some(at) = end.likely.filter(|_| end.reached) {
            return vec![format!(
                "It was used up at {}. This is what happened, not a forecast.",
                self.at(at)
            )];
        }
        if let Some(why) = &end.why {
            return vec![format!("That cannot be said from this run: {why}.")];
        }
        let likely = match end.likely {
            Some(likely) => format!("most likely near {}", self.at(likely)),
            None => "and most likely much later".to_owned(),
        };
        let mut lines = vec![match (end.from, end.to) {
            (Some(from), Some(to)) => {
                format!("Between {} and {}, {likely}.", self.at(from), self.at(to))
            }
            (Some(from), None) => format!(
                "Not before {}, {likely}. No upper end can be named.",
                self.at(from)
            ),
            _ => String::new(),
        }];
        lines.push(format!(
            "The interval is meant to hold in {} of 100 cases.",
            self.holds
        ));
        if let Some(from) = end.line_from {
            lines.push(if end.to.or(end.likely).is_some_and(|to| to <= from) {
                format!("Earlier runs show what comes up to {}.", self.at(from))
            } else {
                format!(
                    "From {} on, this is only a line made longer: no run that is used here got \
                     further, and the program may do something quite different there.",
                    self.at(from)
                )
            });
        }
        if let Some(seconds) = end.seconds {
            let time = if seconds < 120.0 {
                format!("{} s", number(seconds, 0))
            } else if seconds < 7200.0 {
                format!("{} minutes", number(seconds / 60.0, 0))
            } else {
                format!("{} hours", number(seconds / 3600.0, 1))
            };
            lines.push(format!(
                "Side note: at the average speed so far, it is most likely in {time}."
            ));
        }
        lines
    }

    pub(crate) fn what_if_table(&self) -> Table {
        let mut rows = vec![row(&["", "used up at", "later by", "between"])];
        let mut add = |name: String, end: &End| {
            let later = match (end.likely, self.end.likely) {
                (Some(new), Some(old)) => {
                    let sign = if new > old { "+" } else { "" };
                    format!("{sign}{}", self.at(new - old))
                }
                _ => "-".to_owned(),
            };
            let at = match end.likely {
                Some(likely) => self.at(likely),
                None if end.why.is_some() && end.from.is_none() => "cannot be said".to_owned(),
                None => "much later".to_owned(),
            };
            rows.push(vec![name, at, later, self.interval(end)]);
        };
        add("as it is".to_owned(), &self.end);
        for what_if in &self.what_if {
            add(what_if.change.clone(), &what_if.end);
        }
        rows
    }

    pub(crate) fn below_what_if(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for WhatIfReport {
            change, end, note, ..
        } in &self.what_if
        {
            for text in end.why.iter().chain(note) {
                lines.push(format!("{change}: {text}."));
            }
        }
        if self.what_if.is_empty() {
            lines.push(match &self.end.why {
                Some(why) => format!("That cannot be said: {why}."),
                None => {
                    "That cannot be said: the limit is not on what is in use, or no part grows."
                        .to_owned()
                }
            });
        } else {
            lines.push(PROMISE.to_owned());
        }
        lines
    }

    /// The runs, and what is only extended.
    pub(crate) fn rests_on(&self) -> Vec<String> {
        let mut lines = vec![format!("{}:", count(self.runs.len(), "run"))];
        for (i, run) in self.runs.iter().enumerate() {
            let (from, to) = run.covers;
            let end = match (&run.end, run.used_up) {
                (_, Some(at)) if run.other_budget.is_some() => {
                    format!("with the budget of this run, used up at {}", self.at(at))
                }
                (_, None) if run.other_budget.is_some() => {
                    "with the budget of this run, not known to be used up".to_owned()
                }
                (_, Some(at)) => format!("used up at {}", self.at(at)),
                (Some(end), None) => format!(
                    "not used up, so the budget lasts at least that long there; it ended: {end}"
                ),
                (None, None) if i == 0 => "not used up yet".to_owned(),
                (None, None) => "not used up, and why it ended is not written".to_owned(),
            };
            let saves = run.saves_from.map_or(String::new(), |from| {
                format!(". It saved from {} on", self.at(from))
            });
            lines.push(format!(
                "{}: from {} to {}, {end}{saves}",
                run.file,
                self.at(from),
                self.at(to)
            ));
        }
        for (file, why) in &self.not_used {
            lines.push(format!(
                "{file} is not used, as its settings differ: {why}. --mix-settings uses it"
            ));
        }
        lines.extend(self.notes.iter().cloned());
        lines
    }

    pub(crate) fn limits() -> [&'static str; 4] {
        LIMITS
    }
}

impl Forecast {
    /// The report as text.
    pub fn text(&self) -> String {
        let r = &self.report;
        let mut text = String::new();
        let mut line = |line: &str| {
            text.push_str(line);
            text.push('\n');
        };
        line(&r.title());
        let by = if r.by_time() { "time" } else { "progress" };
        line(&format!("Everything goes by {by}: {}", r.axis_title()));
        for warning in &r.warnings {
            line(&format!("WARNING: {warning}"));
        }
        line("\n1. WHERE IT WENT");
        for budget in r.budget() {
            line(&format!("  {budget}"));
        }
        line(table(&r.part_table()).trim_end_matches('\n'));
        for below in r.below_parts() {
            line(&format!("  {below}"));
        }
        line("\n2. WHEN IT IS USED UP");
        for when in r.when() {
            line(&format!("  {when}"));
        }
        line("\n3. WHAT A CHANGE WOULD BRING");
        if !r.what_if.is_empty() {
            line(table(&r.what_if_table()).trim_end_matches('\n'));
        }
        for below in r.below_what_if() {
            line(&format!("  {below}"));
        }
        line("\n4. WHAT THIS RESTS ON");
        for (i, rests) in r.rests_on().iter().enumerate() {
            line(&format!("{}{rests}", if i == 0 { "  " } else { "    " }));
        }
        line("\nLIMITS");
        for limit in LIMITS {
            line(&format!("  - {limit}"));
        }
        text
    }
}
