//! Uses that are recorded for a queue but not submitted yet.

use super::{About, Placed, State, Work};
use crate::{Rule, Violation};
use std::collections::BTreeMap;
use std::sync::Arc;
use ugv_core::{Access, Event, PlacementId};
use ugv_trace::{Content, HeapId, Input, QueueId, ResourceId};

/// An open use of a resource.
struct Use {
    /// What the resource had when the code was done with the use. Not known in a
    /// recording, where [`play_back`](ugv_core::play_back) finds it.
    placement: Option<PlacementId>,
    /// It was destroyed. A mistake if the work is submitted without anything else in
    /// its place.
    lost: Option<Violation>,
}

/// A slot in a recording that was freed while uses of its resource were open.
struct Freed {
    resource: ResourceId,
    heap: HeapId,
    start: u64,
    end: u64,
    /// The resource that got the memory next.
    taken_by: Option<ResourceId>,
    blamed: bool,
}

#[derive(Default)]
pub(super) struct Uses {
    open: BTreeMap<QueueId, BTreeMap<ResourceId, Use>>,
    /// On how many queues a resource has open uses.
    count: BTreeMap<ResourceId, usize>,
    /// Inputs in the calls that are open now, with the depth of the call and the index
    /// of the event.
    heard: Vec<(u32, u64, Input)>,
    /// The last failed call, the last submission that was refused because of what is
    /// in it, and the last submission of every queue, as indices.
    failed_at: u64,
    refused_at: u64,
    submitted_at: BTreeMap<QueueId, u64>,
    freed: BTreeMap<PlacementId, Freed>,
}

impl Uses {
    /// Whether work that uses the resource is recorded and not submitted.
    pub fn are_open(&self, id: ResourceId) -> bool {
        self.count.contains_key(&id)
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

    fn remove(&mut self, queue: QueueId, id: ResourceId) -> Option<Use> {
        self.open.get_mut(&queue)?.remove(&id)
    }
}

impl State {
    /// An input that opens or ends uses. That happens when the call returns.
    pub(super) fn hear_of_use(&mut self, input: &Input) {
        if matches!(
            input,
            Input::FirstUse { .. }
                | Input::WholeUpload { .. }
                | Input::Submitted { .. }
                | Input::Discarded { .. }
        ) && self.has(Content::Uses)
        {
            self.uses.heard.push((self.depth, self.index, *input));
            if self.depth == 0 {
                self.uses_heard();
            }
        }
    }

    /// The innermost call returns.
    pub(super) fn uses_heard(&mut self) {
        let depth = self.depth;
        while let Some((_, index, input)) = self.uses.heard.pop_if(|(d, ..)| *d >= depth) {
            match input {
                Input::FirstUse { id, queue, .. } | Input::WholeUpload { id, queue } => {
                    self.open_use(queue, id, index);
                }
                Input::Submitted { queue, .. } => {
                    // A submission that names a destroyed resource is refused.
                    let last = self.uses.submitted_at.get(&queue).copied().unwrap_or(0);
                    self.end_uses(queue, last.max(self.uses.refused_at) > index);
                }
                Input::Discarded { queue } => self.end_uses(queue, false),
                _ => {}
            }
        }
    }

    fn open_use(&mut self, queue: QueueId, id: ResourceId, since: u64) {
        let mut placement = None;
        if !self.config.recorded {
            // After a failed call, nobody knows if the code has recorded the use.
            if self.uses.failed_at > since {
                return;
            }
            placement = self.newest_placement(id);
            let Some(p) = placement.and_then(|p| self.placements.get_mut(&p)) else {
                return;
            };
            p.recorded_for = Some(id);
        }
        let uses = self.uses.open.entry(queue).or_default();
        if let Some(open) = uses.get_mut(&id) {
            if open.lost.is_none() {
                open.placement = placement;
            }
            return;
        }
        let lost = None;
        uses.insert(id, Use { placement, lost });
        *self.uses.count.entry(id).or_default() += 1;
    }

    /// What lies in the last slot that a resource got.
    fn newest_placement(&self, id: ResourceId) -> Option<PlacementId> {
        let places = self.slots_of.get(&id)?;
        places.iter().rev().find_map(|(heap, start)| {
            let h = self.heaps.get(heap)?;
            let (end, _) = h.slots.get(*start).filter(|(_, slot)| !slot.outdated)?;
            h.placed.overlapping(*start, end).next().map(|(.., p)| *p)
        })
    }

    /// All open uses of a queue end, because they were submitted or thrown away.
    fn end_uses(&mut self, queue: QueueId, submitted: bool) {
        for (id, open) in self.uses.open.remove(&queue).unwrap_or_default() {
            if let Some(violation) = open.lost.filter(|_| submitted) {
                self.blame(violation);
            }
            self.use_ended(id);
        }
    }

    fn use_ended(&mut self, id: ResourceId) {
        let Some(count) = self.uses.count.get_mut(&id) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            self.uses.count.remove(&id);
            self.uses.freed.retain(|_, freed| freed.resource != id);
            self.restart_time(id);
        }
    }

    /// A submission in a replay contains `id`. If its resource had something else when
    /// the use was recorded, the code has moved it and knows.
    pub(super) fn use_submitted(&mut self, queue: QueueId, id: PlacementId) {
        if self.config.recorded || self.uses.count.is_empty() {
            return;
        }
        let Some(p) = self.placements.get(&id) else {
            return;
        };
        let resource = match p.slot {
            Some(_) => p.resource,
            None => {
                let h = self.heaps.get(&p.heap);
                h.and_then(|h| h.resource_at(p.start, p.end))
            }
        };
        if let Some(resource) = resource.or(p.recorded_for)
            && self.uses.remove(queue, resource).is_some()
        {
            self.use_ended(resource);
        }
    }

    /// `p` was destroyed and is not in the books any more.
    pub(super) fn unplaced_while_recorded(&mut self, id: PlacementId, p: &Placed) {
        let (heap, start, end) = (p.heap, p.start, p.end);
        if self.config.recorded {
            if let Some(resource) = p.resource.filter(|r| self.uses.are_open(*r)) {
                let freed = Freed {
                    resource,
                    heap,
                    start,
                    end,
                    taken_by: None,
                    blamed: false,
                };
                self.uses.freed.insert(id, freed);
            }
            return;
        }
        let Some(resource) = p.recorded_for else {
            return;
        };
        let uses = self.uses.open.iter();
        let uses = uses.filter(|(_, uses)| {
            let open = uses.get(&resource);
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
            if let Some(open) = uses.and_then(|uses| uses.get_mut(&resource)) {
                open.lost = Some(violation);
            }
        }
    }

    /// A resource got a slot.
    pub(super) fn memory_taken(
        &mut self,
        (heap, start, end): (HeapId, u64, u64),
        resource: ResourceId,
    ) {
        for freed in self.uses.freed.values_mut() {
            if freed.heap == heap
                && freed.start < end
                && start < freed.end
                && freed.resource != resource
            {
                freed.taken_by.get_or_insert(resource);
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
        let (resource, taken_by) = (freed.resource, freed.taken_by);
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        h.region(start, end).push_use(note, access);
        let Some(other) = taken_by else {
            // As if it had been freed right after the submission.
            h.used.cover(start, end);
            let own: Vec<PlacementId> = {
                let placed = h.placed.overlapping(start, end);
                placed.map(|(.., id)| *id).collect()
            };
            if own.is_empty() {
                let mut uses = crate::points::Points::default();
                uses.raise(work.0, work.1);
                for (_, _, others) in h.flying.evict(start, end) {
                    uses.join(&others);
                }
                h.flying.insert(start, end, uses);
            }
            // The resource got the same memory again.
            for id in own {
                if let Some(p) = self.placements.get_mut(&id) {
                    p.uses.raise(work.0, work.1);
                }
            }
            return;
        };
        if std::mem::replace(&mut freed.blamed, true) {
            return;
        }
        let (queue, point) = work;
        let about = About::Range(heap, start, end);
        self.broken(
            Rule::ReuseAfterFence,
            about,
            &[work],
            Some(resource),
            || {
                format!(
                    "{queue} #{point} uses {resource} at {start:#x}..{end:#x} of {heap}, but this slot \
                 was freed after the use was recorded, and {other} has got the memory"
                )
            },
        );
    }
}
