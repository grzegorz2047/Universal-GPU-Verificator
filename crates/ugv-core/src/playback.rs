use crate::replay::MAX_QUEUES;
use crate::{
    Access, AccessKind, BackendOp, Clock, Journal, Nanos, Observed, Observer, PlacementId,
    ReplayError, Stage, VirtualClock,
};
use plan::Plan;
use std::collections::BTreeMap;
use std::sync::Arc;
use ugv_trace::{Content, HeapId, Input, Outcome, QueueId, Record, Recording, SubmissionId};

mod plan;

/// Shows a recording to observers as if they had watched the code that made it.
///
/// No code runs: the operations on the backend are derived from the recorded
/// decisions.
///
/// * A slot counts as a placement from its allocation to its release, although the
///   release may come before the GPU has finished with it.
/// * If the recording does not say what a submission uses, it is taken to use
///   every slot that exists at that moment.
/// * If it does say so, each use belongs to a command list, and to the slot that
///   [`SlotUsed`](Outcome::SlotUsed) names. If nothing names one, it is the newest slot
///   that the resource has when the use is recorded, or the next one that it gets. A use
///   never goes to another resource that gets the same id later. A list that is
///   submitted again uses the same slots again.
/// * A completed fence counts as known to the code at that moment, and as proof
///   that all earlier work on the same queue is finished. It finishes what was
///   submitted with this number so far.
/// * Zeroing and waits between queues are not derived. So nothing is said about reads
///   of old contents or about writes that do not wait for earlier work.
/// * [`Stage::Finish`] comes at the end if the recording contains
///   [`shutdown`](Content::Shutdown), has its end and lost no records.
///
/// # What is certain and what is not
///
/// The recording is read as a whole first, because later records can tell what earlier
/// ones mean. The accesses of [`Submitted`](BackendOp::Submitted) are only those that are
/// certain and whose slots exist. All others follow as
/// [`UsesSlot`](BackendOp::UsesSlot): if the slot was freed before the submission; if it is
/// allocated later, and then the operation comes after the allocation; or if it is
/// [`Unclear`](crate::Unclear) whether the work uses the slot. That is so if
///
/// * records with and without a list are mixed on the queue. Then a use can belong to any
///   submission from its record to the first one after that of its own list;
/// * uses without a list were thrown away. They perhaps belong to the next submission
///   without a list, if there is one;
/// * no slot is named, and the resource gets further slots before the submission, or its
///   only one was dead, covered or released when the use was recorded and the code has not
///   revived it since. Then all these slots are possible. A resource that the application
///   covered or released is wanted again after the submission of a use that came later;
/// * no slot is named, and the resource had none when the use was recorded, and before it
///   got one, memory was refused, something else was recorded about the resource, or any
///   work was submitted;
/// * no slot is named, and when the use was recorded, the resource had already lost a
///   newer slot than the one that it still had;
/// * no slot is named, the slot was freed before the submission, and right after the
///   submission, the resource gets another one or memory is refused. Then the program
///   perhaps looks for memory only when it submits;
/// * the use has no list, and its slot is freed before the submission.
///
/// [`Recorded`](BackendOp::Recorded) and [`RecordedOver`](BackendOp::RecordedOver) tell
/// which slots have to stay for work that is not submitted yet, in the same way. They are
/// left out for slots that are not reported dead before the submission.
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
    let whole = recording.complete && recording.inputs.dropped() == 0;
    let records = recording.records();
    let plan = contents
        .contains(&Content::Uses)
        .then(|| Plan::new(&records, !whole));
    let mut player = Player {
        journal: &journal,
        now: 0,
        plan,
        next_placement: 1,
        slots: BTreeMap::new(),
        points: vec![0; queues],
        finished: vec![0; queues],
        submissions: BTreeMap::new(),
    };
    for (at, r) in records.iter().enumerate() {
        clock.sleep_until(r.at_ns);
        player.now = clock.now();
        journal.set_seq(r.seq);
        journal.add(Observed::Begin(Stage::Input));
        match r.what {
            Record::Input(input) => {
                journal.add(Observed::Input(input));
                player.input(at, &input);
            }
            Record::Outcome(outcome) => player.outcome(&outcome),
            Record::Other(_) => {}
        }
        let more = player.plan.as_mut().and_then(|plan| plan.ops.remove(&at));
        for op in more.into_iter().flatten() {
            player.op(op);
        }
        journal.add(Observed::End(Stage::Input));
    }
    if whole && contents.contains(&Content::Shutdown) {
        journal.add(Observed::Begin(Stage::Finish));
        journal.add(Observed::End(Stage::Finish));
    }
    Ok(journal.len())
}

struct Player<'a> {
    journal: &'a Journal,
    now: Nanos,
    /// What the work uses, if the recording says so.
    plan: Option<Plan>,
    next_placement: u64,
    /// Slots that exist, by place.
    slots: BTreeMap<(HeapId, u64), PlacementId>,
    points: Vec<u64>,
    finished: Vec<u64>,
    submissions: BTreeMap<(QueueId, SubmissionId), u64>,
}

impl Player<'_> {
    fn op(&self, op: BackendOp) {
        self.journal.add(Observed::Op(op));
    }

    fn input(&mut self, at: usize, input: &Input) {
        match *input {
            Input::Submitted {
                queue, submission, ..
            } => self.submitted(at, queue, submission),
            Input::FenceCompleted {
                queue, submission, ..
            } => self.completed(queue, submission),
            _ => {}
        }
    }

    fn submitted(&mut self, at: usize, queue: QueueId, submission: SubmissionId) {
        let index = queue.0 as usize;
        let Some(point) = self.points.get_mut(index) else {
            return;
        };
        let mut after = self.finished.clone();
        after[index] = *point;
        *point += 1;
        let point = *point;
        self.submissions.insert((queue, submission), point);
        let assumed = self.slots.values().map(|&placement| Access {
            placement,
            kind: AccessKind::Touch,
        });
        let accesses = match &mut self.plan {
            Some(plan) => plan.accesses.remove(&at).unwrap_or_default(),
            None => assumed.collect(),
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
                heap,
                offset,
                bytes,
                ..
            } => {
                let placement = PlacementId(self.next_placement);
                self.next_placement += 1;
                self.slots.insert((heap, offset), placement);
                self.op(BackendOp::Placed {
                    placement,
                    heap,
                    offset,
                    bytes,
                });
            }
            Outcome::SlotFreed { heap, offset, .. } => {
                if let Some(placement) = self.slots.remove(&(heap, offset)) {
                    self.op(BackendOp::Unplaced { placement });
                }
            }
            _ => {}
        }
        self.journal.add(Observed::Outcome(*outcome));
    }
}
