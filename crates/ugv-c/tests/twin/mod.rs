//! The allocator of `tests/c/twin.c` in Rust: the same decisions, with other data structures.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use ugv_cli::{KnownBug, Target};
use ugv_core::locks::{self, Held};
use ugv_core::{
    Access, AccessKind, BackendError, Factory, Harness, MemoryReport, Placement, PlacementId,
    Profile, Subject, Work,
};
use ugv_judge::Rule;
use ugv_trace::synth::Scenario;
use ugv_trace::{
    HeapId, Input, ListId, Memory, Outcome, PoolId, QueueId, ResourceDesc, ResourceId, UseKind,
};

const TRIES: u32 = 8;
const EMPTY_STEPS: u64 = 10;

/// Repeats a call that failed for no lasting reason.
fn retry<T>(mut call: impl FnMut() -> Result<T, BackendError>) -> Result<T, BackendError> {
    for _ in 1..TRIES {
        match call() {
            Err(BackendError::Failed) => {}
            result => return result,
        }
    }
    call()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bug {
    ZeroingForgotten,
    FenceTooEarly,
    SecondDeathMissed,
}

/// The heap, by the order in which they are made, and the slot in it.
type At = (u64, usize);

#[derive(Clone, Default)]
struct Slot {
    placement: u64,
    /// A new number each time that it is given out. 0 if it never was.
    number: u64,
    /// The application has not used the name again.
    owned: bool,
    resource: u64,
    taken: bool,
    dead: bool,
    came_back: bool,
    open: u32,
    used: Vec<u64>,
    /// Its place in `waiting`.
    waits: Option<(usize, u64, u64)>,
}

struct Heap {
    id: HeapId,
    pool: PoolId,
    slot_bytes: u64,
    own: bool,
    empty_since: u64,
    slots: Vec<Slot>,
    free: Vec<usize>,
}

impl Heap {
    fn bytes(&self) -> u64 {
        self.slots.len() as u64 * self.slot_bytes
    }
}

#[derive(Default)]
struct Queue {
    signaled: u64,
    reached: u64,
    owes_signal: bool,
}

struct Resource {
    desc: ResourceDesc,
    pins: u32,
    gone: bool,
    slot: Option<At>,
}

#[derive(Default)]
struct List {
    submitted: bool,
    /// Each with the number that the slot had.
    uses: Vec<(At, u64, AccessKind)>,
}

type ListName = (usize, Option<ListId>);

struct State {
    harness: Harness,
    fullest: bool,
    bug: Option<Bug>,
    queues: Vec<Queue>,
    heaps: BTreeMap<u64, Heap>,
    heaps_made: u64,
    resources: BTreeMap<ResourceId, Resource>,
    lists: BTreeMap<ListName, List>,
    /// Dead slots by queue, by fence value, and then in the order in which they came.
    waiting: BTreeMap<(usize, u64, u64), At>,
    arrivals: u64,
    numbers: u64,
    steps: u64,
    slot_bytes: u64,
    dead_bytes: u64,
}

fn queue_id(queue: usize) -> QueueId {
    QueueId(queue as u32)
}

impl State {
    fn report(&self, outcome: Outcome) {
        self.harness.outcomes.report(outcome);
    }

    fn slot(&mut self, at: At) -> &mut Slot {
        &mut self.heaps.get_mut(&at.0).unwrap().slots[at.1]
    }

    fn signal(&mut self, queue: usize, tries: u32) {
        let q = &mut self.queues[queue];
        for _ in 0..tries {
            let value = q.signaled + 1;
            if !q.owes_signal {
                return;
            }
            let signal = self.harness.backend.signal(queue_id(queue), value);
            if signal.is_ok() {
                q.signaled = value;
                q.owes_signal = false;
            }
        }
    }

    fn stop_waiting(&mut self, at: At) {
        if let Some(place) = self.slot(at).waits.take() {
            self.waiting.remove(&place);
        }
    }

    /// The first queue that still uses the slot.
    fn used_on(&self, at: At) -> Option<usize> {
        let used = &self.heaps[&at.0].slots[at.1].used;
        let mut queues = self.queues.iter().zip(used);
        queues.position(|(q, used)| *used > q.reached)
    }

    fn wait_for_gpu(&mut self, at: At) {
        let queue = self.used_on(at).unwrap_or(0);
        self.stop_waiting(at);
        self.arrivals += 1;
        let place = (queue, self.slot(at).used[queue], self.arrivals);
        self.slot(at).waits = Some(place);
        self.waiting.insert(place, at);
    }

    fn die(&mut self, at: At) {
        self.dead_bytes += self.heaps[&at.0].slot_bytes;
        let slot = self.slot(at);
        slot.dead = true;
        let (came_back, open) = (slot.came_back, slot.open);
        let resource = ResourceId(slot.resource);
        self.report(Outcome::ResourceEnded { resource });
        let missed = came_back && self.bug == Some(Bug::SecondDeathMissed);
        if open == 0 && !missed {
            self.wait_for_gpu(at);
        }
    }

    fn revive(&mut self, at: At) {
        self.dead_bytes -= self.heaps[&at.0].slot_bytes;
        self.stop_waiting(at);
        let slot = self.slot(at);
        (slot.dead, slot.came_back) = (false, true);
        let resource = ResourceId(slot.resource);
        self.report(Outcome::ResourceRevived { resource });
    }

    fn close_use(&mut self, at: At) {
        let slot = self.slot(at);
        slot.open -= 1;
        if slot.dead && slot.open == 0 {
            self.wait_for_gpu(at);
        }
    }

    fn new_heap(&mut self, pool: PoolId, slot_bytes: u64, own: bool) -> Option<u64> {
        let usual = self.harness.settings.heap_bytes;
        let count = if own { 1 } else { (usual / slot_bytes).max(1) };
        let bytes = count * slot_bytes;
        let id = retry(|| self.harness.backend.create_heap(pool, bytes)).ok()?;
        self.report(Outcome::HeapCreated {
            heap: id,
            pool,
            bytes,
        });
        let heap = Heap {
            id,
            pool,
            slot_bytes,
            own,
            empty_since: 0,
            slots: vec![Slot::default(); count as usize],
            free: (0..count as usize).rev().collect(),
        };
        self.heaps_made += 1;
        self.heaps.insert(self.heaps_made, heap);
        Some(self.heaps_made)
    }

    fn allocate(&mut self, id: ResourceId, desc: &ResourceDesc, queue: usize) -> Option<At> {
        let settings = &self.harness.settings;
        let own = desc.memory == Memory::Dedicated || desc.bytes > settings.heap_bytes / 2;
        let least = settings.alignment.max(settings.unit_bytes);
        let slot_bytes = if own {
            desc.bytes.next_multiple_of(least)
        } else {
            let bytes = desc.bytes.max(desc.alignment).max(least);
            bytes.next_power_of_two()
        };
        let fits = |h: &Heap| {
            let same = (h.pool, h.slot_bytes, h.own) == (desc.pool, slot_bytes, own);
            same && !h.free.is_empty()
        };
        let mut fitting = self.heaps.iter().filter(|(_, h)| fits(h));
        let found = if self.fullest {
            fitting.min_by_key(|(_, h)| h.free.len())
        } else {
            fitting.next()
        };
        let made = match found {
            Some((made, _)) => *made,
            None => self.new_heap(desc.pool, slot_bytes, own)?,
        };
        let heap = &self.heaps[&made];
        let index = *heap.free.last()?;
        let (heap, offset) = (heap.id, index as u64 * slot_bytes);
        let place = Placement {
            heap,
            offset,
            bytes: slot_bytes,
            token: 0,
        };
        let backend = self.harness.backend.clone();
        let placement = retry(|| backend.place(&place)).ok()?;
        let mut used = vec![0; self.queues.len()];
        let clean = self.slot((made, index)).number == 0;
        if !clean && self.bug != Some(Bug::ZeroingForgotten) {
            let on = queue_id(queue);
            if retry(|| backend.copy_zeros(on, heap, offset, slot_bytes)).is_err() {
                let _ = retry(|| backend.unplace(placement));
                return None;
            }
            self.queues[queue].owes_signal = true;
            used[queue] = self.queues[queue].signaled + 1;
            self.report(Outcome::ZeroingIssued {
                queue: on,
                heap,
                offset,
                bytes: slot_bytes,
            });
        }
        self.heaps.get_mut(&made)?.free.pop();
        self.numbers += 1;
        *self.slot((made, index)) = Slot {
            placement: placement.0,
            number: self.numbers,
            owned: true,
            resource: id.0,
            taken: true,
            used,
            ..Slot::default()
        };
        self.slot_bytes += slot_bytes;
        self.report(Outcome::SlotAllocated {
            resource: id,
            heap,
            offset,
            bytes: slot_bytes,
        });
        Some((made, index))
    }

    fn free(&mut self, at: At) {
        self.stop_waiting(at);
        let slot = std::mem::take(self.slot(at));
        self.slot(at).number = slot.number;
        let placement = PlacementId(slot.placement);
        let _ = retry(|| self.harness.backend.unplace(placement));
        let resource = ResourceId(slot.resource);
        if slot.owned {
            self.resources.get_mut(&resource).unwrap().slot = None;
        }
        let steps = self.steps;
        let heap = self.heaps.get_mut(&at.0).unwrap();
        heap.free.push(at.1);
        heap.empty_since = steps;
        let (id, bytes) = (heap.id, heap.slot_bytes);
        self.slot_bytes -= bytes;
        self.dead_bytes -= bytes;
        self.report(Outcome::SlotFreed {
            resource,
            heap: id,
            offset: at.1 as u64 * bytes,
            bytes,
        });
    }

    fn destroy_heaps(&mut self, steps: u64) {
        let old = |h: &Heap| h.free.len() == h.slots.len() && self.steps - h.empty_since >= steps;
        let old = self.heaps.iter().filter(|(_, h)| old(h));
        for made in old.map(|(made, _)| *made).collect::<Vec<_>>() {
            let (heap, bytes) = (self.heaps[&made].id, self.heaps[&made].bytes());
            if retry(|| self.harness.backend.destroy_heap(heap)).is_ok() {
                self.heaps.remove(&made);
                self.report(Outcome::HeapDestroyed { heap, bytes });
            }
        }
    }

    fn use_resource(&mut self, id: ResourceId, name: ListName, kind: AccessKind) {
        let list = self.lists.entry(name).or_default();
        if std::mem::take(&mut list.submitted) {
            list.uses.clear();
        }
        let Some(resource) = self.resources.get_mut(&id) else {
            return;
        };
        resource.gone = false;
        let desc = resource.desc;
        let at = match resource.slot {
            Some(at) => at,
            None => {
                let Some(at) = self.allocate(id, &desc, name.0) else {
                    return;
                };
                self.resources.get_mut(&id).unwrap().slot = Some(at);
                at
            }
        };
        if self.slot(at).dead {
            self.revive(at);
        }
        let slot = self.slot(at);
        slot.open += 1;
        let number = slot.number;
        self.lists
            .entry(name)
            .or_default()
            .uses
            .push((at, number, kind));
        let heap = &self.heaps[&at.0];
        self.report(Outcome::SlotUsed {
            resource: id,
            queue: queue_id(name.0),
            list: name.1,
            heap: heap.id,
            offset: at.1 as u64 * heap.slot_bytes,
        });
    }

    fn throw_away(&mut self, name: ListName) {
        let list = self.lists.remove(&name).filter(|l| !l.submitted);
        for (at, _, _) in list.into_iter().flat_map(|l| l.uses) {
            self.close_use(at);
        }
    }

    fn settle(&mut self, id: ResourceId, change: impl FnOnce(&mut Resource)) {
        let Some(resource) = self.resources.get_mut(&id) else {
            return;
        };
        change(resource);
        let dead = resource.gone && resource.pins == 0;
        if let Some(at) = resource.slot {
            match (dead, self.slot(at).dead) {
                (true, false) => self.die(at),
                (false, true) => self.revive(at),
                _ => {}
            }
        }
    }

    fn create(&mut self, id: ResourceId, desc: ResourceDesc) {
        if let Some(at) = self.resources.remove(&id).and_then(|old| old.slot) {
            let slot = self.slot(at);
            slot.owned = false;
            if !slot.dead {
                self.die(at);
            }
        }
        if desc.memory != Memory::PageMapped {
            let resource = Resource {
                desc,
                pins: 0,
                gone: false,
                slot: None,
            };
            self.resources.insert(id, resource);
        }
    }

    /// Everything before the work goes to the queue.
    fn prepare(&mut self, name: ListName) -> Vec<Access> {
        let list = self.lists.entry(name).or_default();
        let again = std::mem::replace(&mut list.submitted, true);
        let mut uses = std::mem::take(&mut list.uses);
        if again {
            uses.retain(|((heap, index), number, _)| {
                let slot = self.heaps.get(heap).map(|h| &h.slots[*index]);
                slot.is_some_and(|s| s.taken && s.number == *number)
            });
            for (at, _, _) in &uses {
                self.slot(*at).open += 1;
            }
        }
        let accesses = uses.iter().map(|(at, _, kind)| Access {
            placement: PlacementId(self.heaps[&at.0].slots[at.1].placement),
            kind: *kind,
        });
        let accesses = accesses.collect();
        self.lists.entry(name).or_default().uses = uses;
        for other in (0..self.queues.len()).filter(|q| *q != name.0) {
            self.signal(other, TRIES);
            let value = self.queues[other].signaled;
            let (queue, on) = (queue_id(name.0), queue_id(other));
            let backend = &self.harness.backend;
            if retry(|| backend.queue_wait(queue, on, value)).is_err() {
                let _ = backend.wait(on, value);
            }
        }
        accesses
    }

    /// Everything after that.
    fn close(&mut self, name: ListName, submitted: bool) {
        let early = u64::from(self.bug == Some(Bug::FenceTooEarly));
        let value = self.queues[name.0].signaled + 1 - early;
        for (at, _, _) in self.lists[&name].uses.clone() {
            if submitted {
                self.slot(at).used[name.0] = value;
            }
            self.close_use(at);
        }
        if submitted {
            self.queues[name.0].owes_signal = true;
            self.signal(name.0, 1);
        }
    }
}

struct Twin {
    harness: Harness,
    state: Mutex<State>,
}

impl Twin {
    fn lock(&self) -> Held<MutexGuard<'_, State>> {
        locks::hold("books", &self.state, || self.state.lock().unwrap())
    }
}

impl Subject for Twin {
    fn input(&self, input: &Input) {
        let mut state = self.lock();
        self.harness.inputs.record(input);
        match *input {
            Input::ResourceCreated { id, desc } => state.create(id, desc),
            Input::Covered { id, .. } | Input::Released { id } => {
                state.settle(id, |r| r.gone = true);
            }
            Input::Uncovered { id, .. } => state.settle(id, |r| r.gone = false),
            Input::Pinned { id } => state.settle(id, |r| r.pins += 1),
            Input::Unpinned { id } => state.settle(id, |r| r.pins = r.pins.saturating_sub(1)),
            Input::WholeUpload { id, queue, list } => {
                state.use_resource(id, (queue.0 as usize, list), AccessKind::WriteAll);
            }
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                state.use_resource(id, (queue.0 as usize, list), kind);
            }
            Input::Submitted { queue, list, .. } => {
                let name = (queue.0 as usize, list);
                let accesses = state.prepare(name);
                drop(state);
                let work = Work {
                    accesses: &accesses,
                    token: 0,
                };
                let submitted = retry(|| self.harness.backend.submit(queue, &work));
                self.harness.points.hit("submitted, not signalled");
                let mut state = self.lock();
                state.close(name, submitted.is_ok());
                if list.is_none() {
                    state.throw_away(name);
                }
            }
            Input::Discarded { queue, list } => state.throw_away((queue.0 as usize, list)),
            _ => {}
        }
    }

    fn maintain(&self) {
        let mut state = self.lock();
        self.harness.inputs.record(&Input::Maintenance);
        state.steps += 1;
        for queue in 0..state.queues.len() {
            state.signal(queue, 1);
            if let Ok(value) = self.harness.backend.completed(queue_id(queue)) {
                state.queues[queue].reached = value;
            }
        }
        let mut examined = 0;
        for queue in 0..state.queues.len() {
            let all = (queue, 0, 0)..=(queue, state.queues[queue].reached, u64::MAX);
            while let Some((_, &at)) = state.waiting.range(all.clone()).next() {
                examined += 1;
                state.stop_waiting(at);
                if state.slot(at).open > 0 {
                    continue;
                }
                match state.used_on(at) {
                    Some(_) => state.wait_for_gpu(at),
                    None => state.free(at),
                }
            }
        }
        drop(state);
        self.harness.points.hit("slots freed, heaps not");
        let mut state = self.lock();
        examined += state.heaps.len() as u64;
        state.destroy_heaps(EMPTY_STEPS);
        drop(state);
        self.harness.outcomes.report(Outcome::StepDone { examined });
    }

    fn records_inputs(&self) -> bool {
        true
    }

    fn announces_all_locks(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        let state = self.lock();
        let heap_bytes = state.heaps.values().map(Heap::bytes).sum();
        MemoryReport {
            heap_bytes,
            dead_bytes: state.dead_bytes,
            free_bytes: heap_bytes - state.slot_bytes,
        }
    }

    fn finish(&self) {
        let mut state = self.lock();
        let slots = |state: &State, which: fn(&Slot) -> bool| {
            let slots = state.heaps.iter().flat_map(|(made, heap)| {
                let slots = heap.slots.iter().enumerate();
                slots.map(|(index, slot)| ((*made, index), slot))
            });
            let slots = slots.filter(|(_, slot)| which(slot));
            slots.map(|(at, _)| at).collect::<Vec<At>>()
        };
        for at in slots(&state, |s| s.taken && !s.dead) {
            state.die(at);
        }
        for queue in 0..state.queues.len() {
            state.signal(queue, TRIES);
            let value = state.queues[queue].signaled;
            let _ = retry(|| self.harness.backend.wait(queue_id(queue), value));
        }
        for at in slots(&state, |s| s.taken) {
            state.free(at);
        }
        state.destroy_heaps(0);
    }
}

/// The twin as a target.
pub struct TwinTarget;

impl Target for TwinTarget {
    fn name(&self) -> &str {
        "twin"
    }

    fn configs(&self) -> Vec<String> {
        vec!["oldest-heap".into(), "fullest-heap".into()]
    }

    fn bugs(&self) -> Vec<KnownBug> {
        let bug = |name, rule, scenario, profile| KnownBug {
            name,
            rule,
            scenario,
            profile,
            configs: &[],
            blind: false,
        };
        let (streaming, sharing) = (Scenario::Streaming, Scenario::Sharing);
        vec![
            bug(
                "zeroing-forgotten",
                Rule::CleanBeforeRead,
                streaming,
                Profile::None,
            ),
            bug(
                "fence-too-early",
                Rule::ReuseAfterFence,
                sharing,
                Profile::LateFence,
            ),
            bug(
                "second-death-missed",
                Rule::ReclaimInTime,
                streaming,
                Profile::None,
            ),
        ]
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let fullest = match config {
            "oldest-heap" => false,
            "fullest-heap" => true,
            _ => return Err(format!("`{config}` is not a configuration")),
        };
        let bug = match bug {
            None => None,
            Some("zeroing-forgotten") => Some(Bug::ZeroingForgotten),
            Some("fence-too-early") => Some(Bug::FenceTooEarly),
            Some("second-death-missed") => Some(Bug::SecondDeathMissed),
            Some(bug) => return Err(format!("`{bug}` is not a bug")),
        };
        Ok(Box::new(move |harness: Harness| {
            let state = State {
                harness: harness.clone(),
                fullest,
                bug,
                queues: (0..harness.queues).map(|_| Queue::default()).collect(),
                heaps: BTreeMap::new(),
                heaps_made: 0,
                resources: BTreeMap::new(),
                lists: BTreeMap::new(),
                waiting: BTreeMap::new(),
                arrivals: 0,
                numbers: 0,
                steps: 0,
                slot_bytes: 0,
                dead_bytes: 0,
            };
            Box::new(Twin {
                harness,
                state: Mutex::new(state),
            })
        }))
    }
}
