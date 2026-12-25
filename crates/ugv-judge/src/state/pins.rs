//! Resources that something outside of the code under test refers to: the part of
//! rule 1 that is about them.

use super::{About, Placed, Slot, State, ms};
use crate::{Rule, trail};
use std::collections::{BTreeMap, BTreeSet};
use ugv_core::{Event, Nanos};
use ugv_trace::{Content, HeapId, Input, ResourceId};

/// The pins of one resource.
struct Pin {
    count: u64,
    /// When the first of them came.
    since: Nanos,
    /// The code knows of them and has to respect them.
    binding: bool,
}

/// What the application did to a resource that it does not use now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gone {
    Covered,
    Released,
}

/// A slot that was freed although its resource is pinned.
pub(super) struct Loss {
    resource: ResourceId,
    /// The number of the slot.
    slot: u64,
    heap: HeapId,
    start: u64,
    end: u64,
    pins: u64,
    pinned_since: Nanos,
    /// When it was freed.
    seq: u64,
    at: Nanos,
}

#[derive(Default)]
pub(super) struct Pins {
    pinned: BTreeMap<ResourceId, Pin>,
    gone: BTreeMap<ResourceId, Gone>,
    /// Pins that the code hears of in the calls that are open now, with the depth
    /// of the call.
    announced: Vec<(u32, ResourceId)>,
    /// Losses in a recording that could still be its shutdown.
    unsure: Vec<Loss>,
}

impl Pins {
    /// Whether a resource is pinned, no matter if the code knows.
    pub fn hold(&self, id: ResourceId) -> bool {
        self.pinned.contains_key(&id)
    }

    /// A resource got a new slot.
    pub fn moved(&mut self, id: ResourceId) {
        self.unsure.retain(|loss| loss.resource != id);
    }
}

impl Slot {
    /// Whether work used this slot, which is at `start..end`, by way of `p`.
    fn used_through(&self, start: u64, end: u64, p: &Placed) -> bool {
        if start <= p.start && p.end <= end {
            let mine = match p.slot {
                Some(number) => number == self.number,
                None => p.resource == Some(self.resource),
            };
            mine && !p.uses.is_empty()
        } else {
            // One of many slots in a buffer. Nobody knows which of them work uses.
            p.start <= start && end <= p.end && p.last_use > self.since
        }
    }
}

impl State {
    pub(super) fn input(&mut self, input: &Input, event: &Event) {
        match *input {
            Input::Pinned { id } => {
                self.each_slot(id, &trail::shorten(event), |_, _, _, _| {});
                self.pinned(id);
            }
            Input::Unpinned { id } => {
                self.each_slot(id, &trail::shorten(event), |_, _, _, _| {});
                match self.pins.pinned.get_mut(&id) {
                    Some(pin) if pin.count > 1 => pin.count -= 1,
                    Some(_) => self.no_longer_pinned(id),
                    None => {}
                }
            }
            Input::ResourceCreated { id, .. } => self.created(id),
            Input::Covered { id, .. } => {
                self.pins.gone.entry(id).or_insert(Gone::Covered);
            }
            Input::Uncovered { id, .. } => {
                if self.pins.gone.get(&id) == Some(&Gone::Covered) {
                    self.pins.gone.remove(&id);
                }
            }
            Input::Released { id } => {
                self.pins.gone.insert(id, Gone::Released);
            }
            Input::RangeAssigned { .. }
            | Input::FirstUse { .. }
            | Input::WholeUpload { .. }
            | Input::Submitted { .. } => {}
            // The others go on while a program shuts down.
            _ => return,
        }
        // The application is still at work, so this was no shutdown.
        for loss in std::mem::take(&mut self.pins.unsure) {
            self.lost(&loss);
        }
    }

    fn pinned(&mut self, id: ResourceId) {
        let pin = self.pins.pinned.entry(id).or_insert(Pin {
            count: 0,
            since: self.at,
            binding: false,
        });
        pin.count += 1;
        if pin.binding {
            return;
        }
        let excused = match self.pins.gone.get(&id) {
            Some(Gone::Released) => true,
            Some(Gone::Covered) => self.config.recorded,
            None => self.config.recorded && self.any_slot(id, |_, _, slot| slot.dead.is_some()),
        };
        if !excused {
            self.pins.announced.push((self.depth, id));
        }
        if self.depth == 0 {
            self.pins_heard();
        }
    }

    /// The innermost call returns. The code has heard of the pins that came with it.
    pub(super) fn pins_heard(&mut self) {
        let depth = self.depth;
        while let Some((_, id)) = self.pins.announced.pop_if(|(d, _)| *d >= depth) {
            self.bind(id);
        }
    }

    /// From now on, the code has to respect the pins of a resource.
    pub(super) fn bind(&mut self, id: ResourceId) {
        let complete = self.has(Content::Resources);
        if let Some(pin) = self.pins.pinned.get_mut(&id) {
            pin.binding = complete;
        }
    }

    fn no_longer_pinned(&mut self, id: ResourceId) {
        self.pins.announced.retain(|(_, other)| *other != id);
        let pin = self.pins.pinned.remove(&id);
        if pin.is_some_and(|pin| pin.binding)
            && self.any_slot(id, |state, at, slot| state.in_use(at, slot))
        {
            self.check(Rule::ReuseAfterFence);
        }
        // Only now does the time for rule 3 begin.
        let now = self.now;
        self.change_slots(id, |slot| {
            if let Some(death) = &mut slot.dead {
                death.since = death.since.max(now);
            }
        });
    }

    /// Whatever had this id before is another resource.
    fn created(&mut self, id: ResourceId) {
        if self.pins.hold(id) {
            self.no_longer_pinned(id);
        }
        self.pins.gone.remove(&id);
        self.change_slots(id, |slot| slot.outdated = true);
    }

    fn change_slots(&mut self, id: ResourceId, mut change: impl FnMut(&mut Slot)) {
        for (heap, start) in self.slots_of.get(&id).into_iter().flatten() {
            let heap = self.heaps.get_mut(heap);
            if let Some(slot) = heap.and_then(|h| h.slots.get_mut(*start)) {
                change(slot);
            }
        }
    }

    /// Whether any slot of a resource is as `wanted`.
    fn any_slot(
        &self,
        id: ResourceId,
        wanted: impl Fn(&Self, (HeapId, u64, u64), &Slot) -> bool,
    ) -> bool {
        let mut places = self.slots_of.get(&id).into_iter().flatten();
        places.any(|&(heap, start)| {
            let slot = self.heaps.get(&heap).and_then(|h| h.slots.get(start));
            slot.is_some_and(|(end, slot)| !slot.outdated && wanted(self, (heap, start, end), slot))
        })
    }

    /// Whether the slot holds something that work used.
    fn in_use(&self, (heap, start, end): (HeapId, u64, u64), slot: &Slot) -> bool {
        self.heaps.get(&heap).is_some_and(|h| {
            let mut placed = h.placed.overlapping(start, end);
            placed.any(|(_, _, id)| {
                let p = self.placements.get(id);
                p.is_some_and(|p| slot.used_through(start, end, p))
            })
        })
    }

    /// A slot was reported free and is not in the books any more.
    pub(super) fn slot_freed_while_pinned(&mut self, at: (HeapId, u64, u64), slot: &Slot) {
        if self.pins.hold(slot.resource) && !slot.outdated && self.in_use(at, slot) {
            self.lose(at, slot.resource, slot.number);
        }
    }

    /// `p` was destroyed and is not in the books any more.
    pub(super) fn unplaced_while_pinned(&mut self, p: &Placed) {
        if self.pins.pinned.is_empty() {
            return;
        }
        let Some(h) = self.heaps.get(&p.heap) else {
            return;
        };
        let slots = h.slots.overlapping(p.start, p.end);
        let pinned = slots.filter(|(start, end, slot)| {
            self.pins.hold(slot.resource) && !slot.outdated && slot.used_through(*start, *end, p)
        });
        let pinned: Vec<_> = pinned
            .map(|(start, end, slot)| (start, end, slot.resource, slot.number))
            .collect();
        for (start, end, resource, number) in pinned {
            self.lose((p.heap, start, end), resource, number);
        }
    }

    fn lose(&mut self, (heap, start, end): (HeapId, u64, u64), resource: ResourceId, slot: u64) {
        let Some(pin) = self.pins.pinned.get(&resource).filter(|pin| pin.binding) else {
            return;
        };
        if self.finishing {
            self.check(Rule::ReuseAfterFence);
            return;
        }
        self.changed.losses.push(Loss {
            resource,
            slot,
            heap,
            start,
            end,
            pins: pin.count,
            pinned_since: pin.since,
            seq: self.seq,
            at: self.at,
        });
    }

    /// Looks at what pinned resources lost in the last calls.
    pub(super) fn settle_losses(&mut self, losses: Vec<Loss>) {
        let mut seen = BTreeSet::new();
        for loss in losses {
            if !seen.insert(loss.slot) || self.still_has_memory(&loss) {
                continue;
            }
            if self.config.recorded {
                self.pins.unsure.push(loss);
            } else {
                self.lost(&loss);
            }
        }
    }

    /// Whether the resource has another slot, or something else in the same one.
    fn still_has_memory(&self, loss: &Loss) -> bool {
        self.any_slot(loss.resource, |state, (heap, start, end), slot| {
            let h = state.heaps.get(&heap);
            slot.number != loss.slot
                || h.is_some_and(|h| h.placed.overlapping(start, end).next().is_some())
        })
    }

    fn lost(&mut self, loss: &Loss) {
        let Loss {
            resource,
            heap,
            start,
            end,
            pins,
            pinned_since,
            ..
        } = *loss;
        let now = (self.seq, self.at);
        (self.seq, self.at) = (loss.seq, loss.at);
        let about = About::Range(heap, start, end);
        self.broken(Rule::ReuseAfterFence, about, &[], Some(resource), || {
            let count = if pins == 1 {
                String::new()
            } else {
                format!(", {pins} times now")
            };
            format!(
                "{resource} lost its memory at {start:#x}..{end:#x} of {heap}, but it is pinned \
                 since {}{count}: something outside of the code still refers to it",
                ms(pinned_since)
            )
        });
        (self.seq, self.at) = now;
    }
}
