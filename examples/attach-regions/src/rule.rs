//! A rule for region allocators: an empty region is recycled soon.
//!
//! Rule 3 of `ugv` would ask for every dead resource to be reclaimed, but a region
//! allocator keeps dead resources until everything around them is dead, too. What
//! it does promise is this rule.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::{BackendOp, Event, Nanos, Observed, Observer, PlacementId, QueuePoints};
use ugv_judge::{CustomRule, Rule, Status, Violation};
use ugv_trace::{HeapId, Input, ListId, Outcome, QueueId, ResourceId};

/// The name of the rule in reports and settings.
pub const NAME: &str = "regions.recycle-empty";

#[derive(Default)]
struct Region {
    living: BTreeSet<ResourceId>,
    slots: usize,
    /// When the region could have been recycled, if it can be.
    idle_since: Option<Nanos>,
    blamed: bool,
}

#[derive(Default)]
struct State {
    regions: BTreeMap<HeapId, Region>,
    /// For each region, the last work of each queue in it, also when it is cleared.
    work: BTreeMap<HeapId, QueuePoints>,
    homes: BTreeMap<ResourceId, HeapId>,
    placements: BTreeMap<PlacementId, HeapId>,
    /// Uses that are recorded but not submitted, with the regions they can be in.
    recorded: BTreeMap<(QueueId, Option<ListId>), BTreeMap<ResourceId, BTreeSet<HeapId>>>,
    /// What fences have reached. The code can know, even if it does not ask.
    finished: QueuePoints,
    checks: u64,
    violations: Vec<Violation>,
}

/// Watches one run.
pub struct RecycleEmpty {
    within_ns: Nanos,
    state: Mutex<State>,
}

impl RecycleEmpty {
    /// The rule with its limit.
    pub fn new(within_ns: Nanos) -> Self {
        Self {
            within_ns,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn raise(points: &mut QueuePoints, queue: QueueId, point: u64) {
    let queue = queue.0 as usize;
    points.resize(points.len().max(queue + 1), 0);
    points[queue] = point;
}

impl State {
    fn input(&mut self, input: &Input) {
        match *input {
            Input::FirstUse {
                id, queue, list, ..
            }
            | Input::WholeUpload { id, queue, list } => {
                let uses = self.recorded.entry((queue, list)).or_default();
                uses.entry(id).or_default().extend(self.homes.get(&id));
            }
            Input::Submitted { queue, list, .. } | Input::Discarded { queue, list } => {
                self.recorded.remove(&(queue, list));
            }
            _ => {}
        }
    }

    fn op(&mut self, op: &BackendOp) {
        match op {
            BackendOp::Placed {
                placement, heap, ..
            } => {
                self.placements.insert(*placement, *heap);
            }
            BackendOp::Unplaced { placement } => {
                self.placements.remove(placement);
            }
            BackendOp::Submitted {
                queue,
                point,
                accesses,
                ..
            } => {
                for access in accesses {
                    if let Some(heap) = self.placements.get(&access.placement) {
                        raise(self.work.entry(*heap).or_default(), *queue, *point);
                    }
                }
            }
            BackendOp::ZerosCopied {
                queue, point, heap, ..
            } => raise(self.work.entry(*heap).or_default(), *queue, *point),
            BackendOp::HeapDestroyed { heap, .. } => {
                self.work.remove(heap);
            }
            BackendOp::FenceReached { queue, point, .. } => {
                raise(&mut self.finished, *queue, *point);
            }
            _ => {}
        }
    }

    fn outcome(&mut self, outcome: &Outcome) {
        match *outcome {
            Outcome::SlotAllocated { resource, heap, .. } => {
                self.homes.insert(resource, heap);
                for uses in self.recorded.values_mut() {
                    if let Some(heaps) = uses.get_mut(&resource) {
                        heaps.insert(heap);
                    }
                }
                let region = self.regions.entry(heap).or_default();
                region.living.insert(resource);
                region.slots += 1;
            }
            Outcome::SlotFreed { resource, heap, .. } => {
                // Another resource can have the name by now.
                if self.homes.get(&resource) == Some(&heap) {
                    self.homes.remove(&resource);
                }
                if let Some(region) = self.regions.get_mut(&heap) {
                    region.living.remove(&resource);
                    region.slots -= 1;
                    if region.slots == 0 {
                        // One region was emptied and came through in time.
                        self.checks += u64::from(!region.blamed);
                        self.regions.remove(&heap);
                    }
                }
            }
            Outcome::ResourceEnded { resource } => {
                if let Some(region) = self.region_of(resource) {
                    region.living.remove(&resource);
                }
            }
            Outcome::ResourceRevived { resource } => {
                if let Some(region) = self.region_of(resource) {
                    region.living.insert(resource);
                }
            }
            _ => {}
        }
    }

    fn region_of(&mut self, resource: ResourceId) -> Option<&mut Region> {
        self.regions.get_mut(self.homes.get(&resource)?)
    }

    /// Looks at the clock after each maintenance step.
    fn check(&mut self, event: &Event, within: Nanos) {
        let recorded = self.recorded.values().flat_map(BTreeMap::values);
        let recorded: BTreeSet<HeapId> = recorded.flatten().copied().collect();
        for (heap, region) in &mut self.regions {
            let work = self.work.get(heap).map_or(&[][..], |work| work);
            let finished = |(queue, point): (usize, &u64)| {
                *point <= self.finished.get(queue).copied().unwrap_or(0)
            };
            let idle = region.living.is_empty()
                && !recorded.contains(heap)
                && work.iter().enumerate().all(finished);
            if !idle {
                region.idle_since = None;
                continue;
            }
            let since = *region.idle_since.get_or_insert(event.at_ns);
            if event.at_ns - since > within && !region.blamed {
                region.blamed = true;
                self.violations.push(Violation {
                    rule: Rule::Custom(NAME),
                    kind: "dead and never recycled",
                    seq: event.seq,
                    at_ns: event.at_ns,
                    resource: None,
                    message: format!(
                        "everything in heap {} has been dead and unused for {} ms, but it was \
                         not recycled",
                        heap.0,
                        (event.at_ns - since) / 1_000_000
                    ),
                    recent: Vec::new(),
                });
            }
        }
    }
}

impl Observer for RecycleEmpty {
    fn observe(&self, event: &Event) {
        let mut state = self.lock();
        match &event.what {
            Observed::Input(input) => state.input(input),
            Observed::Op(op) => state.op(op),
            Observed::Outcome(outcome @ Outcome::StepDone { .. }) => {
                state.outcome(outcome);
                state.check(event, self.within_ns);
            }
            Observed::Outcome(outcome) => state.outcome(outcome),
            _ => {}
        }
    }
}

impl CustomRule for RecycleEmpty {
    fn name(&self) -> &'static str {
        NAME
    }

    fn verdict(&self) -> (Status, Vec<Violation>) {
        let state = self.lock();
        let status = match (state.violations.len() as u64, state.checks) {
            (0, 0) => Status::Skipped {
                why: "no region was recycled",
            },
            (0, checks) => Status::Passed { checks },
            (times, _) => Status::Broken { times },
        };
        (status, state.violations.clone())
    }
}
