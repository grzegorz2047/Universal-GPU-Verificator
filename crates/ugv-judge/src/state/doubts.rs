//! Uses in a recording, as [`play_back`](ugv_core::play_back) found them, and what the
//! recording leaves open.

use super::{About, Flying, Heap, Reason, State, Work};
use crate::points::Points;
use crate::{Rule, Violation};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use ugv_core::{Access, AccessKind, Event, Nanos, PlacementId, Unclear};
use ugv_trace::{HeapId, QueueId, ResourceId};

/// Work that perhaps uses some memory.
#[derive(Clone)]
pub(super) struct Doubt {
    pub uses: Points,
    pub why: Unclear,
    /// The slot that it means.
    slot: PlacementId,
    resource: ResourceId,
}

impl Doubt {
    pub fn join(&mut self, other: &Self) {
        self.uses.join(&other.uses);
        // What concerns the whole queue comes first.
        self.why = self.why.min(other.why);
    }
}

pub(super) fn add_doubt(to: &mut Option<Doubt>, more: &Doubt) {
    match to {
        Some(doubt) => doubt.join(more),
        None => *to = Some(more.clone()),
    }
}

/// Adds a doubt about memory. Each slot that was there is a mistake of its own.
fn add_slot(to: &mut Vec<Doubt>, more: &Doubt) {
    match to.iter_mut().find(|doubt| doubt.slot == more.slot) {
        Some(doubt) => doubt.join(more),
        None => to.push(more.clone()),
    }
}

/// Work that is recorded and not submitted and needs a slot.
#[derive(Default)]
pub(super) struct Needs {
    count: u64,
    /// When the last of it ended.
    pub until: Nanos,
    pub why: Option<Unclear>,
}

impl Needs {
    pub fn any(&self) -> bool {
        self.count > 0
    }
}

#[derive(Default)]
pub(super) struct Doubts {
    /// Slots whose wrong reuse was reported as a violation, or as an open case with this
    /// number. Each is one mistake, no matter how much work uses the slot.
    blamed: BTreeSet<PlacementId>,
    open: BTreeMap<PlacementId, Option<u64>>,
}

impl Doubts {
    fn reported(&self, slot: PlacementId) -> bool {
        self.blamed.contains(&slot) || self.open.contains_key(&slot)
    }
}

/// A slot that work uses, as [`UsesSlot`](ugv_core::BackendOp::UsesSlot) tells.
pub(super) struct UsedSlot {
    pub work: Work,
    pub slot: PlacementId,
    pub resource: ResourceId,
    /// The heap, the start and the end.
    pub range: (HeapId, u64, u64),
    pub taken_by: Option<ResourceId>,
    pub heap_gone: bool,
    pub unclear: Option<Unclear>,
}

/// What is missing in the recording.
pub(super) fn reason(why: Unclear, queues: &[QueueId]) -> String {
    let mut names: Vec<String> = Vec::new();
    for queue in queues {
        let name = queue.to_string();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let queue = if names.is_empty() {
        "the queue".to_owned()
    } else {
        names.join(" and ")
    };
    match why {
        Unclear::MixedLists => format!(
            "only some records of {queue} name a command list, so the use can be part of other \
             work; `list` in all of them would settle it"
        ),
        Unclear::Discarded => format!(
            "what was recorded for {queue} was discarded before the submission, but perhaps not \
             all of it; `list` in the records would settle it"
        ),
        Unclear::WrongName => {
            "a record `slot-used` for the use names a slot that the resource does \
                               not have, or no use, or it comes too late; one with the right \
                               slot, after the use and before the `submitted`, would settle it"
                .to_owned()
        }
        Unclear::LostSlot => {
            "a record `slot-used` for the use names a slot that the resource had lost before; \
             either the work uses memory that was given up, as with a handle that is out of date, \
             or the record is wrong"
                .to_owned()
        }
        Unclear::NoSlotLeft => {
            "the resource had lost its memory before the use was recorded and got none for it; \
             either the work uses memory that was given up, as with a handle that is out of date, \
             or the use was left out, or a `slot-allocated` is missing"
                .to_owned()
        }
        Unclear::Completion => {
            "several lists were submitted with the same number, so the completion can mean the \
             first list or all of them; a single `fence-completed` for all, and then one with a \
             later number, would settle it"
                .to_owned()
        }
        Unclear::Slot => "the work can use another slot of the resource, or none; a record \
                          `slot-used` would settle it"
            .to_owned(),
        Unclear::NoList => format!(
            "the slot was freed before the submission, and perhaps the use was part of work for \
             {queue} that was thrown away; `list` in the records would settle it"
        ),
    }
}

impl State {
    pub(super) fn recorded(&mut self, id: PlacementId, unclear: Option<Unclear>, begins: bool) {
        let now = self.now;
        let Some(p) = self.placements.get(&id) else {
            return;
        };
        let slots = self.heaps.get_mut(&p.heap).map(|h| &mut h.slots);
        let Some(slot) = slots.and_then(|slots| slots.get_mut(p.start)) else {
            return;
        };
        let needs = &mut slot.needed[usize::from(unclear.is_some())];
        if begins {
            needs.count += 1;
            needs.why = unclear;
        } else {
            needs.count = needs.count.saturating_sub(1);
            needs.until = now;
        }
    }

    /// Submitted work uses a slot that was freed before or allocated later, or perhaps
    /// uses a slot.
    pub(super) fn uses_slot(&mut self, used: UsedSlot, note: &Arc<Event>) {
        let (queue, point) = used.work;
        let (heap, start, end) = used.range;
        let access = Access {
            placement: used.slot,
            kind: AccessKind::Touch,
        };
        let mut uses = Points::default();
        uses.raise(queue, point);
        let doubt = used.unclear.map(|why| Doubt {
            uses: uses.clone(),
            why,
            slot: used.slot,
            resource: used.resource,
        });
        if let Some(p) = self.placements.get_mut(&used.slot) {
            let Some(doubt) = doubt else {
                self.used(queue, point, access, &[], note);
                return;
            };
            add_doubt(&mut p.doubt, &doubt);
            if let Some(h) = self.heaps.get_mut(&heap) {
                h.region(start, end).push_use(note, access);
            }
            return;
        }
        if used.heap_gone {
            // Another heap may have the number now.
            self.memory_is_gone(&used, "the heap destroyed");
            return;
        }
        if let Some(h) = self.heaps.get_mut(&heap) {
            h.region(start, end).push_use(note, access);
        }
        if let Some(other) = used.taken_by {
            let new = if other == used.resource {
                "another "
            } else {
                ""
            };
            self.memory_is_gone(&used, &format!("{new}{other} has got the memory"));
            return;
        }
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        // As if it had been freed right after the submission. The resource may have got
        // the same memory again.
        if let Some(doubt) = doubt {
            h.add_doubt(start, end, &doubt);
            for slot in h.slots.overlapping_mut(start, end) {
                add_doubt(&mut slot.doubt, &doubt);
            }
        } else {
            h.used.cover(start, end);
            for slot in h.slots.overlapping_mut(start, end) {
                slot.uses.join(&uses);
            }
            let flying = Flying::new(used.slot, Some(used.resource), uses);
            h.flying.join(start, end, &flying, Flying::join);
        }
    }

    /// Notes that the wrong reuse of these slots is a violation, and no open case.
    pub(super) fn blame_slots(&mut self, slots: impl IntoIterator<Item = PlacementId>) {
        if !self.config.recorded {
            return;
        }
        for slot in slots {
            self.doubts.blamed.insert(slot);
            if let Some(Some(number)) = self.doubts.open.remove(&slot) {
                self.findings.close(Rule::ReuseAfterFence, number);
            }
        }
    }

    fn memory_is_gone(&mut self, used: &UsedSlot, how: &str) {
        let &UsedSlot {
            work,
            slot,
            resource,
            range: (heap, start, end),
            unclear,
            ..
        } = used;
        let (queue, point) = work;
        let does = if unclear.is_some() {
            "perhaps uses"
        } else {
            "uses"
        };
        let message = move || {
            format!(
                "{queue} #{point} {does} {resource} at {start:#x}..{end:#x} of {heap}, but this \
                 slot was freed before the submission, and {how}"
            )
        };
        let about = About::Range(heap, start, end);
        let rule = (Rule::ReuseAfterFence, "work uses a freed slot");
        match unclear {
            None if !self.doubts.blamed.contains(&slot) => {
                self.blame_slots([slot]);
                self.broken(rule, about, &[work], Some(resource), message);
            }
            Some(why) if !self.doubts.reported(slot) => {
                let message = || format!("{}. Not certain: {}", message(), reason(why, &[queue]));
                let case = self.unsettled(rule, &about, &[work], Some(resource), message);
                self.doubts.open.insert(slot, case);
            }
            _ => {}
        }
    }

    /// Memory is given out again. Reports work that perhaps still uses it.
    pub(super) fn reused_in_doubt(
        &mut self,
        new: PlacementId,
        (heap, start, end): (HeapId, u64, u64),
        doubts: Vec<(u64, u64, Vec<Doubt>)>,
    ) {
        for doubt in doubts.into_iter().flat_map(|(_, _, doubts)| doubts) {
            let running = doubt.uses.beyond(&self.known);
            if running.is_empty() || self.doubts.reported(doubt.slot) {
                continue;
            }
            let rule = (Rule::ReuseAfterFence, "placed over used memory");
            let about = About::Range(heap, start, end);
            let resource = doubt.resource;
            let queues: Vec<QueueId> = running.iter().map(|(queue, _)| *queue).collect();
            let case = self.unsettled(rule, &about, &running, Some(resource), || {
                format!(
                    "{new} was placed at {start:#x}..{end:#x} of {heap}, but the code cannot \
                     know that the work at {} is finished, which perhaps uses this memory for \
                     {resource}. Not certain: {}",
                    super::list(&running),
                    reason(doubt.why, &queues)
                )
            });
            self.doubts.open.insert(doubt.slot, case);
        }
    }

    /// Memory is given out again after a completion that perhaps means the work that used
    /// it. Each slot in `freed` comes with its resource and that work, and is a mistake of
    /// its own.
    pub(super) fn reused_between_completions(
        &mut self,
        new: PlacementId,
        (heap, start, end): (HeapId, u64, u64),
        freed: Vec<(PlacementId, Option<ResourceId>, Points)>,
    ) {
        for (slot, resource, uses) in freed {
            let running = uses.beyond(&self.known);
            if running.is_empty() || self.doubts.reported(slot) {
                continue;
            }
            let rule = (Rule::ReuseAfterFence, "placed over used memory");
            let about = About::Range(heap, start, end);
            let case = self.unsettled(rule, &about, &running, resource, || {
                format!(
                    "{new} was placed at {start:#x}..{end:#x} of {heap}, but the code can \
                     perhaps not know that the work at {}, which uses this memory, is finished. \
                     Not certain: {}",
                    super::list(&running),
                    reason(Unclear::Completion, &[])
                )
            });
            self.doubts.open.insert(slot, case);
        }
    }

    /// Reports something that is wrong in one reading of the recording and right in
    /// another one. Returns the number of the case.
    pub(super) fn unsettled(
        &mut self,
        (rule, kind): Reason,
        about: &About,
        queues: &[Work],
        resource: Option<ResourceId>,
        message: impl FnOnce() -> String,
    ) -> Option<u64> {
        if self.missing(rule).is_some() {
            return None;
        }
        // It needs the books while it is written.
        let mut findings = std::mem::take(&mut self.findings);
        let number = findings.open_case(rule, self.config.list_at_most, || {
            self.violation((rule, kind), about, queues, resource, message())
        });
        self.findings = findings;
        Some(number)
    }

    /// The same for something that was described before.
    pub(super) fn unsettled_loss(&mut self, case: Violation, why: &str) {
        let rule = case.rule;
        if self.missing(rule).is_none() {
            let most = self.config.list_at_most;
            self.findings
                .open_case(rule, most, || not_certain(case, why));
        }
    }
}

pub(super) fn not_certain(mut case: Violation, why: &str) -> Violation {
    case.message = format!("{}. Not certain: {why}", case.message);
    case
}

impl Heap {
    /// Takes the work that perhaps uses a range out of the books.
    pub(super) fn take_doubts(&mut self, start: u64, end: u64) -> Vec<(u64, u64, Vec<Doubt>)> {
        if self.doubts.is_empty() {
            return Vec::new();
        }
        self.doubts.cut(start, end)
    }

    pub(super) fn add_doubt(&mut self, start: u64, end: u64, doubt: &Doubt) {
        let doubt = vec![doubt.clone()];
        self.doubts.join(start, end, &doubt, |to, more| {
            for doubt in more {
                add_slot(to, doubt);
            }
        });
    }
}
