use crate::replay::MAX_QUEUES;
use crate::{
    Access, AccessKind, BackendOp, Clock, Journal, Nanos, Observed, Observer, PlacementId,
    ReplayError, Stage, VirtualClock,
};
use std::collections::BTreeMap;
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
/// * A completed fence counts as known to the code at that moment, and as proof
///   that all earlier work on the same queue is finished.
/// * Zeroing and waits between queues are not derived.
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
        pending: vec![Vec::new(); queues],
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
    if contents.contains(&Content::Shutdown) {
        journal.add(Observed::Begin(Stage::Finish));
        journal.add(Observed::End(Stage::Finish));
    }
    Ok(journal.len())
}

struct Player<'a> {
    journal: &'a Journal,
    now: Nanos,
    knows_uses: bool,
    next_placement: u64,
    /// Slots that exist, by place.
    slots: BTreeMap<(HeapId, u64), PlacementId>,
    by_resource: BTreeMap<ResourceId, PlacementId>,
    /// Uses recorded for the next submission of each queue.
    pending: Vec<Vec<(ResourceId, AccessKind)>>,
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
                if let Some(pending) = self.pending.get_mut(queue.0 as usize) {
                    pending.clear();
                }
            }
            Input::FenceCompleted {
                queue, submission, ..
            } => self.completed(queue, submission),
            _ => {}
        }
    }

    fn uses(&mut self, queue: QueueId, id: ResourceId, kind: AccessKind) {
        if let Some(pending) = self.pending.get_mut(queue.0 as usize) {
            pending.push((id, kind));
        }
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
        // The slot counts, not the resource: a use can be recorded before the
        // memory for it is allocated.
        let pending = std::mem::take(&mut self.pending[index]);
        let known = pending.iter().filter_map(|(id, kind)| {
            let placement = *self.by_resource.get(id)?;
            Some(Access {
                placement,
                kind: *kind,
            })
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
                    self.op(BackendOp::Unplaced { placement });
                }
            }
            _ => {}
        }
        self.journal.add(Observed::Outcome(*outcome));
    }
}
