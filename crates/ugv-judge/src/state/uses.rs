//! In a replay: uses that are recorded in a command list and not submitted yet.

use super::{About, Owner, Placed, Slot, State};
use crate::{Rule, Violation};
use std::collections::{BTreeMap, BTreeSet};
use ugv_core::{CallId, PlacementId};
use ugv_trace::{Content, Input, ListId, QueueId};

/// An open use of a resource.
struct Use {
    /// The number of the slot that it needs, or of the first that it can get. The
    /// resource may move, so later slots are needed, too, but earlier ones are not.
    from: u64,
    /// What the resource had when the code was done with the use, and must keep. Not
    /// known if the code may have left the use out. Then the use only explains why a
    /// dead resource is still there.
    placement: Option<PlacementId>,
    /// It was destroyed. A mistake if the work is submitted without anything else in
    /// its place.
    lost: Option<(PlacementId, Violation)>,
}

/// Where uses are recorded: a command list of a queue, or everything without a list.
type List = (QueueId, Option<ListId>);

type Open = BTreeMap<Owner, Use>;

/// The list that an input submits to this queue.
fn submits(input: &Input, to: QueueId) -> Option<List> {
    match *input {
        Input::Submitted { queue, list, .. } if queue == to => Some((queue, list)),
        _ => None,
    }
}

/// An input in a call that is open.
struct Heard {
    call: CallId,
    input: Input,
    owner: Option<Owner>,
    /// In this call, something was submitted on the queue that the input names.
    submitted: bool,
    /// In this call, a submission was refused because of what is in it.
    refused: bool,
    /// In this call, something failed.
    failed: bool,
    /// What was submitted since, if it could be the use that this input is about.
    gone: BTreeSet<PlacementId>,
}

#[derive(Default)]
pub(super) struct Uses {
    /// What was recorded for each list since it was begun.
    open: BTreeMap<List, Open>,
    /// What was in lists that should have been submitted, but nothing reached the queue.
    late: BTreeMap<List, Open>,
    /// Inputs in the calls that are open now.
    heard: Vec<Heard>,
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

    /// The inputs that something can be about that happens in a call. If nobody knows in
    /// which one, it can be about each.
    fn heard_in(&mut self, call: Option<CallId>) -> impl Iterator<Item = &mut Heard> {
        let heard = self.heard.iter_mut();
        heard.filter(move |heard| call.is_none_or(|call| call == heard.call))
    }

    /// A call of the backend failed.
    pub fn call_failed(&mut self, refused_submission: bool, call: Option<CallId>) {
        for heard in self.heard_in(call) {
            heard.failed = true;
            heard.refused |= refused_submission;
        }
    }

    /// Work with `id` was submitted. While the code still records a use, that can be the one, if
    /// the code has not submitted it for another list.
    fn may_be_gone(&mut self, queue: QueueId, id: PlacementId, call: Option<CallId>) {
        let mut all = self.heard.iter().filter(|heard| Some(heard.call) == call);
        let other = all.find_map(|heard| submits(&heard.input, queue));
        for heard in &mut self.heard {
            if let Input::FirstUse { queue: q, list, .. }
            | Input::WholeUpload { queue: q, list, .. } = heard.input
                && q == queue
                && other.is_none_or(|other| other == (queue, list))
            {
                heard.gone.insert(id);
            }
        }
    }

    pub fn submitted(&mut self, queue: QueueId, call: Option<CallId>) {
        for heard in self.heard_in(call) {
            heard.submitted |= submits(&heard.input, queue).is_some();
        }
    }
}

impl State {
    /// An input that opens or ends uses. That happens when the call returns.
    pub(super) fn hear_of_use(&mut self, input: &Input) {
        if self.config.recorded {
            return;
        }
        let owner = match *input {
            Input::FirstUse { id, .. } | Input::WholeUpload { id, .. } => Some(self.owner(id)),
            Input::Submitted { .. } | Input::Discarded { .. } => None,
            _ => return,
        };
        if self.has(Content::Uses) {
            let call = self.asking();
            let nowhere = CallId(0);
            self.uses.heard.push(Heard {
                call: call.unwrap_or(nowhere),
                input: *input,
                owner,
                submitted: false,
                refused: false,
                failed: false,
                gone: BTreeSet::new(),
            });
            if call.is_none() {
                self.uses_heard(nowhere);
            }
        }
    }

    /// A call returns, whatever other calls are still open.
    pub(super) fn uses_heard(&mut self, call: CallId) {
        let open = &mut self.uses.heard;
        let heard: Vec<_> = open.extract_if(.., |heard| heard.call == call).collect();
        for Heard {
            input,
            owner,
            submitted,
            refused,
            failed,
            gone,
            ..
        } in heard
        {
            match input {
                Input::FirstUse { queue, list, .. } | Input::WholeUpload { queue, list, .. } => {
                    if let Some(owner) = owner {
                        self.open_use((queue, list), owner, failed, &gone);
                    }
                }
                Input::Submitted { queue, list, .. } => {
                    let list = (queue, list);
                    // A submission that names a destroyed resource is refused.
                    if submitted || refused {
                        self.blame_losses(list);
                    }
                    if submitted {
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

    /// Some call has `failed` while the code recorded the use, and these placements were
    /// submitted.
    fn open_use(&mut self, list: List, owner: Owner, failed: bool, gone: &BTreeSet<PlacementId>) {
        let (from, mut placement) = self.memory_of(owner);
        // After a failed call, nobody knows if the code has recorded the use.
        if failed {
            placement = None;
        }
        if let Some(p) = placement.and_then(|p| self.placements.get_mut(&p)) {
            p.recorded_for.insert(owner);
        }
        // The code may have submitted it already.
        placement = placement.filter(|p| !gone.contains(p));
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
        self.uses.may_be_gone(queue, id, self.call);
        if self.uses.open.is_empty() && self.uses.late.is_empty() {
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
        // While the code handles the submission of some lists, it is one of these.
        let heard = self.uses.heard.iter();
        let heard = heard.filter(|heard| self.call.is_none_or(|call| call == heard.call));
        let asked: Vec<List> = heard.filter_map(|h| submits(&h.input, queue)).collect();
        let open = self.uses.open.iter();
        let open = open.filter(|(list, _)| asked.is_empty() || asked.contains(list));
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
            let rule = (Rule::ReuseAfterFence, "freed while recorded");
            let violation = self.violation(rule, &about, &[(queue, 0)], Some(resource), message);
            let uses = self.uses.open.get_mut(&list);
            if let Some(open) = uses.and_then(|uses| uses.get_mut(&owner)) {
                open.lost = Some((id, violation));
            }
        }
    }
}
