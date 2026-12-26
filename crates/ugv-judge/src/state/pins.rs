//! Resources that something outside of the code under test refers to: the part of
//! rule 1 that is about them.

use super::deaths::another_ended;
use super::doubts::{not_certain, reason};
use super::{About, Owner, Placed, Slot, State, ms};
use crate::verdict::Findings;
use crate::{Rule, Violation, trail};
use std::collections::{BTreeMap, BTreeSet};
use ugv_core::{CallId, Event, Nanos, Unclear};
use ugv_trace::{Content, HeapId, Input, ListId, QueueId, ResourceId};

/// The pins of one resource.
struct Pin {
    count: u64,
    /// When the first of them came.
    since: Nanos,
    /// The code knows of them and has to respect them.
    binding: bool,
    /// That is not certain: perhaps the resource was dead already.
    doubtful: bool,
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
    /// Why it is not certain that this is a mistake.
    unclear: Option<String>,
    /// When it was freed.
    index: u64,
    seq: u64,
    at: Nanos,
}

#[derive(Default)]
pub(super) struct Pins {
    pinned: BTreeMap<ResourceId, Pin>,
    gone: BTreeMap<ResourceId, Gone>,
    /// Pins that the code hears of in the calls that are open now.
    announced: Vec<(CallId, ResourceId)>,
    /// Losses in a recording that could still be part of a move or of the shutdown,
    /// with the index of the event, and with what else is not certain.
    unsure: BTreeMap<ResourceId, (u64, Violation, Option<String>)>,
    /// The command lists with uses that came after a pin which did not count. Once one of
    /// them is submitted, the code has heard of the use, and of the pin.
    used_since: BTreeMap<ResourceId, BTreeSet<(QueueId, Option<ListId>)>>,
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
    /// Whether work used this slot, which is at `start..end`, by way of `p`. If only
    /// perhaps, then with the reason.
    fn used_through(&self, start: u64, end: u64, p: &Placed) -> Option<Option<Unclear>> {
        if start <= p.start && p.end <= end {
            let mine = match p.slot {
                Some(number) => number == self.number,
                None => p.resource == Some(self.resource),
            };
            let doubt = p.doubt.as_ref().map(|doubt| Some(doubt.why));
            let used = if p.uses.is_empty() { doubt } else { Some(None) };
            used.filter(|_| mine)
        } else {
            // One of many slots in a buffer. Nobody knows which of them work uses.
            let used = p.start <= start && end <= p.end && p.last_use > self.since;
            used.then_some(None)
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
        if let Some((_, violation, unclear)) = id.and_then(|id| self.pins.unsure.remove(&id)) {
            match unclear {
                None => self.blame(violation),
                Some(why) => self.unsettled_loss(violation, &why),
            }
        }
        match *input {
            Input::Pinned { id } => {
                self.note_at_slots(id, &trail::shorten(event));
                self.pinned(id);
            }
            Input::Unpinned { id } => {
                self.note_at_slots(id, &trail::shorten(event));
                match self.pins.pinned.get_mut(&id) {
                    Some(pin) if pin.count > 1 => pin.count -= 1,
                    Some(_) => self.no_longer_pinned(id),
                    None => {}
                }
            }
            Input::ResourceCreated { id, .. } => self.created(id),
            Input::Covered { id, .. } => {
                self.pins.gone.entry(id).or_insert(Gone::Covered);
                self.pins.used_since.remove(&id);
            }
            Input::Uncovered { id, .. } => {
                if self.pins.gone.get(&id) == Some(&Gone::Covered) {
                    self.application_wants(id);
                }
            }
            Input::FirstUse {
                id, queue, list, ..
            }
            | Input::WholeUpload { id, queue, list } => {
                self.application_wants(id);
                let pin = self.pins.pinned.get(&id);
                if self.config.recorded && pin.is_some_and(|pin| !pin.binding) {
                    let uses = &mut self.pins.used_since;
                    uses.entry(id).or_default().insert((queue, list));
                }
            }
            Input::Released { id } => {
                self.pins.gone.insert(id, Gone::Released);
                self.pins.used_since.remove(&id);
            }
            Input::Submitted { queue, list, .. } => self.list_ended((queue, list), true),
            Input::Discarded { queue, list } => self.list_ended((queue, list), false),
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

    /// The pins of resources that a list uses count once it is submitted, unless the code
    /// has reported the resource dead and not revived it.
    fn list_ended(&mut self, list: (QueueId, Option<ListId>), submitted: bool) {
        if self.pins.used_since.is_empty() {
            return;
        }
        let mut heard = Vec::new();
        self.pins.used_since.retain(|id, lists| {
            if lists.remove(&list) {
                heard.push(*id);
            }
            !lists.is_empty()
        });
        for id in heard.into_iter().filter(|_| submitted) {
            match self.newest_is_dead(id) {
                Some(None) => self.bind(id),
                Some(Some(true)) => self.bind_perhaps(id),
                _ => {}
            }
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
            doubtful: false,
        });
        pin.count += 1;
        if pin.binding {
            return;
        }
        let excused = match self.pins.gone.get(&id) {
            Some(Gone::Released) => true,
            Some(Gone::Covered) => self.config.recorded,
            None => match self.newest_is_dead(id).flatten() {
                Some(true) if self.config.recorded => {
                    self.bind_perhaps(id);
                    true
                }
                dead => self.config.recorded && dead.is_some(),
            },
        };
        if !excused {
            self.announce(id);
        }
    }

    /// Whether the newest slot of a resource is dead, if it has one, and whether that is
    /// unclear. An older one may still wait to be freed.
    fn newest_is_dead(&self, id: ResourceId) -> Option<Option<bool>> {
        let (_, newest) = self.slots(self.owner(id)).next()?;
        Some(newest.dead.as_ref().map(|death| death.unclear))
    }

    /// The code hears of the pins of a resource in the call that the event belongs to.
    fn announce(&mut self, id: ResourceId) {
        match self.asking() {
            Some(call) => self.pins.announced.push((call, id)),
            None => self.bind(id),
        }
    }

    /// A call returns. The code has heard of the pins that came with it, whatever other
    /// calls are still open.
    pub(super) fn pins_heard(&mut self, call: CallId) {
        let announced = &mut self.pins.announced;
        let heard: Vec<_> = announced.extract_if(.., |(own, _)| *own == call).collect();
        for (_, id) in heard {
            self.bind(id);
        }
    }

    /// From now on, the code has to respect the pins of a resource.
    fn bind(&mut self, id: ResourceId) {
        let complete = self.has(Content::Resources);
        if let Some(pin) = self.pins.pinned.get_mut(&id) {
            pin.binding = complete;
            pin.doubtful = false;
        }
    }

    /// The same, unless the resource was dead. Nobody knows if it was.
    fn bind_perhaps(&mut self, id: ResourceId) {
        let complete = self.has(Content::Resources);
        if let Some(pin) = self.pins.pinned.get_mut(&id).filter(|pin| !pin.binding) {
            pin.binding = complete;
            pin.doubtful = complete;
        }
    }

    fn no_longer_pinned(&mut self, id: ResourceId) {
        self.pins.announced.retain(|(_, other)| *other != id);
        self.pins.used_since.remove(&id);
        let pin = self.pins.pinned.remove(&id);
        if pin.is_some_and(|pin| pin.binding && !pin.doubtful)
            && self.any_slot(id, |state, at, slot| state.in_use(at, slot) == Some(None))
        {
            self.check(Rule::ReuseAfterFence);
        }
        self.restart_time(self.owner(id), 0);
    }

    /// Only now does the time for rule 3 begin, for the dead slots of a resource from
    /// the one with the number `from` on.
    pub(super) fn restart_time(&mut self, owner: Owner, from: u64) {
        let now = self.now;
        self.change_slots(owner, |slot| {
            if let Some(death) = slot.dead.as_mut().filter(|_| slot.number >= from) {
                death.restart(now);
            }
        });
    }

    /// Whatever had this id before is another resource. But if nothing says that
    /// there was one, the creation has only been recorded late.
    fn created(&mut self, id: ResourceId) {
        let released = self.pins.gone.get(&id) == Some(&Gone::Released);
        let creation = match self.creations.get(&id) {
            Some(before) => before + 1,
            None => u64::from(released),
        };
        if creation == 0 {
            self.creations.insert(id, creation);
            return;
        }
        if self.pins.hold(id) {
            self.no_longer_pinned(id);
        }
        self.pins.gone.remove(&id);
        self.creations.insert(id, creation);
    }

    /// Whether any slot of a resource is as `wanted`.
    pub(super) fn any_slot(
        &self,
        id: ResourceId,
        wanted: impl Fn(&Self, (HeapId, u64, u64), &Slot) -> bool,
    ) -> bool {
        let mut slots = self.slots(self.owner(id));
        slots.any(|(place, slot)| wanted(self, place, slot))
    }

    /// Whether the slot holds something that work used, or perhaps used.
    fn in_use(
        &self,
        (heap, start, end): (HeapId, u64, u64),
        slot: &Slot,
    ) -> Option<Option<Unclear>> {
        let placed = self.heaps.get(&heap)?.placed.overlapping(start, end);
        let used = placed.filter_map(|(_, _, id)| {
            let p = self.placements.get(id)?;
            slot.used_through(start, end, p)
        });
        // What is certain comes first.
        used.min()
    }

    /// A slot was reported free and is not in the books any more.
    pub(super) fn slot_freed_while_pinned(&mut self, at: (HeapId, u64, u64), slot: &Slot) {
        if self.pins.hold(slot.resource)
            && self.is_current(slot)
            && let Some(unclear) = self.in_use(at, slot)
        {
            self.lose(at, slot.resource, slot.number, unclear);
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
        let pinned =
            slots.filter(|(.., slot)| self.pins.hold(slot.resource) && self.is_current(slot));
        let pinned = pinned.filter_map(|(start, end, slot)| {
            let unclear = slot.used_through(start, end, p)?;
            Some((start, end, slot.resource, slot.number, unclear))
        });
        for (start, end, resource, number, unclear) in pinned.collect::<Vec<_>>() {
            self.lose((p.heap, start, end), resource, number, unclear);
        }
    }

    fn lose(
        &mut self,
        (heap, start, end): (HeapId, u64, u64),
        resource: ResourceId,
        slot: u64,
        unclear: Option<Unclear>,
    ) {
        let Some(pin) = self.pins.pinned.get(&resource).filter(|pin| pin.binding) else {
            return;
        };
        let unclear = match unclear {
            None if pin.doubtful => Some(another_ended(resource)),
            unclear => unclear.map(|why| reason(why, &[])),
        };
        if self.finishing {
            if unclear.is_none() {
                self.check(Rule::ReuseAfterFence);
            }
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
            unclear,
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
                let unsure = (loss.index, violation, loss.unclear.clone());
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
        let rule = (Rule::ReuseAfterFence, "pinned and freed");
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
    /// before the application's last input did not get any other. In a recording that is
    /// cut off, that is not certain.
    pub(super) fn with_open_losses(&self) -> Findings {
        let mut findings = self.findings.clone();
        let mut open: Vec<_> = self.pins.unsure.values().collect();
        open.sort_by_key(|(index, ..)| *index);
        for (index, violation, unclear) in open {
            let rule = violation.rule;
            if *index >= self.pins.last_input || self.missing(rule).is_some() {
                continue;
            }
            let most = self.config.list_at_most;
            let why = if self.config.unfinished {
                "perhaps it was being moved, and the records about the rest are missing; a \
                 recording up to its end would settle it"
                    .to_owned()
            } else if let Some(why) = unclear {
                why.clone()
            } else {
                if findings.count(rule, most) {
                    findings.list(violation.clone());
                }
                continue;
            };
            findings.open_case(rule, most, || not_certain(violation.clone(), &why));
        }
        findings
    }
}
