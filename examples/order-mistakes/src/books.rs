//! Which resource has which slot, and when a slot may go to another resource.

use crate::heaps::Room;
use crate::release::{Release, Unused};
use crate::{Choice, Config, Place};
use std::collections::{BTreeMap, BTreeSet};
use ugv_core::{Access, AccessKind, BackendError, Harness, Nanos, PlacementId};
use ugv_trace::{HeapId, ListId, Memory, Outcome, QueueId, ResourceDesc, ResourceId};

/// How often a call is tried before the code does without it.
pub const TRIES: u32 = 4;

/// The last use of a slot on one queue.
#[derive(Clone, Copy)]
struct Last {
    queue: usize,
    /// The use is over when the fence has reached this.
    value: u64,
    /// When the work was put together.
    at: Nanos,
}

/// The last uses on each queue. Few resources are used on more than one or two queues, however
/// many there are.
#[derive(Clone, Default)]
struct Uses(Vec<Last>);

impl Uses {
    fn raise(&mut self, last: Last) {
        match self.0.iter_mut().find(|l| l.queue == last.queue) {
            Some(old) if old.value > last.value => {}
            Some(old) => *old = last,
            None => self.0.push(last),
        }
    }
}

/// One queue and its fence.
#[derive(Default)]
struct Queue {
    /// The last value that the queue was successfully told to signal. The next signal carries
    /// this value plus one.
    signaled: u64,
    /// The queue has work that no signal follows yet. Maintenance makes one for all of it,
    /// unless another queue has to wait for it before.
    owed: bool,
    /// The last value the fence is known to have reached.
    seen: u64,
    /// The values of the other queues that this one already waits for.
    waited: BTreeMap<usize, u64>,
    /// Command lists that were not thrown away. Those without a number share one place, and
    /// only until they are submitted.
    lists: BTreeMap<Option<ListId>, List>,
}

/// A command list.
#[derive(Default)]
struct List {
    uses: Vec<Use>,
    submitted: bool,
}

/// A resource. Applications can give its `id` to another one while this one is still here,
/// which gets the next `turn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    pub id: ResourceId,
    turn: u32,
}

/// One use in a command list, which refers to the slot from then on.
#[derive(Clone, Copy)]
struct Use {
    name: Name,
    kind: AccessKind,
    placement: PlacementId,
}

/// A place in one of the lists of dead resources. It is out of date, and skipped, once the
/// resource has another ticket or is no longer dead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    name: Name,
    ticket: u64,
}

/// A dead resource that is queued for release.
#[derive(Clone, Copy)]
struct Candidate {
    ticket: u64,
    /// When its time to come back is over.
    due: Nanos,
    /// It is in one of the lists.
    listed: bool,
}

/// The memory of a resource, as a command list refers to it.
#[derive(Clone, Copy)]
pub struct Found {
    placement: PlacementId,
    heap: HeapId,
    offset: u64,
}

/// The memory of a resource.
pub struct Slot {
    room: Room,
    placement: PlacementId,
    /// How many bytes at the start still hold what an earlier resource wrote.
    old_bytes: u64,
    used: Uses,
    /// The queue that wrote last, and the value after that.
    written: Option<(usize, u64)>,
}

impl Slot {
    pub fn new(room: Room, placement: PlacementId, old_bytes: u64) -> Self {
        Self {
            room,
            placement,
            old_bytes,
            used: Uses::default(),
            written: None,
        }
    }

    pub fn unused(&self, name: Name) -> Unused {
        Unused {
            name,
            placement: self.placement,
            room: self.room,
        }
    }

    fn found(&self) -> Found {
        Found {
            placement: self.placement,
            heap: self.room.id,
            offset: self.room.offset,
        }
    }
}

struct Resource {
    desc: ResourceDesc,
    covered: bool,
    released: bool,
    /// Another resource has its `id` now.
    replaced: bool,
    pins: u32,
    /// Not in use by the application any more.
    dead: bool,
    slot: Option<Slot>,
    /// Uses in command lists that were not submitted.
    open: u32,
    candidate: Option<Candidate>,
    /// Its turn came while there were open uses. Goes on when there are none.
    parked: bool,
}

impl Resource {
    fn is(&self, entry: Entry) -> bool {
        self.dead && self.candidate.is_some_and(|c| c.ticket == entry.ticket)
    }
}

/// What a command list wants to use.
pub struct Wanted {
    pub name: Name,
    pub desc: ResourceDesc,
    /// Its memory, if it has some.
    pub found: Option<Found>,
}

/// Where and how a command list uses something.
#[derive(Clone, Copy)]
pub struct How {
    pub queue: QueueId,
    pub list: Option<ListId>,
    pub kind: AccessKind,
}

/// Work on its way to a queue.
pub struct Batch {
    queue: usize,
    uses: Vec<Use>,
    /// The same for the backend.
    pub accesses: Vec<Access>,
    /// When it was put together.
    at: Nanos,
    /// The value that follows it, if that is known.
    value: Option<u64>,
    /// How many others were on their way before it.
    before: u32,
    /// The first batch has the number 1, and so on.
    number: u64,
    /// What has to be overwritten with zeros before the queue gets it. Empty if that was done.
    pub zeros: Vec<Zeros>,
}

/// Old contents in the slot of a resource that a batch uses.
#[derive(Clone, Copy)]
pub struct Zeros {
    name: Name,
    pub heap: HeapId,
    pub offset: u64,
    pub bytes: u64,
}

/// What became of an entry whose turn has come.
pub enum Turn {
    /// The resource gave up its slot.
    Unused(Unused),
    /// It has to wait again.
    Later(Entry),
    /// It is out of date.
    Over,
}

/// Everything about resources and queues.
pub struct Books {
    choice: Choice,
    grace_ns: Nanos,
    harness: Harness,
    resources: BTreeMap<Name, Resource>,
    queues: Vec<Queue>,
    next_ticket: u64,
    /// Batches on their way to a queue. Their uses are not open any more, and the values after
    /// them are not noted yet. So as long as there are any, no slot is given up.
    under_way: u32,
    /// The queue whose batch counts.
    counted: Option<usize>,
    /// How many batches have begun so far, and how many of them are over.
    begun: u64,
    ended: u64,
    /// The numbers of those that are on their way.
    on_their_way: BTreeSet<u64>,
    /// How many had begun when the step looked whose turn has come.
    begun_before_look: u64,
    /// Dead resources that are in no list yet. The next step sorts them in.
    pub fresh: Vec<Entry>,
    /// There are dead resources that are in no list.
    pub look_again: bool,
    /// Bytes of the slots of dead resources.
    pub dead_bytes: u64,
}

fn try_often<T>(mut call: impl FnMut() -> Result<T, BackendError>) -> Result<T, BackendError> {
    let mut result = call();
    for _ in 1..TRIES {
        if result.is_ok() {
            break;
        }
        result = call();
    }
    result
}

impl Books {
    pub fn new(config: Config, harness: Harness) -> Self {
        Self {
            choice: config.choice,
            grace_ns: config.grace_ns,
            resources: BTreeMap::new(),
            queues: (0..harness.queues).map(|_| Queue::default()).collect(),
            next_ticket: 0,
            under_way: 0,
            counted: None,
            begun: 0,
            ended: 0,
            on_their_way: BTreeSet::new(),
            begun_before_look: 0,
            fresh: Vec::new(),
            look_again: false,
            dead_bytes: 0,
            harness,
        }
    }

    fn report(&self, outcome: Outcome) {
        self.harness.outcomes.report(outcome);
    }

    fn now(&self) -> Nanos {
        self.harness.clock.now()
    }

    // ---- What the application does ----

    /// The last resource with this `id`, also if it was replaced.
    fn last(&self, id: ResourceId) -> Option<(Name, &Resource)> {
        let [first, last] = [0, u32::MAX].map(|turn| Name { id, turn });
        let mut all = self.resources.range(first..=last);
        all.next_back().map(|(name, r)| (*name, r))
    }

    fn name(&self, id: ResourceId) -> Option<Name> {
        let last = self.last(id).filter(|(_, r)| !r.replaced);
        last.map(|(name, _)| name)
    }

    /// A resource exists. It gets memory when it is used. If its `id` is still in the books,
    /// that resource is gone, and nothing brings it back. Memory that is mapped page by page, or
    /// that comes from an unknown pool, is none of our business.
    ///
    /// This and the next four return what is dead now and in no list yet.
    pub fn create(&mut self, id: ResourceId, desc: ResourceDesc) -> Vec<Entry> {
        let mut name = Name { id, turn: 0 };
        let mut ended = Vec::new();
        if let Some((old, _)) = self.last(id) {
            name.turn = old.turn + 1;
            ended = self.change(old, |r| {
                r.replaced = true;
                r.released = true;
                r.pins = 0;
            });
        }
        let pools = self.harness.settings.pools.len();
        if desc.memory == Memory::PageMapped || desc.pool.0 as usize >= pools {
            return ended;
        }
        let resource = Resource {
            desc,
            covered: false,
            released: false,
            replaced: false,
            pins: 0,
            dead: false,
            slot: None,
            open: 0,
            candidate: None,
            parked: false,
        };
        self.resources.insert(name, resource);
        ended
    }

    pub fn cover(&mut self, id: ResourceId, covered: bool) -> Vec<Entry> {
        self.change_newest(id, |r| r.covered = covered)
    }

    pub fn release(&mut self, id: ResourceId) -> Vec<Entry> {
        self.change_newest(id, |r| r.released = true)
    }

    pub fn pin(&mut self, id: ResourceId) -> Vec<Entry> {
        self.change_newest(id, |r| r.pins = r.pins.saturating_add(1))
    }

    pub fn unpin(&mut self, id: ResourceId) -> Vec<Entry> {
        self.change_newest(id, |r| r.pins = r.pins.saturating_sub(1))
    }

    fn change_newest(&mut self, id: ResourceId, change: impl FnOnce(&mut Resource)) -> Vec<Entry> {
        let name = self.name(id);
        name.map_or_else(Vec::new, |name| self.change(name, change))
    }

    /// Changes a resource and finds out whether that ends or revives it.
    fn change(&mut self, name: Name, change: impl FnOnce(&mut Resource)) -> Vec<Entry> {
        let due = self.now().saturating_add(self.grace_ns);
        let mut ended = Vec::new();
        let Some(r) = self.resources.get_mut(&name) else {
            return ended;
        };
        change(r);
        let was_dead = r.dead;
        r.dead = (r.covered || r.released) && r.pins == 0;
        let Some(slot) = &r.slot else {
            if r.dead && r.released {
                self.resources.remove(&name);
            }
            return ended;
        };
        let bytes = slot.room.bytes;
        match (was_dead, r.dead) {
            (false, true) => {
                let ticket = self.next_ticket;
                self.next_ticket += 1;
                r.candidate = Some(Candidate {
                    ticket,
                    due,
                    listed: false,
                });
                ended.push(Entry { name, ticket });
                self.dead_bytes += bytes;
                self.report(Outcome::ResourceEnded { resource: name.id });
            }
            (true, false) => {
                r.candidate = None;
                r.parked = false;
                self.dead_bytes -= bytes;
                if self.choice.at(Place::Walk) {
                    // The step need not look at it in vain.
                    self.fresh.retain(|entry| entry.name != name);
                }
                self.report(Outcome::ResourceRevived { resource: name.id });
            }
            _ => {}
        }
        ended
    }

    /// A command list is about to use a resource, which is alive from now on. If the list was
    /// submitted, it was reset before this, and what was in it is gone.
    pub fn bring_back(
        &mut self,
        id: ResourceId,
        queue: QueueId,
        list: Option<ListId>,
    ) -> Option<Wanted> {
        let lists = &mut self.queues.get_mut(queue.0 as usize)?.lists;
        if let Some(list) = lists.get_mut(&list)
            && std::mem::take(&mut list.submitted)
        {
            list.uses.clear();
        }
        let name = self.name(id)?;
        self.change(name, |r| {
            r.covered = false;
            r.released = false;
        });
        let r = self.resources.get(&name)?;
        Some(Wanted {
            name,
            desc: r.desc,
            found: r.slot.as_ref().map(Slot::found),
        })
    }

    /// The memory that a resource has now.
    pub fn memory_of(&self, name: Name) -> Option<Found> {
        let slot = self.resources.get(&name)?.slot.as_ref();
        slot.map(Slot::found)
    }

    /// A command list uses a resource, in the memory that was `found`, or else in the `new`
    /// slot. Without any memory, the use is skipped. Returns the new slot if it is not needed,
    /// because another list was faster.
    pub fn add_use(
        &mut self,
        wanted: &Wanted,
        how: How,
        found: Option<Found>,
        new: Option<Slot>,
    ) -> Option<Slot> {
        let name = wanted.name;
        let Some(r) = self.resources.get_mut(&name) else {
            return new;
        };
        let mut extra = None;
        let mut allocated = None;
        let found = match (found, new) {
            (Some(found), _) => found,
            (None, Some(new)) => {
                if self.choice.wrong(Place::Install) {
                    assert!(r.slot.is_none(), "{} has memory already", name.id);
                }
                match &r.slot {
                    Some(slot) => {
                        extra = Some(new);
                        slot.found()
                    }
                    None => {
                        allocated = Some(new.room);
                        r.slot.insert(new).found()
                    }
                }
            }
            (None, None) => return None,
        };
        r.open += 1;
        let Found {
            placement,
            heap,
            offset,
        } = found;
        if let Some(room) = allocated {
            self.report(Outcome::SlotAllocated {
                resource: name.id,
                heap: room.id,
                offset: room.offset,
                bytes: room.bytes,
            });
        }
        let How { queue, list, kind } = how;
        let lists = &mut self.queues[queue.0 as usize].lists;
        lists.entry(list).or_default().uses.push(Use {
            name,
            kind,
            placement,
        });
        self.report(Outcome::SlotUsed {
            resource: name.id,
            queue,
            list,
            heap,
            offset,
        });
        extra
    }

    /// A command list will not be submitted, or not again. Returns the dead resources that only
    /// waited for this.
    pub fn throw_away(&mut self, queue: usize, list: Option<ListId>) -> Vec<Entry> {
        let q = self.queues.get_mut(queue);
        let list = q.and_then(|q| q.lists.remove(&list));
        let list = list.filter(|list| !list.submitted);
        self.end_open(&list.unwrap_or_default().uses)
    }

    /// These uses are not open any more. Returns the dead resources that only waited for this.
    fn end_open(&mut self, uses: &[Use]) -> Vec<Entry> {
        let mut ended = Vec::new();
        for used in uses {
            let Some(r) = self.resources.get_mut(&used.name) else {
                continue;
            };
            r.open = r.open.saturating_sub(1);
            if r.open == 0
                && std::mem::take(&mut r.parked)
                && let Some(Candidate { ticket, .. }) = r.candidate
            {
                let name = used.name;
                ended.push(Entry { name, ticket });
            }
        }
        ended
    }

    // ---- Delayed release ----

    fn find(&mut self, entry: Entry) -> Option<&mut Resource> {
        let found = self.resources.get_mut(&entry.name);
        found.filter(|r| r.is(entry))
    }

    /// The first fence value that a slot still has to wait for.
    fn unfinished(&self, slot: &Slot) -> Option<Last> {
        let now = self.now();
        let young = self.choice.mistake(Place::Compare);
        let mut used = slot.used.0.iter();
        let waits = |l: &&Last| l.value > self.queues[l.queue].seen || young && l.at == now;
        used.find(waits).copied()
    }

    /// The same for a dead resource without open uses.
    pub fn waits_for(&self, entry: Entry) -> Option<(usize, u64)> {
        let r = self.resources.get(&entry.name)?;
        if !r.is(entry) || r.open > 0 {
            return None;
        }
        let last = self.unfinished(r.slot.as_ref()?)?;
        Some((last.queue, last.value))
    }

    /// Finds out what a dead resource has to wait for next and puts it there. Returns true if
    /// there is nothing left at the time `now`.
    ///
    /// The fences come first and the grace period second. So a resource is looked at only when
    /// it dies, when a fence passes and when it is freed.
    pub fn route(&mut self, entry: Entry, release: &mut Release, now: Nanos) -> bool {
        let Some(r) = self.find(entry) else {
            return false;
        };
        let Some(candidate) = &mut r.candidate else {
            return false;
        };
        candidate.listed = true;
        let due = candidate.due;
        if r.open > 0 {
            r.parked = true;
            return false;
        }
        if let Some((queue, value)) = self.waits_for(entry) {
            release.wait(queue, value, entry);
            return false;
        }
        if due > now {
            release.wait_until(due, entry);
            return false;
        }
        true
    }

    /// Finds out what the newcomer at this position waits for. It stays among the newcomers.
    /// Returns it if there is nothing.
    pub fn route_fresh(&mut self, at: usize, release: &mut Release) -> Option<Entry> {
        let entry = self.fresh[at];
        let now = self.now();
        self.route(entry, release, now).then_some(entry)
    }

    /// Sorts in what has just died.
    pub fn sort_in(&mut self, entries: Vec<Entry>, release: &mut Release) {
        let now = self.now();
        for entry in entries {
            if self.route(entry, release, now) {
                release.wait_until(now, entry);
            }
        }
    }

    /// Dead resources that are in no list.
    pub fn unlisted(&self) -> Vec<Entry> {
        let all = self.resources.iter().filter_map(|(name, r)| {
            let candidate = r.candidate.filter(|c| r.dead && !c.listed)?;
            Some(Entry {
                name: *name,
                ticket: candidate.ticket,
            })
        });
        all.collect()
    }

    /// Takes all out of the lists that wait for nothing any more. Looks at those whose turn has
    /// come and, for each list, at one more.
    pub fn take_due(&mut self, release: &mut Release, examined: &mut u64) -> Vec<Entry> {
        let now = self.now();
        let mut due = Vec::new();
        let mut next = std::mem::take(&mut self.fresh);
        for queue in 0..=self.queues.len() {
            for entry in next {
                *examined += 1;
                if self.route(entry, release, now) {
                    due.push(entry);
                }
            }
            *examined += 1;
            let queue = self.queues.get(queue).map(|q| (queue, q.seen));
            next = queue.map_or_else(Vec::new, |(queue, seen)| release.reached(queue, seen));
        }
        while let Some(entry) = release.next_due(now) {
            *examined += 1;
            if self.route(entry, release, now) {
                due.push(entry);
            }
        }
        due
    }

    /// Whether the resource of an entry is still dead.
    pub fn is_dead(&self, entry: Entry) -> bool {
        self.resources.get(&entry.name).is_some_and(|r| r.is(entry))
    }

    /// A step looks now, so all batches that begin after this cannot use what it finds: it is
    /// dead, and no list has it.
    pub fn note_begun(&mut self) {
        self.begun_before_look = self.begun;
    }

    /// Batches are on their way that perhaps use a slot whose turn has come.
    fn is_busy(&self) -> bool {
        if !self.choice.at(Place::Enough) {
            return self.under_way > 0;
        }
        if self.choice.mistake(Place::Enough) {
            // As many as had begun are over.
            return self.ended < self.begun_before_look;
        }
        let oldest = self.on_their_way.first();
        oldest.is_some_and(|number| *number <= self.begun_before_look)
    }

    /// The turn of an entry has come: the resource gives up its slot, unless something has
    /// happened since [`take_due`](Self::take_due).
    pub fn give_up(&mut self, entry: Entry) -> Turn {
        let any = self.choice.wrong(Place::StillDead);
        let compare = !self.choice.wrong(Place::ValuesAgain);
        let Some(r) = self.resources.get(&entry.name) else {
            return Turn::Over;
        };
        let Some(slot) = r.slot.as_ref().filter(|_| any || r.is(entry)) else {
            return Turn::Over;
        };
        let busy = self.is_busy() || r.open > 0;
        if busy || compare && self.unfinished(slot).is_some() {
            return Turn::Later(entry);
        }
        let unused = slot.unused(entry.name);
        if r.dead {
            self.dead_bytes -= unused.room.bytes;
        }
        if r.released {
            self.resources.remove(&entry.name);
        } else if let Some(r) = self.resources.get_mut(&entry.name) {
            r.slot = None;
            r.candidate = None;
        }
        Turn::Unused(unused)
    }

    // ---- Queues and fences ----

    /// Tells a queue to signal the next value.
    fn signal(&mut self, queue: usize) -> Result<(), BackendError> {
        let q = &mut self.queues[queue];
        let value = q.signaled + 1;
        let id = QueueId(queue as u32);
        self.harness.backend.signal(id, value)?;
        q.signaled = value;
        q.owed = false;
        Ok(())
    }

    /// Makes the signals that are missing and learns how far the queues are.
    pub fn poll(&mut self, examined: &mut u64) {
        let quiet = self.choice.moved(Place::Value) && self.under_way > 0;
        for i in 0..self.queues.len() {
            *examined += 1;
            if self.queues[i].owed && !quiet {
                // If it fails, the next step tries again.
                let _ = self.signal(i);
            }
            let q = &mut self.queues[i];
            if q.signaled > q.seen
                && let Ok(value) = self.harness.backend.completed(QueueId(i as u32))
            {
                q.seen = q.seen.max(value);
            }
        }
    }

    /// Lets later work on `queue` see what `on` did up to `value`.
    fn wait_for(&mut self, queue: usize, on: usize, value: u64) -> Result<(), BackendError> {
        let waited = self.queues[queue].waited.get(&on).copied().unwrap_or(0);
        if value <= self.queues[on].seen || value <= waited {
            return Ok(());
        }
        if value > self.queues[on].signaled {
            try_often(|| self.signal(on))?;
        }
        let gpu = &self.harness.backend;
        let [id, on_id] = [queue, on].map(|q| QueueId(q as u32));
        if try_often(|| gpu.queue_wait(id, on_id, value)).is_ok() {
            self.queues[queue].waited.insert(on, value);
        } else {
            try_often(|| gpu.wait(on_id, value))?;
            self.queues[on].seen = self.queues[on].seen.max(value);
        }
        Ok(())
    }

    /// Takes the uses of a command list that is submitted. A list keeps no slots between two
    /// submissions. If the application has let go of something in the meantime, it should not
    /// have submitted the list again.
    fn take_uses(&mut self, queue: usize, list: Option<ListId>) -> Vec<Use> {
        let lists = &mut self.queues[queue].lists;
        let (uses, again) = if list.is_none() {
            (lists.remove(&list).unwrap_or_default().uses, false)
        } else if let Some(found) = lists.get_mut(&list) {
            let again = std::mem::replace(&mut found.submitted, true);
            (found.uses.clone(), again)
        } else {
            return Vec::new();
        };
        if again {
            let holds = |used: &Use| {
                let found = self.memory_of(used.name);
                found.is_some_and(|found| found.placement == used.placement)
            };
            return uses.into_iter().filter(holds).collect();
        }
        let ended = self.end_open(&uses);
        self.fresh.extend(ended);
        uses
    }

    /// Turns a command list into a batch: zeroes slots with old contents and waits for other
    /// queues. Uses that cannot be made safe are left out. Until the batch is
    /// [closed](Self::close), nobody gives up a slot.
    pub fn prepare(&mut self, queue: usize, list: Option<ListId>) -> Option<Batch> {
        if queue >= self.queues.len() {
            return None;
        }
        let recorded = self.take_uses(queue, list);
        self.begun += 1;
        self.on_their_way.insert(self.begun);
        let mut batch = Batch {
            queue,
            uses: Vec::new(),
            accesses: Vec::new(),
            at: self.now(),
            value: None,
            before: self.under_way,
            number: self.begun,
            zeros: Vec::new(),
        };
        let mut uploaded = BTreeSet::new();
        for used in recorded {
            let Use {
                name,
                kind,
                placement,
            } = used;
            if kind == AccessKind::WriteAll {
                uploaded.insert(name);
            }
            let zeroed = if uploaded.contains(&name) {
                true
            } else if self.choice.wrong(Place::Clean) {
                self.leave_zeros(name, &mut batch);
                true
            } else {
                self.zero(name, queue).is_ok()
            };
            if zeroed && self.wait_for_others(name, kind, queue).is_ok() {
                batch.uses.push(used);
                batch.accesses.push(Access { placement, kind });
            } else {
                uploaded.remove(&name);
            }
        }
        if self.choice.mistake(Place::Value) || self.choice.fixed(Place::Value) {
            batch.value = Some(self.queues[queue].signaled + 1);
        }
        if self.choice.mistake(Place::Count) {
            self.under_way = 1;
        } else if !self.choice.moved(Place::Count) {
            self.under_way += 1;
        } else if self.counted.is_none() {
            self.counted = Some(queue);
            self.under_way = 1;
        }
        Some(batch)
    }

    /// Overwrites old contents in the slot of a resource.
    fn zero(&mut self, name: Name, queue: usize) -> Result<(), BackendError> {
        let at = self.now();
        let Some(slot) = self.resources.get_mut(&name).and_then(|r| r.slot.as_mut()) else {
            return Ok(());
        };
        if slot.old_bytes == 0 {
            return Ok(());
        }
        let (heap, offset, bytes) = (slot.room.id, slot.room.offset, slot.old_bytes);
        let gpu = &self.harness.backend;
        let queue_id = QueueId(queue as u32);
        try_often(|| gpu.copy_zeros(queue_id, heap, offset, bytes))?;
        // From now on the queue uses the slot, whatever becomes of the batch.
        let q = &mut self.queues[queue];
        q.owed = true;
        let value = q.signaled + 1;
        slot.old_bytes = 0;
        slot.used.raise(Last { queue, value, at });
        slot.written = Some((queue, value));
        self.report(Outcome::ZeroingIssued {
            queue: queue_id,
            heap,
            offset,
            bytes,
        });
        Ok(())
    }

    /// Leaves it to the batch to overwrite old contents, so that the books are free meanwhile.
    /// The slot counts as clean from now on, so that no other batch does the same.
    fn leave_zeros(&mut self, name: Name, batch: &mut Batch) {
        let queue = batch.queue;
        let Some(slot) = self.resources.get_mut(&name).and_then(|r| r.slot.as_mut()) else {
            return;
        };
        if slot.old_bytes == 0 {
            return;
        }
        batch.zeros.push(Zeros {
            name,
            heap: slot.room.id,
            offset: slot.room.offset,
            bytes: std::mem::take(&mut slot.old_bytes),
        });
        if self.choice.moved(Place::Clean) {
            self.note_zeros(name, queue);
        }
    }

    /// The queue writes zeros into the slot of a resource.
    fn note_zeros(&mut self, name: Name, queue: usize) {
        let at = self.now();
        let q = &mut self.queues[queue];
        q.owed = true;
        let value = q.signaled + 1;
        if let Some(slot) = self.resources.get_mut(&name).and_then(|r| r.slot.as_mut()) {
            slot.used.raise(Last { queue, value, at });
            slot.written = Some((queue, value));
        }
    }

    /// A batch has overwritten old contents, or it could not. Then it does without the resource,
    /// and the next one tries again.
    pub fn close_zeros(&mut self, batch: &mut Batch, zeros: &Zeros, done: bool) {
        let Zeros {
            name,
            heap,
            offset,
            bytes,
        } = *zeros;
        if !done {
            if let Some(slot) = self.resources.get_mut(&name).and_then(|r| r.slot.as_mut()) {
                slot.old_bytes = bytes;
            }
            batch.uses.retain(|used| used.name != name);
            let accesses = batch.uses.iter().map(|used| Access {
                placement: used.placement,
                kind: used.kind,
            });
            batch.accesses = accesses.collect();
            return;
        }
        if self.choice.mistake(Place::Clean) {
            self.note_zeros(name, batch.queue);
        }
        self.report(Outcome::ZeroingIssued {
            queue: QueueId(batch.queue as u32),
            heap,
            offset,
            bytes,
        });
    }

    /// Reads wait for the last write, writes for every use.
    fn wait_for_others(
        &mut self,
        name: Name,
        kind: AccessKind,
        queue: usize,
    ) -> Result<(), BackendError> {
        let slot = self.resources.get(&name).and_then(|r| r.slot.as_ref());
        let Some(slot) = slot else {
            return Ok(());
        };
        let before: Vec<(usize, u64)> = match kind {
            AccessKind::Touch | AccessKind::Read => slot.written.into_iter().collect(),
            AccessKind::WritePart | AccessKind::WriteAll => {
                slot.used.0.iter().map(|l| (l.queue, l.value)).collect()
            }
        };
        let mut others = before.into_iter().filter(|(on, _)| *on != queue);
        others.try_for_each(|(on, value)| self.wait_for(queue, on, value))
    }

    /// Looks whether the value of a batch that the queue has now was signalled before.
    pub fn check_value(&self, batch: &mut Batch) {
        let signaled = self.queues[batch.queue].signaled;
        batch.value = batch.value.filter(|value| *value > signaled);
    }

    /// How many batches are on their way, apart from one.
    pub fn others_under_way(&self) -> u32 {
        self.under_way.saturating_sub(1)
    }

    /// Notes the fence value that a batch is finished with, or that it never ran. The next
    /// signal covers everything that the queue has now, so that is the value.
    pub fn close(&mut self, batch: &Batch, sent: bool, others: Option<u32>) {
        let q = &mut self.queues[batch.queue];
        if sent {
            q.owed = true;
            let last = Last {
                queue: batch.queue,
                value: batch.value.unwrap_or(q.signaled + 1),
                at: batch.at,
            };
            for used in &batch.uses {
                let slot = self.resources.get_mut(&used.name);
                if let Some(slot) = slot.and_then(|r| r.slot.as_mut()) {
                    slot.used.raise(last);
                    if matches!(used.kind, AccessKind::WritePart | AccessKind::WriteAll) {
                        slot.written = Some((last.queue, last.value));
                    }
                    if used.kind == AccessKind::WriteAll {
                        slot.old_bytes = 0;
                    }
                }
            }
        }
        self.ended += 1;
        self.on_their_way.remove(&batch.number);
        if self.choice.mistake(Place::Count) {
            self.under_way = 0;
        } else if self.choice.moved(Place::Count) {
            if self.counted == Some(batch.queue) {
                self.counted = None;
                self.under_way = 0;
            }
        } else if self.choice.mistake(Place::CountDown) {
            // Never below what was found.
            if self.under_way > batch.before {
                self.under_way -= 1;
            }
        } else if let Some(others) = others {
            self.under_way = others;
        } else {
            self.under_way -= 1;
        }
    }

    // ---- Shutdown ----

    /// Waits for the GPU and takes the slots of everything that it is done with.
    pub fn end(&mut self) -> Vec<Unused> {
        for i in 0..self.queues.len() {
            for list in self.queues[i].lists.keys().copied().collect::<Vec<_>>() {
                self.throw_away(i, list);
            }
            if self.queues[i].owed && self.signal(i).is_err() {
                continue;
            }
            let q = &mut self.queues[i];
            let id = QueueId(i as u32);
            if q.signaled > q.seen && self.harness.backend.wait(id, q.signaled).is_ok() {
                q.seen = q.signaled;
            }
        }
        let mut unused = Vec::new();
        let names: Vec<Name> = self.resources.keys().copied().collect();
        for name in names {
            let Some(r) = self.resources.get(&name) else {
                continue;
            };
            let Some(slot) = r.slot.as_ref() else {
                continue;
            };
            let used = &slot.used.0;
            if used.iter().any(|l| l.value > self.queues[l.queue].seen) {
                continue;
            }
            unused.push(slot.unused(name));
            if r.dead {
                self.dead_bytes -= slot.room.bytes;
            }
            self.resources.remove(&name);
        }
        unused
    }
}
