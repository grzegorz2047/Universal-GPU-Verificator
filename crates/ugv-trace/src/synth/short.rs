//! Very short workloads, for trying many orders of the threads.

use super::{Layout, MAIN, MS, Scenario, Tape};
use crate::{
    Input, InputTrace, Kind, ListId, Memory, PoolId, QueueId, ResourceDesc, ResourceId, Rng,
    Settings, UseKind,
};

const FRAME: u64 = 16_666_667;
const FRAMES: u64 = 8;

/// A resource and the frame until which it stays as it is.
type Until = (ResourceId, u64);

struct World {
    rng: Rng,
    tape: Tape,
    scenario: Scenario,
    layout: Layout,
    next_id: u64,
    /// In use by the application, oldest first.
    live: Vec<ResourceId>,
    /// Covered by the second one.
    covered: Vec<(ResourceId, ResourceId)>,
    pinned: Vec<Until>,
    /// Submitted in the frame before, with what it uses.
    before: Option<(QueueId, ListId, Vec<ResourceId>)>,
}

/// A command list that is being recorded.
struct Open {
    queue: QueueId,
    list: ListId,
    uses: Vec<ResourceId>,
}

/// Eight frames of about ten inputs, with one maintenance step at the end of each. The seed also
/// selects the layout.
///
/// Three or four resources are in use at a time, all of one or two units, and one heap has room
/// for all of them. So a slot that is freed is soon given to the next resource. In almost every
/// frame, one resource goes away and a new one comes. Half of those that go are only covered,
/// and most of them come back one or two frames later, when their memory is just about to be
/// freed. Two or three command lists are open at the same time, some of them for the same
/// queue. Some work takes less than a frame and some up to three.
///
/// Like the longer ones, `Streaming` uploads on the copy queue and draws on the main one, and
/// in `Sharing`, all queues use the same resources, one right after the other, and one is slow.
pub(super) fn short(scenario: Scenario, seed: u64) -> InputTrace {
    let layout = scenario.layouts()[(seed % 3) as usize];
    let mut world = World {
        rng: Rng::new(seed ^ 0x0500_7000 ^ scenario as u64),
        tape: Tape::new(),
        scenario,
        layout,
        next_id: 1,
        live: Vec::new(),
        covered: Vec::new(),
        pinned: Vec::new(),
        before: None,
    };
    for frame in 0..FRAMES {
        world.tape.advance(frame * FRAME);
        world.frame(frame);
        world.tape.advance((frame + 1) * FRAME - 1);
        world.tape.put((frame + 1) * FRAME - 1, Input::Maintenance);
    }
    // The time after the last frame is for those that are still waiting.
    world.tape.advance(u64::MAX);
    let settings = Settings {
        heap_bytes: 32 * layout.unit_bytes,
        ..layout.settings()
    };
    InputTrace::new(settings, world.tape.records, 0)
}

impl World {
    fn frame(&mut self, frame: u64) {
        let queues = self.layout.queues;
        let slow = QueueId((frame / 3) as u32 % queues);
        let mut lists = self.open_lists();

        if let Some(at) = self.pinned.iter().position(|(_, until)| *until <= frame) {
            let (id, _) = self.pinned.remove(at);
            self.tape.event(500, Input::Unpinned { id });
        }
        // Those that come back are used at once, or their memory would not matter.
        if !self.covered.is_empty() && self.rng.percent(70) {
            let (id, by) = self.covered.remove(0);
            self.tape.event(500, Input::Uncovered { id, by });
            self.live.push(id);
            let last = lists.len() - 1;
            self.view(&mut lists[last], id);
        }
        let new = if frame < 2 { 2 } else { 1 };
        for _ in 0..new {
            let id = self.create();
            if self.rng.percent(10) {
                self.tape.event(500, Input::Pinned { id });
                self.pinned.push((id, frame + self.rng.between(2, 4)));
            }
            self.fill(&mut lists, id);
        }
        // One that is not new.
        if self.live.len() > 2 {
            let at = self.rng.below(self.live.len() as u64 - 1) as usize;
            let list = self.rng.below(lists.len() as u64) as usize;
            self.view(&mut lists[list], self.live[at]);
        }
        let gone = (self.live.len() > 3).then(|| self.live.remove(0));
        if let Some(id) = gone {
            // It can go before the lists that use it are submitted.
            self.let_go(id);
        }
        self.end(lists, slow);
    }

    /// Two or three lists. The first one is where new resources are filled.
    fn open_lists(&mut self) -> Vec<Open> {
        let queues = self.layout.queues;
        let filling = match self.scenario {
            Scenario::Streaming => QueueId(1 % queues),
            Scenario::Sharing => QueueId(self.rng.below(u64::from(queues)) as u32),
        };
        let next = match self.scenario {
            Scenario::Streaming => MAIN,
            Scenario::Sharing => QueueId((filling.0 + 1) % queues),
        };
        let mut on = vec![filling, next];
        if self.rng.percent(50) {
            on.push(next);
        }
        let open = |queue| Open {
            queue,
            list: self.tape.open(),
            uses: Vec::new(),
        };
        on.into_iter().map(open).collect()
    }

    fn create(&mut self) -> ResourceId {
        let id = ResourceId(self.next_id);
        self.next_id += 1;
        let units = if self.rng.percent(25) { 2 } else { 1 };
        let bytes = units * self.layout.unit_bytes;
        let width = 1 << (bytes.ilog2() / 2);
        let desc = ResourceDesc {
            bytes,
            alignment: self.layout.unit_bytes,
            kind: Kind::Texture,
            memory: Memory::Placed,
            pool: PoolId(0),
            width,
            height: (bytes / u64::from(width)) as u32,
            depth: 1,
            mips: 1,
            format: 1,
        };
        self.tape.event(500, Input::ResourceCreated { id, desc });
        self.live.push(id);
        id
    }

    /// The first use of a new resource: mostly written as a whole on one queue and read on
    /// another one. The rest is only read, so that it needs clean memory.
    fn fill(&mut self, lists: &mut [Open], id: ResourceId) {
        let to = 1 + self.rng.below(lists.len() as u64 - 1) as usize;
        if self.rng.percent(60) {
            let Open { queue, list, uses } = &mut lists[0];
            uses.push(id);
            let (queue, list) = (*queue, Some(*list));
            self.tape.event(500, Input::WholeUpload { id, queue, list });
        }
        self.view(&mut lists[to], id);
    }

    fn view(&mut self, open: &mut Open, id: ResourceId) {
        if open.uses.contains(&id) {
            return;
        }
        open.uses.push(id);
        let view = Input::FirstUse {
            id,
            queue: open.queue,
            kind: UseKind::View,
            list: Some(open.list),
        };
        self.tape.event(500, view);
    }

    fn let_go(&mut self, id: ResourceId) {
        let by = self.live.last().copied();
        match by.filter(|_| self.rng.percent(60)) {
            Some(by) => {
                self.tape.event(500, Input::Covered { id, by });
                self.covered.push((id, by));
            }
            None => self.tape.event(500, Input::Released { id }),
        }
    }

    /// Submits the lists, throws a few away, and submits a few once more.
    fn end(&mut self, lists: Vec<Open>, slow: QueueId) {
        if let Some((queue, list, uses)) = self.before.take()
            && uses.iter().all(|id| self.live.contains(id))
            && self.rng.percent(20)
        {
            self.tape.submit(queue, &[list], 2 * MS);
        }
        for (at, Open { queue, list, uses }) in lists.into_iter().enumerate() {
            if uses.is_empty() {
                continue;
            }
            // Not the one that fills, or others would read what nobody wrote.
            if at > 0 && self.rng.percent(6) {
                self.tape.discard(queue, list);
                continue;
            }
            let delay = if queue == slow {
                self.rng.between(20 * MS, 45 * MS)
            } else {
                self.rng.between(MS, 14 * MS)
            };
            self.tape.submit(queue, &[list], delay);
            self.before = Some((queue, list, uses));
        }
    }
}
