//! What the recording says about the slots that lists use.

use super::{List, Notes, index};
use crate::{BackendOp, Misnamed, PlacementId};
use std::collections::{BTreeMap, BTreeSet};
use ugv_trace::{HeapId, ResourceId};

impl Notes {
    /// The recording says which slot a list uses.
    pub(super) fn slot_named(
        &mut self,
        at: usize,
        list: List,
        resource: ResourceId,
        place: (HeapId, u64),
    ) {
        let Some(&slot) = self.placed.get(&place) else {
            self.name_ignored(at, list, resource, place, Misnamed::NoSlot);
            return;
        };
        let of_slot = &self.slots[index(slot)];
        if of_slot.resource != resource {
            let (owner, creation) = (of_slot.resource, of_slot.creation);
            self.name_ignored(at, list, resource, place, Misnamed::SlotOf(owner));
            // Perhaps only the resource is wrong.
            for i in self
                .unnamed
                .get(&(list, owner))
                .cloned()
                .into_iter()
                .flatten()
            {
                self.perhaps_misnamed(i, at);
            }
            let for_new = self.has_new(list, owner);
            self.perhaps_changed(at, list, owner, creation, for_new);
            return;
        }
        let (creation, since) = (of_slot.creation, of_slot.since);
        let current = self.lists.get(&list).copied();
        let uses = &self.uses;
        let unnamed = self.unnamed.entry((list, resource)).or_default();
        let last = unnamed.iter().rfind(|i| uses[**i].creation == creation);
        let newest = last.map(|i| uses[*i].batch);
        let mut meant = Vec::new();
        unnamed.retain(|i| {
            let open = &uses[*i];
            // Work that was submitted and is not the current list must fit otherwise.
            let had = since < open.end;
            let mine = open.creation == creation
                && Some(open.batch) == newest
                && (newest == current || had || open.slots.contains(&slot));
            if mine {
                meant.push(*i);
            }
            !mine
        });
        let mut fits = false;
        if meant.is_empty() || newest != current {
            // The program has changed the recorded work.
            let (changed, perhaps) = self.named_last(list, resource, creation);
            fits = !changed.is_empty() || !perhaps.is_empty();
            for i in perhaps {
                self.name_is_unknown(i, at);
                self.can_mean(i, slot);
            }
            if !meant.is_empty() && fits {
                // Or it is about the work before that.
                for i in meant.into_iter().chain(changed) {
                    self.name_is_unknown(i, at);
                    self.can_mean(i, slot);
                }
                self.last_named
                    .insert((list, resource, creation), (at, None));
                return;
            }
            meant.extend(changed);
        }
        if meant.is_empty() && !fits {
            self.name_ignored(at, list, resource, place, Misnamed::NoUse);
            for i in self.unnamed_of.remove(&resource).unwrap_or_default() {
                if self.uses[i].named.is_empty() {
                    self.perhaps_misnamed(i, at);
                }
            }
            // Perhaps the work of another list was changed. After that, it takes another
            // name to be certain about it again.
            let mut named = self.named_in.remove(&(resource, creation));
            let same = named.as_mut().and_then(|named| named.remove(&slot));
            for (other, lists) in named.into_iter().flatten() {
                for list in lists {
                    let last = self.last_named.get(&(list, resource, creation));
                    if last.is_some_and(|(_, named)| *named == Some(other)) {
                        let for_new = self.has_new(list, resource);
                        self.perhaps_changed(at, list, resource, creation, for_new);
                    }
                }
            }
            if let Some(same) = same {
                let named = BTreeMap::from([(slot, same)]);
                self.named_in.insert((resource, creation), named);
            }
            return;
        }
        if newest == current && meant.iter().any(|i| self.uses[*i].misnamed.is_some()) {
            // Perhaps they had a name that got lost. Then this one is for a change, which
            // can concern the others, too.
            let (changed, perhaps) = self.named_last(list, resource, creation);
            for i in changed.into_iter().chain(perhaps) {
                self.uses[i].lost = true;
                self.name_is_unknown(i, at);
                self.can_mean(i, slot);
            }
        }
        for i in self.lost_before_others(&meant) {
            meant.retain(|other| *other != i);
            self.name_is_unknown(i, self.uses[i].begin);
            self.can_mean(i, slot);
        }
        for i in meant {
            if self.uses[i]
                .named
                .last()
                .is_some_and(|(_, name)| name.is_none())
            {
                // Work that was submitted with a wrong name can mean this slot, too.
                self.can_mean(i, slot);
            } else if self.comes_too_late(i, slot) {
                self.name_is_unknown(i, self.uses[i].begin);
                self.can_mean(i, slot);
            }
            self.uses[i].named.push((at, Some(slot)));
        }
        self.last_named
            .insert((list, resource, creation), (at, Some(slot)));
        let named_in = self.named_in.entry((resource, creation)).or_default();
        named_in.entry(slot).or_default().insert(list);
        self.misnamed.remove(&(list, resource));
    }

    /// Those of the `meant` uses that perhaps had a name of their own, which got lost before
    /// the last of them was recorded. The next name is for the later ones.
    fn lost_before_others(&mut self, meant: &[usize]) -> Vec<usize> {
        let newest = meant.iter().map(|i| self.uses[*i].begin).max();
        let mut lost = Vec::new();
        for &i in meant {
            let open = &mut self.uses[i];
            if open.misnamed.is_some_and(|at| Some(at) < newest) && open.named.is_empty() {
                open.lost = true;
                lost.push(i);
            }
        }
        lost
    }

    /// A name that says nothing was perhaps for recorded work that was changed. If the list
    /// has uses without a name, it is `for_new` ones. But if those were changed after a name
    /// that got lost, it can be for the others, too.
    fn perhaps_changed(
        &mut self,
        at: usize,
        list: List,
        resource: ResourceId,
        creation: u64,
        for_new: bool,
    ) {
        let (changed, perhaps) = self.named_last(list, resource, creation);
        for &i in perhaps.iter().chain(changed.iter().filter(|_| for_new)) {
            self.uses[i].lost = true;
        }
        for i in changed.into_iter().chain(perhaps) {
            self.name_is_unknown(i, at);
        }
        self.last_named
            .insert((list, resource, creation), (at, None));
    }

    /// Whether a list has uses of a resource without a name.
    fn has_new(&self, list: List, resource: ResourceId) -> bool {
        let current = self.lists.get(&list);
        let unnamed = self.unnamed.get(&(list, resource)).into_iter().flatten();
        let mut batches = unnamed.map(|i| self.uses[*i].batch);
        batches.any(|batch| Some(&batch) == current)
    }

    /// The uses in the current list that have the last name for the resource. Those that
    /// perhaps have it follow.
    fn named_last(
        &self,
        list: List,
        resource: ResourceId,
        creation: u64,
    ) -> (Vec<usize>, Vec<usize>) {
        let Some(&last) = self.last_named.get(&(list, resource, creation)) else {
            return Default::default();
        };
        let current = self.lists.get(&list);
        let recorded = current.map(|batch| &self.batches[*batch].uses);
        let mut meant = Vec::new();
        let mut perhaps = Vec::new();
        for &i in recorded.into_iter().flatten() {
            let open = &self.uses[i];
            let Some(&name) = open.named.last() else {
                continue;
            };
            if (open.resource, open.creation) != (resource, creation) {
                continue;
            }
            let same = match last.1 {
                Some(_) => name.1 == last.1,
                None => name == last,
            };
            // Two that are not known can be the same.
            let unknown = name.1.is_none() || last.1.is_none();
            if same && !open.lost {
                meant.push(i);
            } else if unknown {
                perhaps.push(i);
            }
        }
        (meant, perhaps)
    }

    /// Whether the first name of a use came after the submission, for a slot that the work
    /// did perhaps not get. Then it can mean the next submission of the list, too.
    fn comes_too_late(&self, i: usize, slot: PlacementId) -> bool {
        let open = &self.uses[i];
        let since = self.slots[index(slot)].since;
        open.named.is_empty()
            && open.end < since
            && self.batches[open.batch].submitted
            // After a wrong name, it is not known either if the work waited for this slot.
            && (open.answered < since || open.misnamed.is_some() || !open.slots.contains(&slot))
    }

    /// A name says nothing. So it is not known which slot the uses mean that it was made
    /// for.
    fn name_ignored(
        &mut self,
        at: usize,
        list: List,
        resource: ResourceId,
        (heap, offset): (HeapId, u64),
        why: Misnamed,
    ) {
        let (queue, number) = list;
        let op = BackendOp::NameIgnored {
            resource,
            queue,
            list: number,
            heap,
            offset,
            why,
        };
        self.names_ignored.push((at, op));
        // The use can still come.
        self.misnamed.insert((list, resource));
        if why == Misnamed::NoUse {
            return;
        }
        // Those since the last name, or the ones of which the slot has changed.
        let mut unnamed: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for i in self.unnamed.remove(&(list, resource)).unwrap_or_default() {
            let open = &self.uses[i];
            unnamed.entry(open.creation).or_default().push(i);
        }
        let current = self.lists.get(&list).copied();
        let recorded = current.map(|batch| &self.batches[batch].uses);
        let recorded = recorded.into_iter().flatten().map(|i| &self.uses[*i]);
        let recorded = recorded.filter(|open| open.resource == resource);
        for creation in recorded.map(|open| open.creation).collect::<BTreeSet<_>>() {
            unnamed.entry(creation).or_default();
        }
        for (creation, mut meant) in unnamed {
            let newest = meant.last().map(|i| self.uses[*i].batch);
            let first = meant.partition_point(|i| Some(self.uses[*i].batch) != newest);
            let older = meant.drain(..first);
            let unnamed = self.unnamed.entry((list, resource)).or_default();
            unnamed.extend(older);
            let for_new = newest.is_some() && newest == current;
            self.perhaps_changed(at, list, resource, creation, for_new);
            self.lost_before_others(&meant);
            for i in meant {
                self.name_is_unknown(i, at);
            }
        }
    }

    /// From a record on, a use means a slot that is not known.
    fn name_is_unknown(&mut self, i: usize, at: usize) {
        if let Some(&(_, Some(before))) = self.uses[i].named.last()
            && !self.uses[i].slots.contains(&before)
        {
            self.uses[i].slots.insert(0, before);
        }
        self.any_slot(i);
        self.uses[i].named.push((at, None));
    }

    /// The same, but if there is a name later, it counts from the beginning.
    pub(super) fn perhaps_misnamed(&mut self, i: usize, at: usize) {
        self.any_slot(i);
        self.uses[i].misnamed.get_or_insert(at);
    }

    fn can_mean(&mut self, i: usize, slot: PlacementId) {
        let slots = &mut self.uses[i].slots;
        if !slots.contains(&slot) {
            slots.push(slot);
        }
    }

    /// A use can mean every slot that its resource has. Work that was submitted can not get
    /// one that comes long after that.
    fn any_slot(&mut self, i: usize) {
        let open = &mut self.uses[i];
        let exist = self.slots_of.get(&open.resource).into_iter().flatten();
        let others = exist.filter(|slot| {
            let of_slot = &self.slots[index(**slot)];
            let possible = of_slot.since < open.end || of_slot.since < open.answered;
            possible && of_slot.creation == open.creation && !open.slots.contains(slot)
        });
        // The newest one that it had before stays the last.
        let others: Vec<_> = others.copied().collect();
        open.slots.splice(0..0, others);
    }

    /// A list ends, and what comes after that is a new one.
    pub(super) fn forget_misnamed(&mut self, list: List) {
        let of_list = (list, ResourceId(0))..=(list, ResourceId(u64::MAX));
        while let Some(&entry) = self.misnamed.range(of_list.clone()).next() {
            self.misnamed.remove(&entry);
        }
    }
}
