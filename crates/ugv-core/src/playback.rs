use crate::replay::MAX_QUEUES;
use crate::{
    Access, AccessKind, BackendOp, Clock, Journal, Nanos, Observed, Observer, PlacementId,
    ReplayError, Stage, VirtualClock,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use ugv_trace::{
    Content, HeapId, Input, Outcome, QueueId, Record, Recording, ResourceId, SubmissionId, UseKind,
};

/// Shows a recording to observers as if they had watched the code that made it.
///
/// No code runs: the operations on the backend are derived from the recorded
/// decisions.
///
/// * A slot counts as a placement from its allocation to its release, although the
///   release may come before the GPU has finished with it.
/// * If the recording does not say what a submission uses, it is taken to use
///   every slot that exists at that moment.
/// * If it does say so, a use belongs to the slot that the resource has when the use
///   is recorded, or else to the next one that it gets. That stays so if the slot is
///   freed before the submission, or the resource moves. There is one exception: if
///   the resource was dead, covered or released when the use was recorded, and loses
///   its slot before the code has revived it, the code had not heard of the use yet.
///   Then the use belongs to the next slot, if there is one before the submission.
/// * A completed fence counts as known to the code at that moment, and as proof
///   that all earlier work on the same queue is finished.
/// * Zeroing and waits between queues are not derived. So nothing is said about reads
///   of old contents or about writes that do not wait for a read.
/// * [`Stage::Finish`] comes at the end if the recording contains
///   [`shutdown`](Content::Shutdown), has its end and lost no records.
///
/// Returns the number of events. Fails before the first one if the recording has more
/// queues than [`replay`](crate::replay()) accepts, too.
pub fn play_back(
    recording: &Recording,
    observers: &[Arc<dyn Observer>],
) -> Result<u64, ReplayError> {
    let queues = recording.inputs.queues();
    if queues > MAX_QUEUES {
        return Err(ReplayError::TooManyQueues);
    }
    let queues = queues as usize;
    let clock = Arc::new(VirtualClock::new());
    let journal = Journal::new(clock.clone(), observers.to_vec());
    let contents = recording.contents();
    let mut player = Player {
        journal: &journal,
        now: 0,
        knows_uses: contents.contains(&Content::Uses),
        next_placement: 1,
        slots: BTreeMap::new(),
        by_resource: BTreeMap::new(),
        created: BTreeSet::new(),
        ended: BTreeSet::new(),
        gone: BTreeSet::new(),
        pending: vec![Vec::new(); queues],
        uses_of: BTreeMap::new(),
        points: vec![0; queues],
        finished: vec![0; queues],
        submissions: BTreeMap::new(),
    };
    for r in recording.records() {
        clock.sleep_until(r.at_ns);
        player.now = clock.now();
        journal.set_seq(r.seq);
        journal.add(Observed::Begin(Stage::Input));
        match &r.what {
            Record::Input(input) => {
                journal.add(Observed::Input(*input));
                player.input(input);
            }
            Record::Outcome(outcome) => player.outcome(outcome),
            Record::Other(_) => {}
        }
        journal.add(Observed::End(Stage::Input));
    }
    let whole = recording.complete && recording.inputs.dropped() == 0;
    if whole && contents.contains(&Content::Shutdown) {
        journal.add(Observed::Begin(Stage::Finish));
        journal.add(Observed::End(Stage::Finish));
    }
    Ok(journal.len())
}

/// A use that is recorded for the next submission.
#[derive(Clone)]
struct Use {
    resource: ResourceId,
    kind: AccessKind,
    placement: Option<PlacementId>,
    /// Belongs to the next slot that the resource gets.
    waits: bool,
    /// The code may not know of it yet.
    doubtful: bool,
}

struct Player<'a> {
    journal: &'a Journal,
    now: Nanos,
    knows_uses: bool,
    next_placement: u64,
    /// Slots that exist, by place.
    slots: BTreeMap<(HeapId, u64), PlacementId>,
    by_resource: BTreeMap<ResourceId, PlacementId>,
    /// Resources whose creation was seen.
    created: BTreeSet<ResourceId>,
    /// Resources that the code reported as dead.
    ended: BTreeSet<ResourceId>,
    /// Resources that the application covered or released.
    gone: BTreeSet<ResourceId>,
    /// Uses recorded for the next submission of each queue.
    pending: Vec<Vec<Use>>,
    /// The same by resource: the queue and the position in its list.
    uses_of: BTreeMap<ResourceId, Vec<(usize, usize)>>,
    points: Vec<u64>,
    finished: Vec<u64>,
    submissions: BTreeMap<(QueueId, SubmissionId), u64>,
}

impl Player<'_> {
    fn op(&self, op: BackendOp) {
        self.journal.add(Observed::Op(op));
    }

    fn input(&mut self, input: &Input) {
        match *input {
            Input::FirstUse { id, queue, kind } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                self.uses(queue, id, kind);
            }
            Input::WholeUpload { id, queue } => self.uses(queue, id, AccessKind::WriteAll),
            Input::Submitted { queue, submission } => self.submitted(queue, submission),
            Input::Discarded { queue } => {
                self.take_uses(queue.0 as usize);
            }
            Input::ResourceCreated { id, .. } => {
                // If this is another resource, the slot of the old one is not its slot.
                if !self.created.insert(id) || self.gone.contains(&id) {
                    self.by_resource.remove(&id);
                    self.wanted(id);
                }
            }
            Input::Covered { id, .. } | Input::Released { id } => {
                self.gone.insert(id);
            }
            Input::Uncovered { id, .. } => {
                self.gone.remove(&id);
            }
            Input::FenceCompleted {
                queue, submission, ..
            } => self.completed(queue, submission),
            _ => {}
        }
    }

    fn uses(&mut self, queue: QueueId, resource: ResourceId, kind: AccessKind) {
        let index = queue.0 as usize;
        let Some(pending) = self.pending.get_mut(index) else {
            return;
        };
        let placement = self.by_resource.get(&resource).copied();
        let places = self.uses_of.entry(resource).or_default();
        places.push((index, pending.len()));
        pending.push(Use {
            resource,
            kind,
            placement,
            waits: placement.is_none(),
            doubtful: self.ended.contains(&resource) || self.gone.contains(&resource),
        });
    }

    /// Ends the open uses of a queue and returns them.
    fn take_uses(&mut self, queue: usize) -> Vec<Use> {
        let uses = self.pending.get_mut(queue);
        let uses = uses.map(std::mem::take).unwrap_or_default();
        for resource in uses.iter().map(|u| u.resource) {
            if let Some(places) = self.uses_of.get_mut(&resource) {
                places.retain(|(q, _)| *q != queue);
                if places.is_empty() {
                    self.uses_of.remove(&resource);
                }
            }
        }
        uses
    }

    /// Runs `change` for every open use of a resource.
    fn change_uses(&mut self, resource: ResourceId, change: impl Fn(&mut Use)) {
        for &(queue, position) in self.uses_of.get(&resource).into_iter().flatten() {
            let uses = self.pending.get_mut(queue);
            if let Some(open) = uses.and_then(|uses| uses.get_mut(position)) {
                change(open);
            }
        }
    }

    /// Something shows that the resource is not given up any more.
    fn wanted(&mut self, resource: ResourceId) {
        self.ended.remove(&resource);
        self.gone.remove(&resource);
    }

    fn submitted(&mut self, queue: QueueId, submission: SubmissionId) {
        let index = queue.0 as usize;
        let Some(point) = self.points.get_mut(index) else {
            return;
        };
        let mut after = self.finished.clone();
        after[index] = *point;
        *point += 1;
        let point = *point;
        self.submissions.insert((queue, submission), point);
        let uses = self.take_uses(index);
        let known = uses.iter().filter_map(|u| {
            let (placement, kind) = (u.placement?, u.kind);
            Some(Access { placement, kind })
        });
        let assumed = self.slots.values().map(|&placement| Access {
            placement,
            kind: AccessKind::Touch,
        });
        let accesses = if self.knows_uses {
            known.collect()
        } else {
            assumed.collect()
        };
        self.op(BackendOp::Submitted {
            queue,
            point,
            accesses,
            after,
        });
        let value = point;
        self.op(BackendOp::Signaled {
            queue,
            value,
            point,
        });
    }

    fn completed(&mut self, queue: QueueId, submission: SubmissionId) {
        let Some(&point) = self.submissions.get(&(queue, submission)) else {
            return;
        };
        let finished = &mut self.finished[queue.0 as usize];
        if point <= *finished {
            return;
        }
        *finished = point;
        let value = point;
        self.op(BackendOp::FenceReached {
            queue,
            value,
            point,
            at_ns: self.now,
        });
        self.op(BackendOp::FenceObserved {
            queue,
            value,
            finished: self.finished.clone(),
        });
    }

    fn outcome(&mut self, outcome: &Outcome) {
        match *outcome {
            Outcome::HeapCreated { heap, pool, bytes } => {
                self.op(BackendOp::HeapCreated { heap, pool, bytes });
            }
            Outcome::HeapDestroyed { heap, bytes } => {
                self.op(BackendOp::HeapDestroyed { heap, bytes });
            }
            Outcome::SlotAllocated {
                resource,
                heap,
                offset,
                bytes,
            } => {
                let placement = PlacementId(self.next_placement);
                self.next_placement += 1;
                self.slots.insert((heap, offset), placement);
                self.by_resource.insert(resource, placement);
                self.wanted(resource);
                self.change_uses(resource, |open| {
                    if std::mem::take(&mut open.waits) {
                        open.placement = Some(placement);
                    }
                });
                self.op(BackendOp::Placed {
                    placement,
                    heap,
                    offset,
                    bytes,
                });
            }
            Outcome::SlotFreed {
                resource,
                heap,
                offset,
                ..
            } => {
                if let Some(placement) = self.slots.remove(&(heap, offset)) {
                    if self.by_resource.get(&resource) == Some(&placement) {
                        self.by_resource.remove(&resource);
                    }
                    self.change_uses(resource, |open| {
                        open.waits |= open.doubtful && open.placement == Some(placement);
                    });
                    self.op(BackendOp::Unplaced { placement });
                }
            }
            Outcome::ResourceEnded { resource } => {
                self.ended.insert(resource);
            }
            Outcome::ResourceRevived { resource } => {
                self.wanted(resource);
                self.change_uses(resource, |open| open.doubtful = false);
            }
            _ => {}
        }
        self.journal.add(Observed::Outcome(*outcome));
    }
}
