use crate::replay::MAX_QUEUES;
use crate::{
    Access, AccessKind, BackendOp, Clock, Journal, Nanos, Observed, Observer, PlacementId,
    ReplayError, Stage, VirtualClock,
};
use completions::Reach;
use plan::Plan;
use std::collections::BTreeMap;
use std::sync::Arc;
use ugv_trace::{Content, HeapId, Input, Outcome, QueueId, Record, Recording};

mod completions;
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
///   submitted with this number so far. But if there are several completions for several
///   lists with the same number, each finishes one list, in the order of the submissions,
///   and only [perhaps](BackendOp::PerhapsFinished) the others, too. A single one for
///   several lists is known to the code as the end of all, but the others are only certain
///   to be [finished](BackendOp::FenceReached) if later work on the queue is finished before
///   the recording ends or the number is used again, and the recording lost no records. Else
///   another completion can be missing.
/// * Lists count as one submission only if they follow each other on the queue. If the number
///   is used again after its earlier work was finished, in the order of the queue, and after
///   a completion that came when all of it was submitted, the new work has nothing to do with
///   it. If `delay_ns` was measured, it can still name the earlier work.
/// * If later work has the same number while the earlier work still runs, `delay_ns` tells
///   which work a completion is about: the submissions have to be at least 1 ms apart, and
///   the time may be off by a quarter of the distance. The times have to make sense
///   together: they name the submissions one after the other without a gap, and none more
///   often than it has lists. Nothing was measured if no work took 1 µs.
/// * If the times do not make sense, or tell nothing, each completion only finishes one more
///   list for certain, and perhaps everything that was submitted before it.
/// * The time can also be that from the first of several lists. So if no completion names the
///   last lists of a submission, the last one before it perhaps means them, too. It means them
///   for certain if it is the only one, later work is finished, and the recording lost no
///   records.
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
/// * no slot is named, and the newest slot of the resource was reported dead before the
///   use, but an older one was not. Then both are possible until the code revives the
///   resource;
/// * no slot is named, and the resource had none when the use was recorded, and before it
///   got one, memory was refused, something else was recorded about the resource, or any
///   work was submitted;
/// * no slot is named, and when the use was recorded, the resource had already lost a
///   newer slot than the one that it still had;
/// * no slot is named, the slot was freed before the submission, and right after the
///   submission, the resource gets another one or memory is refused. Then the program
///   perhaps looks for memory only when it submits;
/// * no slot is named, the slot was freed before the submission, and memory was refused
///   between the use and the submission. Then the program perhaps left the use out;
/// * the use has no list, and its slot is freed before the submission;
/// * a [`SlotUsed`](Outcome::SlotUsed) that was perhaps meant for the use says nothing,
///   because the resource has no such slot. Then every slot that the resource has at that
///   time or gets later is possible, until there is another name. The same goes for a use
///   that comes after it in the same list. If the resource has the slot, but the list has
///   no use of it, that concerns all uses of the resource without a name, and in all lists
///   those with the name of another slot, as they were perhaps changed. The same goes for
///   the uses of the owner in this list if the slot belongs to another resource. Each such
///   record is reported as [`NameIgnored`](BackendOp::NameIgnored);
/// * such a record names a slot that the resource has lost
///   ([`Misnamed::Lost`](crate::Misnamed::Lost)). Then the use can mean this one, too;
/// * the resource had lost all its slots when the use was recorded, nothing names a slot, and
///   it gets none. If the use was not left out, it means the slot that the resource lost last;
/// * the first name for a use comes after the submission, and the slot was allocated after
///   it, although the resource had one before or something else was submitted or recorded
///   about it in between. It names the slot for the next submission of the list for certain.
///   Without a list, a name is about the last work on the queue that uses the resource and was
///   not thrown away, and there is no next submission. So if that work was submitted and has
///   another slot by name, or was finished before this one was allocated, the record is
///   ignored, too ([`Misnamed::TooLate`](crate::Misnamed::TooLate)), and says nothing about
///   any other use.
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
    let gaps = recording.inputs.dropped() > 0 || recording.missing > 0;
    let reaches = completions::reaches(&records, gaps);
    let plan = contents
        .contains(&Content::Uses)
        .then(|| Plan::new(&records, &reaches, !whole));
    let mut player = Player {
        journal: &journal,
        now: 0,
        plan,
        next_placement: 1,
        slots: BTreeMap::new(),
        points: vec![0; queues],
        finished: vec![(0, 0); queues],
        reaches,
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
        let more = player.plan.as_mut().map(|plan| plan.after(at));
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
    /// How far each queue is for certain, and how far the code can know it to be.
    finished: Vec<(u64, u64)>,
    /// What the completions finish, by record.
    reaches: BTreeMap<usize, Reach>,
}

impl Player<'_> {
    fn op(&self, op: BackendOp) {
        self.journal.add(Observed::Op(op));
    }

    fn input(&mut self, at: usize, input: &Input) {
        match *input {
            Input::Submitted { queue, .. } => self.submitted(at, queue),
            Input::FenceCompleted { queue, .. } => {
                if let Some(reach) = self.reaches.remove(&at) {
                    self.completed(queue, reach);
                }
            }
            _ => {}
        }
    }

    fn submitted(&mut self, at: usize, queue: QueueId) {
        let index = queue.0 as usize;
        let mut after = self.known();
        let Some(point) = self.points.get_mut(index) else {
            return;
        };
        after[index] = *point;
        *point += 1;
        let point = *point;
        let assumed = self.slots.values().map(|&placement| Access {
            placement,
            kind: AccessKind::Touch,
        });
        let accesses = match &mut self.plan {
            Some(plan) => plan.submitted(at),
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

    fn completed(&mut self, queue: QueueId, reach: Reach) {
        let index = queue.0 as usize;
        let Some(&(reached, known)) = self.finished.get(index) else {
            return;
        };
        if reached < reach.certain {
            self.finished[index].0 = reach.certain;
            let point = reach.certain;
            self.op(BackendOp::FenceReached {
                queue,
                value: point,
                point,
                at_ns: self.now,
            });
        }
        if known < reach.known {
            self.finished[index].1 = reach.known;
            self.op(BackendOp::FenceObserved {
                queue,
                value: reach.known,
                finished: self.known(),
            });
        }
        if reached.max(reach.certain) < reach.perhaps {
            self.op(BackendOp::PerhapsFinished {
                queue,
                point: reach.perhaps,
                one_for_each: reach.one_for_each,
            });
        }
    }

    /// What the code can know to be finished on each queue.
    fn known(&self) -> Vec<u64> {
        self.finished.iter().map(|(_, known)| *known).collect()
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
