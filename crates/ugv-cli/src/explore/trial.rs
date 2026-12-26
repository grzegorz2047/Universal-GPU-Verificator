//! One order, and what the judge says about it.

use crate::run::Watch;
use crate::{RuleSettings, Target};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use ugv_core::explore::{
    Blocked, Choice, Chooser, Cost, End, Pick, Place, Plan, Ran, RunConfig, Runner, Spot, cost,
};
use ugv_core::{Event, Factory, Observed, Observer, ReplayConfig};
use ugv_judge::{JudgeConfig, Rule, Verdict};
use ugv_trace::InputTrace;

/// The code under test and how it is run.
pub(crate) struct Code<'a> {
    pub target: &'a dyn Target,
    pub factory: Box<Factory<'static>>,
    pub rules: RuleSettings,
    pub run: RunConfig,
}

/// What makes two findings the same.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum What {
    /// A rule, and the kind of the violation.
    Rule(Rule, String),
    /// Who holds what and wants what, by the names of the locks.
    Deadlock(Vec<(Vec<String>, Option<String>)>),
    /// The message without its numbers.
    Panic(String),
}

/// Something that is wrong.
#[derive(Clone, Debug)]
pub(crate) struct Finding {
    pub what: What,
    pub message: String,
}

/// One run in one order.
pub(crate) struct Tried {
    pub ran: Ran,
    pub findings: Vec<Finding>,
    /// All that the judge says.
    pub verdict: Verdict,
    /// Differs if the calls of the backend or the reports do.
    pub digest: u64,
    /// After so many events, the judge knew what the log was made for.
    pub known_at: Option<usize>,
}

impl Tried {
    pub fn cost(&self) -> Cost {
        cost(&self.ran.trail)
    }

    pub fn finding(&self, what: Option<&What>) -> Option<&Finding> {
        let mut all = self.findings.iter();
        all.find(|f| what.is_none_or(|what| f.what == *what))
    }
}

/// A checksum of what the code did, for counting how many orders differ to it.
#[derive(Default)]
struct Digest(Mutex<u64>);

impl Observer for Digest {
    fn observe(&self, event: &Event) {
        use std::hash::{Hash, Hasher};
        struct Fnv(u64);
        impl Hasher for Fnv {
            fn finish(&self) -> u64 {
                self.0
            }
            fn write(&mut self, bytes: &[u8]) {
                for b in bytes {
                    self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        let what = match &event.what {
            Observed::Op(ugv_core::BackendOp::FenceReached { .. }) => return,
            what @ (Observed::Op(_) | Observed::Outcome(_)) => what,
            _ => return,
        };
        let mut sum = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut hasher = Fnv(*sum ^ 0xcbf2_9ce4_8422_2325);
        what.hash(&mut hasher);
        *sum = hasher.finish();
    }
}

/// What is written down about a run.
#[derive(Clone)]
pub(crate) enum Log {
    Nothing,
    All,
    /// All, and when the judge first knew that this rule was broken in this way.
    Until(Rule, String),
}

/// Finds out when the judge first knew that something is wrong. Comes right after it.
struct Notice {
    what: (Rule, String),
    watch: Arc<Watch>,
    rules: RuleSettings,
    events: AtomicUsize,
    first: Mutex<Option<usize>>,
}

impl Observer for Notice {
    fn observe(&self, _: &Event) {
        let nth = self.events.fetch_add(1, Ordering::Relaxed);
        let mut first = self.first.lock().unwrap_or_else(PoisonError::into_inner);
        if first.is_none() {
            let violations = self.watch.verdict(&self.rules).violations;
            let mut all = violations.iter();
            if all.any(|v| (v.rule, v.kind) == (self.what.0, &self.what.1)) {
                *first = Some(nth);
            }
        }
    }
}

fn without_numbers(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    line.chars().filter(|c| !c.is_ascii_digit()).collect()
}

fn violations(verdict: &Verdict) -> impl Iterator<Item = Finding> {
    verdict.violations.iter().map(|v| Finding {
        what: What::Rule(v.rule, v.kind.to_owned()),
        message: v.message.clone(),
    })
}

fn deadlock(plan: &Plan, blocked: &[Blocked]) -> Finding {
    let names: Vec<&str> = plan.threads().collect();
    let quoted = |all: &[Arc<str>]| {
        let all: Vec<String> = all.iter().map(|name| format!("`{name}`")).collect();
        all.join(" and ")
    };
    let mut locks: Vec<_> = blocked
        .iter()
        .map(|b| {
            let holds = b.holds.iter().map(|name| name.to_string()).collect();
            (holds, b.wants.as_ref().map(|name| name.to_string()))
        })
        .collect();
    locks.sort();
    let say = |b: &Blocked| {
        let holds = if b.holds.is_empty() {
            "holds nothing".to_owned()
        } else {
            format!("holds {}", quoted(&b.holds))
        };
        let wants = match &b.wants {
            Some(name) => format!("wants `{name}`"),
            None => "has ended its call without giving it back".to_owned(),
        };
        format!("{} {holds} and {wants}", names[b.thread])
    };
    let who: Vec<String> = blocked.iter().map(say).collect();
    Finding {
        what: What::Deadlock(locks),
        message: format!("the threads wait for each other: {}", who.join("; ")),
    }
}

impl<'a> Code<'a> {
    pub fn new(
        target: &'a dyn Target,
        config: &str,
        bug: Option<&str>,
        rules: &RuleSettings,
        run: RunConfig,
    ) -> Result<Self, String> {
        Ok(Self {
            target,
            factory: target.factory(config, bug)?,
            rules: rules.clone(),
            run,
        })
    }

    /// Runs the workload in its recorded order, as `ugv replay` does.
    pub fn replay(&self, inputs: &InputTrace) -> Result<(Verdict, Option<Finding>), String> {
        let mut faults = self.run.faults.clone();
        faults.switches.clear();
        let config = ReplayConfig {
            faults,
            ..ReplayConfig::default()
        };
        let watch = Watch::new(self.target, &self.rules, JudgeConfig::default());
        let summary = ugv_core::replay(inputs, &config, &*self.factory, &watch.observers);
        let verdict = watch.verdict(&self.rules);
        let finding = violations(&verdict).next();
        let panic = match summary {
            Err(ugv_core::ReplayError::Panicked { message, .. }) => Some(Finding {
                what: What::Panic(without_numbers(&message)),
                message: format!("the code under test panicked: {message}"),
            }),
            Err(error) => return Err(error.to_string()),
            Ok(_) => None,
        };
        Ok((verdict, finding.or(panic)))
    }

    /// Prepares a workload for being run in many orders.
    pub fn orders(&'a self, inputs: &InputTrace) -> Result<Orders<'a>, String> {
        let plan = Arc::new(Plan::new(inputs));
        let runner = Runner::new(plan, self.run.clone(), &*self.factory)?;
        Ok(Orders { code: self, runner })
    }
}

/// A workload that can be run in many orders.
pub(crate) struct Orders<'a> {
    pub code: &'a Code<'a>,
    pub runner: Runner<'a>,
}

impl Orders<'_> {
    /// Runs it once.
    pub fn run(&self, chooser: Box<dyn Chooser>, log: Log) -> Result<Tried, String> {
        let code = self.code;
        let watch = Arc::new(Watch::new(code.target, &code.rules, JudgeConfig::default()));
        let digest = Arc::new(Digest::default());
        let mut observers = watch.observers.clone();
        observers.push(digest.clone());
        let write = !matches!(log, Log::Nothing);
        let what = match log {
            Log::Until(rule, kind) => Some((rule, kind)),
            _ => None,
        };
        let notice = what.map(|what| {
            Arc::new(Notice {
                what,
                watch: watch.clone(),
                rules: code.rules.clone(),
                events: AtomicUsize::new(0),
                first: Mutex::default(),
            })
        });
        observers.extend(notice.clone().map(|n| n as Arc<dyn Observer>));
        let ran = self.runner.run(chooser, observers, write)?;
        let verdict = watch.verdict(&code.rules);
        let plan = self.runner.plan();
        let end = match &ran.end {
            End::Finished => None,
            End::Deadlock(blocked) => Some(deadlock(plan, blocked)),
            End::Panicked { message, .. } => Some(Finding {
                what: What::Panic(without_numbers(message)),
                message: format!("the code under test panicked: {message}"),
            }),
        };
        let first = notice.and_then(|notice| {
            let first = notice.first.lock();
            *first.unwrap_or_else(PoisonError::into_inner)
        });
        let digest = *digest.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(Tried {
            findings: violations(&verdict).chain(end).collect(),
            verdict,
            digest,
            ran,
            known_at: first,
        })
    }
}
/// A decision against what would happen without interference. The threads have the numbers of
/// the recording, so it means the same in a part of the workload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    pub thread: Option<u16>,
    pub seq: Option<u64>,
    pub place: Place,
    pub nth: u32,
    pub choice: Chosen,
}

/// See [`Pick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chosen {
    Go(u16),
    Time,
    Fences(usize),
}

impl Decision {
    fn is_at(&self, spot: &Spot, plan: &Plan) -> bool {
        self.seq == spot.seq
            && self.place == spot.place
            && self.nth == spot.nth
            && self.thread == spot.thread.map(|t| plan.numbers()[t])
    }
}

fn chosen(pick: Pick, plan: &Plan) -> Chosen {
    match pick {
        Pick::Go(thread) => Chosen::Go(plan.numbers()[thread]),
        Pick::Time => Chosen::Time,
        Pick::Fences(count) => Chosen::Fences(count),
    }
}

/// The decisions of an order that are not the usual ones.
pub(crate) fn decisions(trail: &[Choice], plan: &Plan) -> Vec<Decision> {
    let unusual = trail.iter().filter(|c| c.taken != 0);
    let decision = |c: &Choice| Decision {
        thread: c.spot.thread.map(|t| plan.numbers()[t]),
        seq: c.spot.seq,
        place: c.spot.place.clone(),
        nth: c.spot.nth,
        choice: chosen(c.pick(), plan),
    };
    unusual.map(decision).collect()
}

/// Makes the given decisions where their places come up.
pub(crate) struct Named {
    plan: Arc<Plan>,
    decisions: Vec<Decision>,
    /// Which of them were made.
    made: Arc<Mutex<Vec<bool>>>,
}

impl Named {
    pub fn new(plan: &Arc<Plan>, decisions: &[Decision]) -> (Self, Arc<Mutex<Vec<bool>>>) {
        let made = Arc::new(Mutex::new(vec![false; decisions.len()]));
        let named = Self {
            plan: plan.clone(),
            decisions: decisions.to_vec(),
            made: made.clone(),
        };
        (named, made)
    }
}

impl Chooser for Named {
    fn choose(&mut self, choice: &Choice) -> usize {
        let mut all = self.decisions.iter();
        let Some(i) = all.position(|d| d.is_at(&choice.spot, &self.plan)) else {
            return 0;
        };
        let wanted = self.decisions[i].choice;
        let mut options = choice.options.iter();
        let option = options.position(|o| chosen(*o, &self.plan) == wanted);
        if option.is_some() {
            self.made.lock().unwrap_or_else(PoisonError::into_inner)[i] = true;
        }
        option.unwrap_or(0)
    }
}
