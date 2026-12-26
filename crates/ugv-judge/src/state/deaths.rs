//! Which slots are dead, and rule 3.

use super::doubts::{add_doubt, reason};
use super::{About, Slot, State, ms};
use crate::Rule;
use crate::points::Points;
use std::sync::Arc;
use ugv_core::{Event, Nanos, Unclear};
use ugv_trace::{HeapId, QueueId, ResourceId};

pub(super) struct Death {
    /// Counts up. A deadline names the death it belongs to.
    number: u64,
    since: Nanos,
    /// The first report that perhaps means it.
    first: Nanos,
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

    /// The time counts from now on at the earliest.
    pub fn restart(&mut self, now: Nanos) {
        self.since = self.since.max(now);
        self.first = self.first.max(now);
    }
}

/// Why it is not certain that a slot is dead.
pub(super) fn another_ended(resource: ResourceId) -> String {
    format!(
        "the report that {resource} ended can mean another resource with the same id; an id for \
         each resource would settle it"
    )
}

impl State {
    /// The newest slot that is not dead. If an earlier resource with the same id still has
    /// one, too, nobody knows which is meant, until there is a report for each slot.
    pub(super) fn ended(&mut self, resource: ResourceId, note: &Arc<Event>) {
        self.reports_deaths = true;
        // Every slot that is not dead for certain, the newest first, with its resource and
        // whether an earlier report can mean it.
        let mut alive: Vec<((HeapId, u64), u64, bool)> = Vec::new();
        for &(heap, start) in self.slots_of.get(&resource).into_iter().flatten().rev() {
            let slot = self.heaps.get(&heap).and_then(|h| h.slots.get(start));
            if let Some((_, slot)) = slot
                && slot.dead.as_ref().is_none_or(|death| death.unclear)
            {
                alive.push(((heap, start), slot.creation, slot.dead.is_some()));
            }
        }
        let reports = self.unclear_ends.remove(&resource).unwrap_or(0) + 1;
        let several = alive.windows(2).any(|pair| pair[0].1 != pair[1].1);
        let each = reports >= alive.len() as u64;
        if several && !each {
            self.unclear_ends.insert(resource, reports);
        }
        // Of each resource, it can mean the newest one, or the next one if an earlier report
        // meant that.
        let mut passed: Vec<u64> = Vec::new();
        for (i, (place, creation, before)) in alive.into_iter().enumerate() {
            let sure = each || i == 0 && !several;
            if sure || !passed.contains(&creation) {
                self.slot_ended(place, !sure, note);
            }
            if !before {
                passed.push(creation);
            }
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
        let mut first = since;
        if let Some(slot) = h.slots.get_mut(start) {
            let before = slot.dead.take();
            first = before.as_ref().map_or(since, |death| death.first);
            slot.dead = Some(Death {
                number,
                since,
                first,
                blamed: false,
                open: before.and_then(|death| death.open),
                unclear,
            });
        }
        if timed {
            let due = first.saturating_add(self.config.reclaim_within_ns);
            self.deadlines.insert((due, number), (heap, start));
        }
    }

    /// A slot is gone. If one of the reports that can mean several resources can mean this
    /// slot, then one of them did, most likely.
    pub(super) fn report_explained(&mut self, slot: &Slot) {
        if slot.dead.as_ref().is_some_and(|death| death.unclear) {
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

    /// Since when nothing has needed a slot, if a fence covers all of `uses`, for certain or
    /// perhaps.
    fn unused_since(&self, since: Nanos, uses: &Points, perhaps: bool) -> Option<Nanos> {
        // Without such a fence, nobody can reclaim it.
        uses.iter().try_fold(since, |since, (queue, point)| {
            let queue = self.queues.get(&queue)?;
            Some(since.max(queue.finished_at(point, perhaps)?))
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
        let first = death.first.max(certain.until);
        let ended = death.since.max(certain.until);
        let sooner = self.unused_since(first, &uses, true);
        if due(sooner) >= self.now {
            return Some(due(sooner));
        }
        let surely = self.unused_since(ended, &uses, false);
        let only_perhaps = due(surely) >= self.now;
        let since = if only_perhaps { sooner } else { surely };
        let resource = slot.resource;
        // Now it is too late, unless what is not certain holds it.
        let mut again = later;
        let mut why = None;
        let another = || another_ended(resource);
        let mut queues: Vec<_> = uses.iter().collect();
        if death.unclear {
            why = Some(another());
        } else if only_perhaps {
            again = due(surely);
            let finished = due(self.unused_since(first, &uses, false)) < self.now;
            why = Some(if finished {
                another()
            } else {
                reason(Unclear::Completion, &[])
            });
        } else if perhaps.any() {
            why = perhaps.why.map(|why| reason(why, &[]));
        } else if perhaps.until > 0 || doubt.is_some() {
            let none = Points::default();
            let more = doubt.as_ref().map_or(&none, |doubt| &doubt.uses);
            let since = since.map(|since| since.max(perhaps.until));
            let since = since.and_then(|since| self.unused_since(since, more, false));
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
        const KIND: &str = "dead and never freed";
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
            self.broken((rule, KIND), about, &queues, Some(resource), message);
            return None;
        };
        if open.is_none() {
            let message = || format!("{}. Not certain: {why}", message());
            let case = self.unsettled((rule, KIND), &about, &queues, Some(resource), message);
            let slot = self.heaps.get_mut(&heap)?.slots.get_mut(start)?;
            slot.dead.as_mut()?.open = case;
        }
        Some(again)
    }
}
