//! Makes a finding small: the fewest switches first, then as few inputs as possible, until nothing
//! more can go or a limit is reached.

use super::search::{Budget, Scope, not_repeatable, search};
use super::trial::{Code, Decision, Log, Named, Tried, What, decisions};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use ugv_core::explore::Cost;
use ugv_trace::{Input, InputTrace, ListId, QueueId, Recorded, ResourceId, UseKind};

/// So many orders are tried in the small workload to find one with fewer switches.
const FEWER: u64 = 20_000;

/// So many runs in all, or it stays as large as it is. Few findings need a tenth of it.
const MOST: u64 = 200_000;

/// How long it may take to make a finding small.
pub(crate) struct Limit<'a> {
    runs: Cell<u64>,
    /// Which part of the time is over, from 0 to 1, if the time is limited.
    time: Option<&'a dyn Fn() -> f64>,
}

impl<'a> Limit<'a> {
    pub fn new(time: Option<&'a dyn Fn() -> f64>) -> Self {
        Self {
            runs: Cell::new(MOST),
            time,
        }
    }

    fn is_over(&self) -> bool {
        self.runs.get() == 0 || self.time.is_some_and(|time| time() >= 1.0)
    }

    fn use_up(&self, runs: u64) {
        self.runs.set(self.runs.get().saturating_sub(runs));
    }
}

/// A workload and an order of it in which something is wrong.
pub(crate) struct Case {
    pub inputs: InputTrace,
    pub decisions: Vec<Decision>,
    pub cost: Cost,
    /// All orders of this workload with fewer switches and moved fences were tried.
    pub fewest: bool,
    /// The limit was reached before nothing more could be left out.
    pub cut_short: bool,
}

/// Something that can be left out.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Unit {
    /// With everything that names it.
    Resource(ResourceId),
    /// The nth list that is recorded: its uses, and its submissions.
    List(usize),
    /// One input.
    One(usize),
}

/// Gives each input the units it belongs to. It stays only if all of them do.
struct Parts {
    of: Vec<Vec<Unit>>,
    all: Vec<Unit>,
}

impl Parts {
    fn new(records: &[Recorded<Input>]) -> Self {
        let mut open: BTreeMap<(QueueId, Option<ListId>), (usize, bool)> = BTreeMap::new();
        let mut lists = 0;
        let mut pins: BTreeMap<ResourceId, Vec<usize>> = BTreeMap::new();
        let mut of = Vec::new();
        for (i, r) in records.iter().enumerate() {
            let mut list = |queue, list, ends: bool| {
                let entry = open.entry((queue, list)).or_insert((usize::MAX, true));
                // A list that was submitted can be submitted again, or is recorded anew.
                if entry.0 == usize::MAX || (entry.1 && !ends) {
                    entry.0 = lists;
                    lists += 1;
                }
                entry.1 = ends;
                Unit::List(entry.0)
            };
            of.push(match r.what {
                Input::ResourceCreated { id, .. } | Input::RangeAssigned { id, .. } => {
                    vec![Unit::Resource(id)]
                }
                Input::Covered { id, by } | Input::Uncovered { id, by } => {
                    vec![Unit::Resource(id), Unit::Resource(by)]
                }
                Input::Released { id } => vec![Unit::Resource(id), Unit::One(i)],
                Input::FirstUse {
                    id, queue, list: l, ..
                }
                | Input::WholeUpload { id, queue, list: l } => {
                    vec![Unit::Resource(id), list(queue, l, false), Unit::One(i)]
                }
                Input::Submitted { queue, list: l, .. } | Input::Discarded { queue, list: l } => {
                    vec![list(queue, l, true)]
                }
                Input::Pinned { id } => {
                    pins.entry(id).or_default().push(i);
                    vec![Unit::Resource(id), Unit::One(i)]
                }
                Input::Unpinned { id } => {
                    // Together with its pin.
                    let pin = pins.entry(id).or_default().pop().unwrap_or(i);
                    vec![Unit::Resource(id), Unit::One(pin)]
                }
                Input::OutOfMemory { .. } | Input::Maintenance => vec![Unit::One(i)],
                // Goes with the last submission that it is for.
                _ => Vec::new(),
            });
        }
        let all: BTreeSet<Unit> = of.iter().flatten().copied().collect();
        Self {
            of,
            all: all.into_iter().collect(),
        }
    }
}

/// What remains without these units. None if an application could not have done it.
fn without(inputs: &InputTrace, parts: &Parts, out: &BTreeSet<Unit>) -> Option<InputTrace> {
    let records = inputs.records();
    let stays: Vec<bool> = (parts.of.iter())
        .map(|units| units.iter().all(|unit| !out.contains(unit)))
        .collect();
    let submitted = |r: &Recorded<Input>| match r.what {
        Input::Submitted {
            queue, submission, ..
        } => Some((queue, submission)),
        _ => None,
    };
    let kept = records.iter().zip(&stays).filter(|(_, stays)| **stays);
    let submissions: BTreeSet<_> = kept.filter_map(|(r, _)| submitted(r)).collect();
    let stays: Vec<bool> = (records.iter().zip(stays))
        .map(|(r, stays)| match r.what {
            Input::FenceCompleted {
                queue, submission, ..
            } => submissions.contains(&(queue, submission)),
            _ => stays,
        })
        .collect();
    if !sensible(records, &stays) {
        return None;
    }
    let kept = records.iter().zip(stays).filter(|(_, stays)| *stays);
    let kept: Vec<_> = kept.map(|(r, _)| *r).collect();
    // `ugv replay` refuses a workload without one of each.
    let has = |names: &[&str]| kept.iter().any(|r| names.contains(&r.what.name()));
    if !has(&["resource-created"]) || !has(&["first-use", "whole-upload"]) || !has(&["submitted"]) {
        return None;
    }
    let trace = InputTrace::new(inputs.settings().clone(), kept, inputs.dropped());
    Some(trace.with_threads(inputs.threads().clone()))
}

/// What is known about a resource while going through a workload.
#[derive(Clone, Copy, Default)]
struct Life {
    /// Written since it exists or came back.
    written: bool,
    range: Option<(u64, u64)>,
}

/// An application could have done what remains: nothing reads what was not written before, if
/// it was written in the whole workload, no two resources have the same range, unless they had
/// it there, too, and a step remains after everything else that is due at that time.
fn sensible(records: &[Recorded<Input>], stays: &[bool]) -> bool {
    let mut whole: BTreeMap<ResourceId, Life> = BTreeMap::new();
    let mut part = whole.clone();
    let mut busy = false;
    for (r, stays) in records.iter().zip(stays) {
        match r.what {
            Input::Maintenance => {
                if busy && !stays {
                    return false;
                }
                busy = false;
            }
            Input::FenceCompleted { .. } | Input::OutOfMemory { .. } => {}
            _ => busy |= stays,
        }
        if let (
            true,
            Input::FirstUse {
                id,
                kind: UseKind::View | UseKind::Copy,
                ..
            },
        ) = (stays, r.what)
        {
            let written = |all: &BTreeMap<_, Life>| all.get(&id).is_some_and(|l| l.written);
            if written(&whole) && !written(&part) {
                return false;
            }
        }
        let new = match r.what {
            Input::RangeAssigned { id, start, bytes } => {
                Some((id, (start.bytes(), start.bytes().saturating_add(bytes))))
            }
            _ => None,
        };
        let shared = |all: &BTreeMap<ResourceId, Life>| {
            let Some((new, (start, end))) = new else {
                return 0;
            };
            let others = all.iter().filter(|(id, _)| **id != new);
            let ranges = others.filter_map(|(_, life)| life.range);
            ranges.filter(|(s, e)| *s < end && start < *e).count()
        };
        if *stays && shared(&part) > shared(&whole) {
            return false;
        }
        let lives = std::iter::once(&mut whole).chain(stays.then_some(&mut part));
        for lives in lives {
            match r.what {
                Input::RangeAssigned { id, .. } => {
                    lives.entry(id).or_default().range = new.map(|(_, range)| range);
                }
                Input::Covered { id, .. } | Input::Released { id } => {
                    lives.insert(id, Life::default());
                }
                Input::FirstUse {
                    id,
                    kind: UseKind::Upload,
                    ..
                }
                | Input::WholeUpload { id, .. } => lives.entry(id).or_default().written = true,
                _ => {}
            }
        }
    }
    true
}

/// Leaves out as many `items` as possible. `fails` says whether the rest still shows the
/// finding. After Zeller and Hildebrandt, "Simplifying and Isolating Failure-Inducing Input",
/// 2002, without the tests of single parts. Ends early when the limit is reached.
fn fewest<T: Copy + Ord>(
    items: &[T],
    limit: &Limit<'_>,
    mut fails: impl FnMut(&[T]) -> Result<bool, String>,
) -> Result<Vec<T>, String> {
    let mut left = items.to_vec();
    let mut size = left.len().div_ceil(2);
    while size > 0 && !left.is_empty() {
        let mut from = 0;
        let mut smaller = false;
        while from < left.len() {
            if limit.is_over() {
                return Ok(left);
            }
            limit.use_up(1);
            let to = (from + size).min(left.len());
            let mut rest = left.clone();
            rest.drain(from..to);
            if fails(&rest)? {
                left = rest;
                smaller = true;
            } else {
                from = to;
            }
        }
        size = match size {
            1 if smaller => 1,
            1 => 0,
            _ => size.div_ceil(2),
        };
    }
    Ok(left)
}

/// Runs a workload in one order. None if the finding does not show, or if it does not depend
/// on the order.
fn shows(
    code: &Code<'_>,
    inputs: &InputTrace,
    decided: &[Decision],
    what: &What,
) -> Result<Option<(Tried, Vec<Decision>)>, String> {
    let orders = code.orders(inputs)?;
    let plan = orders.runner.plan();
    let (named, _) = Named::new(plan, decided);
    let tried = orders.run(Box::new(named), Log::Nothing)?;
    if tried.finding(Some(what)).is_none() || code.replay(inputs)?.1.is_some() {
        return Ok(None);
    }
    let decided = decisions(&tried.ran.trail, plan);
    Ok(Some((tried, decided)))
}

fn sum(cost: Cost) -> u32 {
    cost.switches + cost.fences
}

/// Makes a finding small. The inputs of the case name their threads. If something goes wrong, it is as
/// small as it was until then, and the error comes with it.
pub(crate) fn shrink(
    code: &Code<'_>,
    mut case: Case,
    what: &What,
    limit: &Limit<'_>,
) -> (Case, Option<String>) {
    let error = smaller(code, &mut case, what, limit).err();
    case.cut_short |= error.is_some();
    (case, error)
}

fn smaller(code: &Code<'_>, case: &mut Case, what: &What, limit: &Limit<'_>) -> Result<(), String> {
    let shown = shows(code, &case.inputs, &case.decisions, what)?;
    let (tried, decided) = shown.ok_or_else(not_repeatable)?;
    case.decisions = decided;
    case.cost = tried.cost();
    case.cut_short = false;
    fewer_decisions(code, case, what, limit)?;
    loop {
        fewer_inputs(code, case, what, limit)?;
        fewer_decisions(code, case, what, limit)?;
        case.fewest = sum(case.cost) == 0;
        if limit.is_over() {
            case.cut_short = true;
            return Ok(());
        }
        if case.fewest {
            return Ok(());
        }
        // In a small workload, all orders with fewer switches can be tried. Those with everything
        // unusual in one frame come first: they are fewer. But only all of them show that there is
        // nothing with less.
        let orders = code.orders(&case.inputs)?;
        let mut better = None;
        let mut gave_up = false;
        for anywhere in [false, true] {
            let scope = Scope {
                below: Some(sum(case.cost)),
                what: Some(what.clone()),
                anywhere,
                ..Scope::default()
            };
            let runs = limit.runs.get();
            let budget = Budget {
                runs: FEWER.min(runs),
                time: limit.time,
            };
            let searched = search(&orders, &budget, &scope)?;
            limit.use_up(searched.counts.orders);
            case.fewest = anywhere && searched.levels.iter().all(|l| l.complete);
            // More orders than are tried here in any case are no reason.
            gave_up = searched.time_was_short || runs < FEWER;
            better = searched.found;
            if better.is_some() {
                break;
            }
        }
        let Some(better) = better else {
            case.cut_short = !case.fewest && gave_up;
            return Ok(());
        };
        case.decisions = decisions(&better.ran.trail, orders.runner.plan());
        case.cost = better.cost();
    }
}

fn fewer_decisions(
    code: &Code<'_>,
    case: &mut Case,
    what: &What,
    limit: &Limit<'_>,
) -> Result<(), String> {
    let all: Vec<usize> = (0..case.decisions.len()).collect();
    let pick = |some: &[usize]| -> Vec<Decision> {
        some.iter().map(|i| case.decisions[*i].clone()).collect()
    };
    let left = fewest(&all, limit, |some| {
        Ok(shows(code, &case.inputs, &pick(some), what)?.is_some())
    })?;
    // Without some of them, others can be impossible.
    if let Some((tried, decided)) = shows(code, &case.inputs, &pick(&left), what)? {
        case.cost = tried.cost();
        case.decisions = decided;
    }
    Ok(())
}

fn fewer_inputs(
    code: &Code<'_>,
    case: &mut Case,
    what: &What,
    limit: &Limit<'_>,
) -> Result<(), String> {
    loop {
        let parts = Parts::new(case.inputs.records());
        let most = case.cost;
        let mut best = None;
        let part = |left: &[Unit]| {
            let left: BTreeSet<Unit> = left.iter().copied().collect();
            let out = parts.all.iter().filter(|u| !left.contains(u));
            without(&case.inputs, &parts, &out.copied().collect())
        };
        let left = fewest(&parts.all, limit, |left| {
            let Some(inputs) = part(left) else {
                return Ok(false);
            };
            let shown = shows(code, &inputs, &case.decisions, what)?;
            let shown = shown.filter(|(tried, _)| sum(tried.cost()) <= sum(most));
            let still = shown.is_some();
            if let Some((tried, decided)) = shown {
                best = Some((inputs, decided, tried.cost()));
            }
            Ok(still)
        })?;
        let smaller = left.len() < parts.all.len();
        if let Some((inputs, decided, cost)) = best {
            case.inputs = inputs;
            case.decisions = decided;
            case.cost = cost;
        }
        if !smaller || limit.is_over() {
            return Ok(());
        }
    }
}
