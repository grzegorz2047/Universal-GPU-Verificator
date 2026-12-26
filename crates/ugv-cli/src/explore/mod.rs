//! `ugv explore`

mod file;
mod search;
mod shrink;
mod table;
#[cfg(test)]
mod tests;
mod trial;

use crate::report::{LIMITS, Report, gaps_warning, notes, write_json};
use crate::{RuleSettings, Target};
use file::Head;
use search::{Budget, Counts, Scope, Searched, search};
use serde::Serialize;
use shrink::{Case, shrink};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Once;
use trial::{Code, Decision, Finding, Log, Named, Orders, Tried, What, decisions};
use ugv_core::explore::{Plan, RunConfig, frames};
use ugv_core::live::SystemClock;
use ugv_core::{Clock, Nanos, Profile};
use ugv_judge::{Rule, Verdict};
use ugv_trace::Recording;

/// How often a finding is run again.
const REPEATS: u32 = 10;

/// Without a limit, so long.
const SECONDS: u64 = 60;

/// Without a limit, so many orders are tried if a saved one shows nothing. It is not a time, so
/// that the report is always the same.
const AFTER_A_FIX: u64 = 20_000;

/// What this command cannot find, in addition to the limits of all reports.
const BLIND: [&str; 4] = [
    "memory that two threads touch without a lock between two places for a switch: use \
     ThreadSanitizer for that",
    "effects of weak memory orders",
    "threads that the code starts itself: if one of them calls the backend, the clock, a named \
     point or the sink for reports, the run ends with a message; otherwise nobody notices it",
    "orders that were not tried",
];

/// How it ended, and the exit status for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Nothing = 0,
    Found = 1,
    /// A saved order did not show its finding again, and no other order that was tried did.
    NotAgain = 3,
}

pub(crate) struct Request<'a> {
    pub target: &'a dyn Target,
    pub what: Asked,
    pub points: bool,
    pub runs: Option<u64>,
    pub seconds: Option<u64>,
    /// None if nothing was said about them.
    pub rules: Option<RuleSettings>,
    pub save: Option<PathBuf>,
    pub json: Option<PathBuf>,
}

pub(crate) enum Asked {
    /// Look for an order that breaks a rule.
    Search {
        recording: Box<Recording>,
        config: String,
        bug: Option<String>,
        faults: Profile,
        fault_seed: u64,
        order_seed: u64,
    },
    /// Run a saved order again. A configuration or `bug` replaces what the file says.
    Repeat {
        file: PathBuf,
        config: Option<String>,
        bug: Option<String>,
    },
}

#[derive(Serialize)]
struct Outcome {
    target: String,
    config: String,
    bug: Option<String>,
    faults: String,
    fault_seed: u64,
    /// The code says that it announces all its locks.
    announces_all_locks: bool,
    notes: Vec<String>,
    /// In a sentence or two.
    verdict: String,
    /// Only if a saved order was run again.
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat: Option<RepeatReport>,
    /// Only if something was found.
    finding: Option<FindingReport>,
    /// Rules that were never checked.
    skipped: Vec<SkippedRule>,
    tried: Tries,
    limits: Vec<&'static str>,
}

/// What became of a saved order.
#[derive(Clone, Serialize)]
struct RepeatReport {
    /// All of its steps were still possible. None if it was not run, because the workload breaks
    /// a rule in its recorded order, too.
    fits: Option<bool>,
    /// The first step that was not.
    misfit: Option<String>,
    shown: Shown,
}

/// What a saved order led to.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Shown {
    /// It shows the same rule and the same kind of violation.
    Again,
    /// Another order of the same workload does.
    InAnotherOrder,
    /// It, or another order, shows something else.
    SomethingElse,
    Nothing,
}

#[derive(Serialize)]
struct FindingReport {
    /// The name of a rule, `deadlock` or `panic`.
    what: String,
    kind: String,
    message: String,
    /// None if it does not depend on the order.
    switches: Option<u32>,
    moved_fences: Option<u32>,
    held_into_the_next_frame: Option<u32>,
    /// All orders of the small workload with less than that were tried.
    fewest: bool,
    inputs: usize,
    /// The order was run again so many times, and this often the same happened.
    repeats: u32,
    repeated: u32,
    /// Reports that no lock kept in order.
    unordered_reports: Vec<&'static str>,
    steps: Vec<StepReport>,
    #[serde(skip)]
    table: String,
}

#[derive(Serialize)]
struct StepReport {
    thread: String,
    what: String,
}

#[derive(Serialize)]
struct SkippedRule {
    rule: &'static str,
    why: &'static str,
}

#[derive(Default, Serialize)]
struct Tries {
    /// All that were tried until the first finding.
    orders: u64,
    levels: Vec<LevelReport>,
    random: u64,
    random_seed: Option<u64>,
    /// Frames of the workload, and in which of them there were decisions.
    frames: usize,
    windows: Option<Vec<usize>>,
    /// Except in random orders, everything unusual in an order is in one of these frames.
    one_frame: bool,
    /// How often a call could not begin, because the code says that it would only wait for a lock.
    beginnings_left_out: u64,
    /// Orders in which two calls were open at once.
    overlapped: u64,
    /// So many orders differ in what the code did.
    distinct: usize,
    /// In how many orders two such inputs overlapped, for each pair of them.
    pairs: Vec<PairReport>,
    /// The same of the orders in which rules 1 and 2 had something to check, because memory was
    /// used again.
    memory_reused: Reused,
}

#[derive(Default, Serialize)]
struct Reused {
    orders: u64,
    overlapped: u64,
    distinct: usize,
    pairs: Vec<PairReport>,
}

#[derive(Serialize)]
struct LevelReport {
    switches: u32,
    moved_fences: u32,
    held_into_the_next_frame: u32,
    orders: u64,
    all: bool,
}

#[derive(Serialize)]
struct PairReport {
    pair: [&'static str; 2],
    times: u64,
}

#[derive(Serialize)]
struct Timing {
    seconds: f64,
    orders_per_minute: u64,
}

fn count(n: u64, one: &str, many: &str) -> String {
    match n {
        0 => format!("no {one}"),
        1 => format!("1 {one}"),
        n => format!("{} {many}", thousands(n)),
    }
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// "with 1 switch and no moved fence".
fn with(switches: u32, fences: u32, held: u32) -> String {
    let mut text = format!(
        "with {} and {}",
        count(switches.into(), "switch", "switches"),
        count(fences.into(), "moved fence", "moved fences")
    );
    if held > 0 {
        text += ", with a call held up until the end of the next frame";
    }
    text
}

impl Tries {
    fn new(searched: &Searched, scope: &Scope, plan: &Plan) -> Self {
        let Counts {
            orders,
            overlapped,
            pairs,
            digests,
        } = &searched.counts;
        let reused = &searched.reused;
        let level = |l: &search::Level| LevelReport {
            switches: l.cost.switches,
            moved_fences: l.cost.fences,
            held_into_the_next_frame: l.cost.held,
            orders: l.orders,
            all: l.complete,
        };
        let pair = |((a, b), times): (&(&'static str, &'static str), &u64)| PairReport {
            pair: [a, b],
            times: *times,
        };
        Self {
            orders: *orders,
            levels: searched.levels.iter().map(level).collect(),
            random: searched.random,
            random_seed: scope.random.filter(|_| searched.random > 0),
            frames: plan.frames(),
            windows: searched.windows.clone(),
            one_frame: !scope.anywhere,
            beginnings_left_out: searched.left_out,
            overlapped: *overlapped,
            distinct: digests.len(),
            pairs: pairs.iter().map(pair).collect(),
            memory_reused: Reused {
                orders: reused.orders,
                overlapped: reused.overlapped,
                distinct: reused.digests.len(),
                pairs: reused.pairs.iter().map(pair).collect(),
            },
        }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        // All levels of one sum together, as long as they are complete.
        for l in &self.levels {
            let with = with(l.switches, l.moved_fences, l.held_into_the_next_frame);
            let _ = match (l.all, l.orders) {
                (true, 1) => writeln!(text, "  the only order {with}"),
                (true, n) => writeln!(text, "  all {} orders {with}", thousands(n)),
                (false, 0) => writeln!(text, "  none of the orders {with}: too many"),
                (false, 1) => writeln!(text, "  1 of the orders {with}"),
                (false, n) => writeln!(text, "  {} of the orders {with}", thousands(n)),
            };
        }
        if self.random > 0 {
            let _ = writeln!(
                text,
                "  {} random orders of many, over the whole workload, with the seed {}",
                thousands(self.random),
                self.random_seed.unwrap_or(0)
            );
        }
        if self.one_frame && self.frames > 1 && !self.levels.is_empty() {
            let which = match &self.windows {
                None => format!("each of the {} frames", self.frames),
                Some(some) => {
                    let some: Vec<String> = some.iter().map(|f| (f + 1).to_string()).collect();
                    format!("frame {} of {}", some.join(", "), self.frames)
                }
            };
            let _ = writeln!(
                text,
                "  Except in random orders, everything unusual in an order is in one frame. \
                 Tried: {which}."
            );
        }
        if self.beginnings_left_out > 0 {
            let _ = writeln!(
                text,
                "  At {} places in these orders, a call was not allowed to begin: the code says that \
                 each call begins with a lock, and somebody had it.",
                thousands(self.beginnings_left_out)
            );
        }
        if self.orders > 1 {
            let _ = writeln!(
                text,
                "  Two calls were open at once in {} of these {} orders, and {} of them differ in \
                 what the code did.",
                thousands(self.overlapped),
                thousands(self.orders),
                thousands(self.distinct as u64)
            );
            let _ = writeln!(
                text,
                "  Memory was used again, so that rules 1 and 2 had something to check, in {} of \
                 them.",
                thousands(self.memory_reused.orders)
            );
        }
        text
    }
}

/// The code under test can panic in one of many orders. That is a finding and shown in the
/// report, so it should not be printed each time.
fn keep_quiet() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            if thread.name().is_none_or(|n| !n.starts_with("ugv explore")) {
                usual(info);
            }
        }));
    });
}

/// What is needed for a report.
struct Context<'a> {
    request: &'a Request<'a>,
    code: &'a Code<'a>,
    head: Head,
    notes: Vec<String>,
    started: Nanos,
    clock: SystemClock,
}

pub(crate) fn run(request: &Request<'_>) -> Result<Ended, String> {
    keep_quiet();
    let clock = SystemClock::new();
    let started = clock.now();
    match &request.what {
        Asked::Search {
            recording,
            config,
            bug,
            faults,
            fault_seed,
            order_seed,
        } => {
            let inputs = frames(&recording.inputs);
            let last = inputs.records().last().map_or(0, |r| r.at_ns);
            let head = Head::new(
                config,
                bug.as_deref(),
                *faults,
                *fault_seed,
                last,
                inputs.queues(),
                request.points,
                request.rules.clone().unwrap_or_default(),
            );
            let code = code(request, &head)?;
            let mut notes = notes(recording);
            if recording.inputs.dropped() > 0 || recording.missing > 0 {
                notes.push(gaps_warning(recording.inputs.dropped(), recording.missing));
            }
            let context = Context {
                request,
                code: &code,
                head,
                notes,
                started,
                clock,
            };
            context.search(&inputs, *order_seed)
        }
        Asked::Repeat { file, config, bug } => {
            let saved = file::read(file)?;
            let mut head = saved.head;
            if let Some(config) = config {
                head.config.clone_from(config);
            }
            if let Some(bug) = bug {
                head.bug = (bug != "none").then(|| bug.clone());
            }
            if let Some(rules) = &request.rules {
                head.rules.clone_from(rules);
            }
            let code = code(request, &head)?;
            let context = Context {
                request,
                code: &code,
                head,
                notes: Vec::new(),
                started,
                clock,
            };
            context.repeat(&saved.workload.inputs, &saved.decisions)
        }
    }
}

fn code<'a>(request: &'a Request<'a>, head: &Head) -> Result<Code<'a>, String> {
    let run = RunConfig {
        faults: head.fault_plan()?,
        points: head.points,
        ..RunConfig::default()
    };
    Code::new(
        request.target,
        &head.config,
        head.bug.as_deref(),
        &head.rules,
        run,
    )
}

impl Context<'_> {
    fn search(&self, inputs: &ugv_trace::InputTrace, seed: u64) -> Result<Ended, String> {
        let (verdict, plain) = self.code.replay(inputs)?;
        if let Some(finding) = plain {
            return self.does_not_depend(&verdict, &finding, None);
        }
        let orders = self.code.orders(inputs)?;
        let plan = orders.runner.plan();
        let request = self.request;
        let limit = match (request.runs, request.seconds) {
            (None, None) => Some(SECONDS),
            (_, seconds) => seconds,
        };
        let time = limit.map(|seconds| {
            let nanos = seconds.max(1) as f64 * 1e9;
            move || (self.clock.now() - self.started) as f64 / nanos
        });
        let budget = Budget {
            runs: request.runs.unwrap_or(u64::MAX),
            time: time.as_ref().map(|t| t as &dyn Fn() -> f64),
        };
        let scope = Scope {
            random: Some(seed),
            ..Scope::default()
        };
        let mut searched = search(&orders, &budget, &scope)?;
        let tries = Tries::new(&searched, &scope, plan);
        let Some(found) = searched.found.take() else {
            let verdict = "Nothing was found in the orders that were tried.".to_owned();
            let report = self.outcome(verdict, None, &searched.checked, tries, &orders);
            return self.show(&report, Ended::Nothing);
        };
        let what = found.findings[0].what.clone();
        let decided = decisions(&found.ran.trail, plan);
        let case = shrink(self.code, &plan.with_threads(), decided, &what)?;
        let orders = self.code.orders(&case.inputs)?;
        let finding = self.finding(&orders, &case, &what)?;
        let verdict = headline(&finding);
        self.save(&case, &finding)?;
        let report = self.outcome(verdict, Some(finding), &found.verdict, tries, &orders);
        self.show(&report, Ended::Found)
    }

    fn repeat(&self, inputs: &ugv_trace::InputTrace, saved: &[Decision]) -> Result<Ended, String> {
        // The rule and the kind, as for making a finding small.
        let title = self.head.title_with_kind();
        let same = |f: &Finding| file::finding(&f.what) == self.head.what();
        let (verdict, plain) = self.code.replay(inputs)?;
        if let Some(finding) = plain {
            let repeat = RepeatReport {
                fits: None,
                misfit: None,
                shown: Shown::SomethingElse,
            };
            return self.does_not_depend(&verdict, &finding, Some(repeat));
        }
        let orders = self.code.orders(inputs)?;
        let plan = orders.runner.plan();
        let (named, made) = Named::new(plan, saved);
        let tried = orders.run(Box::new(named), Log::Nothing)?;
        let made = made.lock().map(|m| m.clone()).unwrap_or_default();
        let misfit = made.iter().position(|made| !made);
        let misfit = misfit.map(|i| {
            format!(
                "step {} of {}, {}",
                i + 1,
                saved.len(),
                step(&saved[i], plan)
            )
        });
        let fits = match &misfit {
            None => "The saved order still fits".to_owned(),
            Some(at) => format!("The saved order no longer fits at {at}"),
        };
        let repeat = |shown| {
            Some(RepeatReport {
                fits: Some(misfit.is_none()),
                misfit: misfit.clone(),
                shown,
            })
        };
        let mut found = Some(tried).filter(|t| !t.findings.is_empty());
        let again = found.is_some();
        let mut tries = Tries {
            orders: 1,
            ..Tries::default()
        };
        let mut checked = None;
        if found.is_none() {
            let most = self.head.switches + self.head.moved_fences;
            let budget = Budget {
                runs: self.request.runs.unwrap_or(AFTER_A_FIX),
                time: None,
            };
            let mut scope = Scope {
                below: Some(most + 1),
                anywhere: true,
                ..Scope::default()
            };
            let mut searched = search(&orders, &budget, &scope)?;
            if searched.found.is_none() && searched.levels.iter().any(|l| !l.complete) {
                // Too many. Then only those that hold up the same threads.
                scope.at = Some(saved.iter().map(|d| (d.thread, d.seq)).collect());
                scope.random = Some(1);
                searched = search(&orders, &budget, &scope)?;
            }
            found = searched.found.take();
            tries = Tries::new(&searched, &scope, plan);
            checked = Some(searched.checked);
        }
        let Some(found) = found else {
            let n = match tries.orders {
                1 => "the only order that was tried did not break a rule".to_owned(),
                n => format!("none of the {} orders tried broke a rule", thousands(n)),
            };
            let verdict = format!("{fits}; {n}.");
            let checked = checked.unwrap_or(verdict_of_nothing());
            let mut report = self.outcome(verdict, None, &checked, tries, &orders);
            report.repeat = repeat(Shown::Nothing);
            return self.show(&report, Ended::NotAgain);
        };
        let shown = found.findings.iter().find(|f| same(f));
        let is_same = shown.is_some();
        let what = shown.unwrap_or(&found.findings[0]).what.clone();
        let case = Case {
            inputs: inputs.clone(),
            decisions: decisions(&found.ran.trail, plan),
            cost: found.cost(),
            fewest: false,
        };
        let finding = self.finding(&orders, &case, &what)?;
        let (shown, verdict) = match (is_same, again) {
            (true, true) => (
                Shown::Again,
                match misfit {
                    None => format!("The saved order shows it again: {title}."),
                    Some(_) => format!("{fits}. What is left of it shows it again: {title}."),
                },
            ),
            (true, false) => (
                Shown::InAnotherOrder,
                format!("{fits}. The same rule broke in another order: {title}."),
            ),
            (false, true) => (
                Shown::SomethingElse,
                match misfit {
                    None => format!("The saved order shows something else than {title}."),
                    Some(_) => {
                        format!("{fits}. What is left of it shows something else than {title}.")
                    }
                },
            ),
            (false, false) => (
                Shown::SomethingElse,
                format!("{fits}. Something else than {title} was found in another order."),
            ),
        };
        let verdict = format!("{verdict}\n{}", headline(&finding));
        self.save(&case, &finding)?;
        let mut report = self.outcome(verdict, Some(finding), &found.verdict, tries, &orders);
        report.repeat = repeat(shown);
        self.show(&report, Ended::Found)
    }

    /// The rule breaks when the inputs come one after the other, too.
    fn does_not_depend(
        &self,
        verdict: &Verdict,
        finding: &Finding,
        repeat: Option<RepeatReport>,
    ) -> Result<Ended, String> {
        let (what, kind) = file::finding(&finding.what);
        let head = Head {
            finding: what.clone(),
            ..self.head.clone()
        };
        let sentence = format!(
            "Broken: {} ({kind}). It breaks in the recorded order, too, so the mistake does not \
             depend on the order of the threads. `ugv replay` shows more about it.",
            head.title()
        );
        let finding = FindingReport {
            what,
            kind,
            message: finding.message.clone(),
            switches: None,
            moved_fences: None,
            held_into_the_next_frame: None,
            fewest: false,
            inputs: 0,
            repeats: 0,
            repeated: 0,
            unordered_reports: Vec::new(),
            steps: Vec::new(),
            table: String::new(),
        };
        let mut report = Outcome {
            target: self.request.target.name().to_owned(),
            config: self.head.config.clone(),
            bug: self.head.bug.clone(),
            faults: self.head.faults.clone(),
            fault_seed: self.head.fault_seed,
            announces_all_locks: false,
            notes: self.notes.clone(),
            verdict: sentence,
            repeat,
            finding: Some(finding),
            skipped: skipped(verdict),
            tried: Tries::default(),
            limits: Vec::new(),
        };
        report.limits.extend(BLIND);
        report.limits.extend(LIMITS);
        self.show(&report, Ended::Found)
    }

    /// Runs the order again, so that it can be shown and said how often it repeats.
    fn finding(
        &self,
        orders: &Orders<'_>,
        case: &Case,
        what: &What,
    ) -> Result<FindingReport, String> {
        let plan = orders.runner.plan();
        let mut repeated = 0;
        let mut shown: Option<Tried> = None;
        // Something else may be wrong before that.
        let watched = match what {
            What::Rule(rule, kind) => Log::Until(*rule, kind.clone()),
            What::Deadlock(_) | What::Panic(_) => Log::All,
        };
        for _ in 0..REPEATS {
            let (named, _) = Named::new(plan, &case.decisions);
            let log = match &shown {
                None => watched.clone(),
                Some(_) => Log::Nothing,
            };
            let tried = orders.run(Box::new(named), log)?;
            if tried.finding(Some(what)).is_some() {
                repeated += 1;
                shown = shown.or(Some(tried));
            }
        }
        let shown = shown.ok_or_else(search::not_repeatable)?;
        let deadlock = matches!(what, What::Deadlock(_));
        let rows = table::rows(&shown.ran.steps, plan, shown.known_at, deadlock);
        let table = table::text(&rows, plan);
        let steps = rows.into_iter().map(|r| StepReport {
            thread: r.column,
            what: r.text,
        });
        let (name, kind) = file::finding(what);
        let message = shown.finding(Some(what)).map(|f| f.message.clone());
        Ok(FindingReport {
            what: name,
            kind,
            message: message.unwrap_or_default(),
            switches: Some(case.cost.switches),
            moved_fences: Some(case.cost.fences),
            held_into_the_next_frame: Some(case.cost.held),
            fewest: case.fewest,
            inputs: case.inputs.records().len(),
            repeats: REPEATS,
            repeated,
            unordered_reports: shown.ran.unlocked.keys().copied().collect(),
            steps: steps.collect(),
            table,
        })
    }

    fn save(&self, case: &Case, finding: &FindingReport) -> Result<(), String> {
        let Some(path) = &self.request.save else {
            return Ok(());
        };
        let head = Head {
            finding: finding.what.clone(),
            kind: finding.kind.clone(),
            switches: case.cost.switches,
            moved_fences: case.cost.fences,
            ..self.head.clone()
        };
        file::save(path, &head, case)
    }

    fn outcome(
        &self,
        verdict: String,
        finding: Option<FindingReport>,
        checked: &Verdict,
        tried: Tries,
        orders: &Orders<'_>,
    ) -> Outcome {
        let mut notes = self.notes.clone();
        let announces = orders.runner.announces();
        if !announces {
            notes.push(
                "the code does not say that it announces all its locks, so a thread can only be \
                 held up between two calls into the code, or at its named points"
                    .to_owned(),
            );
        }
        Outcome {
            target: self.request.target.name().to_owned(),
            config: self.head.config.clone(),
            bug: self.head.bug.clone(),
            faults: self.head.faults.clone(),
            fault_seed: self.head.fault_seed,
            announces_all_locks: announces,
            notes,
            verdict,
            repeat: None,
            // A rule that was not checked matters if nothing was found.
            skipped: if finding.is_none() {
                skipped(checked)
            } else {
                Vec::new()
            },
            finding,
            tried,
            limits: BLIND.into_iter().chain(LIMITS).collect(),
        }
    }

    fn show(&self, outcome: &Outcome, ended: Ended) -> Result<Ended, String> {
        let seconds = (self.clock.now() - self.started) as f64 / 1e9;
        let report = Report {
            result: outcome,
            timing: Timing {
                seconds,
                orders_per_minute: (outcome.tried.orders as f64 / seconds.max(1e-9) * 60.0) as u64,
            },
        };
        let json = self.request.json.as_deref();
        if let Some(path) = json {
            write_json(path, &report).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        if json != Some("-".as_ref()) {
            print!("{}", text(outcome));
            // Not a part of the report, which is the same each time.
            eprintln!("This took {seconds:.1} s.");
        }
        Ok(ended)
    }
}

fn verdict_of_nothing() -> Verdict {
    Verdict {
        rules: Vec::new(),
        ..Verdict::default()
    }
}

fn step(d: &Decision, plan: &Plan) -> String {
    let names: BTreeMap<u16, &str> = plan.numbers().iter().copied().zip(plan.threads()).collect();
    let thread = d
        .thread
        .map(|t| names.get(&t).copied().unwrap_or("a thread"));
    let input = d.seq.and_then(|seq| {
        let mut all = plan.tasks().iter();
        all.find(|t| t.input.seq == seq)
    });
    let input = input.map_or(String::new(), |t| {
        format!(
            " during `{}` (sequence {})",
            t.input.what.name(),
            t.input.seq
        )
    });
    let times = match d.nth {
        1 => String::new(),
        n => format!(", time {n}"),
    };
    match thread {
        Some(thread) => format!(
            "where the thread \"{thread}\" comes to `{}`{times}{input}",
            d.place
        ),
        None => format!("at `{}`", d.place),
    }
}

fn skipped(verdict: &Verdict) -> Vec<SkippedRule> {
    let rules = verdict.rules.iter();
    let skipped = rules.filter_map(|(rule, status)| match status {
        _ if *rule == Rule::BoundedWork => Some(SkippedRule {
            rule: rule.name(),
            why: "needs runs of its own, `ugv replay` has them",
        }),
        ugv_judge::Status::Skipped { why } => Some(SkippedRule {
            rule: rule.name(),
            why,
        }),
        _ => None,
    });
    skipped.collect()
}

fn headline(finding: &FindingReport) -> String {
    let rule = Rule::from_name(&finding.what);
    let what = match (rule, finding.what.as_str()) {
        (Some(rule), _) => {
            let number = rule.number().map_or(String::new(), |n| format!(" {n},"));
            format!("Broken: rule{number} {} ({})", rule.name(), finding.kind)
        }
        (_, "deadlock") => "Deadlock".to_owned(),
        (_, "panic") => "The code panicked".to_owned(),
        (_, name) => format!("Broken: rule {name} ({})", finding.kind),
    };
    let (switches, fences) = (
        finding.switches.unwrap_or(0),
        finding.moved_fences.unwrap_or(0),
    );
    let held = finding.held_into_the_next_frame.unwrap_or(0);
    let less = if switches + fences > 0 && finding.fewest {
        ", not with less"
    } else {
        ""
    };
    format!("{what}, {}{less}.", with(switches, fences, held))
}

fn text(r: &Outcome) -> String {
    let mut text = String::new();
    let bug = r
        .bug
        .as_ref()
        .map_or(String::new(), |b| format!(", bug {b}"));
    let _ = writeln!(
        text,
        "{} ({}{bug}), faults: {}",
        r.target, r.config, r.faults
    );
    for note in &r.notes {
        let _ = writeln!(text, "note: {note}");
    }
    let _ = writeln!(text, "\n{}", r.verdict);
    if let Some(f) = &r.finding {
        let _ = writeln!(text, "{}", f.message);
        if !f.unordered_reports.is_empty() {
            let _ = writeln!(
                text,
                "\nCAREFUL: the code made these reports while it held no lock and another call was \
                 open: {}. So their order can be wrong, and not the code. A report has to be made \
                 under the lock that protects what it says; `unplace` has to come before another \
                 thread can use the place again.",
                f.unordered_reports.join(", ")
            );
        }
        if f.repeats > 0 {
            let _ = writeln!(
                text,
                "\nThe order was run {} more times, and the same happened in {} of them.\n\n\
                 What happened, one step in each line, with the {} that it needs. HELD UP: the \
                 thread could go on, but another one was chosen.\n\n{}",
                f.repeats,
                f.repeated,
                count(f.inputs as u64, "input", "inputs"),
                f.table.trim_end()
            );
        }
    }
    for s in &r.skipped {
        let _ = writeln!(text, "  {:<18} SKIPPED  {}", s.rule, s.why);
    }
    let tried = r.tried.text();
    if !tried.is_empty() {
        let _ = writeln!(text, "\nTried:\n{}", tried.trim_end());
    }
    let _ = writeln!(text, "\nLIMITS\n  What this command cannot find:");
    for limit in BLIND {
        let _ = writeln!(text, "  - {limit}");
    }
    let _ = writeln!(text, "  As always:");
    for limit in LIMITS {
        let _ = writeln!(text, "  - {limit}");
    }
    text
}
