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
use shrink::{Case, Limit, shrink};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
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
const AFTER_A_FIX: u64 = 40_000;

/// What this command cannot find, in addition to the limits of all reports.
const BLIND: [&str; 5] = [
    "memory that two threads touch without a lock between two places for a switch: use \
     ThreadSanitizer for that",
    "effects of weak memory orders",
    "threads that the code starts itself: if one of them calls the backend, the clock, a named \
     point or the sink for reports, the run ends with a message; otherwise nobody notices it",
    "what depends on when a thread ends: no order is tried in which another thread goes on between \
     the last call of a thread and its destructors, or inside of them",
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
    /// Making it small did not come to its end, so more could perhaps be left out.
    cut_short: bool,
    /// What went wrong after it was found, while it was made small, run again or written down.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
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

impl FindingReport {
    /// A finding is not lost because something went wrong after it.
    fn with(mut self, after: Result<(), String>) -> Self {
        if let Err(new) = after {
            self.error = Some(match self.error {
                Some(old) => format!("{old}; {new}"),
                None => new,
            });
        }
        self
    }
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
    /// Frames of the workload, and in which of them something unusual was tried, counted from 0,
    /// without the random orders. None if it was all of them.
    frames: usize,
    windows: Option<Vec<usize>>,
    /// Except in random orders, everything unusual in an order is in one of these frames.
    one_frame: bool,
    /// Only after a fix, and only if the levels above were too large.
    #[serde(skip_serializing_if = "Option::is_none")]
    same_threads: Option<SameThreads>,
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

/// Orders in which nobody is held up but the threads for which the saved order decides something,
/// during the same inputs. Orders that hold up another thread, or during another input, are left out.
#[derive(Serialize)]
struct SameThreads {
    /// Where that is. The saved order need not hold up a thread at each of them: it can also decide
    /// who goes on when one has to wait.
    held_up: Vec<HeldUp>,
    levels: Vec<PartReport>,
}

#[derive(Serialize)]
struct HeldUp {
    thread: Option<String>,
    /// The sequence number of the input. None is between two inputs.
    input: Option<u64>,
}

#[derive(Serialize)]
struct PartReport {
    switches: u32,
    moved_fences: u32,
    held_into_the_next_frame: u32,
    orders: u64,
    /// All that hold up only these threads during these inputs. It is not all with that cost.
    all_of_these: bool,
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
    /// If it was not all: the frames in which something unusual was tried, from 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    windows: Option<Vec<usize>>,
}

#[derive(Serialize)]
struct PairReport {
    pair: [&'static str; 2],
    times: u64,
}

#[derive(Serialize)]
struct Timing {
    seconds: f64,
    /// When the first finding was there, before it was made small. None if there is none.
    found_after: Option<f64>,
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

impl SameThreads {
    fn new(at: &BTreeSet<(Option<u16>, Option<u64>)>, searched: &Searched, plan: &Plan) -> Self {
        let names = names(plan);
        let held_up = at.iter().map(|(thread, input)| HeldUp {
            thread: thread.map(|t| (*names.get(&t).unwrap_or(&"a thread")).to_owned()),
            input: *input,
        });
        let level = |l: &search::Level| PartReport {
            switches: l.cost.switches,
            moved_fences: l.cost.fences,
            held_into_the_next_frame: l.cost.held,
            orders: l.orders,
            all_of_these: l.complete,
        };
        Self {
            held_up: held_up.collect(),
            levels: searched.levels.iter().map(level).collect(),
        }
    }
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
            windows: (!l.complete && !scope.anywhere).then(|| l.windows.iter().copied().collect()),
        };
        let pair = |((a, b), times): (&(&'static str, &'static str), &u64)| PairReport {
            pair: [a, b],
            times: *times,
        };
        let all: BTreeSet<usize> = (searched.levels.iter())
            .flat_map(|l| l.windows.iter().copied())
            .collect();
        Self {
            orders: *orders,
            levels: searched.levels.iter().map(level).collect(),
            random: searched.random,
            random_seed: scope.random.filter(|_| searched.random > 0),
            frames: plan.frames(),
            windows: (all.len() < plan.frames()).then(|| all.into_iter().collect()),
            one_frame: !scope.anywhere,
            same_threads: None,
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
        let frames = |some: &[usize]| {
            let some: Vec<String> = some.iter().map(|f| (f + 1).to_string()).collect();
            let word = if some.len() == 1 { "frame" } else { "frames" };
            format!("{word} {}", some.join(", "))
        };
        for l in &self.levels {
            let with = with(l.switches, l.moved_fences, l.held_into_the_next_frame);
            let only = match &l.windows {
                Some(some) if self.frames > 1 && !some.is_empty() && some.len() < self.frames => {
                    format!(", in {}", frames(some))
                }
                _ => String::new(),
            };
            let _ = match (l.all, l.orders) {
                (true, 1) => writeln!(text, "  the only order {with}"),
                (true, n) => writeln!(text, "  all {} orders {with}", thousands(n)),
                (false, 0) => writeln!(text, "  none of the orders {with}: too many"),
                (false, 1) => writeln!(text, "  1 of the orders {with}{only}"),
                (false, n) => writeln!(text, "  {} of the orders {with}{only}", thousands(n)),
            };
        }
        if let Some(same) = &self.same_threads {
            let _ = writeln!(
                text,
                "  As these are too many, then only orders that hold up threads where the saved one \
                 decides something, during the same inputs. Left out: all that hold up another \
                 thread, or during another input."
            );
            for l in &same.levels {
                let with = with(l.switches, l.moved_fences, l.held_into_the_next_frame);
                let _ = match (l.all_of_these, l.orders) {
                    (true, 1) => writeln!(text, "    the only one of these {with}"),
                    (true, n) => writeln!(text, "    all {} of these {with}", thousands(n)),
                    (false, 0) => writeln!(text, "    none of these {with}: too many"),
                    (false, n) => writeln!(text, "    {} of these {with}, not all", thousands(n)),
                };
            }
        }
        if self.random > 0 {
            let _ = writeln!(
                text,
                "  {} random orders of many, over the whole workload, with the seed {}",
                thousands(self.random),
                self.random_seed.unwrap_or(0)
            );
        }
        let nowhere = self.windows.as_ref().is_some_and(Vec::is_empty);
        if self.one_frame && self.frames > 1 && !self.levels.is_empty() && !nowhere {
            let which = match &self.windows {
                None => format!("each of the {} frames", self.frames),
                Some(some) => format!("{} of {}", frames(some), self.frames),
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
    /// When something was found.
    found: Cell<Option<Nanos>>,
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
                found: Cell::new(None),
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
                found: Cell::new(None),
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
            return self.show(report, Ended::Nothing);
        };
        let found_at = self.clock.now();
        self.found.set(Some(found_at));
        let what = found.findings[0].what.clone();
        // Whatever happens from here on, this is there.
        let large = Case {
            inputs: plan.with_threads(),
            decisions: decisions(&found.ran.trail, plan),
            cost: found.cost(),
            fewest: false,
            cut_short: true,
        };
        let mut saved = self.save(&large, &what);
        let as_found = self.as_found(&found, &large, &what);
        let time = limit.map(|seconds| {
            let nanos = seconds.max(1) as f64 * 1e9;
            move || (self.clock.now() - found_at) as f64 / nanos
        });
        let limit = Limit::new(time.as_ref().map(|t| t as &dyn Fn() -> f64));
        let (case, error) = shrink(self.code, large, &what, &limit);
        let small = self.code.orders(&case.inputs);
        let small = small.and_then(|orders| self.finding(&orders, &case, &what));
        let finding = match small {
            Ok(finding) => {
                saved = self.save(&case, &what);
                FindingReport { error, ..finding }
            }
            Err(last) => FindingReport {
                error: error.or(Some(last)),
                ..as_found
            },
        };
        let finding = finding.with(saved);
        let verdict = headline(&finding);
        let report = self.outcome(verdict, Some(finding), &found.verdict, tries, &orders);
        self.show(report, Ended::Found)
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
            let runs = self.request.runs.unwrap_or(AFTER_A_FIX);
            let budget = |runs| Budget { runs, time: None };
            let mut scope = Scope {
                below: Some(most + 1),
                anywhere: true,
                known: Some(BTreeSet::new()),
                ..Scope::default()
            };
            let mut searched = search(&orders, &budget(runs.div_ceil(2)), &scope)?;
            let too_many = searched.levels.iter().any(|l| !l.complete);
            let mut same = None;
            if searched.found.is_none() && too_many {
                // Then only those that hold up the same threads.
                let at: BTreeSet<_> = saved.iter().map(|d| (d.thread, d.seq)).collect();
                scope.at = Some(at.clone());
                scope.random = Some(1);
                scope.known = searched.known.take();
                let rest = runs.saturating_sub(searched.counts.orders);
                let more = search(&orders, &budget(rest), &scope)?;
                same = Some(SameThreads::new(&at, &more, plan));
                searched.and_then(more);
            }
            found = searched.found.take();
            tries = Tries::new(&searched, &scope, plan);
            tries.same_threads = same;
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
            return self.show(report, Ended::NotAgain);
        };
        let shown = found.findings.iter().find(|f| same(f));
        let is_same = shown.is_some();
        let what = shown.unwrap_or(&found.findings[0]).what.clone();
        let case = Case {
            inputs: inputs.clone(),
            decisions: decisions(&found.ran.trail, plan),
            cost: found.cost(),
            fewest: false,
            // It was made small in this order, and in no other one.
            cut_short: self.head.cut_short || !(again && is_same && misfit.is_none()),
        };
        self.found.set(Some(self.clock.now()));
        let finding = self.finding(&orders, &case, &what);
        let finding = finding.unwrap_or_else(|error| FindingReport {
            error: Some(error),
            ..self.as_found(&found, &case, &what)
        });
        let finding = finding.with(self.save(&case, &what));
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
        let mut report = self.outcome(verdict, Some(finding), &found.verdict, tries, &orders);
        report.repeat = repeat(shown);
        self.show(report, Ended::Found)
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
            cut_short: false,
            error: None,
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
        self.show(report, Ended::Found)
    }

    /// All that is known about a finding without running its order again.
    fn as_found(&self, found: &Tried, case: &Case, what: &What) -> FindingReport {
        let (name, kind) = file::finding(what);
        let message = found.finding(Some(what)).map(|f| f.message.clone());
        FindingReport {
            what: name,
            kind,
            message: message.unwrap_or_default(),
            switches: Some(case.cost.switches),
            moved_fences: Some(case.cost.fences),
            held_into_the_next_frame: Some(case.cost.held),
            fewest: case.fewest,
            cut_short: case.cut_short,
            error: None,
            inputs: case.inputs.records().len(),
            repeats: 0,
            repeated: 0,
            unordered_reports: found.ran.unlocked.keys().copied().collect(),
            steps: Vec::new(),
            table: String::new(),
        }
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
        Ok(FindingReport {
            repeats: REPEATS,
            repeated,
            steps: steps.collect(),
            table,
            ..self.as_found(&shown, case, what)
        })
    }

    fn save(&self, case: &Case, what: &What) -> Result<(), String> {
        let Some(path) = &self.request.save else {
            return Ok(());
        };
        let (finding, kind) = file::finding(what);
        let head = Head {
            finding,
            kind,
            switches: case.cost.switches,
            moved_fences: case.cost.fences,
            cut_short: case.cut_short,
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

    fn show(&self, mut outcome: Outcome, ended: Ended) -> Result<Ended, String> {
        let since = |at: Nanos| (at - self.started) as f64 / 1e9;
        let seconds = since(self.clock.now());
        let found_after = self.found.get().map(since);
        let report = Report {
            result: &outcome,
            timing: Timing {
                seconds,
                found_after,
                orders_per_minute: {
                    let seconds = found_after.unwrap_or(seconds).max(1e-9);
                    (outcome.tried.orders as f64 / seconds * 60.0) as u64
                },
            },
        };
        let json = self.request.json.as_deref();
        let written = json.map_or(Ok(()), |path| {
            write_json(path, &report).map_err(|e| format!("{}: {e}", path.display()))
        });
        let is_written = written.is_ok();
        match outcome.finding.take() {
            Some(finding) => outcome.finding = Some(finding.with(written)),
            None => written?,
        }
        if json != Some("-".as_ref()) {
            print!("{}", text(&outcome));
            // Not a part of the report, which is the same each time.
            eprintln!("This took {seconds:.1} s.");
        } else if !is_written {
            eprint!("{}", text(&outcome));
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

/// What the threads with these numbers are called.
fn names(plan: &Plan) -> BTreeMap<u16, &str> {
    plan.numbers().iter().copied().zip(plan.threads()).collect()
}

fn step(d: &Decision, plan: &Plan) -> String {
    let names = names(plan);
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
    let large = if finding.cut_short {
        " Making it small did not come to its end, so less may be enough."
    } else {
        ""
    };
    format!("{what}, {}{less}.{large}", with(switches, fences, held))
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
                 What happened, one step in each line, with the {}{}. HELD UP: the thread could go \
                 on, but another one was chosen.\n\n{}",
                f.repeats,
                f.repeated,
                count(f.inputs as u64, "input", "inputs"),
                if f.cut_short { "" } else { " that it needs" },
                f.table.trim_end()
            );
        }
        if let Some(error) = &f.error {
            let _ = writeln!(text, "\nWhat went wrong after it was found: {error}");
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
