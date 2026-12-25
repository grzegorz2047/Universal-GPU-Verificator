//! Resources that something outside of the code under test refers to: the part of
//! rule 1 that is about them.

use super::{About, Placed, Slot, State, ms};
use crate::verdict::Findings;
use crate::{Rule, Violation, trail};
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
    index: u64,
    seq: u64,
    at: Nanos,
}

#[derive(Default)]
pub(super) struct Pins {
    pinned: BTreeMap<ResourceId, Pin>,
    /// Resources whose creation was seen.
    created: BTreeSet<ResourceId>,
    gone: BTreeMap<ResourceId, Gone>,
    /// Pins that the code hears of in the calls that are open now, with the depth
    /// of the call.
    announced: Vec<(u32, ResourceId)>,
    /// Losses in a recording that could still be part of a move or of the shutdown,
    /// with the index of the event.
    unsure: BTreeMap<ResourceId, (u64, Violation)>,
    /// The last thing that the application did, as the index of the event.
    last_input: u64,
}

impl Pins {
    /// Whether a resource is pinned, no matter if the code knows.
    pub fn hold(&self, id: ResourceId) -> bool {
        self.pinned.contains_key(&id)
    }

    /// A resource got a new slot.
    pub fn has_moved(&mut self, id: ResourceId) {
        self.unsure.remove(&id);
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
        let id = match *input {
            Input::ResourceCreated { id, .. }
            | Input::RangeAssigned { id, .. }
            | Input::Covered { id, .. }
            | Input::Uncovered { id, .. }
            | Input::FirstUse { id, .. }
            | Input::WholeUpload { id, .. }
            | Input::Pinned { id }
            | Input::Unpinned { id }
            | Input::Released { id } => Some(id),
            Input::Submitted { .. } | Input::Discarded { .. } => None,
            // The others go on while a program shuts down.
            _ => return,
        };
        self.pins.last_input = self.index;
        // The code had time to move the resource before the application came back to it.
        if let Some((_, violation)) = id.and_then(|id| self.pins.unsure.remove(&id)) {
            self.blame(violation);
        }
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
                    self.application_wants(id);
                }
            }
            Input::FirstUse { id, .. } | Input::WholeUpload { id, .. } => {
                self.application_wants(id);
            }
            Input::Released { id } => {
                self.pins.gone.insert(id, Gone::Released);
            }
            _ => {}
        }
    }

    /// The application uses a resource again.
    fn application_wants(&mut self, id: ResourceId) {
        let was = self.pins.gone.remove(&id);
        // The code hears of this after the pin. In a recording, that is not certain.
        if was.is_some() && !self.config.recorded && self.pins.hold(id) {
            self.announce(id);
        }
    }

    /// The code shows that it keeps memory for a resource, so it knows its state.
    pub(super) fn code_wants(&mut self, id: ResourceId) {
        self.pins.gone.remove(&id);
        self.bind(id);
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
            self.announce(id);
        }
    }

    /// The code hears of the pins of a resource in the call that is open now.
    fn announce(&mut self, id: ResourceId) {
        self.pins.announced.push((self.depth, id));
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
    fn bind(&mut self, id: ResourceId) {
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
        self.restart_time(id);
    }

    /// Only now does the time for rule 3 begin, if the resource is dead.
    pub(super) fn restart_time(&mut self, id: ResourceId) {
        let now = self.now;
        self.change_slots(id, |slot| {
            if let Some(death) = slot.dead.as_mut().filter(|_| !slot.outdated) {
                death.since = death.since.max(now);
            }
        });
    }

    /// Whatever had this id before is another resource. But if nothing says that
    /// there was one, the creation has only been recorded late.
    fn created(&mut self, id: ResourceId) {
        let first = self.pins.created.insert(id);
        if first && self.pins.gone.get(&id) != Some(&Gone::Released) {
            return;
        }
        if self.pins.hold(id) {
            self.no_longer_pinned(id);
        }
        self.pins.gone.remove(&id);
        self.change_slots(id, |slot| slot.outdated = true);
    }

    pub(super) fn change_slots(&mut self, id: ResourceId, mut change: impl FnMut(&mut Slot)) {
        for (heap, start) in self.slots_of.get(&id).into_iter().flatten() {
            let heap = self.heaps.get_mut(heap);
            if let Some(slot) = heap.and_then(|h| h.slots.get_mut(*start)) {
                change(slot);
            }
        }
    }

    /// Whether any slot of a resource is as `wanted`.
    pub(super) fn any_slot(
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
            index: self.index,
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
            let violation = self.describe(&loss);
            if self.config.recorded {
                let unsure = (loss.index, violation);
                self.pins.unsure.insert(loss.resource, unsure);
            } else {
                self.blame(violation);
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

    fn describe(&self, loss: &Loss) -> Violation {
        let &Loss {
            resource,
            heap,
            start,
            end,
            pins,
            pinned_since,
            ..
        } = loss;
        let count = if pins == 1 {
            String::new()
        } else {
            format!(", {pins} times now")
        };
        let message = format!(
            "{resource} lost its memory at {start:#x}..{end:#x} of {heap}, but it is pinned \
             since {}{count}: something outside of the code still refers to it",
            ms(pinned_since)
        );
        let about = About::Range(heap, start, end);
        let rule = Rule::ReuseAfterFence;
        Violation {
            seq: loss.seq,
            at_ns: loss.at,
            ..self.violation(rule, &about, &[], Some(resource), message)
        }
    }

    pub(super) fn blame(&mut self, violation: Violation) {
        let rule = violation.rule;
        if self.missing(rule).is_none() && self.findings.count(rule, self.config.list_at_most) {
            self.findings.list(violation);
        }
    }

    /// The findings if nothing comes after this: resources that lost their memory
    /// before the application's last input did not get any other.
    pub(super) fn with_open_losses(&self) -> Findings {
        let mut findings = self.findings.clone();
        let mut open: Vec<_> = self.pins.unsure.values().collect();
        open.sort_by_key(|(index, _)| *index);
        for (index, violation) in open {
            let rule = violation.rule;
            if *index < self.pins.last_input
                && self.missing(rule).is_none()
                && findings.count(rule, self.config.list_at_most)
            {
                findings.list(violation.clone());
            }
        }
        findings
    }
}
