//! Which slots are dead, and rule 3.

use super::doubts::{add_doubt, reason};
use super::{About, Slot, State, ms};
use crate::Rule;
use crate::points::Points;
use std::sync::Arc;
use ugv_core::{Event, Nanos};
use ugv_trace::{HeapId, QueueId, ResourceId};

pub(super) struct Death {
    /// Counts up. A deadline names the death it belongs to.
    number: u64,
    pub since: Nanos,
    blamed: bool,
    /// It was reported as an open case with this number.
    open: Option<u64>,
    /// The report can mean another resource that had the same id.
    pub unclear: bool,
}

impl Death {
    /// Nothing was wrong with it.
    pub fn settled(&self) -> bool {
        !self.blamed && self.open.is_none() && !self.unclear
    }
}

impl State {
    /// The newest slot that is not dead. If an earlier resource with the same id still has
    /// one, too, nobody knows which is meant, until there is a report for each.
    pub(super) fn ended(&mut self, resource: ResourceId, note: &Arc<Event>) {
        self.reports_deaths = true;
        let mut found: Vec<(HeapId, u64)> = Vec::new();
        let mut creations: Vec<u64> = Vec::new();
        let mut before = false;
        for &(heap, start) in self.slots_of.get(&resource).into_iter().flatten().rev() {
            let slot = self.heaps.get(&heap).and_then(|h| h.slots.get(start));
            let Some((_, slot)) = slot else {
                continue;
            };
            let unclear = slot.dead.as_ref().map(|death| death.unclear);
            if unclear != Some(false) && !creations.contains(&slot.creation) {
                creations.push(slot.creation);
                found.push((heap, start));
                before |= unclear.is_some();
            }
        }
        let reports = self.unclear_ends.remove(&resource).filter(|_| before);
        let reports = reports.unwrap_or(0) + 1;
        let unclear = (found.len() as u64) > reports;
        if unclear {
            self.unclear_ends.insert(resource, reports);
        }
        for (heap, start) in found {
            self.slot_ended((heap, start), unclear, note);
        }
    }

    fn slot_ended(&mut self, (heap, start): (HeapId, u64), unclear: bool, note: &Arc<Event>) {
        let timed = self.missing(Rule::ReclaimInTime).is_none();
        let (number, since) = (self.next, self.now);
        self.next += 1;
        let Some(h) = self.heaps.get_mut(&heap) else {
            return;
        };
        let Some((end, _)) = h.slots.get(start) else {
            return;
        };
        h.region(start, end).push(note);
        if let Some(slot) = h.slots.get_mut(start) {
            slot.dead = Some(Death {
                number,
                since,
                blamed: false,
                open: None,
                unclear,
            });
        }
        if timed {
            let due = since.saturating_add(self.config.reclaim_within_ns);
            self.deadlines.insert((due, number), (heap, start));
        }
    }

    /// A resource has lost its last slot. If one of the reports that can mean several
    /// resources can mean this one, then one of them did, most likely.
    pub(super) fn report_explained(&mut self, slot: &Slot) {
        let could_be_meant = slot.dead.as_ref().is_some_and(|death| death.unclear);
        if could_be_meant && self.slots(slot.owner()).next().is_none() {
            self.take_back_report(slot.resource);
        }
    }

    fn take_back_report(&mut self, resource: ResourceId) {
        if let Some(reports) = self.unclear_ends.get_mut(&resource) {
            *reports = reports.saturating_sub(1);
        }
    }

    /// The code wants a resource again and keeps its newest slot.
    pub(super) fn revived(&mut self, resource: ResourceId, note: &Arc<Event>) {
        let newest = self.slots_of.get(&resource).and_then(|slots| slots.last());
        if let Some(&(heap, start)) = newest
            && let Some(h) = self.heaps.get_mut(&heap)
            && let Some((end, _)) = h.slots.get(start)
        {
            h.region(start, end).push(note);
            let death = h.slots.get_mut(start).and_then(|slot| slot.dead.take());
            if death.is_some_and(|death| death.unclear) {
                // The report meant this one after all, most likely.
                self.take_back_report(resource);
            }
        }
        self.code_wants(resource);
    }

    /// Since when nothing has needed a slot, if a fence covers all of `uses`.
    fn unused_since(&self, since: Nanos, uses: &Points) -> Option<Nanos> {
        // Without such a fence, nobody can reclaim it.
        uses.iter().try_fold(since, |since, (queue, point)| {
            Some(since.max(self.queues.get(&queue)?.finished_at(point)?))
        })
    }

    /// Looks at the dead slots whose time may be up.
    ///
    /// Every slot is looked at once per time limit at most: the deadline is only
    /// worked out when the earliest possible one has passed.
    pub(super) fn look_at_deadlines(&mut self) {
        while let Some(entry) = self.deadlines.first_entry() {
            let (due, number) = *entry.key();
            if due >= self.now {
                return;
            }
            let place = entry.remove();
            if let Some(due) = self.look_at_dead_slot(place, number) {
                self.deadlines.insert((due, number), place);
            }
        }
    }

    /// Returns when to look at the slot again.
    fn look_at_dead_slot(&mut self, (heap, start): (HeapId, u64), number: u64) -> Option<Nanos> {
        let h = self.heaps.get(&heap)?;
        let (end, slot) = h.slots.get(start)?;
        let death = slot.dead.as_ref().filter(|d| d.number == number)?;
        let limit = self.config.reclaim_within_ns;
        let later = self.now.saturating_add(limit);
        let pinned = self.is_current(slot) && self.pins.hold(slot.resource);
        let [certain, perhaps] = &slot.needed;
        if pinned || self.uses.hold(slot) || certain.any() {
            return Some(later);
        }
        let mut uses = slot.uses.clone();
        let mut doubt = slot.doubt.clone();
        for (_, _, id) in h.placed.overlapping(start, end) {
            if let Some(p) = self.placements.get(id) {
                uses.join(&p.uses);
                if let Some(more) = &p.doubt {
                    add_doubt(&mut doubt, more);
                }
            }
        }
        let due = |since: Option<Nanos>| since.map_or(later, |at| at.saturating_add(limit));
        let since = self.unused_since(death.since.max(certain.until), &uses);
        if due(since) >= self.now {
            return Some(due(since));
        }
        let resource = slot.resource;
        // Now it is too late, unless what is not certain holds it.
        let mut again = later;
        let mut why = None;
        let mut queues: Vec<_> = uses.iter().collect();
        if death.unclear {
            why = Some(format!(
                "the report that {resource} ended can mean another resource with the same id; an \
                 id for each resource would settle it"
            ));
        } else if perhaps.any() {
            why = perhaps.why.map(|why| reason(why, &[]));
        } else if perhaps.until > 0 || doubt.is_some() {
            let none = Points::default();
            let more = doubt.as_ref().map_or(&none, |doubt| &doubt.uses);
            let since = since.map(|since| since.max(perhaps.until));
            let since = since.and_then(|since| self.unused_since(since, more));
            if due(since) >= self.now {
                again = due(since);
                queues.extend(more.iter());
                let on: Vec<QueueId> = more.iter().map(|(queue, _)| queue).collect();
                let unclear = doubt.as_ref().map(|doubt| doubt.why).or(perhaps.why);
                why = unclear.map(|why| reason(why, &on));
            }
        }
        let waited = self.now - since.unwrap_or(self.now);
        let open = death.open;
        let slot = self.heaps.get_mut(&heap)?.slots.get_mut(start)?;
        let death = slot.dead.as_mut()?;
        death.blamed = why.is_none();
        let (rule, about) = (Rule::ReclaimInTime, About::Range(heap, start, end));
        let message = move || {
            format!(
                "{resource} is dead and unused by the GPU for {}, but still has its slot at \
                 {start:#x}..{end:#x} of {heap} (limit {})",
                ms(waited),
                ms(limit)
            )
        };
        let Some(why) = why else {
            if let Some(number) = open {
                self.findings.close(rule, number);
            }
            self.broken(rule, about, &queues, Some(resource), message);
            return None;
        };
        if open.is_none() {
            let message = || format!("{}. Not certain: {why}", message());
            let case = self.unsettled(rule, &about, &queues, Some(resource), message);
            let slot = self.heaps.get_mut(&heap)?.slots.get_mut(start)?;
            slot.dead.as_mut()?.open = case;
        }
        Some(again)
    }
}
