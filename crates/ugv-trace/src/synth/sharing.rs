//! A workload in which queues share resources.

use super::{Layout, PAGE, Tape};
use crate::{
    Input, InputTrace, Kind, ListId, Memory, Offset, PoolId, QueueId, ResourceDesc, ResourceId,
    Rng, UseKind,
};

const MS: u64 = 1_000_000;
const FRAME: u64 = 16_666_667;

/// Settings of [`sharing`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sharing {
    /// The system. It needs at least two queues.
    pub layout: Layout,
    /// Selects the workload.
    pub seed: u64,
    /// Length in milliseconds.
    pub duration_ms: u64,
}

impl Sharing {
    /// The layouts for this workload: those of [`Layout::ALL`], but with at least
    /// two queues.
    pub const LAYOUTS: [Layout; 3] = [
        Layout::ALL[0],
        Layout::ALL[1],
        Layout {
            name: "2 MiB units, 3 queues, 2 pools",
            queues: 3,
            ..Layout::ALL[2]
        },
    ];

    /// Three seconds, for running many seeds. The seed also selects the layout.
    pub fn quick(seed: u64) -> Self {
        Self {
            layout: Self::LAYOUTS[(seed % 3) as usize],
            seed,
            duration_ms: 3_000,
        }
    }

    /// Half a minute in the second layout, which has three queues.
    pub fn full(seed: u64) -> Self {
        Self {
            layout: Self::LAYOUTS[1],
            seed,
            duration_ms: 30_000,
        }
    }
}

struct Shared {
    id: ResourceId,
    /// The frame in which the application lets go of it.
    until: u64,
}

struct World {
    rng: Rng,
    tape: Tape,
    layout: Layout,
    next_id: u64,
    /// In use by the application.
    live: Vec<Shared>,
    /// Covered by another one. Comes back in the given frame, or is released then.
    covered: Vec<(Shared, ResourceId, bool)>,
    /// Pinned until the given frame. Contains those with two pins twice.
    pinned: Vec<Shared>,
    /// Command lists that are submitted in the given frame.
    held: Vec<(u64, QueueId, ListId)>,
    /// The queue with the long job, and when that is done.
    busy: Option<(QueueId, u64)>,
}

/// Which queue overwrites a resource instead of reading it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    Nobody,
    First,
    Last,
}

/// Short-lived resources of which most are used on two or three queues at the same
/// time, while one of the queues is late. The late queue changes a few times a
/// second.
///
/// A resource often dies while the late queue still uses it and the others are done
/// with it. Half of the resources are read without being written first, on one queue
/// right after the other. Some come back shortly after they went away, and some are
/// pinned, once or twice, and stay so after the application has let go of them. Now
/// and then, a queue overwrites a resource while another one still reads it, or while
/// another one still writes it.
///
/// The work of a queue is sometimes split into two command lists. In some frames, all
/// queues record their work at the same time and submit it afterwards. Some lists are
/// submitted twice, where the second time can take longer, and some extra ones are thrown
/// away. A few stay open for some frames, while what they use is released.
///
/// Towards the end, one queue gets a job that takes several seconds, and no other
/// work until it is done. The resources of that job die at once. The other queues
/// go on without waiting for it.
pub fn sharing(settings: Sharing) -> InputTrace {
    let mut world = World {
        rng: Rng::new(settings.seed ^ 0x5ba2_ed00),
        tape: Tape::new(),
        layout: settings.layout,
        next_id: 1,
        live: Vec::new(),
        covered: Vec::new(),
        pinned: Vec::new(),
        held: Vec::new(),
        busy: None,
    };
    let queues = u64::from(settings.layout.queues.max(1));
    let mut late = 0;
    let frames = (settings.duration_ms * MS / FRAME).max(1);
    let long_job = frames * 3 / 4 + world.rng.below(frames / 8 + 1);
    for frame in 0..frames {
        world.tape.advance(frame * FRAME);
        if frame == long_job {
            world.long_job(frame);
        }
        if frame % 16 == 0 {
            late = world.rng.below(queues) as u32;
        }
        world.frame(frame, QueueId(late));
    }
    for (_, queue, list) in world.held {
        world.tape.discard(queue, list);
    }
    world.tape.finish(settings.layout)
}

impl World {
    fn frame(&mut self, frame: u64, late: QueueId) {
        let busy = self.busy.filter(|(_, until)| frame * FRAME < *until);
        let busy = busy.map(|(queue, _)| queue);
        let late = if busy == Some(late) {
            QueueId((late.0 + 1) % self.layout.queues)
        } else {
            late
        };
        // Mostly, a fast queue fills the memory, the late one uses it, and a fast one
        // is the last to use it but the first to be done. If the late queue comes
        // first, all others have to wait for it.
        let others = (0..self.layout.queues).map(QueueId);
        let others = others.filter(|q| *q != late && Some(*q) != busy);
        let others: Vec<QueueId> = others.collect();
        let count = others.len() as u64;
        let mut queues = vec![late];
        if count > 0 {
            let [first, last] = [(); 2].map(|()| others[self.rng.below(count) as usize]);
            queues.push(last);
            if self.rng.percent(80) {
                queues.insert(0, first);
            }
        }
        // What each queue uses in this frame.
        let mut uses: Vec<Vec<Input>> = vec![Vec::new(); queues.len()];

        self.tape.reset_finished();
        self.unpin(frame);
        self.let_go(frame);
        for id in self.come_back(frame) {
            self.share(id, &queues, &mut uses, Write::Nobody);
        }
        for _ in 0..self.rng.between(2, 6) {
            let id = self.create(frame);
            let write = if self.rng.percent(50) {
                Write::First
            } else {
                Write::Nobody
            };
            self.share(id, &queues, &mut uses, write);
        }
        for _ in 0..self.rng.below(3) {
            if !self.live.is_empty() {
                let at = self.rng.below(self.live.len() as u64) as usize;
                self.share(self.live[at].id, &queues, &mut uses, Write::Nobody);
            }
        }
        // Seldom, because the queue has to wait for the others then.
        if self.rng.percent(6) && !self.live.is_empty() {
            let at = self.rng.below(self.live.len() as u64) as usize;
            self.share(self.live[at].id, &queues, &mut uses, Write::Last);
        }
        if self.rng.percent(6) && !self.live.is_empty() && count > 0 {
            let at = self.rng.below(self.live.len() as u64) as usize;
            let other = others[self.rng.below(count) as usize];
            self.write_twice(self.live[at].id, late, other);
        }
        let held = std::mem::take(&mut self.held);
        for (due, queue, list) in held {
            // Nothing goes to a queue that has the long job.
            if due <= frame && Some(queue) != busy {
                // Only once, because what it uses may be gone.
                self.tape.submit(queue, &[list], 4 * MS);
            } else {
                self.held.push((due, queue, list));
            }
        }
        if self.rng.percent(10) {
            self.hold(frame, late);
        }
        let together = self.rng.percent(30);
        let mut recorded = Vec::new();
        for (at, uses) in uses.into_iter().enumerate() {
            let queue = queues[at];
            let lists = self.record(queue, uses);
            if together {
                recorded.push((queue, lists));
            } else {
                self.submit(queue, &lists, queue == late);
            }
        }
        for (queue, lists) in recorded {
            self.submit(queue, &lists, queue == late);
        }
    }

    /// The late queue fills a resource, and another one does the same right after that.
    /// Nothing else makes the second queue wait for the first.
    fn write_twice(&mut self, id: ResourceId, late: QueueId, other: QueueId) {
        for queue in [late, other] {
            let list = self.tape.open();
            let upload = Input::WholeUpload {
                id,
                queue,
                list: Some(list),
            };
            self.tape.event(500, upload);
            self.submit(queue, &[list], queue == late);
        }
    }

    /// Records a command list that is submitted a few frames later. Another one with the
    /// same uses is thrown away at once.
    fn hold(&mut self, frame: u64, queue: QueueId) {
        let [kept, extra] = [(); 2].map(|()| self.tape.open());
        for id in self.live.iter().rev().take(3).map(|r| r.id) {
            for list in [kept, extra] {
                let view = Input::FirstUse {
                    id,
                    queue,
                    kind: UseKind::View,
                    list: Some(list),
                };
                self.tape.event(500, view);
            }
        }
        self.tape.discard(queue, extra);
        let due = frame + self.rng.between(4, 20);
        self.held.push((due, queue, kept));
    }

    /// Writes down what a queue does in a frame. Returns the command lists.
    fn record(&mut self, queue: QueueId, uses: Vec<Input>) -> Vec<ListId> {
        let mut lists = vec![self.tape.open()];
        if self.rng.percent(20) {
            lists.push(self.tape.open());
        }
        let extra = self.rng.percent(10).then(|| self.tape.open());
        for mut input in uses {
            let at = self.rng.below(lists.len() as u64) as usize;
            if let Input::FirstUse { list, .. } | Input::WholeUpload { list, .. } = &mut input {
                *list = Some(lists[at]);
            }
            self.tape.event(500, input);
            if let (Input::FirstUse { list, .. }, Some(extra)) = (&mut input, extra) {
                *list = Some(extra);
                self.tape.event(500, input);
            }
        }
        if let Some(extra) = extra {
            self.tape.discard(queue, extra);
        }
        lists
    }

    fn submit(&mut self, queue: QueueId, lists: &[ListId], late: bool) {
        let delay = if late {
            self.rng.between(30 * MS, 90 * MS)
        } else {
            self.rng.between(MS, 6 * MS)
        };
        self.tape.submit(queue, lists, delay);
        if self.rng.percent(3) {
            let delay = delay + self.rng.below(60) * MS;
            self.tape.submit(queue, lists, delay);
        }
    }

    fn create(&mut self, frame: u64) -> ResourceId {
        let id = ResourceId(self.next_id);
        self.next_id += 1;
        let page = PAGE * self.layout.scale;
        let bytes = page << self.rng.below(5).min(self.rng.below(5));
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
            format: self.rng.between(1, 40) as u32,
        };
        self.tape.event(2_000, Input::ResourceCreated { id, desc });
        let start = Offset::new(id.0 % 4096 * (page << 4));
        self.tape
            .event(500, Input::RangeAssigned { id, start, bytes });
        let until = frame + self.rng.between(1, 6);
        self.live.push(Shared { id, until });
        if self.rng.percent(4) {
            // Long after the application has let go of it.
            let until = until + self.rng.between(60, 90);
            self.pinned.push(Shared { id, until });
            self.tape.event(500, Input::Pinned { id });
            if self.rng.percent(50) {
                // The second pin goes first, long before the other one.
                let until = until - self.rng.between(45, 55);
                self.pinned.push(Shared { id, until });
                self.tape.event(500, Input::Pinned { id });
            }
        }
        id
    }

    /// Uses a resource on most queues in this frame.
    fn share(&mut self, id: ResourceId, queues: &[QueueId], uses: &mut [Vec<Input>], write: Write) {
        let mut first = write == Write::First;
        // The command list is chosen when it is recorded.
        let list = None;
        for (at, &queue) in queues.iter().enumerate() {
            if write == Write::Last && at + 1 == queues.len() {
                uses[at].push(if self.rng.percent(50) {
                    Input::WholeUpload { id, queue, list }
                } else {
                    let kind = UseKind::Upload;
                    Input::FirstUse {
                        id,
                        queue,
                        kind,
                        list,
                    }
                });
                continue;
            }
            if !self.rng.percent(if at < 2 { 90 } else { 70 }) {
                continue;
            }
            uses[at].push(if std::mem::take(&mut first) {
                Input::WholeUpload { id, queue, list }
            } else {
                let kind = UseKind::View;
                Input::FirstUse {
                    id,
                    queue,
                    kind,
                    list,
                }
            });
        }
    }

    /// Gives one queue work for several seconds, with a few resources that the
    /// application releases right after that.
    fn long_job(&mut self, frame: u64) {
        let queue = QueueId(self.rng.below(u64::from(self.layout.queues)) as u32);
        let delay = self.rng.between(4_500, 6_000) * MS;
        let count = self.live.len().min(3);
        let used: Vec<Shared> = self.live.drain(..count).collect();
        let list = self.tape.open();
        for r in &used {
            let used = Input::FirstUse {
                id: r.id,
                queue,
                kind: UseKind::View,
                list: Some(list),
            };
            self.tape.event(500, used);
        }
        self.tape.submit(queue, &[list], delay);
        for r in used {
            self.tape.event(500, Input::Released { id: r.id });
        }
        self.busy = Some((queue, frame * FRAME + delay));
    }

    /// Releases or covers what the application has no use for any more.
    fn let_go(&mut self, frame: u64) {
        let live = std::mem::take(&mut self.live);
        let (old, live): (Vec<_>, Vec<_>) = live.into_iter().partition(|r| r.until <= frame);
        self.live = live;
        for mut r in old {
            let by = self.live.last().map(|by| by.id);
            if let Some(by) = by.filter(|_| self.rng.percent(50)) {
                self.tape.event(500, Input::Covered { id: r.id, by });
                let returns = self.rng.percent(70);
                r.until = frame + self.rng.between(1, if returns { 8 } else { 20 });
                self.covered.push((r, by, returns));
            } else {
                self.tape.event(500, Input::Released { id: r.id });
            }
        }
    }

    fn come_back(&mut self, frame: u64) -> Vec<ResourceId> {
        let covered = std::mem::take(&mut self.covered);
        let (due, covered): (Vec<_>, Vec<_>) =
            covered.into_iter().partition(|(r, ..)| r.until <= frame);
        self.covered = covered;
        let mut back = Vec::new();
        for (mut r, by, returns) in due {
            let id = r.id;
            if returns {
                self.tape.event(500, Input::Uncovered { id, by });
                r.until = frame + self.rng.between(1, 6);
                self.live.push(r);
                back.push(id);
            } else {
                self.tape.event(500, Input::Released { id });
            }
        }
        back
    }

    fn unpin(&mut self, frame: u64) {
        let pinned = std::mem::take(&mut self.pinned);
        let (due, pinned): (Vec<_>, Vec<_>) = pinned.into_iter().partition(|r| r.until <= frame);
        self.pinned = pinned;
        for r in due {
            self.tape.event(500, Input::Unpinned { id: r.id });
        }
    }
}
