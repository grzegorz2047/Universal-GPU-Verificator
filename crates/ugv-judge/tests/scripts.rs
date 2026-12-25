//! Event streams written by hand, for one rule after the other.

use std::cell::Cell;
use ugv_core::{
    Access, AccessKind, BackendError, BackendOp, Call, Event, Observed, Observer, PlacementId,
    QueuePoints, Stage, StaleCause,
};
use ugv_judge::{Contents, Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::{HeapId, Outcome, QueueId, ResourceId, Snapshot};

const MS: u64 = 1_000_000;
const HEAP: HeapId = HeapId(1);
const Q0: QueueId = QueueId(0);
const Q1: QueueId = QueueId(1);

fn points(values: [u64; 2]) -> QueuePoints {
    let mut all = QueuePoints::default();
    all[0] = values[0];
    all[1] = values[1];
    all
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
                heap: HEAP,
                bytes: 1 << 20,
            });
            s.report(Outcome::HeapCreated {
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

#[test]
fn writing_while_the_memory_is_still_being_zeroed_is_reported_once() {
    for (after, times) in [([0, 1], 0), ([0, 0], 1)] {
        let s = Script::new();
        s.call(|s| {
            s.place(1, 0, 4096);
            s.zero(Q1, 1, 0, 4096, [0, 0]);
            s.submit(Q0, 1, 1, AccessKind::WriteAll, after);
            s.submit(Q0, 2, 1, AccessKind::WritePart, after);
        });
        assert_eq!(s.times(Rule::ReuseAfterFence), times);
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
    let created = |heap, bytes| BackendOp::HeapCreated { heap, bytes };
    let s = Script::new();
    s.call(|s| s.op(created(HeapId(2), 4096)));
    assert_eq!(s.times(Rule::BooksBalance), 1);
    s.call(|s| {
        let (heap, bytes) = (HeapId(3), 4096);
        s.report(Outcome::HeapCreated { heap, bytes });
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
            s.op(BackendOp::HeapCreated { heap, bytes });
            s.report(Outcome::HeapCreated { heap, bytes });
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
        bytes: 0,
    };
    s.call(|s| {
        s.op(failed(BackendError::OutOfMemory));
        s.op(failed(BackendError::Failed));
    });
    s.clean();
    s.call(|s| {
        s.op(failed(BackendError::Invalid("unknown heap")));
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

// Recordings that are judged without a replay

/// Allocations, frees, submissions and fences, as a foreign program writes them.
fn recording(contents: Contents) -> Script {
    Script::with(JudgeConfig {
        contents,
        may_free_in_flight: true,
        ..JudgeConfig::default()
    })
}

const SMALLEST: Contents = Contents {
    fences: true,
    ..Contents::NONE
};

fn allocate(s: &Script, id: u64, offset: u64, bytes: u64) {
    s.call(|s| {
        s.slot(id, offset, bytes);
        s.place(id, offset, bytes);
    });
}

fn release(s: &Script, id: u64, offset: u64, bytes: u64) {
    s.call(|s| {
        s.free(id, offset, bytes);
        s.unplace(id);
    });
}

fn fence(s: &Script, point: u64) {
    s.call(|s| {
        s.reached(Q0, point);
        s.known(Q0, [point, 0]);
    });
}

#[test]
fn a_free_may_come_before_the_fence_but_not_the_reuse() {
    for (early, times) in [(false, 0), (true, 1)] {
        let s = recording(SMALLEST);
        allocate(&s, 1, 0, 2 << 20);
        s.call(|s| s.submit(Q0, 1, 1, AccessKind::Touch, [0, 0]));
        release(&s, 1, 0, 2 << 20);
        s.clean();
        if !early {
            fence(&s, 1);
        }
        allocate(&s, 2, 0, 64 << 10);
        allocate(&s, 3, 64 << 10, 64 << 10);
        assert_eq!(s.times(Rule::ReuseAfterFence), times);
        if times == 0 {
            s.passed(Rule::ReuseAfterFence);
        }
        s.passed(Rule::BooksBalance);
        assert!(s.skipped(Rule::CleanBeforeRead).contains("recording"));
        assert!(s.skipped(Rule::ReclaimInTime).contains("recording"));
    }
}

#[test]
fn the_smallest_recording_shows_overlaps_and_double_frees() {
    let s = recording(SMALLEST);
    allocate(&s, 1, 0, 8192);
    allocate(&s, 2, 4096, 8192);
    assert_eq!(s.times(Rule::BooksBalance), 1);
    let s = recording(SMALLEST);
    allocate(&s, 1, 0, 8192);
    release(&s, 1, 0, 8192);
    release(&s, 1, 0, 8192);
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

#[test]
fn without_fences_reuse_is_not_judged() {
    let s = recording(Contents::NONE);
    allocate(&s, 1, 0, 4096);
    s.call(|s| s.submit(Q0, 1, 1, AccessKind::Touch, [0, 0]));
    release(&s, 1, 0, 4096);
    allocate(&s, 2, 0, 4096);
    s.clean();
    assert!(s.skipped(Rule::ReuseAfterFence).contains("recording"));
}

#[test]
fn leaks_are_judged_only_with_a_shutdown() {
    for (shutdown, times) in [(false, 0), (true, 1)] {
        let s = recording(Contents {
            shutdown,
            ..SMALLEST
        });
        allocate(&s, 1, 0, 4096);
        s.stage(Stage::Finish, |_| {});
        assert_eq!(s.times(Rule::BooksBalance), times);
    }
}
