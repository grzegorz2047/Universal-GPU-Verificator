//! Recordings of random programs. Each program knows for itself whether memory was in use
//! when somebody else got it, or was gone when work was submitted.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use ugv_core::{Observer, play_back};
use ugv_judge::{Judge, JudgeConfig, Rule, Verdict};
use ugv_trace::{
    HeapId, Input, Kind, ListId, Memory, Outcome, PoolId, QueueId, Record, Recorded, Recording,
    ResourceDesc, ResourceId, Rng, Settings, SubmissionId, UseKind,
};

const UNIT: u64 = 4096;
const PLACES: u64 = 4;
const QUEUES: usize = 2;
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
    /// Neither. Then the program has one open list for each queue.
    Little,
}

/// A slot by the order of the allocations.
type SlotId = usize;
/// A resource, and how many others had its id before.
type Owner = (u64, u32);

struct Slot {
    owner: Owner,
    place: (u64, u64),
    freed: bool,
    dead: bool,
    /// Somebody else has got the memory, or the heap was destroyed.
    taken: bool,
}

struct Resource {
    owner: Owner,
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
    slots: BTreeSet<SlotId>,
}

struct Program {
    rng: Rng,
    tells: Tells,
    /// It sometimes frees memory that is in use.
    careless: bool,
    /// It looks for memory only when work is submitted.
    late: bool,
    /// It records a completion for each list, also if several have the same number.
    one_for_each: bool,
    /// Sometimes the slot that it names is wrong. This often it was.
    slips: bool,
    slipped: u64,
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
    /// Names that are recorded later.
    unnamed: Vec<(usize, u64, Owner, SlotId)>,
    /// Slots whose memory somebody else got too early.
    wrong: BTreeSet<SlotId>,
    /// How often that happened. A slot that was given away counts once.
    mistakes: u64,
    /// A use was left out because there was no memory.
    left_out: bool,
}

impl Program {
    fn new(seed: u64, tells: Tells, careless: bool) -> Self {
        let mut rng = Rng::new(seed);
        let late = rng.percent(25);
        let one_for_each = rng.percent(33);
        let slips = tells == Tells::Everything && rng.percent(33);
        let mut program = Self {
            rng,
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
            mistakes: 0,
            left_out: false,
        };
        for _ in 0..60 {
            program.step();
        }
        program.name_all(|_| true);
        // A completion that is missing could belong to any list of the submission.
        while program.one_for_each && !program.running.is_empty() {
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
        self.records.push(Recorded { seq, at_ns, what });
    }

    fn input(&mut self, input: Input) {
        self.write(Record::Input(input));
    }

    fn outcome(&mut self, outcome: Outcome) {
        self.write(Record::Outcome(outcome));
    }

    fn list_id(&self, number: u64) -> Option<ListId> {
        ListId::new(number).filter(|_| self.tells != Tells::Little)
    }

    fn step(&mut self) {
        self.now += self.below(20_000_000);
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
        let mut in_use = false;
        for old in 0..self.slots.len() {
            let slot = &mut self.slots[old];
            if slot.freed && !slot.taken && slot.place == place {
                // It takes nothing from itself, but new contents need free memory.
                slot.taken = slot.owner != owner;
                for running in &mut self.running {
                    // That work is counted now.
                    if running.slots.remove(&old) {
                        self.wrong.insert(old);
                        in_use = true;
                    }
                }
            }
        }
        self.mistakes += u64::from(in_use);
        let new = self.slots.len();
        self.slots.push(Slot {
            owner,
            place,
            freed: false,
            dead: false,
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
        self.name_all(|name| name.3 == id);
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
        if self.tells == Tells::Everything {
            self.unnamed.push((queue, list, owner, slot));
            if !self.one_in(4) {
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
            let (mut heap, mut offset) = (HeapId(place.0), place.1 * UNIT);
            if self.slips && self.one_in(6) {
                self.slipped += 1;
                if self.one_in(2) {
                    heap.0 += 100;
                } else {
                    offset += 256;
                }
            }
            self.outcome(Outcome::SlotUsed {
                resource: ResourceId(owner.0),
                queue: QueueId(queue as u32),
                list: self.list_id(list),
                heap,
                offset,
            });
        }
    }

    fn some_queue(&mut self) -> usize {
        self.below(QUEUES as u64) as usize
    }

    /// The position of a list that is open, or of a new one.
    fn some_list(&mut self, queue: usize) -> usize {
        let most = if self.tells == Tells::Little { 1 } else { 3 };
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
        self.name_all(|name| (name.0, name.1, name.2) == (q, number, owner));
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
            return;
        }
        let had = self.resources[&id].slot;
        let new = had.is_none() || overwritten && self.one_in(2);
        if new {
            if had.is_none() && self.one_in(4) {
                // At the submission.
                self.lists[q][i].uses.push((owner, None));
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
        if std::mem::take(&mut self.slots[slot].dead) {
            self.outcome(Outcome::ResourceRevived { resource });
        }
        let list = &mut self.lists[q][i];
        list.uses.push((owner, Some(slot)));
        // Now there is memory for those that waited, too.
        for (_, wanted) in list.uses.iter_mut().filter(|(other, _)| *other == owner) {
            wanted.get_or_insert(slot);
        }
        self.name(q, number, owner, slot);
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
            self.submit_list(q, open[(n + 1) % open.len()], false);
        }
        self.lists[q].retain(|list| !list.submitted || self.tells != Tells::Little);
    }

    fn submit_list(&mut self, q: usize, i: usize, new_number: bool) {
        self.submissions[q] += u64::from(new_number);
        let submission = self.submissions[q];
        let number = self.lists[q][i].number;
        self.input(Input::Submitted {
            queue: QueueId(q as u32),
            submission: SubmissionId(submission),
            list: self.list_id(number),
        });
        self.lists[q][i].submitted = true;
        let uses = std::mem::take(&mut self.lists[q][i].uses);
        self.running.push_back(Running {
            queue: q,
            submission,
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
                self.mistakes += 1;
            }
            if let Some(running) = self.running.back_mut().filter(|_| !known) {
                running.slots.insert(slot);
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
        let Some(old) = slot.filter(|old| !self.slots[*old].dead) else {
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
                if changed {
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
        let Resource { owner, slot, .. } = self.resources[&id];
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
        if let Some(slot) = slot
            && !std::mem::replace(&mut self.slots[slot].dead, true)
        {
            let resource = ResourceId(id);
            self.outcome(Outcome::ResourceEnded { resource });
        }
    }

    fn complete(&mut self) {
        let q = self.some_queue();
        let twice = self.one_in(2);
        self.complete_on(q, twice);
    }

    /// Finishes the oldest submission of a queue with all its lists, or only the first list.
    fn complete_on(&mut self, q: usize, once_for_each: bool) {
        let Some(first) = self.running.iter().find(|r| r.queue == q) else {
            return;
        };
        let submission = first.submission;
        if self.one_for_each {
            let first = self.running.iter().position(|r| r.queue == q);
            first.and_then(|i| self.running.remove(i));
            self.input(Input::FenceCompleted {
                queue: QueueId(q as u32),
                submission: SubmissionId(submission),
                delay_ns: 1,
            });
            return;
        }
        let before = self.running.len();
        self.running
            .retain(|r| (r.queue, r.submission) != (q, submission));
        let lists = before - self.running.len();
        for _ in 0..if once_for_each { lists } else { 1 } {
            self.input(Input::FenceCompleted {
                queue: QueueId(q as u32),
                submission: SubmissionId(submission),
                delay_ns: 1,
            });
        }
    }

    fn in_use(&self, slot: SlotId) -> bool {
        let open = self.lists.iter().flatten().filter(|list| !list.submitted);
        let mut recorded = open.flat_map(|list| &list.uses);
        self.running.iter().any(|r| r.slots.contains(&slot))
            || recorded.any(|(_, other)| *other == Some(slot))
    }

    fn maintain(&mut self) {
        for id in 0..self.slots.len() {
            let slot = &self.slots[id];
            if slot.freed {
                continue;
            }
            let current = self.resources.values().any(|r| r.slot == Some(id));
            let chance = if slot.dead || !current { 2 } else { 40 };
            let careless = self.careless && self.one_in(12);
            if self.one_in(chance) && (careless || !self.in_use(id)) {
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
        let judge = Arc::new(Judge::new(JudgeConfig::for_recording(&recording)));
        let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
        play_back(&recording, &observers).expect("few queues");
        judge.verdict()
    }

    fn text(&self) -> String {
        let lines = self.records.iter().map(|r| format!("{:?}\n", r.what));
        lines.collect()
    }
}

fn seeds() -> std::ops::Range<u64> {
    let more = std::env::var("UGV_PROGRAMS").ok();
    0..more.and_then(|n| n.parse().ok()).unwrap_or(2_000)
}

fn times(list: &[(Rule, u64)]) -> u64 {
    let of_rule = list.iter().find(|(r, _)| *r == Rule::ReuseAfterFence);
    of_rule.map_or(0, |(_, times)| *times)
}

fn violations(verdict: &Verdict) -> u64 {
    match verdict.status(Rule::ReuseAfterFence) {
        Some(ugv_judge::Status::Broken { times }) => *times,
        _ => 0,
    }
}

#[test]
fn correct_programs_are_never_blamed() {
    for tells in [Tells::Everything, Tells::Lists, Tells::Little] {
        let mut open = 0;
        for seed in seeds() {
            let program = Program::new(seed, tells, false);
            assert_eq!(program.mistakes, 0);
            let verdict = program.judge();
            assert_eq!(
                verdict.violations,
                [],
                "{tells:?} {seed}\n{}",
                program.text()
            );
            assert_eq!(verdict.ignored_names, program.slipped, "{seed}");
            if tells == Tells::Everything && !program.left_out && program.slipped == 0 {
                let cases = &verdict.open_cases;
                assert_eq!(*cases, [], "{seed}\n{}", program.text());
            }
            open += u64::from(!verdict.open.is_empty());
        }
        println!("{tells:?}: {open} with open cases");
    }
}

#[test]
fn memory_that_is_given_away_too_early_is_always_found() {
    for tells in [Tells::Everything, Tells::Lists, Tells::Little] {
        let (mut wrong, mut blamed) = (0, 0);
        for seed in seeds() {
            let program = Program::new(seed, tells, true);
            let verdict = program.judge();
            let (found, open) = (violations(&verdict), times(&verdict.open));
            let expected = program.mistakes;
            let text = || {
                let slots = program.wrong.iter().map(|s| s + 1).collect::<Vec<_>>();
                let messages = verdict.violations.iter().chain(&verdict.open_cases);
                let messages: Vec<_> = messages.map(|v| &v.message).collect();
                format!(
                    "{tells:?} {seed} {slots:?}\n{}{messages:#?}",
                    program.text()
                )
            };
            assert_eq!(verdict.ignored_names, program.slipped, "{seed}");
            if tells == Tells::Everything && !program.left_out && program.slipped == 0 {
                // A slot that was blamed is no open case later.
                let blamed = if program.one_for_each && found > 0 {
                    expected.min(found + open)
                } else {
                    expected
                };
                assert_eq!(found + open, blamed, "{}", text());
                assert!(open == 0 || program.one_for_each, "{}", text());
            } else {
                // The judge does not know which mistakes belong together.
                assert!(found == 0 || expected > 0, "{}", text());
                assert!(found + open > 0 || expected == 0, "{}", text());
            }
            wrong += u64::from(expected > 0);
            blamed += u64::from(found > 0);
        }
        println!("{tells:?}: {wrong} wrong, {blamed} blamed for certain");
        assert!(wrong > 0);
    }
}
