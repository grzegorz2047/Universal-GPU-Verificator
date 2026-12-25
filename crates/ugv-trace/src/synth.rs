//! Seeded workloads. The same settings give the same recording everywhere.
//!
//! All sizes, formats and patterns here are made up. They are shaped like what
//! texture streaming does to an allocator, and copy no particular application.

use crate::{
    Class, Input, InputTrace, Offset, QueueId, Recorded, ResourceDesc, ResourceId, Rng,
    SubmissionId, UseKind,
};
use std::collections::{BTreeMap, VecDeque};

/// The queue that draws. It can do everything.
pub const DIRECT: QueueId = QueueId(0);
/// The queue that only copies.
pub const COPY: QueueId = QueueId(1);

const MS: u64 = 1_000_000;
const PAGE: u64 = 4096;

/// Settings of [`streaming`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Streaming {
    /// Selects the workload.
    pub seed: u64,
    /// Length in milliseconds.
    pub duration_ms: u64,
    /// Number of small textures, up to 256 KiB each.
    pub small: u64,
    /// Number of large resources, 1 to 16 MiB each.
    pub large: u64,
    /// How much the application keeps in use before it releases the oldest.
    pub live_bytes: u64,
    /// Size of the address space the resources share.
    pub address_space: u64,
}

impl Streaming {
    /// Half a minute with 30,000 small textures.
    pub fn full(seed: u64) -> Self {
        Self {
            seed,
            duration_ms: 30_000,
            small: 30_000,
            large: 120,
            live_bytes: 384 << 20,
            address_space: 768 << 20,
        }
    }

    /// A few seconds with 1,500 small textures, for running many seeds.
    pub fn quick(seed: u64) -> Self {
        Self {
            seed,
            duration_ms: 6_000,
            small: 1_500,
            large: 12,
            live_bytes: 48 << 20,
            address_space: 96 << 20,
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
}

impl Tape {
    fn new() -> Self {
        Self {
            now: 0,
            records: Vec::new(),
            pending: BTreeMap::new(),
            submissions: 0,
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

    fn submit(&mut self, queue: QueueId, delay_ns: u64) {
        let submission = SubmissionId(self.submissions);
        self.submissions += 1;
        self.event(20_000, Input::Submitted { queue, submission });
        let list = self.pending.entry(queue).or_default();
        // A queue finishes its work in order.
        let earliest = list.back().map_or(0, |(at, _)| *at);
        let done = (self.now + delay_ns).max(earliest);
        let delay_ns = done - self.now;
        let completed = Input::FenceCompleted {
            queue,
            submission,
            delay_ns,
        };
        list.push_back((done, completed));
    }

    fn finish(mut self) -> InputTrace {
        self.advance(u64::MAX);
        InputTrace::new(self.records, 0)
    }
}

struct Resident {
    start: u64,
    bytes: u64,
    pinned: bool,
    /// The resource that covers this one now.
    covered_by: Option<ResourceId>,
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
}

/// Texture streaming: bursts of small textures over a steady trickle, a few
/// large resources, ranges that overlap, resources that come back, periods in
/// which the system has no memory, one direct and one copy queue.
pub fn streaming(settings: Streaming) -> InputTrace {
    let mut rng = Rng::new(settings.seed);
    let frame_ns = 16_666_667;
    let frames = (settings.duration_ms * MS / frame_ns).max(1);
    let plan = plan_creations(&mut rng, frames, &settings);
    let pressure = plan_pressure(&mut rng, settings.duration_ms);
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
    };
    let mut refusals = pressure.into_iter().peekable();
    for (frame, (small, large)) in plan.into_iter().enumerate() {
        world.tape.advance(frame as u64 * frame_ns);
        while refusals.next_if(|at| *at <= world.tape.now).is_some() {
            let requested_bytes = 1 << 20;
            world
                .tape
                .event(1_000, Input::OutOfMemory { requested_bytes });
        }
        world.frame(small, large);
    }
    world.tape.finish()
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
    fn frame(&mut self, small: u64, large: u64) {
        self.release_oldest();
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
                self.rng.between(1, 16) << 20
            };
            copies |= self.create(bytes);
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
            let kind = UseKind::Copy;
            self.tape.event(
                500,
                Input::FirstUse {
                    id,
                    queue: COPY,
                    kind,
                },
            );
            copies = true;
        }
        self.pins();
        if copies {
            let delay = self.rng.between(500_000, 4 * MS);
            self.tape.submit(COPY, delay);
        }
        for part in 0..self.rng.between(1, 2) {
            if part > 0
                && let Some(id) = self.any_in_use()
            {
                self.view(id);
            }
            let delay = self.rng.between(2 * MS, 14 * MS);
            self.tape.submit(DIRECT, delay);
        }
    }

    fn small_size(&mut self) -> u64 {
        // 4 KiB to 256 KiB in powers of two, mostly at the lower end, some with
        // a tail of small mips.
        let power = self.rng.below(7).min(self.rng.below(7));
        let base = PAGE << power;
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
        let kind = UseKind::View;
        self.tape.event(
            500,
            Input::FirstUse {
                id,
                queue: DIRECT,
                kind,
            },
        );
    }

    /// Creates a resource, gives it a range and uses it for the first time.
    /// Returns true if the copy queue has work now.
    fn create(&mut self, bytes: u64) -> bool {
        let id = ResourceId(self.next_id);
        self.next_id += 1;
        let desc = self.describe(bytes);
        self.tape.event(2_000, Input::ResourceCreated { id, desc });

        let space = self.settings.address_space;
        let pages = bytes.next_multiple_of(PAGE);
        // Mostly the next free range, sometimes one that was used before.
        if self.rng.percent(30) {
            self.cursor = self.rng.below(space / PAGE) * PAGE;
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
            pinned: false,
            covered_by: None,
        };
        self.resources.insert(id, resident);
        self.live_bytes += pages;
        self.in_use.push_back(id);
        self.take_range(id, start, start + pages);
        self.first_use(id, desc.class)
    }

    fn describe(&mut self, bytes: u64) -> ResourceDesc {
        let class = match self.rng.below(100) {
            0..80 => Class::Texture,
            80..88 => Class::RenderTarget,
            88..92 => Class::DepthStencil,
            _ => Class::Buffer,
        };
        let width = if class == Class::Buffer {
            bytes as u32
        } else {
            1 << (bytes.ilog2() / 2)
        };
        let height = (bytes / u64::from(width)).max(1) as u32;
        ResourceDesc {
            bytes,
            alignment: if bytes > 256 << 10 { 64 << 10 } else { PAGE },
            class,
            width,
            height,
            depth: 1,
            mips: if class == Class::Texture {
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
                self.tape.event(500, Input::Covered { id: old, by: id });
            }
        }
        self.owners.insert(start, (end, id));
    }

    fn first_use(&mut self, id: ResourceId, class: Class) -> bool {
        let streamed = matches!(class, Class::Texture | Class::Buffer);
        if streamed && self.rng.percent(75) {
            self.tape
                .event(3_000, Input::WholeUpload { id, queue: COPY });
            self.to_view.push(id);
            return true;
        }
        if streamed && self.rng.percent(40) {
            self.tape
                .event(3_000, Input::WholeUpload { id, queue: DIRECT });
            return false;
        }
        let kind = match self.rng.below(10) {
            0..3 => UseKind::Barrier,
            3..6 => UseKind::Upload,
            _ => UseKind::View,
        };
        self.tape.event(
            500,
            Input::FirstUse {
                id,
                queue: DIRECT,
                kind,
            },
        );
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
            self.tape
                .event(3_000, Input::WholeUpload { id, queue: COPY });
            self.to_view.push(id);
            return true;
        }
        self.view(id);
        false
    }

    /// Sometimes pins one resource and unpins another.
    fn pins(&mut self) {
        if self.rng.percent(10)
            && let Some(id) = self.any_in_use()
            && let Some(r) = self.resources.get_mut(&id)
            && !r.pinned
        {
            r.pinned = true;
            self.tape.event(500, Input::Pinned { id });
        }
        if self.rng.percent(12) {
            let pinned = self.resources.iter().filter(|(_, r)| r.pinned);
            let pinned: Vec<ResourceId> = pinned.map(|(id, _)| *id).collect();
            if !pinned.is_empty() {
                let id = pinned[self.rng.below(pinned.len() as u64) as usize];
                self.unpin(id);
            }
        }
    }

    fn unpin(&mut self, id: ResourceId) {
        if let Some(r) = self.resources.get_mut(&id)
            && r.pinned
        {
            r.pinned = false;
            self.tape.event(500, Input::Unpinned { id });
        }
    }

    /// Releases the oldest resources until the application's limit is met.
    fn release_oldest(&mut self) {
        while self.live_bytes > self.settings.live_bytes {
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
        self.unpin(id);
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
/// direct queue that does not finish, while the copy queue goes on with a steady
/// trickle: every 10 ms, two resources are created and the previous two released.
///
/// Used to measure how the work of a maintenance step depends on the number of
/// waiting resources.
pub fn waiting_plateau(seed: u64, waiting: u64, steps: u64) -> InputTrace {
    const STEP: u64 = 10 * MS;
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
            class: Class::Texture,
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
        tape.event(100, Input::WholeUpload { id, queue: DIRECT });
    }
    // Long enough for everything below, whatever the seed.
    let plateau = waiting * 200 + steps * STEP + 20 * MS;
    tape.submit(DIRECT, plateau);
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
            tape.event(500, Input::WholeUpload { id, queue: COPY });
            previous.push(id);
        }
        tape.submit(COPY, MS);
    }
    for id in previous {
        tape.event(500, Input::Released { id });
    }
    tape.finish()
}
