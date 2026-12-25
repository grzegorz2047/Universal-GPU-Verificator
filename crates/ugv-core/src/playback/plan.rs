//! Works out which slots the work in a recording uses.
//!
//! Some of that is only known later in the recording: which slot a use means, whether
//! the slot is freed before the submission, and whether anything is submitted after
//! something was thrown away. So this happens before the observers see anything.

use super::completions::Reach;
use crate::{Access, AccessKind, BackendOp, Nanos, PlacementId, Unclear};
use std::collections::{BTreeMap, BTreeSet};
use ugv_trace::{
    HeapId, Input, ListId, Outcome, QueueId, Record, Recorded, ResourceId, SubmissionId, UseKind,
};

mod names;
#[cfg(test)]
mod tests;

/// Later than every record.
const NEVER: usize = usize::MAX;

/// A command list of a queue, or everything without a list.
type List = (QueueId, Option<ListId>);

/// Submissions that use a slot which is allocated later, by the record of the allocation.
/// For each slot and queue, only the last one is needed.
type Later = BTreeMap<usize, BTreeMap<(PlacementId, QueueId, Option<Unclear>), usize>>;

/// What to show at which record, by the position of the record.
///
/// A list can have many uses and be submitted many times. So what a submission uses is
/// worked out when it is shown, and only its uses in general are kept.
pub(super) struct Plan {
    notes: Notes,
    later: Later,
    /// What the submission that was shown last uses besides its accesses.
    shown: Vec<BackendOp>,
    ops: BTreeMap<usize, Vec<BackendOp>>,
}

/// A slot. Its placement is its position in the order of all allocations, from 1.
struct Slot {
    resource: ResourceId,
    /// How many others had the id of the resource before.
    creation: u64,
    heap: HeapId,
    offset: u64,
    bytes: u64,
    /// The records at which it was allocated and freed.
    since: usize,
    freed: usize,
    /// The sequence number and the time of the record at which it was freed.
    freed_by: (u64, Nanos),
    /// The first record since then that reports the resource as dead.
    ended: usize,
    /// The code reported this one as dead, and not another slot of the resource.
    dead: bool,
    /// The last submission after the release that uses it.
    needed: usize,
    /// Who got the memory after the release, and at which record.
    taken: Option<(usize, ResourceId)>,
    /// The record at which the heap was destroyed with nobody else in the slot.
    heap_gone: usize,
}

impl Slot {
    fn overlaps(&self, other: &Self) -> bool {
        self.offset < other.offset.saturating_add(other.bytes)
            && other.offset < self.offset.saturating_add(self.bytes)
    }
}

/// A use of a resource by a command list.
struct Use {
    resource: ResourceId,
    /// How many others had the id of the resource before.
    creation: u64,
    kind: AccessKind,
    batch: usize,
    begin: usize,
    /// The next record about something that the application did.
    next_input: usize,
    /// The record at which the list was first submitted, or thrown away.
    end: usize,
    /// If it was perhaps not thrown away: the submission that it can belong to.
    perhaps_until: usize,
    /// The slots that it can mean if nothing names one.
    slots: Vec<PlacementId>,
    /// Slots that it can mean if the work uses memory that the resource had lost before, and
    /// why, if that is not because of a record that fits nowhere.
    lost_slots: Vec<PlacementId>,
    lost_why: Option<Unclear>,
    /// The slot that the resource lost last, if it had none any more when the use was recorded.
    had: Option<PlacementId>,
    /// One of `slots` that is older than the newest one, which was dead.
    older: Option<PlacementId>,
    /// The next slot of the resource is one of them.
    waiting: bool,
    /// The record since which it is not certain that it means all of them.
    unclear_since: usize,
    /// The first name that cannot be used and was perhaps meant for it. Then nothing else
    /// about the slot is certain, unless there is another name.
    misnamed: Option<usize>,
    /// Perhaps such a name was for a change of its slot. Then later names for changes do
    /// not tell either.
    lost: bool,
    /// The record after which a new slot of the resource is not the answer to the
    /// submission any more.
    answered: usize,
    /// Slots that the recording names, and where. The first one counts from the
    /// beginning, each other one from its record. `None` is one that is not known, and then
    /// it can be any of `slots`.
    named: Vec<(usize, Option<PlacementId>)>,
}

/// The uses of a command list, from its first record to its last.
struct Batch {
    list: List,
    /// By resource and creation.
    uses: BTreeMap<(ResourceId, u64), Vec<usize>>,
    submitted: bool,
    /// The number of the first submission, and its position on the queue.
    number: Option<SubmissionId>,
    point: u64,
}

struct Submission {
    at: usize,
    queue: QueueId,
    point: u64,
    /// The list that is submitted.
    batch: Option<usize>,
    /// Uses that perhaps belong to it, too.
    perhaps: Vec<(usize, Unclear)>,
}

/// Goes through the records once and notes everything about uses and slots.
#[derive(Default)]
struct Notes {
    /// Queues of which some records name a list and some do not.
    mixed: BTreeSet<QueueId>,
    /// The recording has records of the type `slot-used`.
    names_slots: bool,
    /// The recording is cut off, or records are missing.
    unfinished: bool,
    slots: Vec<Slot>,
    /// Slots that exist, by place and by the id of the resource, the newest last.
    placed: BTreeMap<(HeapId, u64), PlacementId>,
    slots_of: BTreeMap<ResourceId, Vec<PlacementId>>,
    /// The newest slot of each resource, even if it was freed.
    latest: BTreeMap<ResourceId, PlacementId>,
    /// The last slot that a resource has lost in each place, and the last one of all.
    lost: BTreeMap<(ResourceId, u64, HeapId, u64), PlacementId>,
    lost_last: BTreeMap<(ResourceId, u64), PlacementId>,
    /// The last record at which each heap was destroyed.
    heaps_gone: BTreeMap<HeapId, usize>,
    /// Resources whose creation was seen, with the number of others that had the id.
    created: BTreeMap<ResourceId, u64>,
    /// Resources that the code reported as dead.
    ended: BTreeSet<ResourceId>,
    /// Resources that the application covered or, if true, released, and where.
    gone: BTreeMap<ResourceId, (usize, bool)>,
    uses: Vec<Use>,
    batches: Vec<Batch>,
    /// The current batch of every list. If it was submitted, it can be submitted again.
    lists: BTreeMap<List, usize>,
    /// The batches without a list that use a resource, for each queue, if names matter.
    without_list: BTreeMap<(QueueId, ResourceId, u64), Vec<usize>>,
    /// Uses for which it matters what else happens to their resource.
    open: BTreeMap<ResourceId, Vec<usize>>,
    /// Those whose resource has no slot, or had none at the submission, until memory is
    /// refused or other work is submitted.
    without_slot: Vec<usize>,
    /// The last record at which memory was refused.
    refused_at: Option<usize>,
    /// Uses that perhaps belong to the next submission of the queue.
    perhaps: BTreeMap<QueueId, Vec<usize>>,
    /// Uses for which nothing has named a slot, without a list only those of the last work,
    /// and the slot that was named last. Nothing stays here without uses.
    unnamed: BTreeMap<(List, ResourceId, u64), Vec<usize>>,
    last_named: BTreeMap<(List, ResourceId, u64), (usize, Option<PlacementId>)>,
    /// The lists in which each slot of a resource was named, perhaps not as the last one.
    named_in: BTreeMap<(ResourceId, u64), BTreeMap<PlacementId, BTreeSet<List>>>,
    /// The same uses for each resource.
    unnamed_of: BTreeMap<ResourceId, Vec<usize>>,
    /// Lists and resources with a name that cannot be used, perhaps for a use that is
    /// still to come. If the resource had such a slot before, this is it.
    misnamed: BTreeMap<(List, ResourceId), Option<PlacementId>>,
    names_ignored: Vec<(usize, BackendOp)>,
    points: BTreeMap<QueueId, u64>,
    /// How far each queue was finished for certain, and since which record.
    finished: BTreeMap<QueueId, Vec<(u64, usize)>>,
    submissions: Vec<Submission>,
    /// The sequence number and the time of the current record.
    now: (u64, Nanos),
}

impl Plan {
    pub fn new(
        records: &[Recorded<Record>],
        reaches: &BTreeMap<usize, Reach>,
        unfinished: bool,
    ) -> Self {
        let mut notes = Notes {
            unfinished,
            ..Notes::default()
        };
        notes.look_ahead(records);
        for (at, record) in records.iter().enumerate() {
            notes.now = (record.seq, record.at_ns.max(notes.now.1));
            if let (Record::Input(Input::FenceCompleted { queue, .. }), Some(reach)) =
                (&record.what, reaches.get(&at))
            {
                notes.finished(at, *queue, reach.certain);
            }
            match &record.what {
                Record::Input(input) => notes.input(at, input),
                Record::Outcome(outcome) => notes.outcome(at, outcome),
                Record::Other(_) => {}
            }
        }
        notes.add_uses_without_memory();
        notes.add_uses_of_mixed_lists();
        let later = notes.uses_of_freed_and_later_slots();
        notes.who_took_the_memory(records);
        let mut plan = Self {
            later,
            shown: Vec::new(),
            ops: BTreeMap::new(),
            notes: Notes::default(),
        };
        for (at, op) in std::mem::take(&mut notes.names_ignored) {
            plan.add(at, op);
        }
        notes.recorded_uses(&mut plan);
        plan.notes = notes;
        plan
    }

    fn add(&mut self, at: usize, op: BackendOp) {
        self.ops.entry(at).or_default().push(op);
    }

    /// What a submission uses for certain, in slots that exist then.
    pub fn submitted(&mut self, at: usize) -> Vec<Access> {
        let submissions = &self.notes.submissions;
        let Ok(found) = submissions.binary_search_by_key(&at, |s| s.at) else {
            return Vec::new();
        };
        let submission = &submissions[found];
        let (accesses, elsewhere) = self.notes.used_by(submission);
        for (placement, unclear) in elsewhere {
            if self.notes.slots[index(placement)].since < submission.at {
                let op = self.notes.uses_slot(submission, placement, unclear);
                self.shown.push(op);
            }
        }
        accesses
    }

    /// What to show after everything else that belongs to a record.
    pub fn after(&mut self, at: usize) -> Vec<BackendOp> {
        let mut ops = std::mem::take(&mut self.shown);
        for ((placement, _, unclear), s) in self.later.remove(&at).into_iter().flatten() {
            let submission = &self.notes.submissions[s];
            ops.push(self.notes.uses_slot(submission, placement, unclear));
        }
        ops.extend(self.ops.remove(&at).into_iter().flatten());
        ops
    }
}

fn index(placement: PlacementId) -> usize {
    placement.0 as usize - 1
}

impl Notes {
    fn look_ahead(&mut self, records: &[Recorded<Record>]) {
        let mut seen: [BTreeSet<QueueId>; 2] = Default::default();
        for record in records {
            let (queue, list) = match record.what {
                Record::Input(
                    Input::FirstUse { queue, list, .. }
                    | Input::WholeUpload { queue, list, .. }
                    | Input::Submitted { queue, list, .. }
                    | Input::Discarded { queue, list },
                ) => (queue, list),
                Record::Outcome(Outcome::SlotUsed { queue, list, .. }) => {
                    self.names_slots = true;
                    (queue, list)
                }
                _ => continue,
            };
            seen[usize::from(list.is_some())].insert(queue);
        }
        self.mixed = seen[0].intersection(&seen[1]).copied().collect();
    }

    fn input(&mut self, at: usize, input: &Input) {
        if let Some(open) = self.uses.last_mut() {
            open.next_input = open.next_input.min(at);
        }
        match *input {
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                self.uses(at, (queue, list), id, kind);
            }
            Input::WholeUpload { id, queue, list } => {
                self.uses(at, (queue, list), id, AccessKind::WriteAll);
            }
            Input::Submitted {
                queue,
                submission,
                list,
            } => {
                self.other_work(at, queue, submission);
                self.submitted(at, (queue, list), submission);
            }
            Input::Discarded { queue, list } => self.discarded(at, (queue, list)),
            Input::ResourceCreated { id, .. } => {
                self.something_about(at, id);
                let released = self.gone.get(&id).is_some_and(|(_, released)| *released);
                let creation = match self.created.get(&id) {
                    Some(before) => before + 1,
                    None => u64::from(released),
                };
                self.created.insert(id, creation);
                // If this is another resource, the slots and uses of the old one are
                // not its own.
                if creation > 0 {
                    self.open.remove(&id);
                    self.wanted(id);
                }
            }
            Input::Covered { id, .. } => {
                self.something_about(at, id);
                self.gone.entry(id).or_insert((at, false));
            }
            Input::Released { id } => {
                self.something_about(at, id);
                self.gone.insert(id, (at, true));
            }
            Input::Uncovered { id, .. } => {
                self.something_about(at, id);
                self.gone.remove(&id);
            }
            Input::RangeAssigned { id, .. } | Input::Pinned { id } | Input::Unpinned { id } => {
                self.something_about(at, id);
            }
            Input::OutOfMemory { .. } => self.refused(at),
            _ => {}
        }
    }

    /// If a resource has not got a slot for its uses by now, a slot that comes later can
    /// have another reason.
    fn refused(&mut self, at: usize) {
        self.refused_at = Some(at);
        for i in std::mem::take(&mut self.without_slot) {
            let open = &mut self.uses[i];
            if open.slots.is_empty() || open.waiting {
                open.doubt_since(at);
            }
        }
    }

    /// The same if work is submitted. But a program can hand in several lists, or work for
    /// several queues, before it looks for the memory of the first.
    fn other_work(&mut self, at: usize, queue: QueueId, number: SubmissionId) {
        let mut waiting = std::mem::take(&mut self.without_slot);
        waiting.retain(|&i| {
            let open = &mut self.uses[i];
            let batch = &self.batches[open.batch];
            let same = batch.list.0 != queue || batch.number == Some(number);
            if batch.submitted && same && open.waiting {
                return true;
            }
            if batch.submitted {
                open.answered = at.min(open.answered);
            } else if open.slots.is_empty() {
                open.doubt_since(at);
            }
            false
        });
        // A program can use one number for everything. Then the old ones are over.
        let old = waiting.len().saturating_sub(4096);
        waiting.drain(..old);
        self.without_slot = waiting;
    }

    /// The code had time to give the resource memory, and did not. So it may have left
    /// out the uses that were recorded before this.
    fn something_about(&mut self, at: usize, id: ResourceId) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        open.retain(|&i| {
            let open = &mut self.uses[i];
            if open.slots.is_empty() {
                open.doubt_since(at);
            }
            if open.end != NEVER {
                open.answered = at.min(open.answered);
            }
            // What was submitted with a slot does not get another one any more.
            open.slots.is_empty() || open.end == NEVER
        });
    }

    /// Something shows that the resource is not given up any more.
    fn wanted(&mut self, id: ResourceId) {
        self.ended.remove(&id);
        self.gone.remove(&id);
    }

    /// The newest slot of the resource that has an id now.
    fn newest(&self, id: ResourceId) -> Option<PlacementId> {
        let newest = *self.slots_of.get(&id)?.last()?;
        let creation = self.created.get(&id).copied().unwrap_or(0);
        (self.slots[index(newest)].creation == creation).then_some(newest)
    }

    /// The newest slot before a dead one that is not dead itself.
    fn alive_before(&self, newest: PlacementId) -> Option<PlacementId> {
        let slot = &self.slots[index(newest)];
        let of_id = self.slots_of.get(&slot.resource).filter(|_| slot.dead);
        let alive = |other: &&PlacementId| {
            let other = &self.slots[index(**other)];
            other.creation == slot.creation && !other.dead
        };
        of_id?.iter().rev().find(alive).copied()
    }

    fn uses(&mut self, at: usize, list: List, resource: ResourceId, kind: AccessKind) {
        self.something_about(at, resource);
        let current = self.lists.get(&list).copied();
        let current = current.filter(|batch| !self.batches[*batch].submitted);
        let batch = current.unwrap_or_else(|| {
            self.batches.push(Batch {
                list,
                uses: BTreeMap::new(),
                submitted: false,
                number: None,
                point: 0,
            });
            self.batches.len() - 1
        });
        self.lists.insert(list, batch);
        let slot = self.newest(resource);
        // Then the code may not have heard of the use when it frees this slot, or may keep
        // the slot only for older work.
        let given_up = self.ended.contains(&resource)
            || self.gone.contains_key(&resource)
            || slot != self.latest.get(&resource).copied();
        let older = slot.and_then(|slot| self.alive_before(slot));
        let creation = self.created.get(&resource).copied().unwrap_or(0);
        let had = self.lost_last.get(&(resource, creation)).copied();
        let i = self.uses.len();
        self.uses.push(Use {
            resource,
            creation,
            kind,
            batch,
            begin: at,
            next_input: NEVER,
            end: NEVER,
            perhaps_until: 0,
            slots: older.into_iter().chain(slot).collect(),
            lost_slots: Vec::new(),
            lost_why: None,
            had: had.filter(|_| slot.is_none()),
            older,
            waiting: slot.is_none() || given_up,
            unclear_since: if slot.is_some() && given_up {
                at
            } else {
                NEVER
            },
            misnamed: None,
            lost: false,
            answered: NEVER,
            named: Vec::new(),
        });
        let owner = (resource, creation);
        let uses = self.batches[batch].uses.entry(owner).or_default();
        let first = uses.is_empty();
        uses.push(i);
        let uses = &self.uses;
        let open = self.open.entry(resource).or_default();
        if open.len() >= 64 {
            // Submitted long ago, so the memory for it will not come any more.
            open.retain(|other| uses[*other].end == NEVER);
        }
        open.push(i);
        if slot.is_none() {
            self.without_slot.push(i);
        }
        if self.names_slots {
            if first && list.1.is_none() {
                let work = self.without_list.entry((list.0, resource, creation));
                work.or_default().push(batch);
            }
            let unnamed = self.unnamed.entry((list, resource, creation));
            let unnamed = unnamed.or_default();
            if first && (list.1.is_none() || unnamed.len() >= 64) {
                unnamed.clear();
            }
            unnamed.push(i);
            self.unnamed_of.entry(resource).or_default().push(i);
            if let Some(&lost) = self.misnamed.get(&(list, resource)) {
                self.perhaps_misnamed(i, at);
                self.can_mean_lost(i, lost);
            }
        }
    }

    fn submitted(&mut self, at: usize, list: List, submission: SubmissionId) {
        let (queue, number) = list;
        let point = self.points.entry(queue).or_default();
        *point += 1;
        let point = *point;
        let mixed = self.mixed.contains(&queue);
        let mut perhaps = Vec::new();
        if number.is_none() || mixed {
            let why = if mixed {
                Unclear::MixedLists
            } else {
                Unclear::Discarded
            };
            for i in self.perhaps.remove(&queue).unwrap_or_default() {
                self.uses[i].perhaps_until = at;
                perhaps.push((i, why));
            }
        }
        let batch = self.lists.get(&list).copied();
        if let Some(batch) = batch {
            let again = std::mem::replace(&mut self.batches[batch].submitted, true);
            if !again {
                self.batches[batch].number = Some(submission);
                self.batches[batch].point = point;
                self.end(at, batch, mixed);
            }
            if number.is_none() {
                self.lists.remove(&list);
            }
        }
        self.submissions.push(Submission {
            at,
            queue,
            point,
            batch,
            perhaps,
        });
    }

    fn discarded(&mut self, at: usize, list: List) {
        let batch = self.lists.remove(&list);
        let Some(batch) = batch.filter(|batch| !self.batches[*batch].submitted) else {
            return;
        };
        let mixed = self.mixed.contains(&list.0);
        for &i in self.batches[batch].uses.values().flatten() {
            // It is over, also if the resource gets a slot later.
            self.uses[i].waiting = false;
        }
        self.forget_unnamed(list, batch);
        self.end(at, batch, list.1.is_none() || mixed);
    }

    /// Notes how far a queue is after a record.
    fn finished(&mut self, at: usize, queue: QueueId, point: u64) {
        let finished = self.finished.entry(queue).or_default();
        if finished.last().is_none_or(|(last, _)| *last < point) {
            finished.push((point, at));
        }
    }

    /// The first submission of a batch, or its end without one. If something is not
    /// certain about that, the uses can belong to the `next` submission.
    fn end(&mut self, at: usize, batch: usize, next: bool) {
        let submitted = self.batches[batch].submitted;
        let list = self.batches[batch].list;
        self.forget_misnamed(list);
        let certain = submitted && !next;
        for i in self.batches[batch].uses.clone().into_values().flatten() {
            let last = self.uses[i].slots.last();
            let without = last.is_some_and(|slot| self.slots[index(*slot)].freed != NEVER);
            let open = &mut self.uses[i];
            open.end = at;
            if let Some(refused) = self.refused_at.filter(|at| without && *at > open.begin) {
                // It has lost its slot and got no other, so the code perhaps left it out.
                open.doubt_since(refused);
            }
            if next {
                self.perhaps.entry(list.0).or_default().push(i);
                open.perhaps_until = if self.unfinished { NEVER } else { 0 };
            }
            if open.waiting {
                // The code may look for memory only now.
                open.doubt_since(at);
                if submitted {
                    self.without_slot.push(i);
                }
            } else if submitted && without {
                // The same, but then the slot that it had until now is not the one. There
                // is no sign of that until the resource gets the next one or none.
                open.waiting = true;
                self.without_slot.push(i);
            } else if let Some(others) = self.open.get_mut(&open.resource) {
                others.retain(|other| *other != i);
            }
            // The code has recorded the use, so it knows that the resource is wanted.
            let gone = self.gone.get(&open.resource);
            if certain && gone.is_some_and(|(since, _)| *since < open.begin) {
                self.gone.remove(&open.resource);
            }
        }
    }

    fn outcome(&mut self, at: usize, outcome: &Outcome) {
        match *outcome {
            Outcome::SlotAllocated {
                resource,
                heap,
                offset,
                bytes,
            } => {
                let first = self.newest(resource).is_none();
                self.slots.push(Slot {
                    resource,
                    creation: self.created.get(&resource).copied().unwrap_or(0),
                    heap,
                    offset,
                    bytes: bytes.max(1),
                    since: at,
                    freed: NEVER,
                    freed_by: (0, 0),
                    ended: NEVER,
                    dead: false,
                    needed: 0,
                    taken: None,
                    heap_gone: NEVER,
                });
                let slot = PlacementId(self.slots.len() as u64);
                self.placed.insert((heap, offset), slot);
                self.slots_of.entry(resource).or_default().push(slot);
                self.latest.insert(resource, slot);
                self.another_slot(resource, slot, first);
            }
            Outcome::SlotFreed { heap, offset, .. } => {
                if let Some(slot) = self.placed.remove(&(heap, offset)) {
                    let freed = &mut self.slots[index(slot)];
                    freed.freed = at;
                    freed.freed_by = self.now;
                    let owner = (freed.resource, freed.creation);
                    self.lost.insert((owner.0, owner.1, heap, offset), slot);
                    self.lost_last.insert(owner, slot);
                    if let Some(slots) = self.slots_of.get_mut(&freed.resource) {
                        slots.retain(|other| *other != slot);
                    }
                }
            }
            Outcome::HeapDestroyed { heap, .. } => {
                self.heaps_gone.insert(heap, at);
            }
            Outcome::ResourceEnded { resource } => {
                self.something_about(at, resource);
                self.ended.insert(resource);
                let slots = self.slots_of.get(&resource).into_iter().flatten();
                if let Some(slot) = slots.rev().find(|slot| !self.slots[index(**slot)].dead) {
                    self.slots[index(*slot)].dead = true;
                }
                for slot in self.slots_of.get(&resource).into_iter().flatten() {
                    let ended = &mut self.slots[index(*slot)].ended;
                    *ended = at.min(*ended);
                }
            }
            Outcome::ResourceRevived { resource } => {
                self.something_about(at, resource);
                self.wanted(resource);
                let newest = self.newest(resource);
                if let Some(newest) = newest {
                    self.slots[index(newest)].dead = false;
                }
                for &i in self.open.get(&resource).into_iter().flatten() {
                    let open = &mut self.uses[i];
                    // The code keeps the slot for the use, or had not given it up.
                    if open.waiting && newest.is_some() && open.slots.last() == newest.as_ref() {
                        open.waiting = false;
                        let older = open.older.take();
                        open.slots.retain(|slot| Some(*slot) != older);
                        if open.slots.len() == 1 {
                            open.unclear_since = NEVER;
                        }
                    }
                }
            }
            Outcome::SlotUsed {
                resource,
                queue,
                list,
                heap,
                offset,
            } => self.slot_named(at, (queue, list), resource, (heap, offset)),
            _ => {}
        }
    }

    fn another_slot(&mut self, resource: ResourceId, slot: PlacementId, first: bool) {
        let at = self.slots[index(slot)].since;
        let mut wanted = first;
        if let Some(open) = self.open.get_mut(&resource) {
            open.retain(|i| {
                let open = &mut self.uses[*i];
                let submitted = open.end != NEVER;
                if std::mem::take(&mut open.waiting) {
                    wanted = true;
                    if !open.slots.is_empty() {
                        open.doubt_since(at);
                    }
                } else if submitted {
                    return false;
                } else {
                    // The code may have changed the recorded work, or not.
                    open.doubt_since(at);
                }
                open.slots.push(slot);
                !submitted
            });
        }
        // Otherwise it was only moved. That happens to dead ones, too.
        if wanted {
            self.wanted(resource);
        }
    }

    /// Work was submitted for a resource that had lost its memory and got no other. If the use
    /// was not left out, the work uses what the resource had before.
    fn add_uses_without_memory(&mut self) {
        for open in &mut self.uses {
            let submitted = open.end != NEVER && self.batches[open.batch].submitted;
            if !submitted || !open.slots.is_empty() || !open.lost_slots.is_empty() {
                continue;
            }
            if let Some(slot) = open.had {
                open.lost_slots.push(slot);
                open.lost_why = open.misnamed_at_all().then_some(Unclear::WrongName);
                open.lost_why = open.lost_why.or(Some(Unclear::NoSlotLeft));
            }
        }
    }

    /// Where lists are mixed, a use can also be part of the submissions between its
    /// record and that of its own list. That matters only if a slot is freed before.
    fn add_uses_of_mixed_lists(&mut self) {
        if self.mixed.is_empty() {
            return;
        }
        let mut of_queue: BTreeMap<QueueId, Vec<usize>> = BTreeMap::new();
        for (i, submission) in self.submissions.iter().enumerate() {
            of_queue.entry(submission.queue).or_default().push(i);
        }
        for (i, open) in self.uses.iter().enumerate() {
            let queue = self.batches[open.batch].list.0;
            if !self.mixed.contains(&queue) {
                continue;
            }
            let submissions = of_queue.get(&queue).map_or(&[][..], Vec::as_slice);
            let mut meant = Vec::new();
            open.meant_at(NEVER, |slot, _| meant.push(slot));
            for slot in meant {
                let freed = self.slots[index(slot)].freed;
                if freed >= open.end {
                    continue;
                }
                let next = submissions.partition_point(|s| self.submissions[*s].at < freed);
                let around = next.saturating_sub(1)..submissions.len().min(next + 1);
                for &s in &submissions[around] {
                    let submission = &mut self.submissions[s];
                    if (open.begin..open.end).contains(&submission.at) {
                        submission.perhaps.push((i, Unclear::MixedLists));
                    }
                }
            }
        }
    }

    /// What a submission uses for certain in slots that exist then, and the rest.
    fn used_by(
        &self,
        submission: &Submission,
    ) -> (Vec<Access>, BTreeMap<PlacementId, Option<Unclear>>) {
        let at = submission.at;
        let mixed = self.mixed.contains(&submission.queue);
        let mixed = mixed.then_some(Unclear::MixedLists);
        let uses = |batch: usize| self.batches[batch].uses.values().flatten();
        let own = submission.batch.into_iter().flat_map(uses);
        let own = own.map(|i| (*i, mixed));
        let perhaps = submission.perhaps.iter().map(|(i, why)| (*i, Some(*why)));
        let mut accesses: Vec<Access> = Vec::new();
        let mut elsewhere: BTreeMap<PlacementId, Option<Unclear>> = BTreeMap::new();
        for (i, why) in perhaps.chain(own) {
            let open = &self.uses[i];
            let kind = open.kind;
            let no_list = self.batches[open.batch].list.1.is_none();
            open.meant_at(at, |placement, doubt| {
                let slot = &self.slots[index(placement)];
                let freed = slot.freed < at;
                let unclear = why
                    .or(doubt)
                    .or((no_list && freed).then_some(Unclear::NoList));
                if unclear.is_none() && !freed && slot.since < at {
                    accesses.push(Access { placement, kind });
                    return;
                }
                let before = elsewhere.entry(placement).or_insert(unclear);
                // One certain use is enough.
                *before = before.and(unclear);
            });
        }
        if !elsewhere.is_empty() {
            for access in &accesses {
                elsewhere.remove(&access.placement);
            }
        }
        (accesses, elsewhere)
    }

    /// Notes until when slots are needed after their release. Returns the uses of slots
    /// that are allocated only after the submission.
    fn uses_of_freed_and_later_slots(&mut self) -> Later {
        let mut later = Later::new();
        for s in 0..self.submissions.len() {
            let submission = &self.submissions[s];
            let (at, queue) = (submission.at, submission.queue);
            for (placement, unclear) in self.used_by(submission).1 {
                let slot = &mut self.slots[index(placement)];
                if slot.freed < at {
                    slot.needed = at;
                } else if slot.since > at {
                    let uses = later.entry(slot.since).or_default();
                    uses.insert((placement, queue, unclear), s);
                }
            }
        }
        later
    }

    /// For slots that are used after their release: finds out who got the memory.
    fn who_took_the_memory(&mut self, records: &[Recorded<Record>]) {
        let freed = self.slots.iter().enumerate();
        let freed = freed.filter(|(_, slot)| slot.needed > slot.freed);
        let freed: BTreeMap<usize, usize> = freed.map(|(i, slot)| (slot.freed, i)).collect();
        let Some(first) = freed.keys().next().copied() else {
            return;
        };
        let mut next = self.slots.partition_point(|slot| slot.since < first);
        let mut free: BTreeMap<HeapId, Vec<usize>> = BTreeMap::new();
        for (at, record) in records.iter().enumerate().skip(first) {
            match record.what {
                Record::Outcome(Outcome::SlotFreed { heap, .. }) => {
                    if let Some(i) = freed.get(&at) {
                        free.entry(heap).or_default().push(*i);
                    }
                }
                Record::Outcome(Outcome::SlotAllocated { heap, .. }) => {
                    let new = next;
                    next += 1;
                    let Some(free) = free.get_mut(&heap) else {
                        continue;
                    };
                    free.retain(|&i| {
                        let (old, new) = (&self.slots[i], &self.slots[new]);
                        let same = (old.resource, old.creation) == (new.resource, new.creation);
                        let taken = old.overlaps(new) && !same;
                        let (needed, by) = (old.needed, new.resource);
                        if taken {
                            self.slots[i].taken = Some((at, by));
                        }
                        !taken && needed > at
                    });
                }
                Record::Outcome(Outcome::HeapDestroyed { heap, .. }) => {
                    for i in free.remove(&heap).unwrap_or_default() {
                        self.slots[i].heap_gone = at;
                    }
                }
                _ => {}
            }
        }
    }

    fn uses_slot(
        &self,
        submission: &Submission,
        placement: PlacementId,
        unclear: Option<Unclear>,
    ) -> BackendOp {
        let at = submission.at;
        let slot = &self.slots[index(placement)];
        let taken_by = slot.taken.filter(|(when, _)| *when < at);
        BackendOp::UsesSlot {
            queue: submission.queue,
            point: submission.point,
            placement,
            resource: slot.resource,
            heap: slot.heap,
            offset: slot.offset,
            bytes: slot.bytes,
            taken_by: taken_by.map(|(_, by)| by),
            heap_gone: slot.heap_gone < at,
            unclear,
        }
    }

    /// Notes which slots have to stay for work that is not submitted. That is needed
    /// only for those that are reported dead before the submission.
    fn recorded_uses(&self, plan: &mut Plan) {
        type Until = (usize, PlacementId, Option<Unclear>, usize);
        let mut recorded: BTreeMap<Until, usize> = BTreeMap::new();
        let mut add = |batch: usize, placement: PlacementId, unclear, from: usize, to: usize| {
            let slot = &self.slots[index(placement)];
            let from = from.max(slot.since);
            if from < to && from < slot.freed && slot.ended < to {
                let begin = recorded.entry((batch, placement, unclear, to));
                let begin = begin.or_insert(from);
                *begin = from.min(*begin);
            }
        };
        for open in &self.uses {
            let batch = open.batch;
            let mixed = self.mixed.contains(&self.batches[batch].list.0);
            let mixed = mixed.then_some(Unclear::MixedLists);
            if open.named.is_empty() {
                let unclear = mixed.or(open.unclear());
                let since = if open.misnamed.is_some() {
                    0
                } else {
                    open.unclear_since
                };
                let doubt = since.min(open.end);
                for slot in &open.slots {
                    add(batch, *slot, mixed, open.begin, doubt);
                    add(batch, *slot, unclear, doubt.max(open.begin), open.end);
                }
            }
            if let Some(&(at, Some(named))) = open.named.first() {
                // Until the code chose this slot, it may have wanted to keep another one,
                // unless it chose at once.
                let chosen = at.min(open.end);
                if open.next_input <= chosen {
                    for slot in open.slots.iter().filter(|slot| **slot != named) {
                        let unclear = mixed.or(Some(Unclear::Slot));
                        add(batch, *slot, unclear, open.begin, chosen);
                    }
                }
            }
            for (n, (at, slot)) in open.named.iter().enumerate() {
                let from = if n == 0 { open.begin } else { *at };
                let next = open.named.get(n + 1).map_or(NEVER, |(at, _)| *at);
                let to = open.end.min(next);
                match slot {
                    Some(slot) => add(batch, *slot, mixed, from, to),
                    None => {
                        let unclear = mixed.or(Some(open.wrong_name()));
                        for slot in &open.slots {
                            add(batch, *slot, unclear, from, to);
                        }
                    }
                }
            }
            let why = mixed.or(Some(Unclear::Discarded));
            open.meant_at(NEVER, |slot, _| {
                add(batch, slot, why, open.end, open.perhaps_until);
            });
        }
        for ((_, placement, unclear, to), from) in recorded {
            plan.add(from, BackendOp::Recorded { placement, unclear });
            if to < self.slots[index(placement)].freed {
                plan.add(to, BackendOp::RecordedOver { placement, unclear });
            }
        }
    }
}

impl Use {
    /// Tells the slots that it means in a submission, each with the reason if that is not
    /// certain.
    fn meant_at(&self, at: usize, mut tell: impl FnMut(PlacementId, Option<Unclear>)) {
        let before = self.named.iter().rev().find(|(when, _)| *when < at);
        let unclear = match before.or(self.named.first()) {
            Some((_, Some(slot))) => return tell(*slot, None),
            Some((_, None)) => Some(self.wrong_name()),
            None => self.unclear(),
        };
        for slot in self.slots.iter().chain(&self.lost_slots) {
            tell(*slot, unclear);
        }
    }

    /// Why it is not certain that it means all of its slots, if nothing names one.
    fn unclear(&self) -> Option<Unclear> {
        if self.misnamed.is_some() {
            return Some(self.wrong_name());
        }
        let several = (self.unclear_since != NEVER).then_some(Unclear::Slot);
        self.lost_why.or(several)
    }

    /// Why it is not certain what it means after a name that cannot be used.
    fn wrong_name(&self) -> Unclear {
        self.lost_why.unwrap_or(Unclear::WrongName)
    }

    fn misnamed_at_all(&self) -> bool {
        self.misnamed.is_some() || !self.named.is_empty()
    }

    fn doubt_since(&mut self, at: usize) {
        self.unclear_since = self.unclear_since.min(at);
    }
}
