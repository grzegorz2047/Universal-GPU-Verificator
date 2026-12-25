//! Uses that are recorded for a queue but not submitted yet.

use super::{About, Owner, Placed, Slot, State, Work};
use crate::points::Points;
use crate::{Rule, Violation};
use std::collections::BTreeMap;
use std::sync::Arc;
use ugv_core::{Access, Event, PlacementId};
use ugv_trace::{Content, HeapId, Input, QueueId};

/// An open use of a resource.
struct Use {
    /// The number of the slot that it needs, or of the first that it can get. The
    /// resource may move, so later slots are needed, too, but earlier ones are not.
    from: u64,
    /// What the resource had when the code was done with the use, and must keep. Not
    /// known in a recording, where [`play_back`](ugv_core::play_back) finds it. Also
    /// not known if the code may have left the use out. Then the use only explains why
    /// a dead resource is still there.
    placement: Option<PlacementId>,
    /// It was destroyed. A mistake if the work is submitted without anything else in
    /// its place.
    lost: Option<Violation>,
}

/// A slot in a recording that was freed while open uses needed it.
struct Freed {
    owner: Owner,
    number: u64,
    heap: HeapId,
    start: u64,
    end: u64,
    /// The resource that got the memory next.
    taken_by: Option<Owner>,
    blamed: bool,
}

#[derive(Default)]
pub(super) struct Uses {
    open: BTreeMap<QueueId, BTreeMap<Owner, Use>>,
    /// Inputs in the calls that are open now, with the depth of the call, the index of
    /// the event and the resource.
    heard: Vec<(u32, u64, Input, Option<Owner>)>,
    /// The last failed call, the last submission that was refused because of what is
    /// in it, and the last submission of every queue, as indices.
    failed_at: u64,
    refused_at: u64,
    submitted_at: BTreeMap<QueueId, u64>,
    freed: BTreeMap<PlacementId, Freed>,
}

impl Uses {
    /// Whether work that is recorded and not submitted needs a slot.
    pub fn hold(&self, slot: &Slot) -> bool {
        self.need(slot.owner(), slot.number)
    }

    fn need(&self, owner: Owner, number: u64) -> bool {
        let mut uses = self.open.values().filter_map(|uses| uses.get(&owner));
        uses.any(|open| open.from <= number)
    }

    pub fn call_failed(&mut self, index: u64, refused_submission: bool) {
        self.failed_at = index;
        if refused_submission {
            self.refused_at = index;
        }
    }

    pub fn submitted(&mut self, queue: QueueId, index: u64) {
        self.submitted_at.insert(queue, index);
    }
}

impl State {
    /// An input that opens or ends uses. That happens when the call returns.
    pub(super) fn hear_of_use(&mut self, input: &Input) {
        let owner = match *input {
            Input::FirstUse { id, .. } | Input::WholeUpload { id, .. } => Some(self.owner(id)),
            Input::Submitted { .. } | Input::Discarded { .. } => None,
            _ => return,
        };
        if self.has(Content::Uses) {
            let heard = (self.depth, self.index, *input, owner);
            self.uses.heard.push(heard);
            if self.depth == 0 {
                self.uses_heard();
            }
        }
    }

    /// The innermost call returns.
    pub(super) fn uses_heard(&mut self) {
        let depth = self.depth;
        while let Some((_, index, input, owner)) = self.uses.heard.pop_if(|(d, ..)| *d >= depth) {
            match input {
                Input::FirstUse { queue, .. } | Input::WholeUpload { queue, .. } => {
                    if let Some(owner) = owner {
                        self.open_use(queue, owner, index);
                    }
                }
                Input::Submitted { queue, .. } => {
                    let last = self.uses.submitted_at.get(&queue).copied().unwrap_or(0);
                    // A submission that names a destroyed resource is refused.
                    if last.max(self.uses.refused_at) > index {
                        self.blame_losses(queue);
                    }
                    if last > index || self.config.recorded {
                        self.end_uses(queue);
                    } else {
                        self.keep_uses(queue);
                    }
                }
                Input::Discarded { queue, .. } => self.end_uses(queue),
                _ => {}
            }
        }
    }

    fn open_use(&mut self, queue: QueueId, owner: Owner, since: u64) {
        let (from, mut placement) = self.memory_of(owner);
        // After a failed call, nobody knows if the code has recorded the use.
        if self.config.recorded || self.uses.failed_at > since {
            placement = None;
        }
        if let Some(p) = placement.and_then(|p| self.placements.get_mut(&p)) {
            p.recorded_for = Some(owner);
            // The code may have submitted it already.
            let submitted = self.uses.submitted_at.get(&queue);
            if p.last_use > since && submitted.is_some_and(|at| *at > since) {
                placement = None;
            }
        }
        let uses = self.uses.open.entry(queue).or_default();
        let open = uses.entry(owner).or_insert(Use {
            from,
            placement,
            lost: None,
        });
        if open.lost.is_none() {
            open.placement = placement.or(open.placement);
        }
    }

    /// The slot that a use of a resource means now, and what lies in it.
    fn memory_of(&self, owner: Owner) -> (u64, Option<PlacementId>) {
        let mut slots = self.slots(owner).peekable();
        let Some((_, newest)) = slots.peek() else {
            return (self.next, None);
        };
        let number = newest.number;
        // The code has not revived it, so it wants to use another one.
        if newest.dead.is_some() {
            return (number, None);
        }
        let mut filled = slots.filter_map(|((heap, start, end), slot)| {
            let mut placed = self.heaps.get(&heap)?.placed.overlapping(start, end);
            placed.next().map(|(.., p)| (slot.number, Some(*p)))
        });
        filled.next().unwrap_or((number, None))
    }

    /// The code submitted work for a queue without what it had destroyed.
    fn blame_losses(&mut self, queue: QueueId) {
        let uses = self.uses.open.get_mut(&queue).into_iter().flatten();
        let lost: Vec<Violation> = uses.filter_map(|(_, open)| open.lost.take()).collect();
        for violation in lost {
            self.blame(violation);
        }
    }

    /// All open uses of a queue end, because they were submitted or thrown away.
    fn end_uses(&mut self, queue: QueueId) {
        for (owner, open) in self.uses.open.remove(&queue).unwrap_or_default() {
            self.restart_time(owner, open.from);
        }
        let mut freed = std::mem::take(&mut self.uses.freed);
        freed.retain(|_, freed| self.uses.need(freed.owner, freed.number));
        self.uses.freed = freed;
    }

    /// Nothing reached the queue. The code may have given the work up or may still try
    /// again, so it neither has to keep the memory nor to free it.
    fn keep_uses(&mut self, queue: QueueId) {
        for open in self
            .uses
            .open
            .get_mut(&queue)
            .into_iter()
            .flat_map(|u| u.values_mut())
        {
            open.placement = None;
            open.lost = None;
        }
    }

    /// A submission in a replay contains `id`. If its resource had something else when
    /// the use was recorded, the code has moved it and knows.
    pub(super) fn use_submitted(&mut self, queue: QueueId, id: PlacementId) {
        if self.config.recorded || self.uses.open.is_empty() {
            return;
        }
        let Some(p) = self.placements.get(&id) else {
            return;
        };
        let owner = p.recorded_for.or_else(|| {
            let mut slots = self.heaps.get(&p.heap)?.slots.overlapping(p.start, p.end);
            slots.next().map(|(.., slot)| slot.owner())
        });
        let uses = self.uses.open.get_mut(&queue);
        if let Some(owner) = owner
            && let Some(open) = uses.and_then(|uses| uses.remove(&owner))
        {
            self.restart_time(owner, open.from);
        }
    }

    /// `p` was destroyed and is not in the books any more.
    pub(super) fn unplaced_while_recorded(&mut self, id: PlacementId, p: &Placed) {
        let (heap, start, end) = (p.heap, p.start, p.end);
        if self.config.recorded {
            let slot = self.heaps.get(&heap).and_then(|h| h.slots.get(start));
            if let Some((_, slot)) = slot.filter(|(_, slot)| self.uses.hold(slot)) {
                let freed = Freed {
                    owner: slot.owner(),
                    number: slot.number,
                    start,
                    end,
                    heap,
                    taken_by: None,
                    blamed: false,
                };
                self.uses.freed.insert(id, freed);
            }
            return;
        }
        let Some(owner) = p.recorded_for else {
            return;
        };
        let resource = owner.id;
        let uses = self.uses.open.iter();
        let uses = uses.filter(|(_, uses)| {
            let open = uses.get(&owner);
            open.is_some_and(|open| open.placement == Some(id) && open.lost.is_none())
        });
        let queues: Vec<QueueId> = uses.map(|(queue, _)| *queue).collect();
        for queue in queues {
            let message = format!(
                "{resource} lost its memory at {start:#x}..{end:#x} of {heap}, but work that was \
                 recorded for {queue} and not submitted yet uses it"
            );
            let about = About::Range(heap, start, end);
            let rule = Rule::ReuseAfterFence;
            let violation = self.violation(rule, &about, &[(queue, 0)], Some(resource), message);
            let uses = self.uses.open.get_mut(&queue);
            if let Some(open) = uses.and_then(|uses| uses.get_mut(&owner)) {
                open.lost = Some(violation);
            }
        }
    }

    /// A resource got a slot.
    pub(super) fn memory_taken(&mut self, (heap, start, end): (HeapId, u64, u64), owner: Owner) {
        for freed in self.uses.freed.values_mut() {
            if freed.heap == heap && freed.start < end && start < freed.end && freed.owner != owner
            {
                freed.taken_by.get_or_insert(owner);
            }
        }
    }

    /// A submission in a recording uses a slot that was freed after the use was
    /// recorded.
    pub(super) fn freed_slot_used(&mut self, work: Work, access: Access, note: &Arc<Event>) {
        let Some(freed) = self.uses.freed.get_mut(&access.placement) else {
            return;
        };
        let (heap, start, end) = (freed.heap, freed.start, freed.end);
        let (owner, taken_by) = (freed.owner, freed.taken_by);
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        h.region(start, end).push_use(note, access);
        let Some(other) = taken_by else {
            // As if it had been freed right after the submission.
            h.used.cover(start, end);
            let mut uses = Points::default();
            uses.raise(work.0, work.1);
            h.flying.join(start, end, &uses);
            // The resource may have got the same memory again.
            for slot in h.slots.overlapping_mut(start, end) {
                slot.uses.join(&uses);
            }
            return;
        };
        if std::mem::replace(&mut freed.blamed, true) {
            return;
        }
        let (queue, point) = work;
        let resource = owner.id;
        let new = if other.id == resource { "another " } else { "" };
        let other = other.id;
        let about = About::Range(heap, start, end);
        self.broken(
            Rule::ReuseAfterFence,
            about,
            &[work],
            Some(resource),
            || {
                format!(
                    "{queue} #{point} uses {resource} at {start:#x}..{end:#x} of {heap}, but this slot \
                 was freed after the use was recorded, and {new}{other} has got the memory"
                )
            },
        );
    }
}
