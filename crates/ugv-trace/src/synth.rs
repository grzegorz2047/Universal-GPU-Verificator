//! Seeded workloads. The same settings give the same recording everywhere.
//!
//! All sizes, formats and patterns here are made up. They are shaped like what
//! texture streaming does to an allocator, and copy no particular application.

use crate::{
    Input, InputTrace, Kind, ListId, Memory, Offset, Pool, PoolAccess, PoolId, QueueId, Recorded,
    ResourceDesc, ResourceId, Rng, Settings, SubmissionId, UseKind,
};
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

mod sharing;
mod short;

pub use sharing::{Sharing, sharing};

/// The queue that draws. It can do everything.
pub const MAIN: QueueId = QueueId(0);

const MS: u64 = 1_000_000;
const PAGE: u64 = 4096;

/// The kind of a resource that is drawn to, which is project-defined.
const TARGET: Kind = Kind::Other(1);

/// The system that a workload runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The name shown in reports.
    pub name: &'static str,
    /// The allocation unit, which is also the least alignment.
    pub unit_bytes: u64,
    /// Number of queues: one for everything, a second one for copies, all others
    /// for compute.
    pub queues: u32,
    /// Factor for the size of everything, compared to the first layout.
    pub scale: u64,
}

impl Layout {
    /// The layouts that are tested.
    pub const ALL: [Self; 3] = [
        Self {
            name: "4 KiB units, 2 queues, 2 pools",
            unit_bytes: 4 << 10,
            queues: 2,
            scale: 1,
        },
        Self {
            name: "64 KiB units, 3 queues, 2 pools",
            unit_bytes: 64 << 10,
            queues: 3,
            scale: 4,
        },
        Self {
            name: "2 MiB units, 1 queue, 1 shared pool",
            unit_bytes: 2 << 20,
            queues: 1,
            scale: 64,
        },
    ];

    /// One of [`Layout::ALL`], in turn.
    pub fn of_seed(seed: u64) -> Self {
        Self::ALL[(seed % 3) as usize]
    }

    fn copy_queue(self) -> QueueId {
        QueueId(self.queues.min(2) - 1)
    }

    /// The settings of a recording from such a system.
    pub fn settings(self) -> Settings {
        let pool = |name: &str, access| Pool {
            name: name.to_owned(),
            bytes: (4 << 30) * self.scale,
            access,
        };
        let pools = if self.queues == 1 {
            vec![pool("shared", PoolAccess::Shared)]
        } else {
            let upload = pool("upload", PoolAccess::CpuVisible);
            vec![pool("device", PoolAccess::DeviceOnly), upload]
        };
        let queue = |i| match i {
            0 => "main".to_owned(),
            1 => "copy".to_owned(),
            _ => format!("compute-{}", i - 1),
        };
        let contains = ["resources", "uses", "submissions", "fences"];
        Settings {
            producer: concat!("ugv synth ", env!("CARGO_PKG_VERSION")).to_owned(),
            unit_bytes: self.unit_bytes,
            alignment: self.unit_bytes,
            heap_bytes: (16 << 20) * self.scale,
            pools,
            queues: (0..self.queues).map(queue).collect(),
            contains: Some(contains.map(str::to_owned).into()),
            kinds: BTreeMap::from([(1, "synth.target".to_owned())]),
            ..Settings::default()
        }
    }
}

/// Settings of [`streaming`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Streaming {
    /// The system.
    pub layout: Layout,
    /// Selects the workload.
    pub seed: u64,
    /// Length in milliseconds.
    pub duration_ms: u64,
    /// Number of small textures, up to 256 KiB each before scaling.
    pub small: u64,
    /// Number of large resources, 1 to 16 MiB each before scaling.
    pub large: u64,
    /// How much the application keeps in use before it releases the oldest,
    /// before scaling.
    pub live_bytes: u64,
    /// Size of the address space the resources share, before scaling.
    pub address_space: u64,
}

impl Streaming {
    /// Half a minute with 30,000 small textures, in the first layout.
    pub fn full(seed: u64) -> Self {
        Self {
            layout: Layout::ALL[0],
            seed,
            duration_ms: 30_000,
            small: 30_000,
            large: 120,
            live_bytes: 384 << 20,
            address_space: 768 << 20,
        }
    }

    /// A few seconds with 1,500 small textures, for running many seeds. The seed
    /// also selects the layout.
    pub fn quick(seed: u64) -> Self {
        Self {
            layout: Layout::of_seed(seed),
            seed,
            duration_ms: 6_000,
            small: 1_500,
            large: 12,
            live_bytes: 48 << 20,
            address_space: 96 << 20,
        }
    }
}

/// The kinds of workload that code is tested with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scenario {
    /// [`streaming`].
    Streaming,
    /// [`sharing`].
    Sharing,
}

impl Scenario {
    /// All of them.
    pub const ALL: [Self; 2] = [Self::Streaming, Self::Sharing];

    /// The name used on the command line and in reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::Sharing => "shared-queues",
        }
    }

    /// A few seconds, for running many seeds. The seed also selects the layout.
    pub fn quick(self, seed: u64) -> InputTrace {
        match self {
            Self::Streaming => streaming(Streaming::quick(seed)),
            Self::Sharing => sharing(Sharing::quick(seed)),
        }
    }

    /// Half a minute.
    pub fn full(self, seed: u64) -> InputTrace {
        match self {
            Self::Streaming => streaming(Streaming::full(seed)),
            Self::Sharing => sharing(Sharing::full(seed)),
        }
    }

    /// Eight frames of about ten inputs each, for trying many orders of the threads. A slot
    /// that is freed is soon used again. The seed also selects the layout.
    pub fn short(self, seed: u64) -> InputTrace {
        short::short(self, seed)
    }

    /// The length of [`quick`](Self::quick) in nanoseconds.
    pub fn quick_duration_ns(self) -> u64 {
        MS * match self {
            Self::Streaming => Streaming::quick(0).duration_ms,
            Self::Sharing => Sharing::quick(0).duration_ms,
        }
    }

    /// The layouts that the seeds of [`quick`](Self::quick) take turns with.
    pub const fn layouts(self) -> [Layout; 3] {
        match self {
            Self::Streaming => Layout::ALL,
            Self::Sharing => Sharing::LAYOUTS,
        }
    }
}

/// Collects records, giving each a sequence number and a time that never goes
/// back, and puts fence completions between the others at the right moment.
struct Tape {
    now: u64,
    records: Vec<Recorded<Input>>,
    /// Completions still to come, per queue in order.
    pending: BTreeMap<QueueId, VecDeque<(u64, Input)>>,
    submissions: u64,
    lists: u64,
    /// Submitted command lists that were not reset: their queue, and when it is done with
    /// them.
    submitted: BTreeMap<ListId, (QueueId, u64)>,
}

impl Tape {
    fn new() -> Self {
        Self {
            now: 0,
            records: Vec::new(),
            pending: BTreeMap::new(),
            submissions: 0,
            lists: 0,
            submitted: BTreeMap::new(),
        }
    }

    fn put(&mut self, at_ns: u64, what: Input) {
        let seq = self.records.len() as u64;
        self.records.push(Recorded { seq, at_ns, what });
    }

    /// Moves time forward, writing the completions on the way.
    fn advance(&mut self, to: u64) {
        loop {
            let next = self
                .pending
                .iter()
                .filter_map(|(q, list)| Some((list.front()?.0, *q)))
                .min();
            let Some((at, queue)) = next.filter(|(at, _)| *at <= to) else {
                break;
            };
            if let Some((_, done)) = self.pending.get_mut(&queue).and_then(VecDeque::pop_front) {
                self.put(at, done);
            }
        }
        self.now = self.now.max(to);
    }

    /// Records something that takes the application `cost` ns.
    fn event(&mut self, cost: u64, what: Input) {
        self.advance(self.now + cost);
        self.put(self.now, what);
    }

    /// Opens a command list.
    fn open(&mut self) -> ListId {
        loop {
            self.lists += 1;
            if let Some(list) = ListId::new(self.lists) {
                return list;
            }
        }
    }

    /// Submits command lists together, or what was recorded without naming a list.
    fn submit(&mut self, queue: QueueId, lists: &[ListId], delay_ns: u64) {
        let submission = SubmissionId(self.submissions);
        self.submissions += 1;
        let named = lists.iter().copied().map(Some);
        for list in named.chain(lists.is_empty().then_some(None)) {
            let submitted = Input::Submitted {
                queue,
                submission,
                list,
            };
            self.event(20_000, submitted);
        }
        let pending = self.pending.entry(queue).or_default();
        // A queue finishes its work in order.
        let earliest = pending.back().map_or(0, |(at, _)| *at);
        let done = (self.now + delay_ns).max(earliest);
        self.submitted
            .extend(lists.iter().map(|list| (*list, (queue, done))));
        let delay_ns = done - self.now;
        let completed = Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        };
        pending.push_back((done, completed));
    }

    fn discard(&mut self, queue: QueueId, list: ListId) {
        let list = Some(list);
        self.event(5_000, Input::Discarded { queue, list });
    }

    /// Resets the command lists that the GPU is done with. They will not be submitted
    /// again.
    fn reset_finished(&mut self) {
        let now = self.now;
        let done = self.submitted.iter().filter(|(_, (_, done))| *done <= now);
        for (list, queue) in done.map(|(l, (q, _))| (*l, *q)).collect::<Vec<_>>() {
            self.submitted.remove(&list);
            self.discard(queue, list);
        }
    }

    fn finish(mut self, layout: Layout) -> InputTrace {
        self.advance(u64::MAX);
        InputTrace::new(layout.settings(), self.records, 0)
    }
}

struct Resident {
    start: u64,
    bytes: u64,
    pins: u32,
    /// The resource that covers this one now.
    covered_by: Option<ResourceId>,
}

/// Command lists of one queue.
#[derive(Default)]
struct Lists {
    /// Being recorded at the same time. Submitted at the end of the frame.
    open: Vec<ListId>,
    /// Stays open for a few seconds.
    slow: Option<ListId>,
}

/// A submitted command list that may be submitted again as long as everything it uses
/// stays in use.
struct Again {
    queue: QueueId,
    list: ListId,
    uses: Vec<ResourceId>,
}

struct World {
    rng: Rng,
    tape: Tape,
    settings: Streaming,
    next_id: u64,
    /// Everything that was not released, by id.
    resources: BTreeMap<ResourceId, Resident>,
    /// Who owns which part of the address space: start to (end, owner).
    owners: BTreeMap<u64, (u64, ResourceId)>,
    /// Resources in use, oldest first. May name some that are gone.
    in_use: VecDeque<ResourceId>,
    live_bytes: u64,
    cursor: u64,
    /// Recently covered resources, candidates to come back.
    covered: Vec<ResourceId>,
    /// Uploaded on the copy queue, not yet seen by the direct queue.
    to_view: Vec<ResourceId>,
    lists: BTreeMap<QueueId, Lists>,
    /// What the command lists use that were not submitted or thrown away.
    uses: BTreeMap<ListId, Vec<ResourceId>>,
    again: Vec<Again>,
    /// Between these times, one command list of each queue but the copy queue is open and
    /// not submitted.
    held: Range<u64>,
}

/// Texture streaming: bursts of small textures over a steady trickle, a few
/// large resources, ranges that overlap, resources that come back, periods in
/// which the system has no memory.
///
/// Several command lists for a queue are recorded at the same time. Some go to the queue
/// together, some are submitted twice and some thrown away. One of each queue but the copy
/// queue stays open for a few seconds, while the others go on, and is submitted or thrown
/// away in the end. Meanwhile, resources that it uses die.
pub fn streaming(settings: Streaming) -> InputTrace {
    let mut rng = Rng::new(settings.seed);
    let frame_ns = 16_666_667;
    let frames = (settings.duration_ms * MS / frame_ns).max(1);
    let plan = plan_creations(&mut rng, frames, &settings);
    let pressure = plan_pressure(&mut rng, settings.duration_ms);
    let held = rng.below(settings.duration_ms / 2 + 1) * MS;
    let held = held..held + rng.between(2_500, 3_500) * MS;
    let mut world = World {
        rng,
        tape: Tape::new(),
        settings,
        next_id: 1,
        resources: BTreeMap::new(),
        owners: BTreeMap::new(),
        in_use: VecDeque::new(),
        live_bytes: 0,
        cursor: 0,
        covered: Vec::new(),
        to_view: Vec::new(),
        lists: BTreeMap::new(),
        uses: BTreeMap::new(),
        again: Vec::new(),
        held,
    };
    let mut refusals = pressure.into_iter().peekable();
    for (frame, (small, large)) in plan.into_iter().enumerate() {
        world.tape.advance(frame as u64 * frame_ns);
        while refusals.next_if(|at| *at <= world.tape.now).is_some() {
            let requested_bytes = (1 << 20) * settings.layout.scale;
            let refused = Input::OutOfMemory {
                pool: PoolId(0),
                requested_bytes,
            };
            world.tape.event(1_000, refused);
        }
        world.frame(small, large);
    }
    for (queue, lists) in std::mem::take(&mut world.lists) {
        for list in lists.open.into_iter().chain(lists.slow) {
            world.throw_away(queue, list);
        }
    }
    world.tape.finish(settings.layout)
}

/// How many small and large resources each frame creates.
fn plan_creations(rng: &mut Rng, frames: u64, settings: &Streaming) -> Vec<(u64, u64)> {
    let mut plan = vec![(0, 0); frames as usize];
    // Roughly one burst per 1.5 s, together 85 % of all textures.
    let bursts: Vec<(u64, u64)> = (0..frames.div_ceil(90))
        .map(|_| (rng.below(frames), rng.between(8, 24)))
        .collect();
    for _ in 0..settings.small {
        let frame = if rng.percent(85) {
            let (start, length) = bursts[rng.below(bursts.len() as u64) as usize];
            (start + rng.below(length)).min(frames - 1)
        } else {
            rng.below(frames)
        };
        plan[frame as usize].0 += 1;
    }
    for _ in 0..settings.large {
        plan[rng.below(frames) as usize].1 += 1;
    }
    plan
}

/// Times at which the system refuses memory: one period of up to half a second
/// for every ten seconds, at least one.
fn plan_pressure(rng: &mut Rng, duration_ms: u64) -> Vec<u64> {
    let mut times = Vec::new();
    for _ in 0..duration_ms.div_ceil(10_000) {
        let start = rng.below(duration_ms) * MS;
        let length = rng.between(100, 500) * MS;
        times.extend((0..length / (20 * MS)).map(|i| start + i * 20 * MS));
    }
    times.sort_unstable();
    times
}

impl World {
    fn copy(&self) -> QueueId {
        self.settings.layout.copy_queue()
    }

    /// The smallest texture.
    fn page(&self) -> u64 {
        PAGE * self.settings.layout.scale
    }

    /// Records a use in one of the command lists that are open for a queue.
    fn record(&mut self, id: ResourceId, queue: QueueId, kind: Option<UseKind>) {
        if !self.lists.get(&queue).is_some_and(|l| !l.open.is_empty()) {
            let open = vec![self.tape.open()];
            self.lists.entry(queue).or_default().open = open;
        }
        let lists = &self.lists[&queue];
        let at = self.rng.below(lists.open.len() as u64) as usize;
        let list = match lists.slow {
            Some(slow) if self.rng.percent(15) => slow,
            _ => lists.open[at],
        };
        self.record_in(list, id, queue, kind);
    }

    fn record_in(&mut self, list: ListId, id: ResourceId, queue: QueueId, kind: Option<UseKind>) {
        self.uses.entry(list).or_default().push(id);
        let list = Some(list);
        match kind {
            Some(kind) => {
                let used = Input::FirstUse {
                    id,
                    queue,
                    kind,
                    list,
                };
                self.tape.event(500, used);
            }
            None => {
                let upload = Input::WholeUpload { id, queue, list };
                self.tape.event(3_000, upload);
            }
        }
    }

    /// Submits command lists together. Some are submitted again, at once or in the next
    /// frame.
    fn submit(&mut self, queue: QueueId, lists: &[ListId], delay_ns: u64) {
        self.tape.submit(queue, lists, delay_ns);
        for &list in lists {
            let uses = self.uses.remove(&list).unwrap_or_default();
            if !uses.iter().all(|id| self.usable(*id)) {
                continue;
            }
            if self.rng.percent(2) {
                self.tape.submit(queue, &[list], delay_ns);
            }
            if self.rng.percent(4) {
                self.again.push(Again { queue, list, uses });
            }
        }
    }

    /// Submits or throws away the command lists of a queue that are due.
    fn end_lists(&mut self, queue: QueueId, delay_ns: u64) {
        let lists = self.lists.entry(queue).or_default();
        let mut open = std::mem::take(&mut lists.open);
        let slow = lists.slow;
        if let Some(slow) = slow
            && self.rng.percent(30)
        {
            // Something is drawn once more, but then the list is not needed.
            let list = self.tape.open();
            let uses = self.uses.get(&slow).cloned().unwrap_or_default();
            for id in uses.into_iter().rev().take(3) {
                if self.usable(id) {
                    self.record_in(list, id, queue, Some(UseKind::View));
                }
            }
            self.throw_away(queue, list);
        }
        if self.rng.percent(50) {
            open.reverse();
        }
        if self.rng.percent(50) {
            for list in open {
                self.submit(queue, &[list], delay_ns);
            }
        } else if !open.is_empty() {
            self.submit(queue, &open, delay_ns);
        }
    }

    fn throw_away(&mut self, queue: QueueId, list: ListId) {
        self.uses.remove(&list);
        self.tape.discard(queue, list);
    }

    /// Opens a command list that stays open, or ends it.
    fn slow_lists(&mut self) {
        let held = self.held.contains(&self.tape.now);
        let copy = self.copy();
        for queue in (0..self.settings.layout.queues).map(QueueId) {
            let slow = self.lists.get(&queue).and_then(|lists| lists.slow);
            if held && slow.is_none() && (queue == MAIN || queue != copy) {
                let list = self.tape.open();
                self.lists.entry(queue).or_default().slow = Some(list);
            }
            if !held && let Some(list) = slow {
                self.lists.entry(queue).or_default().slow = None;
                if self.rng.percent(50) {
                    self.throw_away(queue, list);
                } else {
                    self.submit(queue, &[list], 4 * MS);
                }
            }
        }
    }

    fn frame(&mut self, small: u64, large: u64) {
        self.tape.reset_finished();
        for again in std::mem::take(&mut self.again) {
            // The GPU may have been done with it, so that it was reset.
            if self.tape.submitted.contains_key(&again.list) {
                self.tape.submit(again.queue, &[again.list], 2 * MS);
            }
        }
        self.slow_lists();
        self.release_oldest();
        let count = self.rng.between(1, 3);
        let open = (0..count).map(|_| self.tape.open()).collect();
        self.lists.entry(MAIN).or_default().open = open;
        let mut copies = false;
        for id in std::mem::take(&mut self.to_view) {
            if self.usable(id) {
                self.view(id);
            }
        }
        for i in 0..small + large {
            let bytes = if i < small {
                self.small_size()
            } else {
                (self.rng.between(1, 16) << 20) * self.settings.layout.scale
            };
            copies |= self.create(bytes, i >= small);
        }
        for _ in 0..self.rng.below(4) {
            copies |= self.come_back();
        }
        for _ in 0..self.rng.between(4, 24) {
            if let Some(id) = self.any_in_use() {
                self.view(id);
            }
        }
        if self.rng.percent(20)
            && let Some(id) = self.any_in_use()
        {
            self.record(id, self.copy(), Some(UseKind::Copy));
            copies = true;
        }
        self.pins();
        let copy = self.copy();
        if copies && copy != MAIN {
            let delay = self.rng.between(500_000, 4 * MS);
            let lists = &mut self.lists.entry(copy).or_default().open;
            if self.rng.percent(2) {
                // The resources stay, but nothing was uploaded.
                for list in std::mem::take(lists) {
                    self.throw_away(copy, list);
                }
            } else {
                self.end_lists(copy, delay);
            }
        }
        if self.rng.percent(3) {
            let lists = &mut self.lists.entry(MAIN).or_default().open;
            if let Some(list) = lists.pop() {
                self.throw_away(MAIN, list);
            }
        }
        let delay = self.rng.between(2 * MS, 14 * MS);
        self.end_lists(MAIN, delay);
        for queue in (2..self.settings.layout.queues).map(QueueId) {
            if self.rng.percent(50)
                && let Some(id) = self.any_in_use()
            {
                self.record(id, queue, Some(UseKind::View));
                let delay = self.rng.between(MS, 20 * MS);
                self.end_lists(queue, delay);
            }
        }
    }

    fn small_size(&mut self) -> u64 {
        // 4 KiB to 256 KiB in powers of two, mostly at the lower end, some with
        // a tail of small mips.
        let power = self.rng.below(7).min(self.rng.below(7));
        let base = self.page() << power;
        let tail = if self.rng.percent(30) { base / 4 } else { 0 };
        base + tail
    }

    fn usable(&self, id: ResourceId) -> bool {
        self.resources
            .get(&id)
            .is_some_and(|r| r.covered_by.is_none())
    }

    fn any_in_use(&mut self) -> Option<ResourceId> {
        for _ in 0..8 {
            let at = self.rng.below(self.in_use.len() as u64) as usize;
            let id = *self.in_use.get(at)?;
            if self.usable(id) {
                return Some(id);
            }
        }
        None
    }

    fn view(&mut self, id: ResourceId) {
        self.record(id, MAIN, Some(UseKind::View));
    }

    /// Creates a resource, gives it a range and uses it for the first time.
    /// Returns true if the copy queue has work now.
    fn create(&mut self, bytes: u64, large: bool) -> bool {
        let id = ResourceId(self.next_id);
        self.next_id += 1;
        let desc = self.describe(bytes, large);
        self.tape.event(2_000, Input::ResourceCreated { id, desc });

        let page = self.page();
        let space = self.settings.address_space * self.settings.layout.scale;
        let pages = bytes.next_multiple_of(page);
        // Mostly the next free range, sometimes one that was used before.
        if self.rng.percent(30) {
            self.cursor = self.rng.below(space / page) * page;
        }
        if self.cursor + pages > space {
            self.cursor = 0;
        }
        let start = self.cursor;
        self.cursor += pages;
        let range = Input::RangeAssigned {
            id,
            start: Offset::new(start),
            bytes,
        };
        self.tape.event(500, range);
        let resident = Resident {
            start,
            bytes: pages,
            pins: 0,
            covered_by: None,
        };
        self.resources.insert(id, resident);
        self.live_bytes += pages;
        self.in_use.push_back(id);
        self.take_range(id, start, start + pages);
        self.first_use(id, desc.kind)
    }

    fn describe(&mut self, bytes: u64, large: bool) -> ResourceDesc {
        let layout = self.settings.layout;
        let kind = match self.rng.below(100) {
            0..80 => Kind::Texture,
            80..92 => TARGET,
            _ => Kind::Buffer,
        };
        let memory = match self.rng.below(100) {
            0..50 if large => Memory::Dedicated,
            50..55 if large => Memory::PageMapped,
            _ => Memory::Placed,
        };
        let width = 1 << (bytes.ilog2() / 2);
        let (width, height) = if kind == Kind::Buffer {
            (0, 0)
        } else {
            (width, (bytes / u64::from(width)) as u32)
        };
        ResourceDesc {
            bytes,
            alignment: if large {
                layout.unit_bytes.max(64 << 10)
            } else {
                layout.unit_bytes
            },
            kind,
            memory,
            pool: PoolId(u32::from(kind == Kind::Buffer && layout.queues > 1)),
            width,
            height,
            depth: u32::from(kind != Kind::Buffer),
            mips: if kind == Kind::Texture {
                width.ilog2() as u8 + 1
            } else {
                1
            },
            format: self.rng.between(1, 40) as u32,
        }
    }

    /// Makes `id` the owner of a range. Everything it overlaps goes out of use.
    fn take_range(&mut self, id: ResourceId, start: u64, end: u64) {
        let before = self.owners.range(..start).next_back();
        let first = before
            .filter(|(_, (e, _))| *e > start)
            .map_or(start, |(s, _)| *s);
        let hit: Vec<(u64, ResourceId)> = self
            .owners
            .range(first..end)
            .map(|(s, (_, owner))| (*s, *owner))
            .collect();
        for (at, old) in hit {
            self.owners.remove(&at);
            if let Some(r) = self.resources.get_mut(&old) {
                r.covered_by = Some(id);
                self.live_bytes -= r.bytes;
                self.covered.push(old);
                self.again.retain(|again| !again.uses.contains(&old));
                self.tape.event(500, Input::Covered { id: old, by: id });
            }
        }
        self.owners.insert(start, (end, id));
    }

    fn first_use(&mut self, id: ResourceId, kind: Kind) -> bool {
        let streamed = kind != TARGET;
        if streamed && self.rng.percent(75) {
            self.record(id, self.copy(), None);
            self.to_view.push(id);
            return true;
        }
        if streamed && self.rng.percent(40) {
            self.record(id, MAIN, None);
            return false;
        }
        let kind = match self.rng.below(10) {
            0..3 => UseKind::Barrier,
            3..6 => UseKind::Upload,
            _ => UseKind::View,
        };
        self.record(id, MAIN, Some(kind));
        if kind != UseKind::View {
            self.to_view.push(id);
        }
        false
    }

    /// Lets a covered resource have its range back. Returns true if the copy
    /// queue has work now.
    fn come_back(&mut self) -> bool {
        // Prefer recent ones: they are often still waiting to be reclaimed.
        let count = self.covered.len() as u64;
        let window = if self.rng.percent(70) {
            12.min(count)
        } else {
            count
        };
        if window == 0 {
            return false;
        }
        let at = (count - 1 - self.rng.below(window)) as usize;
        let id = self.covered.swap_remove(at);
        let Some(r) = self.resources.get_mut(&id) else {
            return false;
        };
        let Some(by) = r.covered_by.take() else {
            return false;
        };
        let (start, bytes) = (r.start, r.bytes);
        self.live_bytes += bytes;
        self.in_use.push_back(id);
        self.tape.event(500, Input::Uncovered { id, by });
        self.take_range(id, start, start + bytes);
        if self.rng.percent(40) {
            self.record(id, self.copy(), None);
            self.to_view.push(id);
            return true;
        }
        self.view(id);
        false
    }

    /// Sometimes pins one resource, once or twice, and unpins another.
    fn pins(&mut self) {
        if self.rng.percent(10)
            && let Some(id) = self.any_in_use()
            && let Some(r) = self.resources.get_mut(&id)
            && r.pins == 0
        {
            r.pins = self.rng.between(1, 2) as u32;
            for _ in 0..r.pins {
                self.tape.event(500, Input::Pinned { id });
            }
        }
        if self.rng.percent(12) {
            let pinned = self.resources.iter().filter(|(_, r)| r.pins > 0);
            let pinned: Vec<ResourceId> = pinned.map(|(id, _)| *id).collect();
            if !pinned.is_empty() {
                let id = pinned[self.rng.below(pinned.len() as u64) as usize];
                self.unpin(id);
            }
        }
    }

    fn unpin(&mut self, id: ResourceId) {
        if let Some(r) = self.resources.get_mut(&id)
            && r.pins > 0
        {
            r.pins -= 1;
            self.tape.event(500, Input::Unpinned { id });
        }
    }

    /// Releases the oldest resources until the application's limit is met.
    fn release_oldest(&mut self) {
        while self.live_bytes > self.settings.live_bytes * self.settings.layout.scale {
            let Some(id) = self.in_use.pop_front() else {
                return;
            };
            if self.usable(id) {
                self.release(id);
            }
        }
        // Covered resources that nobody wanted back are released in time, too.
        while self.covered.len() > 400 {
            let id = self.covered.remove(0);
            if self
                .resources
                .get(&id)
                .is_some_and(|r| r.covered_by.is_some())
            {
                self.release(id);
            }
        }
    }

    fn release(&mut self, id: ResourceId) {
        for _ in 0..self.resources.get(&id).map_or(0, |r| r.pins) {
            self.unpin(id);
        }
        self.again.retain(|again| !again.uses.contains(&id));
        if let Some(r) = self.resources.remove(&id) {
            if r.covered_by.is_none() {
                self.live_bytes -= r.bytes;
                self.owners.remove(&r.start);
            }
            self.tape.event(500, Input::Released { id });
        }
    }
}

/// `waiting` resources that all died but are held back by one submission on the
/// main queue that does not finish, while the copy queue goes on with a steady
/// trickle: every 10 ms, two resources are created and the previous two released. No
/// command lists are named.
///
/// Used to measure how the work of a maintenance step depends on the number of
/// waiting resources.
pub fn waiting_plateau(seed: u64, waiting: u64, steps: u64) -> InputTrace {
    const STEP: u64 = 10 * MS;
    let layout = Layout::ALL[0];
    let mut rng = Rng::new(seed);
    let mut tape = Tape::new();
    let mut next_id = 1;
    let mut create = |tape: &mut Tape, rng: &mut Rng| {
        let id = ResourceId(next_id);
        let bytes = PAGE << rng.below(3);
        let start = Offset::new(next_id * (16 << 10));
        next_id += 1;
        let desc = ResourceDesc {
            bytes,
            alignment: PAGE,
            kind: Kind::Texture,
            memory: Memory::Placed,
            pool: PoolId(0),
            width: 64,
            height: (bytes / 64) as u32,
            depth: 1,
            mips: 1,
            format: rng.between(1, 40) as u32,
        };
        tape.event(100, Input::ResourceCreated { id, desc });
        tape.event(100, Input::RangeAssigned { id, start, bytes });
        id
    };
    let held: Vec<ResourceId> = (0..waiting).map(|_| create(&mut tape, &mut rng)).collect();
    for &id in &held {
        let queue = MAIN;
        tape.event(
            100,
            Input::WholeUpload {
                id,
                queue,
                list: None,
            },
        );
    }
    // Long enough for everything below, whatever the seed.
    let plateau = waiting * 200 + steps * STEP + 20 * MS;
    tape.submit(MAIN, &[], plateau);
    // They die in random order, so that sorting them is real work.
    let mut order = held;
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i as u64 + 1) as usize);
    }
    for id in order {
        tape.event(100, Input::Released { id });
    }
    let begin = tape.now.next_multiple_of(STEP);
    let mut previous: Vec<ResourceId> = Vec::new();
    for step in 0..steps {
        tape.advance(begin + step * STEP + rng.below(STEP / 2));
        for id in std::mem::take(&mut previous) {
            tape.event(500, Input::Released { id });
        }
        for _ in 0..2 {
            let id = create(&mut tape, &mut rng);
            tape.event(
                500,
                Input::WholeUpload {
                    id,
                    queue: layout.copy_queue(),
                    list: None,
                },
            );
            previous.push(id);
        }
        tape.submit(layout.copy_queue(), &[], MS);
    }
    for id in previous {
        tape.event(500, Input::Released { id });
    }
    tape.finish(layout)
}
