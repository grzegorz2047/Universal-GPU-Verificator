//! Event streams written by hand, for one rule after the other.

use std::cell::Cell;
use std::sync::Arc;
use ugv_core::{
    Access, AccessKind, Backend, BackendError, BackendOp, Call, Earlier, Event, FakeBackend,
    FaultPlan, Journal, Observed, Observer, Placement, PlacementId, QueuePoints, Stage, StaleCause,
    VirtualClock, Work,
};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::{
    Content, HeapId, Input, Kind, ListId, Memory, Offset, Outcome, PoolId, QueueId, ResourceDesc,
    ResourceId, Settings, Snapshot, SubmissionId, UseKind,
};

const MS: u64 = 1_000_000;
const HEAP: HeapId = HeapId(1);
const Q0: QueueId = QueueId(0);
const Q1: QueueId = QueueId(1);

fn points(values: [u64; 2]) -> QueuePoints {
    values.to_vec()
}

struct Script {
    judge: Judge,
    index: Cell<u64>,
    at: Cell<u64>,
}

impl Script {
    fn with(config: JudgeConfig) -> Self {
        Self {
            judge: Judge::new(config),
            index: Cell::new(0),
            at: Cell::new(0),
        }
    }

    /// Every resource must be reclaimed within 100 ms. Heap 1 of 1 MiB exists.
    fn new() -> Self {
        let script = Self::with(JudgeConfig {
            reclaim_within_ns: 100 * MS,
            ..JudgeConfig::default()
        });
        script.call(|s| {
            s.op(BackendOp::HeapCreated {
                pool: PoolId(0),
                heap: HEAP,
                bytes: 1 << 20,
            });
            s.report(Outcome::HeapCreated {
                pool: PoolId(0),
                heap: HEAP,
                bytes: 1 << 20,
            });
        });
        script
    }

    fn add(&self, what: Observed) {
        let index = self.index.replace(self.index.get() + 1);
        self.judge.observe(&Event {
            index,
            at_ns: self.at.get(),
            seq: index,
            what,
        });
    }

    fn op(&self, op: BackendOp) {
        self.add(Observed::Op(op));
    }

    fn report(&self, outcome: Outcome) {
        self.add(Observed::Outcome(outcome));
    }

    fn call(&self, run: impl FnOnce(&Self)) {
        self.stage(Stage::Input, run);
    }

    /// The application does something, and the code does `run` about it.
    fn told(&self, input: Input, run: impl FnOnce(&Self)) {
        self.stage(Stage::Input, |s| {
            s.add(Observed::Input(input));
            run(s);
        });
    }

    fn pin(&self, id: u64) {
        self.told(pinned(id), |_| {});
    }

    fn unpin(&self, id: u64) {
        let id = ResourceId(id);
        self.told(Input::Unpinned { id }, |_| {});
    }

    fn stage(&self, stage: Stage, run: impl FnOnce(&Self)) {
        self.add(Observed::Begin(stage));
        run(self);
        self.add(Observed::End(stage));
    }

    fn wait(&self, ms: u64) {
        self.at.set(self.at.get() + ms * MS);
    }

    /// Idles with maintenance steps.
    fn idle(&self, ms: u64) {
        for _ in 0..ms / 10 {
            self.wait(10);
            self.stage(Stage::Maintain, |_| {});
        }
    }

    fn place(&self, id: u64, offset: u64, bytes: u64) {
        self.op(BackendOp::Placed {
            placement: PlacementId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    fn unplace(&self, id: u64) {
        let placement = PlacementId(id);
        self.op(BackendOp::Unplaced { placement });
    }

    fn submit(&self, queue: QueueId, point: u64, id: u64, kind: AccessKind, after: [u64; 2]) {
        let placement = PlacementId(id);
        self.op(BackendOp::Submitted {
            queue,
            point,
            accesses: vec![Access { placement, kind }],
            after: points(after),
        });
    }

    fn zero(&self, queue: QueueId, point: u64, offset: u64, bytes: u64, after: [u64; 2]) {
        self.op(BackendOp::ZerosCopied {
            queue,
            point,
            heap: HEAP,
            offset,
            bytes,
            after: points(after),
        });
    }

    fn reached(&self, queue: QueueId, point: u64) {
        let value = point;
        self.op(BackendOp::FenceReached {
            queue,
            value,
            point,
            at_ns: self.at.get(),
        });
    }

    fn known(&self, queue: QueueId, finished: [u64; 2]) {
        self.op(BackendOp::FenceObserved {
            queue,
            value: 1,
            finished: points(finished),
        });
    }

    fn slot(&self, id: u64, offset: u64, bytes: u64) {
        self.report(Outcome::SlotAllocated {
            resource: ResourceId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    fn free(&self, id: u64, offset: u64, bytes: u64) {
        self.report(Outcome::SlotFreed {
            resource: ResourceId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    fn ended(&self, id: u64) {
        let resource = ResourceId(id);
        self.report(Outcome::ResourceEnded { resource });
    }

    fn revived(&self, id: u64) {
        let resource = ResourceId(id);
        self.report(Outcome::ResourceRevived { resource });
    }

    fn figures(&self, heap_bytes: u64, dead_bytes: u64, free_bytes: u64) {
        self.report(Outcome::Snapshot(Snapshot {
            streamed_bytes: 0,
            heap_bytes,
            dead_bytes,
            free_bytes,
        }));
    }

    fn verdict(&self) -> Verdict {
        self.judge.verdict()
    }

    fn times(&self, rule: Rule) -> u64 {
        match self.verdict().status(rule) {
            Some(Status::Broken { times }) => *times,
            _ => 0,
        }
    }

    #[track_caller]
    fn passed(&self, rule: Rule) {
        let verdict = self.verdict();
        let status = verdict.status(rule);
        assert!(
            matches!(status, Some(Status::Passed { .. })),
            "{status:?} {:#?}",
            verdict.violations
        );
    }

    #[track_caller]
    fn clean(&self) {
        assert_eq!(self.verdict().violations, []);
    }

    #[track_caller]
    fn skipped(&self, rule: Rule) -> &'static str {
        match self.verdict().status(rule) {
            Some(Status::Skipped { why }) => why,
            other => panic!("{other:?}"),
        }
    }
}

// Rule 1

/// One resource is used on queue 0 and destroyed, and another takes its place.
fn reuse(known_first: bool) -> Script {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
    });
    s.wait(5);
    s.reached(Q0, 1);
    s.call(|s| {
        if known_first {
            s.known(Q0, [1, 0]);
        }
        s.free(1, 0, 4096);
        s.unplace(1);
        s.slot(2, 0, 4096);
        s.place(2, 0, 4096);
    });
    s
}

#[test]
fn reuse_after_the_code_saw_the_fence_is_fine() {
    let s = reuse(true);
    s.clean();
    s.passed(Rule::ReuseAfterFence);
}

#[test]
fn reuse_that_was_only_lucky_is_reported_once() {
    let s = reuse(false);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    let violation = &s.verdict().violations[0];
    assert_eq!(violation.resource, Some(ResourceId(1)));
    assert!(violation.message.contains("q0 #1"), "{}", violation.message);
    let recent = &violation.recent;
    assert!(recent.len() >= 4 && recent.len() <= 8, "{recent:#?}");
    assert!(recent.is_sorted_by_key(|e| e.index));
}

#[test]
fn every_queue_that_used_the_slot_counts() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.submit(Q1, 1, 1, AccessKind::Read, [1, 0]);
        s.known(Q0, [1, 0]);
        s.unplace(1);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn placing_over_a_resource_in_use_breaks_rules_1_and_4() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 8192);
        s.submit(Q0, 1, 1, AccessKind::Touch, [0, 0]);
        s.place(2, 4096, 4096);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

#[test]
fn without_reuse_rules_1_and_2_are_skipped() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::Read, [0, 0]);
        s.known(Q0, [1, 0]);
        s.unplace(1);
        s.place(2, 8192, 4096);
    });
    s.clean();
    s.skipped(Rule::ReuseAfterFence);
    s.skipped(Rule::CleanBeforeRead);
}

#[test]
fn zeroing_has_to_wait_for_other_queues_but_not_for_its_own() {
    for (queue, after, times) in [(Q0, [1, 0], 0), (Q1, [1, 0], 0), (Q1, [0, 0], 1)] {
        let s = Script::new();
        s.call(|s| {
            s.place(1, 0, 4096);
            s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
            s.zero(queue, 2, 0, 4096, after);
        });
        assert_eq!(s.times(Rule::ReuseAfterFence), times, "{queue} {after:?}");
    }
}

#[test]
fn a_state_change_before_the_zeroing_is_fine() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::Touch, [0, 0]);
        s.zero(Q1, 1, 0, 4096, [0, 0]);
    });
    s.clean();
}

/// The judge watches what the real fake GPU emits. There are three queues.
struct OnTheGpu {
    judge: Arc<Judge>,
    gpu: FakeBackend,
    heap: HeapId,
}

impl OnTheGpu {
    fn new() -> Self {
        let judge = Arc::new(Judge::new(JudgeConfig::default()));
        let clock = Arc::new(VirtualClock::new());
        let journal = Arc::new(Journal::new(clock.clone(), vec![judge.clone()]));
        let settings = Arc::new(Settings::default());
        let gpu = FakeBackend::new(clock, journal, settings, 3, MS, FaultPlan::default());
        let heap = gpu.create_heap(PoolId(0), 1 << 20).unwrap();
        Self { judge, gpu, heap }
    }

    fn place(&self, offset: u64, bytes: u64) -> PlacementId {
        let placement = Placement {
            heap: self.heap,
            offset,
            bytes,
            token: 0,
        };
        self.gpu.place(&placement).unwrap()
    }

    fn zero(&self, queue: QueueId, offset: u64, bytes: u64) {
        self.gpu
            .copy_zeros(queue, self.heap, offset, bytes)
            .unwrap();
    }

    fn submit(&self, queue: QueueId, placement: PlacementId, kind: AccessKind) {
        let accesses = &[Access { placement, kind }];
        let work = Work { accesses, token: 0 };
        self.gpu.submit(queue, &work).unwrap();
    }

    /// `queue` waits for everything on `other`.
    fn wait_for(&self, queue: QueueId, other: QueueId) {
        self.gpu.signal(other, 1).unwrap();
        self.gpu.queue_wait(queue, other, 1).unwrap();
    }

    fn found(&self) -> Vec<String> {
        let violations = self.judge.verdict().violations;
        violations.into_iter().map(|v| v.message).collect()
    }

    fn checks(&self) -> u64 {
        match self.judge.verdict().status(Rule::ReuseAfterFence) {
            Some(Status::Passed { checks }) => *checks,
            _ => 0,
        }
    }
}

#[test]
fn writing_while_the_memory_is_still_being_zeroed_is_reported_once() {
    for waits in [true, false] {
        let g = OnTheGpu::new();
        let p = g.place(0, 1 << 17);
        // In two parts.
        g.zero(Q1, 0, 1 << 16);
        g.zero(Q1, 1 << 16, 1 << 16);
        if waits {
            g.wait_for(Q0, Q1);
        }
        g.submit(Q0, p, AccessKind::WriteAll);
        g.submit(Q0, p, AccessKind::WritePart);
        let found = g.found();
        assert_eq!(found.len(), usize::from(!waits), "{found:#?}");
        assert!(found.iter().all(|m| m.contains("zeroing")), "{found:#?}");
    }
}

#[test]
fn a_write_that_waits_for_neither_the_zeroing_nor_the_first_write_is_reported_once() {
    let g = OnTheGpu::new();
    let p = g.place(0, 1 << 16);
    g.zero(Q1, 0, 1 << 16);
    g.submit(Q1, p, AccessKind::WriteAll);
    g.submit(Q0, p, AccessKind::WriteAll);
    let found = g.found();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("q1 #2 may still write"), "{found:#?}");
}

#[test]
fn a_second_zeroing_does_not_hide_the_first_one() {
    for (waits, waits_later) in [(false, false), (true, false), (false, true)] {
        let g = OnTheGpu::new();
        let other = g.place(1 << 17, 1 << 16);
        g.zero(Q1, 0, 1 << 16);
        if waits {
            g.wait_for(Q0, Q1);
        }
        g.zero(Q0, 0, 1 << 16);
        // Nothing to do with it, and still running when the memory is given out.
        g.submit(Q1, other, AccessKind::WriteAll);
        let p = g.place(0, 1 << 16);
        if waits_later {
            g.wait_for(Q0, Q1);
        }
        g.submit(Q0, p, AccessKind::WriteAll);
        let found = g.found();
        let races = usize::from(!waits && !waits_later);
        assert_eq!(found.len(), races, "{found:#?}");
    }
}

#[test]
fn memory_that_is_taken_too_early_is_reported_once() {
    let g = OnTheGpu::new();
    let old = g.place(0, 1 << 16);
    g.submit(Q1, old, AccessKind::WriteAll);
    g.gpu.unplace(old).unwrap();
    let new = g.place(0, 1 << 16);
    g.submit(Q0, new, AccessKind::WriteAll);
    let found = g.found();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("was destroyed"), "{found:#?}");
    // The new resource has a mistake of its own.
    g.submit(Q1, new, AccessKind::WriteAll);
    g.submit(Q0, new, AccessKind::WriteAll);
    let found = g.found();
    assert_eq!(found.len(), 3, "{found:#?}");
    assert!(found[1].contains("q1 #2 writes"), "{found:#?}");
    assert!(found[2].contains("q0 #2 writes"), "{found:#?}");
}

#[test]
fn a_write_after_a_write_on_another_queue_is_a_check() {
    let other = QueueId(2);
    for kind in [AccessKind::WriteAll, AccessKind::WritePart] {
        let g = OnTheGpu::new();
        let p = g.place(0, 1 << 16);
        g.submit(Q1, p, AccessKind::WriteAll);
        // On the same queue there is nothing to wait for.
        g.submit(Q1, p, kind);
        assert_eq!(g.checks(), 0);
        g.wait_for(Q0, Q1);
        g.submit(Q0, p, kind);
        assert_eq!(g.checks(), 1);
        g.submit(Q0, p, kind);
        assert_eq!(g.checks(), 1);
        // After a read and a write it is one check.
        g.wait_for(other, Q0);
        g.submit(other, p, AccessKind::Read);
        g.wait_for(Q1, other);
        g.submit(Q1, p, kind);
        assert_eq!(g.checks(), 2);
        assert_eq!(g.found(), [""; 0]);
    }
}

#[test]
fn a_heap_must_not_go_while_it_is_being_zeroed() {
    for known in [true, false] {
        let s = Script::new();
        s.call(|s| s.zero(Q1, 1, 0, 4096, [0, 0]));
        s.call(|s| {
            if known {
                s.known(Q1, [0, 1]);
            }
            let (heap, bytes) = (HEAP, 1 << 20);
            s.op(BackendOp::HeapDestroyed { heap, bytes });
            s.report(Outcome::HeapDestroyed { heap, bytes });
        });
        assert_eq!(s.times(Rule::ReuseAfterFence), u64::from(!known));
    }
}

#[test]
fn the_resource_is_named_even_if_its_slot_is_reported_last() {
    let s = in_use();
    s.call(|s| s.unplace(1));
    s.call(|s| {
        s.free(1, 0, 4096);
        s.place(2, 0, 8192);
        s.submit(Q0, 2, 2, AccessKind::Read, [1, 0]);
        let written_by = PlacementId(1);
        stale(s, 2, StaleCause::OldContents { written_by });
        s.slot(2, 0, 8192);
    });
    let violations = s.verdict().violations;
    let resources: Vec<_> = violations.iter().map(|v| v.resource.map(|r| r.0)).collect();
    assert_eq!(resources, [Some(1), Some(2)]);
}

// Rule 2

fn stale(s: &Script, point: u64, cause: StaleCause) {
    s.op(BackendOp::StaleRead {
        queue: Q0,
        point,
        placement: PlacementId(2),
        heap: HEAP,
        offset: 0,
        cause,
    });
}

#[test]
fn a_wrong_read_is_reported_once_for_each_cause() {
    let s = reuse(true);
    let written_by = PlacementId(1);
    s.call(|s| {
        for point in 2..5 {
            s.submit(Q0, point, 2, AccessKind::Read, [1, 0]);
            stale(s, point, StaleCause::OldContents { written_by });
        }
        s.submit(Q0, 5, 2, AccessKind::Read, [1, 0]);
        stale(
            s,
            5,
            StaleCause::NotVisible {
                queue: Q1,
                point: 1,
            },
        );
    });
    assert_eq!(s.times(Rule::CleanBeforeRead), 2);
    assert_eq!(s.verdict().violations[0].resource, Some(ResourceId(2)));
}

#[test]
fn a_right_read_of_reused_memory_is_a_check() {
    let s = reuse(true);
    s.call(|s| s.submit(Q0, 2, 2, AccessKind::Read, [1, 0]));
    s.clean();
    s.passed(Rule::CleanBeforeRead);
}

// Rule 3

/// A resource with a slot, used by work that is not finished.
fn in_use() -> Script {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::Read, [0, 0]);
        s.slot(1, 0, 4096);
    });
    s
}

fn give_back(s: &Script) {
    s.stage(Stage::Maintain, |s| {
        s.known(Q0, [1, 0]);
        s.unplace(1);
        s.free(1, 0, 4096);
    });
}

#[test]
fn a_dead_resource_has_to_be_reclaimed_in_time() {
    for (ms, times) in [(100, 0), (110, 1), (900, 1)] {
        let s = in_use();
        s.reached(Q0, 1);
        s.call(|s| s.ended(1));
        s.idle(ms);
        give_back(&s);
        assert_eq!(s.times(Rule::ReclaimInTime), times, "{ms}");
        if times == 0 {
            s.clean();
            s.passed(Rule::ReclaimInTime);
        }
    }
}

#[test]
fn the_time_starts_when_the_gpu_is_done() {
    let s = in_use();
    s.call(|s| s.ended(1));
    s.idle(500);
    s.reached(Q0, 1);
    s.idle(100);
    s.clean();
    s.idle(10);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn work_after_the_death_counts_too() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| s.ended(1));
    s.idle(50);
    s.call(|s| s.submit(Q0, 2, 1, AccessKind::Read, [1, 0]));
    s.idle(30);
    s.reached(Q0, 2);
    s.idle(100);
    s.clean();
    s.idle(10);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn nobody_is_blamed_while_no_fence_covers_the_work() {
    let s = in_use();
    s.call(|s| s.ended(1));
    s.reached(Q0, 0);
    s.idle(5_000);
    s.clean();
    s.skipped(Rule::ReclaimInTime);
}

#[test]
fn a_revived_resource_may_keep_its_slot() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| s.ended(1));
    s.idle(50);
    s.call(|s| s.revived(1));
    s.idle(500);
    s.clean();
}

#[test]
fn dying_again_starts_a_new_period_and_is_not_forgotten() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| s.ended(1));
    s.idle(50);
    s.call(|s| {
        s.revived(1);
        s.ended(1);
    });
    s.idle(100);
    s.clean();
    s.idle(500);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn a_dead_resource_without_a_slot_needs_nothing() {
    let s = Script::new();
    s.call(|s| {
        s.ended(5);
        s.revived(5);
        s.ended(5);
    });
    s.idle(500);
    s.clean();
}

#[test]
fn a_resource_created_again_under_its_old_id_is_alive() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| s.ended(1));
    give_back(&s);
    s.call(|s| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
    });
    s.idle(500);
    s.clean();
}

#[test]
fn time_inside_a_call_does_not_count() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| s.ended(1));
    s.stage(Stage::Finish, |s| {
        s.wait(5_000);
        s.known(Q0, [1, 0]);
        s.unplace(1);
        s.free(1, 0, 4096);
        let (heap, bytes) = (HEAP, 1 << 20);
        s.op(BackendOp::HeapDestroyed { heap, bytes });
        s.report(Outcome::HeapDestroyed { heap, bytes });
    });
    s.clean();
}

// Rule 4

#[test]
fn a_slot_may_be_larger_than_the_resource_and_never_used() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 5000);
        s.slot(1, 0, 8192);
        s.slot(2, 8192, 65536);
    });
    s.call(|s| s.free(2, 8192, 65536));
    s.clean();
    s.passed(Rule::BooksBalance);
}

#[test]
fn a_slot_has_to_lie_inside_an_existing_heap() {
    let s = Script::new();
    s.call(|s| s.slot(1, (1 << 20) - 4096, 8192));
    assert_eq!(s.times(Rule::BooksBalance), 1);
    s.call(|s| {
        s.report(Outcome::SlotAllocated {
            resource: ResourceId(2),
            heap: HeapId(77),
            offset: 0,
            bytes: 4096,
        });
    });
    assert_eq!(s.times(Rule::BooksBalance), 2);
}

#[test]
fn giving_memory_out_twice_is_one_mistake() {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 8192);
        s.place(1, 0, 8192);
    });
    s.call(|s| {
        s.slot(2, 4096, 4096);
        s.place(2, 4096, 4096);
    });
    s.call(|s| {
        s.unplace(1);
        s.free(1, 0, 8192);
        s.unplace(2);
        s.free(2, 4096, 4096);
    });
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

#[test]
fn a_slot_is_freed_once_and_as_it_was_allocated() {
    for (id, offset, bytes) in [(1, 0, 4096), (2, 0, 8192), (1, 4096, 8192)] {
        let s = Script::new();
        s.call(|s| s.slot(1, 0, 8192));
        s.call(|s| s.free(id, offset, bytes));
        assert_eq!(s.times(Rule::BooksBalance), 1, "{id} {offset} {bytes}");
    }
    let s = Script::new();
    s.call(|s| s.slot(1, 0, 8192));
    s.call(|s| s.free(1, 0, 8192));
    s.clean();
    s.call(|s| s.free(1, 0, 8192));
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

#[test]
fn nothing_may_stay_in_a_freed_slot() {
    let s = in_use();
    s.call(|s| s.free(1, 0, 4096));
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

#[test]
fn a_resource_has_to_fit_into_its_slot() {
    for (offset, bytes) in [(4096, 8192), (4096, 12288), (0, 8192)] {
        let s = Script::new();
        s.call(|s| {
            s.slot(1, 4096, 4096);
            s.place(1, offset, bytes);
        });
        assert_eq!(s.times(Rule::BooksBalance), 1, "{offset} {bytes}");
    }
}

#[test]
fn a_buffer_over_a_whole_heap_may_hold_many_slots() {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 1 << 20);
        s.slot(1, 0, 4096);
    });
    s.call(|s| s.slot(2, 4096, 4096));
    s.call(|s| s.free(1, 0, 4096));
    s.clean();
}

#[test]
fn heaps_have_to_be_reported_as_they_are() {
    let created = |heap, bytes| BackendOp::HeapCreated {
        pool: PoolId(0),
        heap,
        bytes,
    };
    let s = Script::new();
    s.call(|s| s.op(created(HeapId(2), 4096)));
    assert_eq!(s.times(Rule::BooksBalance), 1);
    s.call(|s| {
        let (heap, bytes) = (HeapId(3), 4096);
        s.report(Outcome::HeapCreated {
            pool: PoolId(0),
            heap,
            bytes,
        });
        s.op(created(heap, 8192));
    });
    assert_eq!(s.times(Rule::BooksBalance), 2);
    s.call(|s| {
        let (heap, bytes) = (HEAP, 1 << 20);
        s.report(Outcome::HeapDestroyed { heap, bytes });
    });
    assert_eq!(s.times(Rule::BooksBalance), 3);
}

#[test]
fn a_step_inside_another_call_does_not_disturb_the_books() {
    let s = in_use();
    s.reached(Q0, 1);
    s.call(|s| {
        s.known(Q0, [1, 0]);
        s.unplace(1);
        s.stage(Stage::Maintain, |s| {
            let (heap, bytes) = (HeapId(2), 4096);
            s.op(BackendOp::HeapCreated {
                pool: PoolId(0),
                heap,
                bytes,
            });
            s.report(Outcome::HeapCreated {
                pool: PoolId(0),
                heap,
                bytes,
            });
        });
        s.free(1, 0, 4096);
    });
    s.clean();
}

#[test]
fn memory_figures_have_to_match_and_a_lasting_difference_counts_once() {
    let s = in_use();
    s.call(|s| s.ended(1));
    s.figures(1 << 20, 4096, (1 << 20) - 4096);
    s.clean();
    s.figures(1 << 20, 0, (1 << 20) - 4096);
    s.figures(1 << 20, 0, (1 << 20) - 4096);
    assert_eq!(s.times(Rule::BooksBalance), 1);
    s.figures(1 << 20, 4096, 0);
    assert_eq!(s.times(Rule::BooksBalance), 2);
}

#[test]
fn breaking_the_contract_is_reported_but_bad_luck_is_not() {
    let s = Script::new();
    let failed = |error| BackendOp::Failed {
        call: Call::Place,
        error,
        why: "",
        pool: None,
        bytes: 0,
    };
    s.call(|s| {
        s.op(failed(BackendError::OutOfMemory));
        s.op(failed(BackendError::Failed));
    });
    s.clean();
    s.call(|s| {
        s.op(failed(BackendError::Invalid));
        s.op(failed(BackendError::NotSignaled));
    });
    assert_eq!(s.times(Rule::BooksBalance), 2);
}

#[test]
fn what_is_left_after_shutdown_is_one_violation() {
    let s = in_use();
    s.stage(Stage::Finish, |_| {});
    assert_eq!(s.times(Rule::BooksBalance), 1);
    let message = &s.verdict().violations[0].message;
    assert!(
        message.contains("1 heaps, 1 placed resources and 1 slots"),
        "{message}"
    );
}

// All rules

#[test]
fn code_that_reports_nothing_is_skipped_where_reports_are_needed() {
    let s = Script::with(JudgeConfig::default());
    s.call(|s| {
        s.op(BackendOp::HeapCreated {
            pool: PoolId(0),
            heap: HEAP,
            bytes: 1 << 20,
        });
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::Read, [0, 0]);
        s.known(Q0, [1, 0]);
        s.unplace(1);
        s.place(2, 0, 4096);
        s.submit(Q0, 2, 2, AccessKind::Read, [1, 0]);
        s.known(Q0, [2, 0]);
        s.unplace(2);
    });
    s.figures(0, 0, 0);
    s.stage(Stage::Finish, |s| {
        s.op(BackendOp::HeapDestroyed {
            heap: HEAP,
            bytes: 1 << 20,
        });
    });
    s.clean();
    s.passed(Rule::ReuseAfterFence);
    s.passed(Rule::CleanBeforeRead);
    s.skipped(Rule::ReclaimInTime);
    s.skipped(Rule::BooksBalance);
}

#[test]
fn an_empty_run_skips_everything() {
    let s = Script::with(JudgeConfig::default());
    for rule in Rule::ALL {
        s.skipped(rule);
    }
}

#[test]
fn many_violations_are_counted_but_only_some_are_listed() {
    let s = Script::new();
    s.call(|s| {
        for id in 0..50 {
            s.free(id, 0, 4096);
        }
    });
    assert_eq!(s.times(Rule::BooksBalance), 50);
    assert_eq!(s.verdict().violations.len(), 10);
}

#[test]
fn a_rule_that_is_switched_off_is_skipped() {
    let s = Script::with(JudgeConfig {
        off: [Rule::BooksBalance].into(),
        ..JudgeConfig::default()
    });
    s.call(|s| s.free(1, 0, 4096));
    s.clean();
    assert_eq!(s.skipped(Rule::BooksBalance), "switched off");
}

#[test]
fn strange_events_do_no_harm() {
    let s = Script::with(JudgeConfig::default());
    let huge = u64::MAX;
    s.add(Observed::End(Stage::Maintain));
    s.unplace(9);
    s.submit(QueueId(u32::MAX), huge, 9, AccessKind::Read, [0, 0]);
    s.place(1, huge, huge);
    s.place(2, 0, 0);
    s.submit(QueueId(u32::MAX), huge, 1, AccessKind::WriteAll, [0, 0]);
    s.zero(QueueId(77), huge, 5, huge, [0, 0]);
    s.slot(1, huge, huge);
    s.slot(2, 0, 0);
    s.free(2, 0, 0);
    s.ended(1);
    s.wait(1 << 40);
    s.revived(4);
    s.figures(huge, huge, huge);
    s.op(BackendOp::HeapDestroyed {
        heap: HeapId(55),
        bytes: 1,
    });
    s.report(Outcome::HeapDestroyed {
        heap: HeapId(56),
        bytes: huge,
    });
    s.stage(Stage::Finish, |_| {});
    s.stage(Stage::Finish, |_| {});
    let _ = s.verdict();
}

#[test]
fn a_fence_that_is_told_late_counts_from_its_own_time() {
    let s = in_use();
    s.call(|s| s.ended(1));
    s.wait(200);
    s.op(BackendOp::FenceReached {
        queue: Q0,
        value: 1,
        point: 1,
        at_ns: 50 * MS,
    });
    s.idle(110);
    let message = &s.verdict().violations[0].message;
    assert!(message.contains("for 260.000 ms"), "{message}");
}

// Rule 1, pinned resources

fn pinned(id: u64) -> Input {
    Input::Pinned { id: ResourceId(id) }
}

fn released(id: u64) -> Input {
    Input::Released { id: ResourceId(id) }
}

fn created(id: u64) -> Input {
    let id = ResourceId(id);
    let desc = ResourceDesc {
        bytes: 4096,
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
    Input::ResourceCreated { id, desc }
}

/// Resource 1 has been used by work that the code knows to be finished.
fn one_in_use() -> Script {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.reached(Q0, 1);
        s.known(Q0, [1, 0]);
    });
    s
}

fn free_one(s: &Script) {
    s.free(1, 0, 4096);
    s.unplace(1);
}

#[test]
fn freeing_a_pinned_resource_is_reported_once_with_the_time_of_the_pin() {
    let orders: [fn(&Script); 5] = [
        free_one,
        |s| {
            s.unplace(1);
            s.free(1, 0, 4096);
        },
        |s| s.unplace(1),
        |s| s.free(1, 0, 4096),
        |s| {
            s.unplace(1);
            s.add(Observed::End(Stage::Maintain));
            s.add(Observed::Begin(Stage::Maintain));
            s.free(1, 0, 4096);
        },
    ];
    for (i, free) in orders.into_iter().enumerate() {
        let s = one_in_use();
        s.wait(7);
        s.pin(1);
        s.wait(5);
        s.told(released(1), |_| {});
        s.wait(5);
        s.stage(Stage::Maintain, free);
        s.unpin(1);
        assert_eq!(s.times(Rule::ReuseAfterFence), 1, "{i}");
        let verdict = s.verdict();
        let mut violations = verdict.violations.iter();
        let violation = violations.find(|v| v.rule == Rule::ReuseAfterFence);
        let violation = violation.expect("it is listed");
        assert_eq!(violation.resource, Some(ResourceId(1)));
        assert_eq!(violation.at_ns, 17 * MS);
        let message = &violation.message;
        assert!(message.contains("pinned since 7.000 ms"), "{message}");
        let shown = violation.recent.iter().map(|e| &e.what);
        assert!(shown.clone().any(|e| *e == Observed::Input(pinned(1))));
    }
}

#[test]
fn a_resource_that_stays_until_it_is_unpinned_is_a_passed_check() {
    let s = one_in_use();
    s.pin(1);
    s.told(released(1), |_| {});
    s.idle(500);
    s.skipped(Rule::ReuseAfterFence);
    s.unpin(1);
    s.stage(Stage::Maintain, free_one);
    s.clean();
    let checked = Some(Status::Passed { checks: 1 });
    assert_eq!(s.verdict().status(Rule::ReuseAfterFence), checked.as_ref());
}

#[test]
fn every_pin_has_to_be_taken_back() {
    for (unpins, times) in [(0, 1), (1, 1), (2, 0), (3, 0)] {
        let s = one_in_use();
        s.pin(1);
        s.pin(1);
        for _ in 0..unpins {
            s.unpin(1);
        }
        s.stage(Stage::Maintain, free_one);
        assert_eq!(s.times(Rule::ReuseAfterFence), times, "{unpins}");
        if unpins == 0 {
            let message = &s.verdict().violations[0].message;
            assert!(message.contains("2 times"), "{message}");
        }
    }
}

#[test]
fn unpinning_what_is_not_pinned_does_not_use_up_a_later_pin() {
    let s = one_in_use();
    s.unpin(1);
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn shutdown_may_free_pinned_resources() {
    let s = one_in_use();
    s.pin(1);
    s.stage(Stage::Finish, |s| {
        free_one(s);
        s.op(BackendOp::HeapDestroyed {
            heap: HEAP,
            bytes: 1 << 20,
        });
        s.report(Outcome::HeapDestroyed {
            heap: HEAP,
            bytes: 1 << 20,
        });
    });
    s.clean();
    s.passed(Rule::ReuseAfterFence);
}

#[test]
fn a_pin_counts_once_the_call_that_brings_it_returns() {
    // A maintenance step comes in before the code has taken note of the pin.
    let s = one_in_use();
    s.call(|s| s.ended(1));
    s.told(pinned(1), |s| s.stage(Stage::Maintain, free_one));
    s.clean();
    // Another pin was there before.
    let s = one_in_use();
    s.pin(1);
    s.told(pinned(1), |s| s.stage(Stage::Maintain, free_one));
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_pin_that_arrives_between_the_decision_and_the_act_counts() {
    let s = one_in_use();
    s.told(released(9), |s| s.ended(1));
    s.stage(Stage::Maintain, |s| {
        s.pin(1);
        free_one(s);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_pin_that_arrives_when_the_resource_is_half_gone_does_not_count() {
    for unplaced_first in [true, false] {
        let s = one_in_use();
        s.stage(Stage::Maintain, |s| {
            if unplaced_first {
                s.unplace(1);
                s.pin(1);
                s.free(1, 0, 4096);
            } else {
                s.free(1, 0, 4096);
                s.pin(1);
                s.unplace(1);
            }
        });
        s.unpin(1);
        s.clean();
        s.skipped(Rule::ReuseAfterFence);
    }
}

#[test]
fn a_pin_that_goes_during_the_step_does_not_count() {
    let s = one_in_use();
    s.pin(1);
    s.stage(Stage::Maintain, |s| {
        s.unpin(1);
        free_one(s);
    });
    s.clean();
}

#[test]
fn a_pin_after_the_release_does_not_count() {
    let s = one_in_use();
    s.told(released(1), |s| s.ended(1));
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    s.clean();
}

#[test]
fn a_pinned_resource_gets_a_slot_later_and_keeps_it() {
    let s = Script::new();
    s.pin(1);
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.known(Q0, [1, 0]);
    });
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    // It is still pinned, so the next slot has to stay, too.
    s.call(|s| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
        s.submit(Q0, 2, 2, AccessKind::WriteAll, [0, 0]);
        s.known(Q0, [2, 0]);
    });
    s.stage(Stage::Maintain, |s| {
        s.free(1, 8192, 4096);
        s.unplace(2);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 2);
}

#[test]
fn memory_that_no_work_used_may_be_given_back() {
    let s = Script::new();
    s.pin(1);
    s.call(|s| {
        // The backend refuses the first try, and the submission after the second.
        s.slot(1, 0, 4096);
        s.free(1, 0, 4096);
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
    });
    s.call(free_one);
    s.unpin(1);
    s.clean();
    s.skipped(Rule::ReuseAfterFence);
}

#[test]
fn moving_a_pinned_resource_is_fine() {
    let new_slot = |s: &Script| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
    };
    let moves: [&dyn Fn(&Script); 4] = [
        &|s| {
            new_slot(s);
            free_one(s);
        },
        &|s| {
            free_one(s);
            new_slot(s);
        },
        // The old slot has to wait for a fence.
        &|s| {
            new_slot(s);
            s.add(Observed::End(Stage::Maintain));
            s.add(Observed::Begin(Stage::Maintain));
            free_one(s);
        },
        // Something else in the same slot.
        &|s| {
            s.unplace(1);
            s.place(2, 0, 4096);
        },
    ];
    for (i, run) in moves.iter().enumerate() {
        let s = one_in_use();
        s.pin(1);
        s.stage(Stage::Maintain, run);
        assert_eq!(s.verdict().violations, [], "{i}");
        // The new one is as pinned as the old one was.
        s.call(|s| {
            s.submit(Q0, 2, 2, AccessKind::WriteAll, [0, 0]);
            s.known(Q0, [2, 0]);
        });
        s.stage(Stage::Maintain, |s| s.unplace(2));
        assert_eq!(s.times(Rule::ReuseAfterFence), 1, "{i}");
    }
}

#[test]
fn a_new_resource_with_an_old_id_is_not_pinned() {
    let s = one_in_use();
    s.told(created(1), |_| {});
    s.pin(1);
    s.told(created(1), |_| {});
    s.stage(Stage::Maintain, free_one);
    s.clean();
    // The other way round: the pin is for the new one, not for what is left of the old.
    let s = one_in_use();
    s.told(released(1), |s| s.ended(1));
    s.told(created(1), |_| {});
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    s.clean();
}

#[test]
fn pins_of_unknown_resources_change_nothing() {
    let s = one_in_use();
    s.pin(77);
    s.told(released(77), |_| {});
    s.stage(Stage::Maintain, free_one);
    s.unpin(77);
    s.clean();
    s.skipped(Rule::ReuseAfterFence);
}

#[test]
fn parts_of_one_buffer_can_be_pinned() {
    for (pin, times) in [(1, 1), (2, 0)] {
        let s = Script::new();
        s.call(|s| {
            s.place(1, 0, 1 << 20);
            s.slot(1, 0, 4096);
            s.slot(2, 4096, 4096);
            s.submit(Q0, 1, 1, AccessKind::WritePart, [0, 0]);
            s.known(Q0, [1, 0]);
        });
        s.pin(pin);
        s.stage(Stage::Maintain, |s| s.free(1, 0, 4096));
        assert_eq!(s.times(Rule::ReuseAfterFence), times, "{pin}");
    }
}

#[test]
fn a_pin_and_a_fence_that_are_both_ignored_are_two_violations() {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
    });
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 2);
}

#[test]
fn pins_do_not_count_if_the_inputs_are_incomplete() {
    let mut config = JudgeConfig::default();
    config.contents.remove(&Content::Resources);
    let s = Script::with(config);
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.known(Q0, [1, 0]);
    });
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 0);
}

#[test]
fn a_dead_resource_may_stay_as_long_as_it_is_pinned() {
    let s = one_in_use();
    s.pin(1);
    s.told(released(1), |s| s.ended(1));
    s.idle(500);
    s.clean();
    // The time begins with the end of the pin.
    s.unpin(1);
    s.idle(90);
    s.clean();
    s.idle(120);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn a_pin_of_a_dead_resource_stops_the_time() {
    let s = one_in_use();
    s.told(released(1), |s| s.ended(1));
    s.idle(50);
    s.pin(1);
    s.idle(500);
    s.unpin(1);
    s.idle(50);
    s.stage(Stage::Maintain, free_one);
    s.clean();
    s.passed(Rule::ReclaimInTime);
}

#[test]
fn a_pinned_resource_in_two_parts_is_lost_once_with_the_last_part() {
    let two_parts = || {
        let s = Script::new();
        s.call(|s| {
            s.slot(1, 0, 8192);
            for part in [1, 2] {
                s.place(part, (part - 1) * 4096, 4096);
                s.submit(Q0, part, part, AccessKind::WriteAll, [0, 0]);
            }
            s.known(Q0, [2, 0]);
        });
        s.pin(1);
        s
    };
    let s = two_parts();
    s.stage(Stage::Maintain, |s| s.unplace(1));
    s.clean();
    s.stage(Stage::Maintain, |s| s.unplace(2));
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);

    let s = two_parts();
    s.stage(Stage::Maintain, |s| {
        s.unplace(1);
        s.unplace(2);
        s.free(1, 0, 8192);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

fn viewed(id: u64) -> Input {
    Input::FirstUse {
        id: ResourceId(id),
        queue: Q0,
        kind: UseKind::View,
        list: None,
    }
}

#[test]
fn a_pin_after_the_release_counts_if_the_resource_is_used_again() {
    let uploaded = Input::WholeUpload {
        id: ResourceId(1),
        queue: Q0,
        list: None,
    };
    for used in [viewed(1), uploaded] {
        for pin_first in [false, true] {
            let s = one_in_use();
            s.told(released(1), |_| {});
            if pin_first {
                s.pin(1);
            }
            s.told(used, |_| {});
            if !pin_first {
                s.pin(1);
            }
            s.stage(Stage::Maintain, free_one);
            assert_eq!(s.times(Rule::ReuseAfterFence), 1, "{used:?} {pin_first}");
        }
    }
    // The code itself says that it wants it.
    let s = one_in_use();
    s.told(released(1), |s| s.ended(1));
    s.call(|s| s.revived(1));
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn neither_a_new_range_nor_a_move_ends_a_release() {
    let id = ResourceId(1);
    let (start, bytes) = (Offset::new(0), 4096);
    let s = one_in_use();
    s.told(released(1), |_| {});
    s.told(Input::RangeAssigned { id, start, bytes }, |_| {});
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    s.clean();

    let s = one_in_use();
    s.told(released(1), |s| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
        s.submit(Q0, 2, 2, AccessKind::WriteAll, [0, 0]);
        s.known(Q0, [2, 0]);
        free_one(s);
    });
    s.pin(1);
    s.stage(Stage::Maintain, |s| {
        s.free(1, 8192, 4096);
        s.unplace(2);
    });
    s.clean();
}

#[test]
fn a_creation_that_is_reported_after_the_slot_changes_nothing() {
    let s = one_in_use();
    s.told(created(1), |_| {});
    s.pin(1);
    s.stage(Stage::Maintain, free_one);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_pin_of_a_new_resource_does_not_hide_what_is_left_of_the_old_one() {
    for unpin in [false, true] {
        let s = one_in_use();
        s.told(created(1), |_| {});
        s.told(released(1), |s| s.ended(1));
        s.told(created(1), |s| {
            s.slot(1, 8192, 4096);
            s.place(2, 8192, 4096);
        });
        s.pin(1);
        s.idle(80);
        if unpin {
            s.unpin(1);
        }
        s.clean();
        s.idle(40);
        assert_eq!(s.times(Rule::ReclaimInTime), 1, "{unpin}");
    }
}

#[test]
fn memory_figures_are_compared_only_with_what_is_listed() {
    use Content::{Allocations, Heaps, Lifetimes, Snapshots};
    let times = |contents: &[Content]| {
        let s = Script::with(JudgeConfig {
            contents: contents.iter().copied().collect(),
            ..JudgeConfig::default()
        });
        s.call(|s| {
            s.op(BackendOp::HeapCreated {
                pool: PoolId(0),
                heap: HEAP,
                bytes: 8192,
            });
            s.report(Outcome::HeapCreated {
                pool: PoolId(0),
                heap: HEAP,
                bytes: 8192,
            });
            s.slot(1, 0, 4096);
            s.ended(1);
        });
        s.figures(8192, 1, 1);
        s.times(Rule::BooksBalance)
    };
    assert_eq!(times(&[Snapshots, Heaps]), 0);
    assert_eq!(times(&[Snapshots, Heaps, Lifetimes]), 0);
    assert_eq!(times(&[Snapshots, Allocations]), 0);
    assert_eq!(times(&[Snapshots, Heaps, Allocations]), 1);
    assert_eq!(times(&[Snapshots, Allocations, Lifetimes]), 1);
}

// Rule 1, uses that are recorded but not submitted

const THROWN_AWAY: Input = Input::Discarded {
    queue: Q0,
    list: None,
};

fn submitted(queue: QueueId) -> Input {
    let submission = SubmissionId(9);
    Input::Submitted {
        queue,
        submission,
        list: None,
    }
}

/// Resource 1 is in use, and more work with it has been recorded for queue 0.
fn one_recorded() -> Script {
    let s = one_in_use();
    s.told(viewed(1), |_| {});
    s
}

/// The code submits something else.
fn submit_other(s: &Script) {
    s.place(9, 1 << 19, 4096);
    s.submit(Q0, 2, 9, AccessKind::WriteAll, [0, 0]);
}

#[test]
fn freeing_what_recorded_work_uses_is_reported_once_it_is_submitted() {
    let s = one_recorded();
    s.wait(3);
    s.stage(Stage::Maintain, free_one);
    s.clean();
    s.wait(3);
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    let violation = &s.verdict().violations[0];
    assert_eq!(violation.resource, Some(ResourceId(1)));
    assert_eq!(violation.at_ns, 3 * MS);
    assert!(violation.message.contains("recorded for q0"));
    // The next submission has nothing to do with it.
    s.told(submitted(Q0), |s| {
        s.submit(Q0, 3, 9, AccessKind::Read, [0, 0]);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_switch_during_the_submission_may_not_free_it_either() {
    let s = one_recorded();
    s.told(submitted(Q0), |s| {
        s.stage(Stage::Maintain, free_one);
        submit_other(s);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    // Inputs in the middle of a maintenance step.
    let s = one_in_use();
    s.stage(Stage::Maintain, |s| {
        s.told(viewed(1), |_| {});
        free_one(s);
        s.told(submitted(Q0), submit_other);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_submission_that_is_refused_because_of_the_free_counts() {
    let s = one_recorded();
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), |s| {
        s.op(BackendOp::Failed {
            call: Call::Submit,
            error: BackendError::Invalid,
            why: "",
            pool: None,
            bytes: 0,
        });
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_recorded_use_is_over_without_a_submission() {
    let ends: [fn(&Script); 4] = [
        |s| s.told(THROWN_AWAY, |_| {}),
        // The submission failed, and the code gave up.
        |s| {
            s.told(submitted(Q0), |s| {
                s.op(BackendOp::Failed {
                    call: Call::Submit,
                    error: BackendError::Failed,
                    why: "",
                    pool: None,
                    bytes: 0,
                });
            });
        },
        // It was in the submission.
        |s| {
            s.told(submitted(Q0), |s| {
                s.submit(Q0, 2, 1, AccessKind::Read, [0, 0]);
                s.known(Q0, [2, 0]);
            });
        },
        // The code left it out and kept the memory until then.
        |s| s.told(submitted(Q0), submit_other),
    ];
    for (i, end) in ends.into_iter().enumerate() {
        let s = one_recorded();
        end(&s);
        s.stage(Stage::Maintain, free_one);
        s.told(submitted(Q0), |s| {
            s.submit(Q0, 3, 9, AccessKind::Read, [0, 0]);
        });
        assert_eq!(s.verdict().violations, [], "{i}");
        // Also if it had been freed before that. Only the third one is refused then.
        if i < 2 {
            let s = one_recorded();
            s.stage(Stage::Maintain, free_one);
            end(&s);
            s.told(submitted(Q0), submit_other);
            assert_eq!(s.verdict().violations, [], "{i}");
        }
    }
}

#[test]
fn work_on_another_queue_does_not_end_a_recorded_use() {
    let s = one_recorded();
    s.told(submitted(Q1), |s| {
        s.submit(Q1, 1, 1, AccessKind::Read, [0, 0]);
        s.known(Q1, [1, 1]);
    });
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_resource_may_move_between_the_use_and_the_submission() {
    let s = one_recorded();
    s.stage(Stage::Maintain, |s| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
        free_one(s);
    });
    s.told(submitted(Q0), |s| {
        s.submit(Q0, 2, 2, AccessKind::Read, [0, 0]);
    });
    s.clean();
}

#[test]
fn shutdown_ends_recorded_uses() {
    let s = one_recorded();
    s.stage(Stage::Finish, |s| {
        free_one(s);
        // An input that was still on its way.
        s.told(submitted(Q0), submit_other);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 0);
}

#[test]
fn a_use_without_memory_or_with_a_failed_call_is_not_held_against_the_code() {
    // No memory until the submission.
    let s = Script::new();
    s.told(viewed(1), |_| {});
    s.told(submitted(Q0), submit_other);
    s.clean();
    // The slot goes before the code has heard of the use.
    let s = one_in_use();
    s.told(viewed(1), |s| s.stage(Stage::Maintain, free_one));
    s.told(submitted(Q0), submit_other);
    s.clean();
    // A call failed, so the code left the use out.
    let s = one_in_use();
    s.told(viewed(1), |s| {
        s.op(BackendOp::Failed {
            call: Call::CopyZeros,
            error: BackendError::Failed,
            why: "",
            pool: None,
            bytes: 0,
        });
    });
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    s.clean();
}

#[test]
fn a_recorded_use_and_an_open_fence_are_one_violation() {
    let s = Script::new();
    s.told(viewed(1), |s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
    });
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn rule_3_waits_for_the_submission_of_recorded_work() {
    for discarded in [false, true] {
        let s = one_recorded();
        s.told(released(1), |s| s.ended(1));
        s.idle(500);
        s.clean();
        if discarded {
            s.told(THROWN_AWAY, |_| {});
        } else {
            s.told(submitted(Q0), |s| {
                s.submit(Q0, 2, 1, AccessKind::Read, [0, 0]);
                s.reached(Q0, 2);
            });
        }
        s.idle(90);
        s.clean();
        s.idle(120);
        assert_eq!(s.times(Rule::ReclaimInTime), 1, "{discarded}");
    }
}

fn failed(s: &Script, call: Call) {
    s.op(BackendOp::Failed {
        call,
        error: BackendError::Failed,
        why: "",
        pool: None,
        bytes: 0,
    });
}

/// Resource 1 dies and is kept. Rule 3 is silent until `end`, and then the time starts.
#[track_caller]
fn kept_until(s: &Script, end: impl FnOnce(&Script)) {
    let covered = Input::Covered {
        id: ResourceId(1),
        by: ResourceId(2),
    };
    s.told(covered, |s| s.ended(1));
    s.idle(500);
    s.clean();
    end(s);
    s.idle(90);
    s.clean();
    s.idle(120);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
    assert_eq!(s.verdict().violations.len(), 1);
}

fn slot_and_place(s: &Script) {
    s.slot(1, 0, 4096);
    s.place(1, 0, 4096);
}

#[test]
fn rule_3_waits_for_a_use_that_the_code_may_have_recorded() {
    let uses: [fn(&Script); 5] = [
        // A call fails and is tried again.
        |s| {
            s.told(viewed(1), |s| {
                failed(s, Call::Place);
                slot_and_place(s);
            });
        },
        // The memory comes later, after a failure or without one.
        |s| {
            s.told(viewed(1), |s| failed(s, Call::CreateHeap));
            s.stage(Stage::Maintain, slot_and_place);
        },
        |s| {
            s.told(viewed(1), |_| {});
            s.stage(Stage::Maintain, slot_and_place);
        },
        // A slot in which nothing is placed.
        |s| {
            s.told(viewed(1), |s| {
                s.slot(1, 0, 4096);
                failed(s, Call::Place);
            });
        },
        |s| s.told(viewed(1), |s| s.slot(1, 0, 4096)),
    ];
    for record in uses {
        let s = Script::new();
        record(&s);
        kept_until(&s, |s| s.told(THROWN_AWAY, |_| {}));
        let s = Script::new();
        record(&s);
        kept_until(&s, |s| s.told(submitted(Q0), submit_other));
    }
}

#[test]
fn an_unsure_use_does_not_replace_a_sure_one() {
    // Nothing is known about the second use, but the first one still counts.
    let s = one_recorded();
    s.told(viewed(1), |s| failed(s, Call::CopyZeros));
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    // The other way round, the second one counts.
    let s = one_in_use();
    s.told(viewed(1), |s| failed(s, Call::CopyZeros));
    s.told(viewed(1), |_| {});
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn rule_3_waits_for_work_whose_submission_failed() {
    let try_again = |s: &Script| {
        s.submit(Q0, 2, 1, AccessKind::Read, [0, 0]);
        s.reached(Q0, 2);
    };
    // The code tries again on its own, or with the next submission.
    let s = one_recorded();
    s.told(submitted(Q0), |s| failed(s, Call::Submit));
    kept_until(&s, |s| s.stage(Stage::Maintain, try_again));
    let s = one_recorded();
    s.told(submitted(Q0), |s| failed(s, Call::Submit));
    kept_until(&s, |s| s.told(submitted(Q0), try_again));
    // Work on another queue says nothing about it.
    let s = one_recorded();
    s.told(submitted(Q0), |s| failed(s, Call::Submit));
    s.told(submitted(Q1), |s| {
        s.place(9, 1 << 19, 4096);
        s.submit(Q1, 1, 9, AccessKind::WriteAll, [0, 0]);
    });
    kept_until(&s, |s| s.told(submitted(Q0), try_again));
}

fn released_and_created_again(s: &Script) {
    s.told(released(1), |s| s.ended(1));
    s.told(created(1), |_| {});
}

/// The new resource 1 is used at 8192.
fn use_the_new_one(s: &Script) {
    s.told(viewed(1), |s| {
        s.slot(1, 8192, 4096);
        s.place(2, 8192, 4096);
    });
}

fn submit_the_new_one(s: &Script) {
    s.submit(Q0, 2, 2, AccessKind::Read, [0, 0]);
}

#[test]
fn a_new_resource_with_the_same_id_does_not_take_over_a_recorded_use() {
    for early in [false, true] {
        let s = Script::new();
        s.told(created(1), |_| {});
        s.told(viewed(1), slot_and_place);
        s.told(released(1), |s| s.ended(1));
        if early {
            s.stage(Stage::Maintain, free_one);
        }
        s.told(created(1), |_| {});
        use_the_new_one(&s);
        if !early {
            s.stage(Stage::Maintain, free_one);
        }
        s.told(submitted(Q0), submit_the_new_one);
        assert_eq!(s.times(Rule::ReuseAfterFence), 1, "{early}");
    }
}

#[test]
fn rule_3_leaves_time_for_recorded_work_of_a_resource_whose_id_is_used_again() {
    for used in [false, true] {
        let s = Script::new();
        s.told(created(1), |_| {});
        s.told(viewed(1), slot_and_place);
        released_and_created_again(&s);
        if used {
            use_the_new_one(&s);
        }
        s.idle(500);
        s.clean();
        s.told(submitted(Q0), |s| {
            s.submit(Q0, 1, 1, AccessKind::Read, [0, 0]);
            s.reached(Q0, 1);
        });
        s.idle(210);
        assert_eq!(s.times(Rule::ReclaimInTime), 1);
    }
}

#[test]
fn a_dead_slot_is_due_while_its_resource_is_used_in_another_one() {
    let s = Script::new();
    s.call(slot_and_place);
    s.call(|s| s.ended(1));
    use_the_new_one(&s);
    for frame in 1..10 {
        s.told(submitted(Q0), |s| {
            s.submit(Q0, frame, 2, AccessKind::Read, [0, 0]);
        });
        s.idle(50);
        s.told(viewed(1), |_| {});
    }
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
    // Also while the work with the other one is not submitted.
    let s = Script::new();
    s.call(slot_and_place);
    s.call(|s| s.ended(1));
    use_the_new_one(&s);
    s.idle(500);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn a_dead_slot_may_go_although_a_use_was_recorded_if_the_code_does_not_revive_it() {
    let s = one_in_use();
    s.call(|s| {
        s.known(Q0, [1, 0]);
        s.ended(1);
    });
    s.told(viewed(1), |_| {});
    s.stage(Stage::Maintain, free_one);
    // There is no memory for a new slot.
    s.told(submitted(Q0), submit_other);
    s.clean();
}

#[test]
fn code_may_submit_a_use_at_once() {
    let s = Script::new();
    s.told(viewed(1), |s| {
        slot_and_place(s);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
    });
    s.call(|s| s.known(Q0, [1, 0]));
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    s.clean();
}

// Command lists

fn in_list(number: u64, input: Input) -> Input {
    let named = ListId::new(number);
    let mut input = input;
    match &mut input {
        Input::FirstUse { list, .. }
        | Input::WholeUpload { list, .. }
        | Input::Submitted { list, .. }
        | Input::Discarded { list, .. } => *list = named,
        _ => {}
    }
    input
}

/// Resource 1 is in use, and a list that uses it is open. Another list of the queue ends.
fn another_list_ends(end: Input) -> Script {
    let s = one_in_use();
    s.told(in_list(1, viewed(1)), |_| {});
    s.told(in_list(2, viewed(2)), |s| {
        s.slot(2, 8192, 4096);
        s.place(2, 8192, 4096);
    });
    s.told(in_list(2, end), |s| {
        if matches!(end, Input::Submitted { .. }) {
            s.submit(Q0, 2, 2, AccessKind::Read, [0, 0]);
            s.known(Q0, [2, 0]);
        }
    });
    s
}

#[test]
fn a_list_keeps_its_uses_when_another_one_ends() {
    for end in [submitted(Q0), THROWN_AWAY] {
        let s = another_list_ends(end);
        s.told(released(1), |s| s.ended(1));
        kept_until(&s, |s| s.told(in_list(1, THROWN_AWAY), |_| {}));

        let s = another_list_ends(end);
        s.stage(Stage::Maintain, free_one);
        s.clean();
        s.told(in_list(1, submitted(Q0)), submit_other);
        assert_eq!(s.times(Rule::ReuseAfterFence), 1, "{end:?}");
    }
}

#[test]
fn a_submission_ends_only_the_uses_of_its_list() {
    // Both lists use the resource, and the fence of the first one is over.
    let s = one_recorded();
    s.told(in_list(2, viewed(1)), |_| {});
    s.told(in_list(2, submitted(Q0)), |s| {
        s.submit(Q0, 2, 1, AccessKind::Read, [0, 0]);
        s.known(Q0, [2, 0]);
    });
    s.stage(Stage::Maintain, free_one);
    s.clean();
    s.told(submitted(Q0), submit_other);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn memory_that_two_lists_lost_is_one_violation() {
    let s = one_recorded();
    s.told(in_list(2, viewed(1)), |_| {});
    s.stage(Stage::Maintain, free_one);
    s.told(submitted(Q0), submit_other);
    s.told(in_list(2, submitted(Q0)), |s| {
        s.submit(Q0, 3, 9, AccessKind::Read, [0, 0]);
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

#[test]
fn a_list_holds_nothing_after_its_submission() {
    // It can be submitted again, but only if the application keeps its resources.
    let submit = |point: u64| {
        move |s: &Script| {
            s.submit(Q0, point, 1, AccessKind::Read, [0, 0]);
            s.reached(Q0, point);
            s.known(Q0, [point, 0]);
        }
    };
    let again = |s: &Script| {
        s.told(in_list(1, viewed(1)), |_| {});
        s.told(in_list(1, submitted(Q0)), submit(2));
        s.told(in_list(1, submitted(Q0)), submit(3));
    };
    let s = one_in_use();
    again(&s);
    s.stage(Stage::Maintain, free_one);
    // The work that runs is not touched by this.
    s.told(in_list(1, THROWN_AWAY), |_| {});
    s.clean();
    let s = one_in_use();
    again(&s);
    s.told(released(1), |s| s.ended(1));
    s.idle(120);
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn a_late_list_ends_with_the_next_submission_of_the_queue() {
    // The code collects lists and submits them together with a later one.
    let s = one_in_use();
    s.told(in_list(1, viewed(1)), |_| {});
    s.told(in_list(1, submitted(Q0)), |_| {});
    s.told(released(1), |s| s.ended(1));
    kept_until(&s, |s| {
        s.told(in_list(2, submitted(Q0)), |s| {
            s.submit(Q0, 2, 1, AccessKind::Read, [0, 0]);
            s.reached(Q0, 2);
        });
    });
}

/// Resources 1 and 2 share a buffer over the whole heap, and recorded work uses both.
fn two_in_a_buffer() -> Script {
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 1 << 20);
        s.slot(1, 0, 4096);
        s.slot(2, 4096, 4096);
    });
    s.told(viewed(1), |_| {});
    s.told(viewed(2), |_| {});
    s
}

/// Resources move to a buffer in another heap, and the old one goes.
fn move_to_another_buffer(s: &Script, moved: &[u64]) {
    let (heap, bytes) = (HeapId(2), 1 << 20);
    let pool = PoolId(0);
    s.stage(Stage::Maintain, |s| {
        s.op(BackendOp::HeapCreated { pool, heap, bytes });
        s.report(Outcome::HeapCreated { pool, heap, bytes });
        s.op(BackendOp::Placed {
            placement: PlacementId(2),
            heap,
            offset: 0,
            bytes,
        });
        for &id in moved {
            s.report(Outcome::SlotAllocated {
                resource: ResourceId(id),
                heap,
                offset: id * 4096,
                bytes: 4096,
            });
        }
        s.free(1, 0, 4096);
        s.free(2, 4096, 4096);
        s.unplace(1);
    });
}

#[test]
fn resources_may_move_from_one_buffer_to_another() {
    let s = two_in_a_buffer();
    move_to_another_buffer(&s, &[1, 2]);
    s.told(submitted(Q0), |s| {
        s.submit(Q0, 1, 2, AccessKind::Read, [0, 0]);
    });
    s.clean();
}

#[test]
fn each_resource_that_is_lost_with_a_buffer_counts() {
    for (moved, lost) in [(2, 1), (1, 2)] {
        let s = two_in_a_buffer();
        move_to_another_buffer(&s, &[moved]);
        s.told(submitted(Q0), |s| {
            s.submit(Q0, 1, 2, AccessKind::Read, [0, 0]);
        });
        assert_eq!(s.times(Rule::ReuseAfterFence), 1);
        let violation = &s.verdict().violations[0];
        assert_eq!(violation.resource, Some(ResourceId(lost)));
    }
}

// Rule 1, writes that do not wait for reads or writes

fn unordered(s: &Script, writer: (QueueId, u64), reader: (QueueId, u64)) {
    unordered_after(s, writer, reader, Earlier::Reads);
}

fn unordered_after(s: &Script, writer: (QueueId, u64), other: (QueueId, u64), earlier: Earlier) {
    s.op(BackendOp::UnorderedWrite {
        queue: writer.0,
        point: writer.1,
        placement: PlacementId(1),
        other: other.0,
        other_at: other.1,
        earlier,
    });
}

/// Resource 1 is written on queue 0 and then read on queue 1.
fn read_elsewhere() -> Script {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q0, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.submit(Q1, 1, 1, AccessKind::Read, [1, 0]);
    });
    s
}

#[test]
fn a_write_that_does_not_wait_for_a_read_is_reported_once_for_each_read() {
    let s = read_elsewhere();
    s.call(|s| {
        for point in [2, 3] {
            s.submit(Q0, point, 1, AccessKind::WriteAll, [0, 0]);
            unordered(s, (Q0, point), (Q1, 1));
        }
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    let violation = &s.verdict().violations[0];
    assert_eq!(violation.resource, Some(ResourceId(1)));
    let message = &violation.message;
    for part in [
        "q0 #2 writes r1",
        "q1 #1 may still read",
        "q0 has to wait for the fence of q1",
    ] {
        assert!(message.contains(part), "{message}");
    }
    s.call(|s| {
        s.submit(Q1, 2, 1, AccessKind::Read, [3, 0]);
        s.submit(Q0, 4, 1, AccessKind::WriteAll, [0, 0]);
        unordered(s, (Q0, 4), (Q1, 2));
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 2);
}

#[test]
fn a_write_that_does_not_wait_for_a_write_is_reported_once() {
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.place(1, 0, 4096);
        s.submit(Q1, 1, 1, AccessKind::WriteAll, [0, 0]);
        for point in [1, 2] {
            s.submit(Q0, point, 1, AccessKind::WriteAll, [0, 0]);
            unordered_after(s, (Q0, point), (Q1, 1), Earlier::Writes);
        }
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    let message = &s.verdict().violations[0].message;
    assert_eq!(
        message,
        "q0 #1 writes r1 (p1) while q1 #1 may still write it; q0 has to wait for the fence of \
         q1 first"
    );
    // The code learns that it is over.
    let s = Script::new();
    s.call(|s| {
        s.place(1, 0, 4096);
        s.submit(Q1, 1, 1, AccessKind::WriteAll, [0, 0]);
        s.known(Q1, [0, 1]);
        unordered_after(s, (Q0, 1), (Q1, 1), Earlier::Writes);
    });
    s.clean();
}

#[test]
fn a_read_and_a_write_of_one_queue_do_not_hide_each_other() {
    // Queue 1 reads and then writes, and queue 0 writes without waiting.
    for (read, write) in [(2, 3), (3, 2), (2, 2)] {
        let s = Script::new();
        s.call(|s| {
            s.slot(1, 0, 4096);
            s.place(1, 0, 4096);
            unordered_after(s, (Q0, 1), (Q1, read), Earlier::Reads);
            unordered_after(s, (Q0, 1), (Q1, write), Earlier::Writes);
            unordered_after(s, (Q0, 2), (Q1, read), Earlier::Reads);
            unordered_after(s, (Q0, 2), (Q1, write), Earlier::Writes);
        });
        assert_eq!(s.times(Rule::ReuseAfterFence), 2);
        let violations = s.verdict().violations;
        assert!(violations[0].message.contains("may still read"));
        assert!(violations[1].message.contains("may still write"));
    }
}

#[test]
fn a_report_of_a_death_and_a_revival_mean_the_newest_slot() {
    // The resource has moved, and both slots are dead. It comes back in the new one.
    let s = Script::new();
    s.call(|s| {
        s.slot(1, 0, 4096);
        s.ended(1);
        s.slot(1, 8192, 4096);
        s.ended(1);
        s.revived(1);
    });
    s.figures(1 << 20, 4096, (1 << 20) - 8192);
    s.clean();
    s.idle(120);
    // The old one still has to go.
    assert_eq!(s.times(Rule::ReclaimInTime), 1);
}

#[test]
fn a_late_report_of_a_death_does_not_count_for_the_figures() {
    // Nobody knows if the old or the new resource with this id is meant.
    for dead in [4096, 8192] {
        let s = Script::new();
        s.told(created(1), |s| s.slot(1, 0, 4096));
        s.told(released(1), |_| {});
        s.told(created(1), |s| s.slot(1, 8192, 8192));
        s.call(|s| s.ended(1));
        s.figures(1 << 20, dead, (1 << 20) - 12288);
        s.clean();
        s.call(|s| s.ended(1));
        s.figures(1 << 20, dead, (1 << 20) - 12288);
        assert_eq!(s.times(Rule::BooksBalance), 1);
    }
}

#[test]
fn two_late_readers_are_two_violations_and_not_more() {
    let s = read_elsewhere();
    let q2 = QueueId(2);
    s.call(|s| {
        s.submit(q2, 1, 1, AccessKind::Read, [1, 0]);
        for point in [2, 3] {
            s.submit(Q0, point, 1, AccessKind::WriteAll, [0, 0]);
            unordered(s, (Q0, point), (Q1, 1));
            unordered(s, (Q0, point), (q2, 1));
        }
    });
    assert_eq!(s.times(Rule::ReuseAfterFence), 2);
}

#[test]
fn a_write_after_a_read_that_the_code_knows_to_be_over_is_fine() {
    let s = read_elsewhere();
    s.call(|s| {
        s.reached(Q1, 1);
        s.known(Q1, [1, 1]);
        s.submit(Q0, 2, 1, AccessKind::WriteAll, [0, 0]);
        unordered(s, (Q0, 2), (Q1, 1));
    });
    s.clean();
}

#[test]
fn a_write_after_a_read_on_another_queue_is_a_check() {
    let checks = |s: &Script| match s.verdict().status(Rule::ReuseAfterFence) {
        Some(Status::Passed { checks }) => *checks,
        _ => 0,
    };
    let s = read_elsewhere();
    assert_eq!(checks(&s), 0);
    s.call(|s| s.submit(Q0, 2, 1, AccessKind::WritePart, [0, 1]));
    assert_eq!(checks(&s), 1);
    // No read since then, and then one on the same queue.
    s.call(|s| {
        s.submit(Q0, 3, 1, AccessKind::WriteAll, [0, 1]);
        s.submit(Q0, 4, 1, AccessKind::Read, [0, 1]);
        s.submit(Q0, 5, 1, AccessKind::WriteAll, [0, 1]);
    });
    assert_eq!(checks(&s), 1);
}
