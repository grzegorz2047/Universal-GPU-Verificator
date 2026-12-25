//! A small observer that checks the most important rules by itself.
#![allow(dead_code)] // not every test file uses everything

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use ugv_core::*;
use ugv_trace::*;

pub const MS: Nanos = 1_000_000;

/// What a run looked like from the outside.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Findings {
    pub stale_reads: u64,
    /// Placements over memory that may still be in use, as far as the code can know.
    pub early_reuse: u64,
    /// Placements over other placements.
    pub overlaps: u64,
    /// Placed resources that were destroyed although they may still be in use.
    pub early_unplace: u64,
    /// Writes that do not wait for reads on another queue.
    pub unordered_writes: u64,
    /// Slots of pinned resources that were freed before the end.
    pub pins_broken: u64,
    /// Slots that were freed although a command list uses them that is not submitted yet.
    pub taken_from_lists: u64,
    /// Submissions with a resource that was not recorded for this list since its last
    /// reset. A list without a number is reset when it is submitted.
    pub repeated: u64,
    /// Slots of earlier resources that new ones with the same `id` got.
    pub inherited: u64,
    /// Calls that no correct code makes.
    pub misuse: u64,
    /// Resources that were still dead a second after the grace period, counted from
    /// when the last recorded use was submitted or thrown away.
    pub lost: u64,
    /// Heaps and placements at the end.
    pub left: usize,
    /// The numbers below are not mistakes.
    pub seen: Seen,
}

/// How much a run contained.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// The most entries a maintenance step looked at before the first queue
    /// finished anything.
    pub examined_early: u64,
    pub placed: u64,
    pub revived: u64,
    pub zeroed: u64,
    pub failed: u64,
}

type List = (QueueId, Option<ListId>);

struct Range {
    heap: HeapId,
    start: u64,
    end: u64,
    /// The last use on each queue.
    used: BTreeMap<usize, u64>,
}

impl Range {
    fn overlaps(&self, heap: HeapId, start: u64, end: u64) -> bool {
        self.heap == heap && self.start < end && start < self.end
    }

    fn may_be_in_use(&self, finished: &[u64]) -> bool {
        let done = |queue: usize| finished.get(queue).copied().unwrap_or(0);
        self.used.iter().any(|(&queue, &point)| point > done(queue))
    }
}

#[derive(Default)]
struct State {
    found: Findings,
    grace: Nanos,
    /// All work the code can know to be finished.
    finished: Vec<u64>,
    first_queue_finished: bool,
    heaps: BTreeSet<HeapId>,
    live: BTreeMap<PlacementId, Range>,
    /// Destroyed placements that may still be in use.
    old: Vec<Range>,
    dead: BTreeMap<ResourceId, Nanos>,
    /// Uses that are recorded but not submitted.
    open: BTreeMap<List, BTreeSet<ResourceId>>,
    /// What the lists use that are not submitted, as the code reports it.
    held: BTreeMap<List, BTreeSet<(HeapId, u64)>>,
    /// Resources that never had a slot.
    fresh: BTreeSet<ResourceId>,
    pins: BTreeMap<ResourceId, u32>,
    ending: bool,
    /// What every list contains, and whether it was submitted.
    lists: BTreeMap<List, (BTreeSet<ResourceId>, bool)>,
    /// What the list contains that is being submitted.
    sent: BTreeSet<ResourceId>,
    /// Whose slot is where.
    owners: BTreeMap<(HeapId, u64), ResourceId>,
}

impl State {
    fn input(&mut self, at_ns: Nanos, input: &Input) {
        match *input {
            Input::FirstUse {
                id, queue, list, ..
            }
            | Input::WholeUpload { id, queue, list } => {
                self.open.entry((queue, list)).or_default().insert(id);
                let (contents, submitted) = self.lists.entry((queue, list)).or_default();
                if std::mem::take(submitted) {
                    contents.clear();
                }
                contents.insert(id);
            }
            Input::Submitted { queue, list, .. } | Input::Discarded { queue, list } => {
                self.held.remove(&(queue, list));
                self.sent.clear();
                if let Input::Submitted { .. } = input
                    && let Some((contents, submitted)) = self.lists.get_mut(&(queue, list))
                {
                    self.sent.clone_from(contents);
                    *submitted = true;
                }
                if list.is_none() || matches!(input, Input::Discarded { .. }) {
                    self.lists.remove(&(queue, list));
                }
                for id in self.open.remove(&(queue, list)).unwrap_or_default() {
                    if let Some(at) = self.dead.get_mut(&id) {
                        *at = at_ns;
                    }
                }
            }
            Input::ResourceCreated { id, .. } => {
                self.fresh.insert(id);
                self.pins.remove(&id);
            }
            Input::Pinned { id } => *self.pins.entry(id).or_default() += 1,
            Input::Unpinned { id } => {
                let count = self.pins.entry(id).or_default();
                *count = count.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn op(&mut self, op: &BackendOp) {
        match *op {
            BackendOp::HeapCreated { heap, .. } => {
                self.heaps.insert(heap);
            }
            BackendOp::HeapDestroyed { heap, .. } => {
                self.heaps.remove(&heap);
                self.old.retain(|r| r.heap != heap);
            }
            BackendOp::Placed {
                placement,
                heap,
                offset: start,
                bytes,
            } => {
                let end = start + bytes;
                let hit = |r: &Range| r.overlaps(heap, start, end);
                self.found.seen.placed += 1;
                self.found.early_reuse += u64::from(self.old.iter().any(hit));
                self.found.overlaps += u64::from(self.live.values().any(hit));
                let range = Range {
                    heap,
                    start,
                    end,
                    used: BTreeMap::new(),
                };
                self.live.insert(placement, range);
            }
            BackendOp::Unplaced { placement } => {
                let range = self.live.remove(&placement).unwrap();
                if range.may_be_in_use(&self.finished) {
                    self.found.early_unplace += 1;
                    self.old.push(range);
                }
            }
            BackendOp::Submitted {
                queue,
                point,
                ref accesses,
                ..
            } => {
                let mut repeated = false;
                for a in accesses {
                    let range = self.live.get_mut(&a.placement).unwrap();
                    range.used.insert(queue.0 as usize, point);
                    let owner = self.owners.get(&(range.heap, range.start));
                    repeated |= owner.is_none_or(|id| !self.sent.contains(id));
                }
                self.found.repeated += u64::from(repeated);
            }
            BackendOp::ZerosCopied {
                queue,
                point,
                heap,
                offset,
                bytes,
                ..
            } => {
                self.found.seen.zeroed += 1;
                for r in self.live.values_mut() {
                    if r.overlaps(heap, offset, offset + bytes) {
                        r.used.insert(queue.0 as usize, point);
                    }
                }
            }
            BackendOp::FenceReached { queue, .. } => {
                self.first_queue_finished |= queue == QueueId(0);
            }
            BackendOp::FenceObserved { ref finished, .. } => {
                self.finished = finished.to_vec();
                self.old.retain(|r| r.may_be_in_use(&self.finished));
            }
            BackendOp::StaleRead { .. } => self.found.stale_reads += 1,
            BackendOp::UnorderedWrite { .. } => self.found.unordered_writes += 1,
            BackendOp::Failed { error, .. } => match error {
                BackendError::Failed | BackendError::OutOfMemory => self.found.seen.failed += 1,
                _ => self.found.misuse += 1,
            },
            _ => {}
        }
    }

    fn outcome(&mut self, at_ns: Nanos, outcome: &Outcome) {
        match *outcome {
            Outcome::ResourceEnded { resource } => {
                self.dead.insert(resource, at_ns);
            }
            Outcome::SlotAllocated {
                resource,
                heap,
                offset,
                ..
            } => {
                self.owners.insert((heap, offset), resource);
                self.fresh.remove(&resource);
            }
            Outcome::ResourceRevived { resource } => {
                self.found.inherited += u64::from(self.fresh.contains(&resource));
                self.found.seen.revived += 1;
                self.dead.remove(&resource);
            }
            Outcome::SlotFreed {
                resource,
                heap,
                offset,
                ..
            } => {
                self.dead.remove(&resource);
                let pinned = self.pins.get(&resource).is_some_and(|n| *n > 0);
                self.found.pins_broken += u64::from(pinned && !self.ending);
                let held = self
                    .held
                    .values()
                    .any(|list| list.contains(&(heap, offset)));
                self.found.taken_from_lists += u64::from(held && !self.ending);
            }
            Outcome::SlotUsed {
                resource,
                queue,
                list,
                heap,
                offset,
            } => {
                self.found.inherited += u64::from(self.fresh.contains(&resource));
                let held = self.held.entry((queue, list)).or_default();
                held.insert((heap, offset));
            }
            Outcome::StepDone { examined } if !self.first_queue_finished => {
                let most = &mut self.found.seen.examined_early;
                *most = examined.max(*most);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Watch(Mutex<State>);

impl Observer for Watch {
    fn observe(&self, event: &Event) {
        let state = &mut *self.0.lock().unwrap();
        match &event.what {
            Observed::Op(op) => state.op(op),
            Observed::Input(input) => state.input(event.at_ns, input),
            Observed::Outcome(outcome) => state.outcome(event.at_ns, outcome),
            Observed::Begin(Stage::Finish) => {
                let limit = event.at_ns.saturating_sub(state.grace + 1000 * MS);
                let open: BTreeSet<_> = state.open.values().flatten().collect();
                let lost = state.dead.iter();
                let lost = lost.filter(|(id, at)| **at < limit && !open.contains(id));
                state.found.lost = lost.count() as u64;
                state.ending = true;
            }
            Observed::End(Stage::Finish) => {
                state.found.left = state.heaps.len() + state.live.len();
            }
            _ => {}
        }
    }
}

/// Replays `trace` against the code that `make` builds. Dead resources should be gone a
/// second after `grace`.
pub fn run_code(
    trace: &InputTrace,
    make: &Factory<'_>,
    grace: Nanos,
    faults: FaultPlan,
) -> (Findings, ReplaySummary) {
    let watch = Arc::new(Watch::default());
    watch.0.lock().unwrap().grace = grace;
    let config = ReplayConfig {
        faults,
        ..ReplayConfig::default()
    };
    let observers: [Arc<dyn Observer>; 1] = [watch.clone()];
    let summary = replay(trace, &config, make, &observers).unwrap();
    let found = watch.0.lock().unwrap().found.clone();
    (found, summary)
}

pub fn assert_clean(found: &Findings, context: &str) {
    let clean = Findings {
        seen: found.seen.clone(),
        ..Findings::default()
    };
    assert_eq!(*found, clean, "{context}");
}
