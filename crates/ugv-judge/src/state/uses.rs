//! Uses that are recorded for a queue but not submitted yet.

use super::{About, Owner, Placed, Slot, State, Work};
use crate::points::Points;
use crate::{Rule, Violation};
use std::collections::BTreeMap;
use std::sync::Arc;
use ugv_core::{Access, Event, PlacementId};
use ugv_trace::{Content, HeapId, Input, ListId, QueueId};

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
    lost: Option<(PlacementId, Violation)>,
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

/// Where uses are recorded: a command list of a queue, or everything without a list.
type List = (QueueId, Option<ListId>);

type Open = BTreeMap<Owner, Use>;

#[derive(Default)]
pub(super) struct Uses {
    /// What was recorded for each list since it was begun.
    open: BTreeMap<List, Open>,
    /// What was in lists that should have been submitted, but nothing reached the queue.
    late: BTreeMap<List, Open>,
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
        let lists = self.open.values().chain(self.late.values());
        let mut uses = lists.filter_map(|uses| uses.get(&owner));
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

    /// Whether the code is handling the submission of a list.
    fn asked_for(&self, wanted: List) -> bool {
        self.heard.iter().any(|(_, _, input, _)| {
            matches!(*input, Input::Submitted { queue, list, .. } if (queue, list) == wanted)
        })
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
                Input::FirstUse { queue, list, .. } | Input::WholeUpload { queue, list, .. } => {
                    if let Some(owner) = owner {
                        self.open_use((queue, list), owner, index);
                    }
                }
                Input::Submitted { queue, list, .. } => {
                    let list = (queue, list);
                    let last = self.uses.submitted_at.get(&queue).copied().unwrap_or(0);
                    // A submission that names a destroyed resource is refused.
                    if last.max(self.uses.refused_at) > index {
                        self.blame_losses(list);
                    }
                    if last > index || self.config.recorded {
                        self.end_uses(list, true);
                    } else {
                        self.keep_uses(list);
                    }
                }
                Input::Discarded { queue, list } => {
                    self.end_uses((queue, list), false);
                }
                _ => {}
            }
        }
    }

    fn open_use(&mut self, list: List, owner: Owner, since: u64) {
        let (from, mut placement) = self.memory_of(owner);
        // After a failed call, nobody knows if the code has recorded the use.
        if self.config.recorded || self.uses.failed_at > since {
            placement = None;
        }
        if let Some(p) = placement.and_then(|p| self.placements.get_mut(&p)) {
            p.recorded_for.insert(owner);
            // The code may have submitted it already.
            let submitted = self.uses.submitted_at.get(&list.0);
            if p.last_use > since && submitted.is_some_and(|at| *at > since) {
                placement = None;
            }
        }
        let uses = self.uses.open.entry(list).or_default();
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

    /// The code submitted a list without what it had destroyed. If several lists lost the
    /// same thing, it is one mistake.
    fn blame_losses(&mut self, list: List) {
        let uses = self.uses.open.get_mut(&list).into_iter().flatten();
        let lost: Vec<_> = uses.filter_map(|(_, open)| open.lost.take()).collect();
        for (id, violation) in lost {
            self.blame(violation);
            for open in self.uses.open.values_mut().flat_map(BTreeMap::values_mut) {
                open.lost.take_if(|(other, _)| *other == id);
            }
        }
    }

    /// The uses of a list end, because it was submitted or thrown away. If something
    /// `reached` the queue, what is late there has been submitted as well.
    fn end_uses(&mut self, list: List, reached: bool) {
        let mut ended: Vec<Open> = Vec::new();
        ended.extend(self.uses.open.remove(&list));
        if reached {
            let late = &mut self.uses.late;
            late.retain(|(queue, _), uses| {
                let ends = *queue == list.0;
                if ends {
                    ended.push(std::mem::take(uses));
                }
                !ends
            });
        } else {
            ended.extend(self.uses.late.remove(&list));
        }
        for (owner, open) in ended.into_iter().flatten() {
            self.restart_time(owner, open.from);
        }
        let mut freed = std::mem::take(&mut self.uses.freed);
        freed.retain(|_, freed| self.uses.need(freed.owner, freed.number));
        self.uses.freed = freed;
    }

    /// Nothing reached the queue. The code may have given the work up or may still try
    /// again, so it neither has to keep the memory nor to free it.
    fn keep_uses(&mut self, list: List) {
        let uses = self.uses.open.remove(&list).unwrap_or_default();
        if uses.is_empty() {
            return;
        }
        let late = self.uses.late.entry(list).or_default();
        for (owner, mut open) in uses {
            open.placement = None;
            open.lost = None;
            let before = late.get(&owner).map(|before| before.from);
            open.from = open.from.min(before.unwrap_or(open.from));
            late.insert(owner, open);
        }
    }

    /// A submission in a replay contains `id`. If its resource had something else when
    /// the use was recorded, the code has moved it and knows. While the code handles
    /// `submitted`, this is the list that was named or a late one. At other times it can
    /// be any list.
    pub(super) fn use_submitted(&mut self, queue: QueueId, id: PlacementId) {
        if self.config.recorded || self.uses.open.is_empty() && self.uses.late.is_empty() {
            return;
        }
        for (list, owner) in self.uses_meant(queue, id) {
            let open = self.uses.open.get_mut(&list);
            let open = open.and_then(|uses| uses.remove(&owner));
            let late = self.uses.late.get_mut(&list);
            let late = late.and_then(|uses| uses.remove(&owner));
            for ended in open.into_iter().chain(late) {
                self.restart_time(owner, ended.from);
            }
        }
    }

    /// The recorded uses that a submission of `id` can stand for.
    fn uses_meant(&self, queue: QueueId, id: PlacementId) -> Vec<(List, Owner)> {
        let mut meant = Vec::new();
        let Some(p) = self.placements.get(&id) else {
            return meant;
        };
        let asked = self.uses.heard.iter().any(
            |(_, _, input, _)| matches!(input, Input::Submitted { queue: q, .. } if *q == queue),
        );
        let open = self.uses.open.iter();
        let open = open.filter(|(list, _)| !asked || self.uses.asked_for(**list));
        let lists = open.chain(&self.uses.late);
        let lists = lists.filter(|((q, _), _)| *q == queue);
        // Mostly, `p` belongs to one resource. But a buffer can hold many.
        let slots = self.heaps.get(&p.heap).into_iter();
        let mut slots = slots.flat_map(|h| h.slots.overlapping(p.start, p.end));
        let first = slots.next().map(|(.., slot)| slot.owner());
        let several = slots.next().is_some();
        for (list, uses) in lists {
            let mut end = |owner: &Owner| meant.push((*list, *owner));
            if several {
                let mine = uses.keys().filter(|owner| self.lies_in(**owner, p));
                mine.for_each(&mut end);
            } else {
                let mine = p.recorded_for.iter().chain(&first);
                mine.filter(|owner| uses.contains_key(owner))
                    .for_each(&mut end);
            }
        }
        meant
    }

    /// Whether a use of a resource can mean `p`.
    fn lies_in(&self, owner: Owner, p: &Placed) -> bool {
        p.recorded_for.contains(&owner)
            || self
                .slots(owner)
                .any(|((heap, start, end), _)| heap == p.heap && start < p.end && p.start < end)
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
        let recorded = |owner: &Owner| {
            let uses = self.uses.open.iter();
            let uses = uses.filter(|(_, uses)| {
                let open = uses.get(owner);
                open.is_some_and(|open| open.placement == Some(id) && open.lost.is_none())
            });
            let lists = uses.map(|(list, _)| (*list, *owner));
            lists.collect::<Vec<_>>()
        };
        let lost: Vec<(List, Owner)> = p.recorded_for.iter().flat_map(recorded).collect();
        for (list, owner) in lost {
            let ((queue, _), resource) = (list, owner.id);
            let message = format!(
                "{resource} lost its memory at {start:#x}..{end:#x} of {heap}, but work that was \
                 recorded for {queue} and not submitted yet uses it"
            );
            let about = About::Range(heap, start, end);
            let rule = Rule::ReuseAfterFence;
            let violation = self.violation(rule, &about, &[(queue, 0)], Some(resource), message);
            let uses = self.uses.open.get_mut(&list);
            if let Some(open) = uses.and_then(|uses| uses.get_mut(&owner)) {
                open.lost = Some((id, violation));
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
