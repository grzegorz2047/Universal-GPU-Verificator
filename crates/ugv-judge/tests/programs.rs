//! Recordings of random programs. Each program knows for itself whether memory was in use
//! when somebody else got it, or was gone when work was submitted.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use ugv_core::{Observer, play_back};
use ugv_judge::{Judge, JudgeConfig, Rule, Verdict, Violation};
use ugv_trace::{
    HeapId, Input, Kind, ListId, Memory, Outcome, PoolId, QueueId, Record, Recorded, Recording,
    ResourceDesc, ResourceId, Rng, Settings, SubmissionId, UseKind,
};

const UNIT: u64 = 4096;
const PLACES: u64 = 4;
const QUEUES: usize = 2;
/// How long dead memory may stay when nothing uses it.
const LIMIT: u64 = 2_000_000_000;
const CONTAINS: [&str; 7] = [
    "resources",
    "allocations",
    "heaps",
    "uses",
    "submissions",
    "fences",
    "lifetimes",
];

/// What the recording of a program tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tells {
    /// Lists and slots.
    Everything,
    /// Only lists.
    Lists,
    /// Only slots. Then the program has one open list for each queue.
    Slots,
    /// Neither. Then the program has one open list for each queue.
    Little,
}

impl Tells {
    fn lists(self) -> bool {
        matches!(self, Self::Everything | Self::Lists)
    }

    fn slots(self) -> bool {
        matches!(self, Self::Everything | Self::Slots)
    }
}

/// A slot by the order of the allocations.
type SlotId = usize;
/// A heap, and the number of the place in it.
type Place = (u64, u64);
/// Where something went wrong, and with which slots.
type Mistake = (Place, BTreeSet<SlotId>);
/// A resource, and how many others had its id before.
type Owner = (u64, u32);

struct Slot {
    owner: Owner,
    place: Place,
    freed: bool,
    /// Since when it is dead.
    dead: Option<u64>,
    /// When it was used last.
    used: u64,
    /// The program does not think of freeing it in time.
    forgotten: bool,
    overdue: bool,
    /// Somebody else has got the memory, or the heap was destroyed.
    taken: bool,
}

struct Resource {
    owner: Owner,
    /// The one that new work uses. After a move, there can be older ones.
    slot: Option<SlotId>,
    covered: bool,
}

/// A use of a resource. It has no slot if the program looks for memory at the submission.
type Use = (Owner, Option<SlotId>);

#[derive(Clone)]
struct List {
    number: u64,
    uses: Vec<Use>,
    submitted: bool,
}

struct Running {
    queue: usize,
    submission: u64,
    since: u64,
    slots: BTreeSet<SlotId>,
}

/// What it writes as `delay_ns`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delay {
    /// The time up to the record, with a small error.
    Measured,
    /// Nothing that makes sense.
    None,
    /// In steps of 10 ms.
    Rounded,
    /// What the GPU took. The program learns of the end up to a frame later.
    OfGpu,
}

struct Program {
    seed: u64,
    rng: Rng,
    tells: Tells,
    /// It sometimes frees memory that is in use.
    careless: bool,
    /// It looks for memory only when work is submitted.
    late: bool,
    /// It sometimes keeps dead memory for too long.
    forgetful: bool,
    /// The longest time between two steps.
    pause: u64,
    /// The numbers of submissions begin again after this many.
    numbers: u64,
    delay: Delay,
    /// It takes the memory of resources that recorded work uses, and gives them other memory
    /// before the submission, or leaves the use out. So it names the slots only then.
    evicts: bool,
    /// It often names a slot a while after the use.
    names_late: bool,
    /// It often says later that a resource ended, when another one can have its id.
    tardy: bool,
    /// Slots whose end is still to be told.
    untold: Vec<SlotId>,
    /// It records a completion for each list, also if several have the same number.
    one_for_each: bool,
    /// Sometimes a `slot-used` is wrong: the slot, the resource, the list or the queue. This
    /// often it was.
    slips: bool,
    slipped: u64,
    /// It measures `delay_ns` from the first list of a submission, and the lists come some
    /// time after each other.
    from_first: bool,
    /// Sometimes it uses memory that the resource had before, and says so. This often it did.
    stale: bool,
    stale_uses: u64,
    /// It often looks at several fences together and records the newest submission first.
    newest_first: bool,
    /// For what was added later, so that the other programs stay as they were.
    extra: Rng,
    records: Vec<Recorded<Record>>,
    now: u64,
    resources: BTreeMap<u64, Resource>,
    creations: BTreeMap<u64, u32>,
    slots: Vec<Slot>,
    /// Which slot is in each place of each heap.
    heaps: BTreeMap<u64, [Option<SlotId>; PLACES as usize]>,
    next_heap: u64,
    lists: [Vec<List>; QUEUES],
    next_list: [u64; QUEUES],
    submissions: [u64; QUEUES],
    running: VecDeque<Running>,
    /// Which list of which queue ever used which id.
    touched: BTreeSet<(usize, u64, u64)>,
    /// Names that are recorded later.
    unnamed: Vec<(usize, u64, Owner, SlotId)>,
    /// Slots whose memory somebody else got too early.
    wrong: BTreeSet<SlotId>,
    /// Where that happened, each time. A slot that was given away counts once.
    mistakes: Vec<Mistake>,
    /// Dead slots that nothing used for too long.
    overdue: Vec<Mistake>,
    /// For each queue: the last completion was the only one for several lists. While nothing
    /// later is finished, it can mean only the first one.
    unclear_last: [bool; QUEUES],
    /// It said that a resource ended while there was memory of an older one with its id.
    unclear_end: bool,
    /// Work was recorded for a resource without saying which memory it will use.
    waited: bool,
    /// A use was left out because there was no memory.
    left_out: bool,
}

impl Program {
    fn new(seed: u64, tells: Tells, careless: bool) -> Self {
        let mut rng = Rng::new(seed);
        let late = rng.percent(25);
        let one_for_each = rng.percent(33);
        let slips = tells.slots() && rng.percent(33);
        let pause = if rng.percent(50) { 20 } else { 200 } * 1_000_000;
        let numbers = [u64::MAX, u64::MAX, 3, 1][rng.below(4) as usize];
        let delays = [Delay::Rounded, Delay::OfGpu, Delay::None, Delay::None];
        let delay = delays.get(rng.below(10) as usize).copied();
        let delay = delay.unwrap_or(Delay::Measured);
        let evicts = rng.percent(20);
        let names_late = rng.percent(50);
        let tardy = rng.percent(33);
        let mut extra = Rng::new(!seed);
        let from_first = !one_for_each && extra.percent(33);
        let stale = careless && !late && !evicts && tells.slots() && extra.percent(33);
        let newest_first = extra.percent(25);
        let mut program = Self {
            newest_first,
            from_first,
            stale,
            stale_uses: 0,
            extra,
            seed,
            rng,
            forgetful: careless,
            pause,
            numbers,
            delay,
            evicts,
            names_late,
            tardy,
            untold: Vec::new(),
            touched: BTreeSet::new(),
            late,
            one_for_each,
            slips,
            slipped: 0,
            tells,
            careless,
            records: Vec::new(),
            now: 0,
            resources: BTreeMap::new(),
            creations: BTreeMap::new(),
            slots: Vec::new(),
            heaps: BTreeMap::new(),
            next_heap: 0,
            lists: Default::default(),
            next_list: [1; QUEUES],
            submissions: [0; QUEUES],
            running: VecDeque::new(),
            unnamed: Vec::new(),
            wrong: BTreeSet::new(),
            mistakes: Vec::new(),
            overdue: Vec::new(),
            unclear_last: [false; QUEUES],
            unclear_end: false,
            waited: false,
            left_out: false,
        };
        for _ in 0..60 {
            program.step();
        }
        program.name_all(|_| true);
        // A completion that is missing could belong to any list of the submission.
        let whole = program.one_for_each || program.numbers < u64::MAX;
        while whole && !program.running.is_empty() {
            program.complete();
        }
        program
    }

    fn below(&mut self, end: u64) -> u64 {
        self.rng.below(end)
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    fn write(&mut self, what: Record) {
        let seq = self.records.len() as u64;
        let at_ns = self.now;
        for slot in 0..self.slots.len() {
            if self.is_overdue(slot, self.now) && !self.slots[slot].overdue {
                self.slots[slot].overdue = true;
                let place = self.slots[slot].place;
                self.overdue.push((place, BTreeSet::from([slot])));
            }
        }
        self.records.push(Recorded { seq, at_ns, what });
    }

    fn input(&mut self, input: Input) {
        self.write(Record::Input(input));
    }

    fn outcome(&mut self, outcome: Outcome) {
        self.write(Record::Outcome(outcome));
    }

    fn list_id(&self, number: u64) -> Option<ListId> {
        ListId::new(number).filter(|_| self.tells.lists())
    }

    /// The memory is dead, and nothing uses it for too long.
    fn is_overdue(&self, id: SlotId, now: u64) -> bool {
        let slot = &self.slots[id];
        let since = slot.dead.map(|dead| dead.max(slot.used));
        !slot.freed && since.is_some_and(|since| now > since + LIMIT) && !self.is_wanted(id)
    }

    /// In use, or somebody will use it.
    fn is_wanted(&self, id: SlotId) -> bool {
        let owner = self.slots[id].owner;
        let mut open = self.lists.iter().flatten().flat_map(|list| &list.uses);
        let current = self.resources.values().any(|r| r.slot == Some(id));
        // The GPU still uses what was freed too early and then given to the same resource.
        let place = self.slots[id].place;
        let same = |s: &Slot| s.freed && !s.taken && (s.owner, s.place) == (owner, place);
        let mut before = (0..id).filter(|old| same(&self.slots[*old]));
        self.in_use(id)
            || current && open.any(|used| *used == (owner, None))
            || before.any(|old| self.is_running(old))
    }

    fn step(&mut self) {
        // The time has to tell which work a completion is about.
        let least = if self.numbers < u64::MAX {
            5_000_000
        } else {
            0
        };
        self.now += least + self.below(self.pause - least);
        for id in 0..self.slots.len() {
            if self.is_wanted(id) {
                self.slots[id].used = self.now;
            }
        }
        match self.below(16) {
            0 | 1 => self.create(),
            2..=6 => self.uses(),
            7 | 8 => self.submit(),
            9 => self.submit_again(),
            10 => self.discard(),
            11 => self.move_one(),
            12 => self.give_up(),
            _ => self.complete(),
        }
        if self.stale && self.extra.below(8) == 0 {
            self.use_old_memory();
        }
        if !self.untold.is_empty() && self.one_in(4) {
            self.tell_end();
        }
        self.maintain();
    }

    fn create(&mut self) {
        let id = 1 + self.below(5);
        if self.resources.contains_key(&id) {
            return;
        }
        let creation = self.creations.entry(id).or_default();
        *creation += 1;
        let owner = (id, *creation);
        let desc = ResourceDesc {
            bytes: UNIT,
            alignment: 1,
            kind: Kind::Buffer,
            memory: Memory::Placed,
            pool: PoolId(0),
            width: 0,
            height: 0,
            depth: 0,
            mips: 0,
            format: 0,
        };
        let id = ResourceId(id);
        self.input(Input::ResourceCreated { id, desc });
        let resource = Resource {
            owner,
            slot: None,
            covered: false,
        };
        self.resources.insert(id.0, resource);
        if self.one_in(3) {
            self.allocate(id.0);
        }
    }

    fn some_resource(&mut self) -> Option<u64> {
        let ids: Vec<u64> = self.resources.keys().copied().collect();
        let n = self.below(ids.len().max(1) as u64);
        ids.get(n as usize).copied()
    }

    /// Gives a resource new memory. False if there is none.
    fn allocate(&mut self, id: u64) -> bool {
        let mut free: Vec<(u64, u64)> = Vec::new();
        for (heap, places) in &self.heaps {
            let empty = (0..PLACES).filter(|p| places[*p as usize].is_none());
            free.extend(empty.map(|p| (*heap, p)));
        }
        if free.is_empty() && self.heaps.len() < 3 {
            let heap = self.next_heap;
            self.next_heap += 1;
            self.heaps.insert(heap, [None; PLACES as usize]);
            self.outcome(Outcome::HeapCreated {
                heap: HeapId(heap),
                pool: PoolId(0),
                bytes: PLACES * UNIT,
            });
            free.extend((0..PLACES).map(|p| (heap, p)));
        }
        if free.is_empty() || self.one_in(8) {
            self.input(Input::OutOfMemory {
                pool: PoolId(0),
                requested_bytes: UNIT,
            });
            return false;
        }
        let owner = self.resources[&id].owner;
        self.name_all(|name| name.2 == owner);
        // Mostly the first place, so that memory comes back soon.
        let n = if self.one_in(4) {
            self.below(free.len() as u64) as usize
        } else {
            0
        };
        let place = free[n];
        let mut in_use = BTreeSet::new();
        for old in 0..self.slots.len() {
            let slot = &mut self.slots[old];
            if slot.freed && !slot.taken && slot.place == place {
                // It takes nothing from itself, but new contents need free memory.
                slot.taken = slot.owner != owner;
                for running in &mut self.running {
                    // That work is counted now.
                    if running.slots.remove(&old) {
                        self.wrong.insert(old);
                        in_use.insert(old);
                    }
                }
            }
        }
        if !in_use.is_empty() {
            self.mistakes.push((place, in_use));
        }
        let new = self.slots.len();
        self.forget_untold(owner);
        self.slots.push(Slot {
            owner,
            place,
            freed: false,
            dead: None,
            used: 0,
            forgotten: false,
            overdue: false,
            taken: false,
        });
        if let Some(places) = self.heaps.get_mut(&place.0) {
            places[place.1 as usize] = Some(new);
        }
        self.outcome(Outcome::SlotAllocated {
            resource: ResourceId(id),
            heap: HeapId(place.0),
            offset: place.1 * UNIT,
            bytes: UNIT,
        });
        if let Some(resource) = self.resources.get_mut(&id) {
            resource.slot = Some(new);
        }
        true
    }

    fn free(&mut self, id: SlotId) {
        if self.evicts && !self.late && self.tells.slots() {
            // Too early for these lists. Later, nobody could name it any more.
            let owner = self.slots[id].owner;
            for q in 0..QUEUES {
                for i in 0..self.lists[q].len() {
                    let list = &mut self.lists[q][i];
                    if list.submitted || !list.uses.contains(&(owner, Some(id))) {
                        continue;
                    }
                    // The name is for all uses that have none so far.
                    for (_, slot) in list.uses.iter_mut().filter(|(o, _)| *o == owner) {
                        if slot.is_none_or(|slot| !self.slots[slot].freed) {
                            *slot = Some(id);
                        }
                    }
                    let number = list.number;
                    self.name(q, number, owner, id);
                }
            }
        }
        self.name_all(|name| name.3 == id);
        self.untold.retain(|other| *other != id);
        let slot = &mut self.slots[id];
        slot.freed = true;
        let (owner, place) = (slot.owner, slot.place);
        if let Some(places) = self.heaps.get_mut(&place.0) {
            places[place.1 as usize] = None;
        }
        self.outcome(Outcome::SlotFreed {
            resource: ResourceId(owner.0),
            heap: HeapId(place.0),
            offset: place.1 * UNIT,
            bytes: UNIT,
        });
        for resource in self.resources.values_mut() {
            if resource.slot == Some(id) {
                resource.slot = None;
            }
        }
        // Lists that were submitted can stay, but may not be submitted again.
        if !self.careless {
            for lists in &mut self.lists {
                lists.retain(|l| !l.submitted || l.uses.iter().all(|(_, s)| *s != Some(id)));
            }
        }
        if self.heaps[&place.0].iter().all(Option::is_none) && self.one_in(3) {
            self.heaps.remove(&place.0);
            for slot in &mut self.slots {
                slot.taken |= slot.place.0 == place.0;
            }
            self.outcome(Outcome::HeapDestroyed {
                heap: HeapId(place.0),
                bytes: PLACES * UNIT,
            });
        }
    }

    /// Says which slot a list uses, at once or later.
    fn name(&mut self, queue: usize, list: u64, owner: Owner, slot: SlotId) {
        if self.tells.slots() {
            self.unnamed.push((queue, list, owner, slot));
            if !(self.names_late && self.one_in(2)) {
                self.name_all(|_| true);
            }
        }
    }

    fn name_all(&mut self, which: impl Fn(&(usize, u64, Owner, SlotId)) -> bool) {
        for name in std::mem::take(&mut self.unnamed) {
            if !which(&name) {
                self.unnamed.push(name);
                continue;
            }
            let (queue, list, owner, slot) = name;
            let place = self.slots[slot].place;
            let mut place = (place.0, place.1 * UNIT);
            let (mut queue, mut list, mut id) = (queue, list, owner.0);
            if self.slips && self.one_in(6) {
                self.slipped += 1;
                match self.below(6) {
                    0 => place.0 += 100,
                    1 => place.1 += 256,
                    2 => id = 1 + (id + self.below(4)) % 5,
                    // A list that has never used the resource, if there is one.
                    3 if !self.tells.lists() => place.0 += 100,
                    3 => list = 1 + (list + self.below(3)) % 4,
                    4 => queue = (queue + 1) % QUEUES,
                    _ => {
                        let other = |s: &&Slot| s.owner.0 != id && !s.freed;
                        let other = self.slots.iter().find(other).map(|s| s.place);
                        place = other.map_or((100, 0), |place| (place.0, place.1 * UNIT));
                    }
                }
                let key = if self.tells.lists() { list } else { 0 };
                if id == owner.0 && self.touched.contains(&(queue, key, id)) {
                    let same = self.slots[slot].place;
                    if place == (same.0, same.1 * UNIT) {
                        // Without lists, a wrong queue would look right.
                        if self.tells.lists() {
                            list += 1_000;
                        } else {
                            queue = name.0;
                            place.0 += 100;
                        }
                    }
                }
            }
            self.outcome(Outcome::SlotUsed {
                resource: ResourceId(id),
                queue: QueueId(queue as u32),
                list: self.list_id(list),
                heap: HeapId(place.0),
                offset: place.1,
            });
        }
    }

    fn some_queue(&mut self) -> usize {
        self.below(QUEUES as u64) as usize
    }

    /// The position of a list that is open, or of a new one.
    fn some_list(&mut self, queue: usize) -> usize {
        let most = if self.tells.lists() { 3 } else { 1 };
        let open: Vec<usize> = (0..self.lists[queue].len())
            .filter(|i| !self.lists[queue][*i].submitted)
            .collect();
        let n = self.below(most) as usize;
        if let Some(i) = open.get(n) {
            return *i;
        }
        // Sometimes a number is used again without resetting the list.
        let old = self.lists[queue].iter().position(|list| list.submitted);
        if let Some(i) = old.filter(|_| self.one_in(3)) {
            let number = self.lists[queue][i].number;
            self.name_all(|name| (name.0, name.1) == (queue, number));
            let list = &mut self.lists[queue][i];
            list.uses.clear();
            list.submitted = false;
            return i;
        }
        let number = self.next_list[queue];
        self.next_list[queue] += 1;
        self.lists[queue].push(List {
            number,
            uses: Vec::new(),
            submitted: false,
        });
        self.lists[queue].len() - 1
    }

    fn uses(&mut self) {
        let Some(id) = self.some_resource() else {
            return;
        };
        let q = self.some_queue();
        let i = self.some_list(q);
        let number = self.lists[q][i].number;
        let owner = self.resources[&id].owner;
        let lists = self.tells.lists();
        self.touched.insert((q, if lists { number } else { 0 }, id));
        self.name_all(|name| (name.0, name.2) == (q, owner) && (name.1 == number || !lists));
        let (queue, list) = (QueueId(q as u32), self.list_id(number));
        let overwritten = self.one_in(4);
        let resource = ResourceId(id);
        if overwritten {
            let id = resource;
            self.input(Input::WholeUpload { id, queue, list });
        } else {
            self.input(Input::FirstUse {
                id: resource,
                queue,
                kind: UseKind::View,
                list,
            });
        }
        if let Some(resource) = self.resources.get_mut(&id) {
            resource.covered = false;
        }
        if self.late {
            self.lists[q][i].uses.push((owner, None));
            self.waited = true;
            return;
        }
        let mut had = self.resources[&id].slot;
        let dead = had.is_some_and(|slot| self.slots[slot].dead.is_some());
        if dead && self.one_in(3) {
            // It goes back to the memory that it had before a move, and does not say so.
            let older = |s: &Slot| s.owner == owner && !s.freed && s.dead.is_none();
            let older = (0..self.slots.len()).rev().find(|i| older(&self.slots[*i]));
            had = older.filter(|i| !self.untold.contains(i)).or(had);
            if let Some(resource) = self.resources.get_mut(&id) {
                resource.slot = had;
            }
        }
        let new = had.is_none() || overwritten && self.one_in(2);
        if new {
            if had.is_none() && self.one_in(4) {
                // At the submission.
                self.lists[q][i].uses.push((owner, None));
                self.waited = true;
                return;
            }
            if !self.allocate(id) && had.is_none() {
                self.left_out = true;
                return;
            }
        }
        let Some(slot) = self.resources[&id].slot else {
            return;
        };
        self.slots[slot].overdue = false;
        self.forget_untold(owner);
        if self.slots[slot].dead.take().is_some() {
            self.outcome(Outcome::ResourceRevived { resource });
        }
        let list = &mut self.lists[q][i];
        list.uses.push((owner, Some(slot)));
        // Now there is memory for those that waited, too.
        for (_, wanted) in list.uses.iter_mut().filter(|(other, _)| *other == owner) {
            wanted.get_or_insert(slot);
        }
        if !self.evicts {
            self.name(q, number, owner, slot);
        }
    }

    /// Uses memory that a resource had before and that is not its own any more.
    fn use_old_memory(&mut self) {
        let old: Vec<SlotId> = (0..self.slots.len())
            .filter(|&id| {
                let slot = &self.slots[id];
                let places = self.heaps.get(&slot.place.0);
                let now = places.and_then(|places| places[slot.place.1 as usize]);
                let current = self.resources.get(&slot.owner.0);
                // A record can only mean the last one that the resource had there.
                let same = |s: &Slot| (s.owner, s.place) == (slot.owner, slot.place);
                slot.freed
                    && !self.slots[id + 1..].iter().any(same)
                    && current.is_some_and(|r| r.owner == slot.owner)
                    && now.is_none_or(|now| self.slots[now].owner != slot.owner)
            })
            .collect();
        if old.is_empty() {
            return;
        }
        let slot = old[self.extra.below(old.len() as u64) as usize];
        let (owner, place) = (self.slots[slot].owner, self.slots[slot].place);
        let q = self.some_queue();
        let i = self.some_list(q);
        // With other uses of the resource, a change of those could not be named.
        if self.lists[q][i].uses.iter().any(|(o, _)| *o == owner) {
            return;
        }
        self.name_all(|name| (name.0, name.2) == (q, owner));
        let number = self.lists[q][i].number;
        let key = if self.tells.lists() { number } else { 0 };
        self.touched.insert((q, key, owner.0));
        let (queue, list) = (QueueId(q as u32), self.list_id(number));
        let resource = ResourceId(owner.0);
        self.input(Input::FirstUse {
            id: resource,
            queue,
            kind: UseKind::View,
            list,
        });
        self.lists[q][i].uses.push((owner, Some(slot)));
        self.outcome(Outcome::SlotUsed {
            resource,
            queue,
            list,
            heap: HeapId(place.0),
            offset: place.1 * UNIT,
        });
        self.stale_uses += 1;
    }

    fn submit(&mut self) {
        let q = self.some_queue();
        let open: Vec<usize> = (0..self.lists[q].len())
            .filter(|i| !self.lists[q][*i].submitted)
            .collect();
        if open.is_empty() {
            return;
        }
        let n = self.below(open.len() as u64) as usize;
        self.submit_list(q, open[n], true);
        if open.len() > 1 && self.one_in(3) {
            // One submission with two lists.
            let between = self.one_in(3);
            if between {
                while self.running.iter().any(|r| r.queue == q) {
                    self.complete_on(q, false);
                }
            }
            if self.from_first {
                self.now += 2_000_000 + self.extra.below(10_000_000);
            }
            self.submit_list(q, open[(n + 1) % open.len()], false);
        }
        self.lists[q].retain(|list| !list.submitted || self.tells.lists());
    }

    fn submit_list(&mut self, q: usize, i: usize, new_number: bool) {
        self.submissions[q] += u64::from(new_number);
        let submission = self.submissions[q];
        let number = self.lists[q][i].number;
        let first = !self.lists[q][i].submitted;
        if first && self.evicts && !self.late {
            self.look_for_memory(q, i);
        }
        self.input(Input::Submitted {
            queue: QueueId(q as u32),
            submission: self.number(submission),
            list: self.list_id(number),
        });
        self.lists[q][i].submitted = true;
        let uses = std::mem::take(&mut self.lists[q][i].uses);
        self.running.push_back(Running {
            queue: q,
            submission,
            since: self.now,
            slots: uses.iter().filter_map(|(_, slot)| *slot).collect(),
        });
        for (owner, slot) in uses {
            let known = slot.is_some();
            let slot = slot.or_else(|| {
                let resource = self.resources.get(&owner.0)?;
                if resource.owner != owner {
                    return None;
                }
                if resource.slot.is_none() && !self.allocate(owner.0) {
                    return None;
                }
                let slot = self.resources[&owner.0].slot?;
                self.name(q, number, owner, slot);
                Some(slot)
            });
            let Some(slot) = slot else {
                self.left_out = true;
                continue;
            };
            self.lists[q][i].uses.push((owner, Some(slot)));
            if self.slots[slot].taken && self.wrong.insert(slot) {
                let place = self.slots[slot].place;
                self.mistakes.push((place, BTreeSet::from([slot])));
            }
            if let Some(running) = self.running.back_mut().filter(|_| !known) {
                running.slots.insert(slot);
            }
            self.slots[slot].used = self.now;
        }
    }

    /// Before the submission, gives memory to uses that have lost theirs, or leaves them out.
    /// Then it is clear which slots the list uses.
    fn look_for_memory(&mut self, q: usize, i: usize) {
        let number = self.lists[q][i].number;
        let recorded = std::mem::take(&mut self.lists[q][i].uses);
        let mut found: BTreeMap<Owner, Option<SlotId>> = BTreeMap::new();
        for (owner, slot) in recorded {
            if slot.is_some_and(|slot| self.slots[slot].freed) {
                self.lists[q][i].uses.push((owner, slot));
                continue;
            }
            let last = found.entry(owner).or_default();
            *last = slot.or(*last);
        }
        for (owner, mut slot) in found {
            let current = self.resources.get(&owner.0);
            if slot.is_none() && current.is_some_and(|r| r.owner == owner) {
                slot = current.and_then(|r| r.slot);
                if slot.is_none() && self.allocate(owner.0) {
                    slot = self.resources[&owner.0].slot;
                }
            }
            if let Some(slot) = slot {
                self.lists[q][i].uses.push((owner, Some(slot)));
                self.name(q, number, owner, slot);
            } else {
                self.left_out = true;
            }
        }
    }

    fn submit_again(&mut self) {
        let q = self.some_queue();
        let old = self.lists[q].iter().position(|list| list.submitted);
        if let Some(i) = old {
            self.submit_list(q, i, true);
        }
    }

    fn discard(&mut self) {
        let q = self.some_queue();
        let n = self.below(self.lists[q].len().max(1) as u64) as usize;
        if n >= self.lists[q].len() {
            return;
        }
        let number = self.lists[q][n].number;
        self.name_all(|name| (name.0, name.1) == (q, number));
        self.lists[q].remove(n);
        self.input(Input::Discarded {
            queue: QueueId(q as u32),
            list: self.list_id(number),
        });
    }

    /// Gives a resource another slot. The recorded work is changed, or not.
    fn move_one(&mut self) {
        let Some(id) = self.some_resource() else {
            return;
        };
        let Resource { owner, slot, .. } = self.resources[&id];
        let Some(old) = slot.filter(|old| self.slots[*old].dead.is_none()) else {
            return;
        };
        if !self.allocate(id) {
            return;
        }
        let new = self.resources[&id].slot.unwrap_or(old);
        for q in 0..QUEUES {
            for i in 0..self.lists[q].len() {
                if self.lists[q][i].submitted || self.one_in(3) {
                    continue;
                }
                let mut changed = false;
                for (other, slot) in &mut self.lists[q][i].uses {
                    if *other == owner && *slot == Some(old) {
                        *slot = Some(new);
                        changed = true;
                    }
                }
                if changed && !self.evicts {
                    let number = self.lists[q][i].number;
                    self.name_all(|name| (name.0, name.1, name.2) == (q, number, owner));
                    self.name(q, number, owner, new);
                    // After the submission, this would mean something else.
                    self.name_all(|_| true);
                }
            }
        }
    }

    fn give_up(&mut self) {
        let Some(id) = self.some_resource() else {
            return;
        };
        let owner = self.resources[&id].owner;
        // Work that still looks for memory needs the resource.
        let mut open = self.lists.iter().flatten().flat_map(|list| &list.uses);
        let wanted = open.any(|used| *used == (owner, None));
        if !wanted && self.one_in(2) {
            self.input(Input::Released { id: ResourceId(id) });
            self.resources.remove(&id);
        } else {
            let resource = ResourceId(id);
            let by = ResourceId(99);
            self.input(Input::Covered { id: resource, by });
            if let Some(resource) = self.resources.get_mut(&id) {
                resource.covered = true;
            }
        }
        // The newest one is the first that a report means.
        for slot in (0..self.slots.len()).rev() {
            let s = &self.slots[slot];
            if s.owner == owner && !s.freed && s.dead.is_none() && !self.untold.contains(&slot) {
                self.untold.push(slot);
            }
        }
        self.untold.sort_by_key(|slot| std::cmp::Reverse(*slot));
        while !(self.untold.is_empty() || self.tardy && self.one_in(2)) {
            self.tell_end();
        }
    }

    /// A resource is used again or gets a new slot, so a report would mean that one.
    fn forget_untold(&mut self, owner: Owner) {
        let slots = &self.slots;
        self.untold.retain(|slot| slots[*slot].owner != owner);
    }

    /// Says that a resource has ended, for the newest slot that is not dead.
    fn tell_end(&mut self) {
        let n = self.below(self.untold.len() as u64) as usize;
        let owner = self.slots[self.untold[n]].owner;
        let first = self
            .untold
            .iter()
            .position(|slot| self.slots[*slot].owner == owner);
        let slot = self.untold.remove(first.unwrap_or(n));
        let other = |s: &Slot| s.owner.0 == owner.0 && s.owner != owner && !s.freed;
        self.unclear_end |= self.slots.iter().any(|s| other(s) && s.dead.is_none());
        self.slots[slot].dead = Some(self.now);
        self.slots[slot].forgotten = self.forgetful && self.one_in(3);
        let resource = ResourceId(owner.0);
        self.outcome(Outcome::ResourceEnded { resource });
    }

    /// Every completion belongs to certain work.
    fn tells_completions(&self) -> bool {
        !self.from_first && (self.numbers == u64::MAX || self.delay == Delay::Measured)
    }

    fn number(&self, submission: u64) -> SubmissionId {
        SubmissionId(submission % self.numbers)
    }

    fn complete(&mut self) {
        let q = self.some_queue();
        if self.newest_first && self.extra.percent(50) {
            self.complete_newest_first(q);
            return;
        }
        // With one number for different work, it would mean something else.
        let twice = self.numbers == u64::MAX && self.one_in(2);
        self.complete_on(q, twice);
    }

    fn completed(&mut self, q: usize, submission: u64, since: u64) {
        let took = self.now - since;
        let (error, late) = (self.below(500_000), self.below(16_000_000));
        let delay_ns = match self.delay {
            Delay::Measured => (took + error).saturating_sub(250_000),
            Delay::None => 1,
            Delay::Rounded => (took + 5_000_000) / 10_000_000 * 10_000_000,
            Delay::OfGpu => took.saturating_sub(late),
        };
        self.input(Input::FenceCompleted {
            queue: QueueId(q as u32),
            submission: self.number(submission),
            delay_ns,
        });
    }

    /// Finishes up to three submissions of a queue, or the lists of them that are not finished,
    /// and records the newest one first. So none of them have the same number.
    fn complete_newest_first(&mut self, q: usize) {
        let running = self.running.iter().filter(|r| r.queue == q);
        let submissions: BTreeSet<u64> = running.map(|r| r.submission).collect();
        let most = self.numbers.min(3);
        let count = 1 + self.extra.below(most) as usize;
        let mut clear = !self.unclear_last[q] || !submissions.is_empty();
        let submissions: Vec<u64> = submissions.into_iter().take(count).collect();
        for submission in submissions.into_iter().rev() {
            let is_one = |r: &&Running| (r.queue, r.submission) == (q, submission);
            let mut since: Vec<u64> = self
                .running
                .iter()
                .filter(is_one)
                .map(|r| r.since)
                .collect();
            self.running.retain(|r| !is_one(&r));
            if !self.one_for_each {
                clear &= since.len() == 1;
                since = if self.from_first {
                    since[..1].to_vec()
                } else {
                    since.split_off(since.len() - 1)
                };
            }
            for since in since {
                self.completed(q, submission, since);
            }
        }
        self.unclear_last[q] = !clear;
    }

    /// Finishes the oldest submission of a queue with all its lists, or only the first list.
    fn complete_on(&mut self, q: usize, once_for_each: bool) {
        let Some(first) = self.running.iter().position(|r| r.queue == q) else {
            return;
        };
        let (submission, mut since) = (self.running[first].submission, self.running[first].since);
        if self.one_for_each {
            self.running.remove(first);
            self.completed(q, submission, since);
            return;
        }
        let mut lists = 0;
        self.running.retain(|r| {
            let other = (r.queue, r.submission) != (q, submission);
            if !other {
                if !self.from_first {
                    since = r.since;
                }
                lists += 1;
            }
            other
        });
        self.unclear_last[q] = lists > 1 && !once_for_each;
        for _ in 0..if once_for_each { lists } else { 1 } {
            self.completed(q, submission, since);
        }
    }

    fn is_running(&self, slot: SlotId) -> bool {
        self.running.iter().any(|r| r.slots.contains(&slot))
    }

    fn in_use(&self, slot: SlotId) -> bool {
        let open = self.lists.iter().flatten().filter(|list| !list.submitted);
        let mut recorded = open.flat_map(|list| &list.uses);
        self.is_running(slot) || recorded.any(|(_, other)| *other == Some(slot))
    }

    /// Takes the memory of recorded work that no queue has got yet.
    fn evict(&mut self) {
        let id = self.below(self.slots.len().max(1) as u64) as usize;
        let slot = self.slots.get(id).filter(|slot| !slot.freed);
        if slot.is_none_or(|slot| slot.dead.is_some()) || self.is_running(id) {
            return;
        }
        let owner = self.slots[id].owner;
        // With an older slot, it would go back to that. Only a name tells.
        let others = self.slots.iter().filter(|s| s.owner == owner && !s.freed);
        let several = others.count() > 1 && !self.tells.slots();
        if several || !self.resources.values().any(|r| r.slot == Some(id)) {
            return;
        }
        for list in self.lists.iter_mut().flatten().filter(|l| !l.submitted) {
            for (_, slot) in &mut list.uses {
                slot.take_if(|slot| *slot == id);
            }
        }
        self.free(id);
    }

    fn maintain(&mut self) {
        if self.evicts && !self.late && self.one_in(4) {
            self.evict();
        }
        for id in 0..self.slots.len() {
            let slot = &self.slots[id];
            if slot.freed {
                continue;
            }
            let current = self.resources.values().any(|r| r.slot == Some(id));
            let (dead, forgotten) = (slot.dead.is_some(), slot.forgotten);
            let chance = match dead || !current {
                true if self.pause > 20_000_000 => 10,
                true => 2,
                false => 40,
            };
            let careless = self.careless && self.one_in(12);
            let last_chance = !forgotten && self.is_overdue(id, self.now + self.pause);
            let forgets = forgotten && !self.slots[id].overdue;
            if (last_chance || !forgets && self.one_in(chance)) && (careless || !self.in_use(id)) {
                self.free(id);
            }
        }
    }

    fn judge(&self) -> Verdict {
        let settings = Settings {
            contains: Some(CONTAINS.map(str::to_owned).to_vec()),
            ..Settings::default()
        };
        let recording =
            Recording::new(settings, self.records.clone(), 0, true).expect("a valid recording");
        let judge = Arc::new(Judge::new(JudgeConfig {
            list_at_most: 1_000,
            ..JudgeConfig::for_recording(&recording)
        }));
        let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
        play_back(&recording, &observers).expect("few queues");
        judge.verdict()
    }

    fn text(&self) -> String {
        let line = |r: &Recorded<Record>| format!("{:.3} {:?}\n", r.at_ns as f64 / 1e6, r.what);
        let lines = self.records.iter().map(line);
        lines.collect()
    }
}

/// `UGV_PROGRAMS` is the number of programs, or a range of seeds such as `70..80`.
fn seeds() -> std::ops::Range<u64> {
    let programs = std::env::var("UGV_PROGRAMS").unwrap_or("2000".to_owned());
    let (first, end) = programs.split_once("..").unwrap_or(("0", &programs));
    let number = |n: &str| n.parse().expect("a number");
    number(first)..number(end)
}

/// How many of the mistakes of a program were found, and how many are only open cases.
struct Count {
    wrong: usize,
    found: usize,
    open: usize,
}

/// Compares what the judge says about a rule with the truth, for each place in memory.
fn compare(program: &Program, verdict: &Verdict, rule: Rule) -> Count {
    let (truth, certain) = match rule {
        Rule::ReuseAfterFence => (&program.mistakes, true),
        // Dead memory that waits for a use is only named once it is used, and a completion
        // can be the end of several lists.
        _ => {
            let unclear = program.unclear_end || program.waited || program.one_for_each;
            let unclear = unclear || program.unclear_last.contains(&true);
            // While no slot is named, the program can still want an older one.
            let late = program.evicts || program.names_late;
            (&program.overdue, !unclear && !late)
        }
    };
    let certain = certain && program.tells == Tells::Everything && program.tells_completions();
    let certain = certain && !program.left_out && program.slipped + program.stale_uses == 0;
    let of_rule = |list: &[Violation]| -> Vec<String> {
        let list = list.iter().filter(|v| v.rule == rule);
        list.map(|v| v.message.clone()).collect()
    };
    let (found, open) = (of_rule(&verdict.violations), of_rule(&verdict.open_cases));
    let explain = || {
        format!(
            "{rule:?}\n{}truth: {truth:?}\nfound: {found:#?}\nopen: {open:#?}\n{:?} {}",
            program.text(),
            program.tells,
            program.seed
        )
    };
    let mut blamed = 0;
    for (heap, n) in (0..program.next_heap).flat_map(|heap| (0..PLACES).map(move |n| (heap, n))) {
        let here = truth.iter().filter(|(place, _)| *place == (heap, n));
        let slots: Vec<_> = here.map(|(_, slots)| slots).collect();
        let wrong = slots.len();
        let again = |i: &usize| {
            slots[i + 1..]
                .iter()
                .any(|later| !later.is_disjoint(slots[*i]))
        };
        // A slot that is blamed for certain is no open case any more, and the same doubt about
        // a slot is only one.
        let repeated = (0..wrong).filter(again).count();
        let here = format!("{:#x}..{:#x} of h{heap}", n * UNIT, (n + 1) * UNIT);
        let about = |list: &[String]| list.iter().filter(|m| m.contains(&here)).count();
        let (found, open) = (about(&found), about(&open));
        blamed += found;
        // Two slots that were given away at once are two mistakes if the recording tells that
        // only for one of them, and for the other one later.
        let all: BTreeSet<_> = slots.iter().copied().flatten().collect();
        let most = wrong.max(all.len());
        assert!(found <= most, "blamed at {here}: {}", explain());
        let least = if found == 0 && certain {
            wrong
        } else {
            wrong - repeated
        };
        assert!(found + open >= least, "missed at {here}: {}", explain());
        if certain {
            let most = if program.one_for_each { most } else { wrong };
            assert!(found + open <= most, "at {here}: {}", explain());
        }
    }
    assert_eq!(blamed, found.len(), "{}", explain());
    if certain && !program.one_for_each {
        assert_eq!(open.len(), 0, "{}", explain());
    }
    Count {
        wrong: truth.len(),
        found: found.len(),
        open: open.len(),
    }
}

/// One line of the table: programs with mistakes, how many of them were blamed, and how
/// many have only open cases.
#[derive(Default)]
struct Line([u64; 5]);

impl Line {
    fn add(&mut self, count: &Count) {
        let Count { wrong, found, open } = *count;
        self.0[0] += u64::from(wrong == 0 && found > 0);
        self.0[1] += u64::from(wrong == 0 && open > 0);
        self.0[2] += u64::from(wrong > 0);
        self.0[3] += u64::from(found > 0);
        self.0[4] += u64::from(wrong > 0 && found == 0);
    }
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [innocent, in_doubt, wrong, found, open] = self.0;
        write!(
            f,
            "correct: {innocent} blamed, {in_doubt} with open cases; wrong: {wrong}, {found} \
             blamed, {open} only open"
        )
    }
}

fn check(careless: bool) {
    for tells in [Tells::Everything, Tells::Lists, Tells::Slots, Tells::Little] {
        let rules = [Rule::ReuseAfterFence, Rule::ReclaimInTime];
        let mut lines = rules.map(|rule| (rule, Line::default()));
        for seed in seeds() {
            let program = Program::new(seed, tells, careless);
            let verdict = program.judge();
            let wrong_names = verdict.ignored_names + verdict.lost_slots_named;
            let expected = program.slipped + program.stale_uses;
            assert_eq!(
                wrong_names,
                expected,
                "{tells:?} {seed}\n{:?}\n{}",
                verdict.first_ignored_names,
                program.text()
            );
            for (rule, line) in &mut lines {
                let count = compare(&program, &verdict, *rule);
                assert!(careless || count.wrong == 0, "{seed}");
                line.add(&count);
            }
            let others = verdict
                .violations
                .iter()
                .filter(|v| !rules.contains(&v.rule));
            assert_eq!(others.count(), 0, "{seed}");
        }
        for (rule, line) in lines {
            println!("{tells:?}, rule {}: {line}", rule.number().unwrap_or(0));
            assert!(!careless || line.0[3] > 0 || seeds().count() < 1_000);
        }
    }
}

#[test]
fn correct_programs_are_never_blamed() {
    check(false);
}

#[test]
fn each_mistake_is_found_or_open() {
    check(true);
}
