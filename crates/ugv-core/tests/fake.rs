//! The fake GPU: queue order, visibility of writes, faults.

use std::sync::{Arc, Mutex};
use ugv_core::*;
use ugv_trace::{HeapId, Pool, PoolAccess, PoolId, QueueId, Settings};

const A: QueueId = QueueId(0);
const B: QueueId = QueueId(1);
const POOL: PoolId = PoolId(0);
const LATENCY: Nanos = 1_000;

#[derive(Default)]
struct Log(Mutex<Vec<Event>>);

impl Observer for Log {
    fn observe(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct Rig {
    clock: Arc<VirtualClock>,
    log: Arc<Log>,
    gpu: FakeBackend,
    heap: HeapId,
}

fn rig(faults: FaultPlan) -> Rig {
    let clock = Arc::new(VirtualClock::new());
    let log = Arc::new(Log::default());
    let journal = Arc::new(Journal::new(clock.clone(), vec![log.clone()]));
    let pool = |name: &str, bytes| Pool {
        name: name.into(),
        bytes,
        access: PoolAccess::DeviceOnly,
    };
    let settings = Settings {
        pools: vec![pool("large", 1 << 30), pool("small", 1 << 20)],
        ..Settings::default()
    };
    let gpu = FakeBackend::new(clock.clone(), journal, settings.into(), 2, LATENCY, faults);
    let heap = gpu.create_heap(POOL, 1 << 20).unwrap();
    Rig {
        clock,
        log,
        gpu,
        heap,
    }
}

impl Rig {
    fn place(&self, offset: u64) -> PlacementId {
        let bytes = 8192;
        let heap = self.heap;
        let placement = Placement {
            heap,
            offset,
            bytes,
            token: 0,
        };
        self.gpu.place(&placement).unwrap()
    }

    fn submit(&self, queue: QueueId, placement: PlacementId, kind: AccessKind) {
        let accesses = &[Access { placement, kind }];
        self.gpu
            .submit(queue, &Work { accesses, token: 0 })
            .unwrap();
    }

    fn stale(&self) -> Vec<StaleCause> {
        let log = self.log.0.lock().unwrap();
        let cause = |e: &Event| match e.what {
            Observed::Op(BackendOp::StaleRead { cause, .. }) => Some(cause),
            _ => None,
        };
        log.iter().filter_map(cause).collect()
    }

    /// For each write that did not wait for a read: where it was, and the read.
    /// Writes that do not wait for earlier work, and that work.
    fn unordered(&self) -> Vec<([(QueueId, u64); 2], Earlier)> {
        let log = self.log.0.lock().unwrap();
        let pair = |e: &Event| match e.what {
            Observed::Op(BackendOp::UnorderedWrite {
                queue,
                point,
                other,
                other_at,
                earlier,
                ..
            }) => Some(([(queue, point), (other, other_at)], earlier)),
            _ => None,
        };
        log.iter().filter_map(pair).collect()
    }
}

#[test]
fn fences_are_reached_in_order_and_on_time() {
    let r = rig(FaultPlan::default());
    let p = r.place(0);
    r.submit(A, p, AccessKind::WriteAll);
    r.gpu.signal(A, 1).unwrap();
    r.clock.advance_to(LATENCY / 2);
    // Faster than the work before it, but cannot overtake it.
    r.gpu.set_latency(A, 1);
    r.submit(A, p, AccessKind::Read);
    r.gpu.signal(A, 2).unwrap();
    assert_eq!(r.gpu.completed(A), Ok(0));
    r.clock.advance_to(LATENCY - 1);
    assert_eq!(r.gpu.completed(A), Ok(0));
    r.clock.advance_to(LATENCY);
    assert_eq!(r.gpu.completed(A), Ok(2));
    assert_eq!(r.gpu.completed(B), Ok(0));
}

#[test]
fn waiting_moves_the_virtual_clock() {
    let r = rig(FaultPlan::default());
    r.submit(A, r.place(0), AccessKind::Touch);
    r.gpu.signal(A, 7).unwrap();
    r.gpu.wait(A, 5).unwrap();
    assert_eq!(r.clock.now(), LATENCY);
    assert_eq!(r.gpu.wait(A, 8), Err(BackendError::NotSignaled));
}

#[test]
fn reading_what_somebody_else_wrote_is_stale() {
    let r = rig(FaultPlan::default());
    let old = r.place(0);
    r.submit(A, old, AccessKind::Read); // fresh heaps are zero
    r.submit(A, old, AccessKind::WriteAll);
    r.gpu.unplace(old).unwrap();
    let new = r.place(4096); // shares only its first unit
    r.submit(A, new, AccessKind::WritePart); // does not help
    r.submit(A, new, AccessKind::Read);
    assert_eq!(r.stale(), [StaleCause::OldContents { written_by: old }]);
    r.gpu.copy_zeros(A, r.heap, 4096, 8192).unwrap();
    r.submit(A, new, AccessKind::Read);
    r.submit(A, new, AccessKind::WritePart);
    r.submit(A, new, AccessKind::Read);
    assert_eq!(r.stale().len(), 1);
}

#[test]
fn a_write_is_visible_after_a_queue_wait() {
    let r = rig(FaultPlan::default());
    let p = r.place(0);
    r.submit(B, p, AccessKind::WriteAll);
    r.gpu.signal(B, 1).unwrap();
    r.submit(A, p, AccessKind::Read);
    assert_eq!(r.stale(), [StaleCause::NotVisible { queue: B, point: 1 }]);
    r.gpu.queue_wait(A, B, 1).unwrap();
    r.submit(A, p, AccessKind::Read);
    assert_eq!(r.stale().len(), 1);
}

#[test]
fn a_write_is_visible_after_the_cpu_saw_the_fence() {
    let r = rig(FaultPlan::default());
    let p = r.place(0);
    r.submit(B, p, AccessKind::WriteAll);
    r.gpu.signal(B, 1).unwrap();
    // The time has passed, but nobody has looked.
    r.clock.advance_to(LATENCY);
    r.submit(A, p, AccessKind::Read);
    assert_eq!(r.stale().len(), 1);
    r.gpu.completed(B).unwrap();
    r.submit(A, p, AccessKind::Read);
    assert_eq!(r.stale().len(), 1);
}

#[test]
fn a_write_has_to_wait_for_reads_on_other_queues() {
    for write in [AccessKind::WriteAll, AccessKind::WritePart] {
        let r = rig(FaultPlan::default());
        let p = r.place(0);
        r.submit(A, p, AccessKind::Read);
        r.submit(A, p, AccessKind::Read);
        r.submit(B, p, AccessKind::Read);
        r.submit(B, r.place(8192), write); // something else
        assert!(r.unordered().is_empty());
        // Its own queue is in order, the other one is not.
        r.submit(B, p, write);
        assert_eq!(r.unordered(), [([(B, 3), (A, 2)], Earlier::Reads)]);
        // That does not hide the reads from later writes.
        r.submit(B, p, write);
        assert_eq!(r.unordered().len(), 2);
        r.gpu.signal(A, 1).unwrap();
        r.gpu.queue_wait(B, A, 1).unwrap();
        r.submit(B, p, write);
        assert_eq!(r.unordered().len(), 2);
        assert!(r.stale().is_empty());
    }
}

/// No read is needed to notice it, and a write on the reader's own queue does not hide
/// anything.
#[test]
fn a_write_has_to_wait_for_writes_on_other_queues() {
    for write in [AccessKind::WriteAll, AccessKind::WritePart] {
        let r = rig(FaultPlan::default());
        let p = r.place(0);
        r.submit(B, p, AccessKind::Read);
        r.gpu.signal(B, 1).unwrap();
        r.submit(B, p, write);
        // Only for the read.
        r.gpu.queue_wait(A, B, 1).unwrap();
        r.submit(A, p, write);
        assert_eq!(r.unordered(), [([(A, 1), (B, 2)], Earlier::Writes)]);
        r.gpu.signal(B, 2).unwrap();
        r.gpu.queue_wait(A, B, 2).unwrap();
        r.submit(A, p, write);
        assert_eq!(r.unordered().len(), 1);
    }
    // Every one of these begins while the one before may still go on.
    let r = rig(FaultPlan::default());
    let p = r.place(0);
    for queue in [A, B, A] {
        r.submit(queue, p, AccessKind::WriteAll);
    }
    let early = [[(B, 1), (A, 1)], [(A, 2), (B, 1)]];
    assert_eq!(r.unordered(), early.map(|both| (both, Earlier::Writes)));
    // Something else was here before, and a partial write leaves some of it.
    let r = rig(FaultPlan::default());
    let old = r.place(0);
    r.submit(A, old, AccessKind::WriteAll);
    r.gpu.signal(A, 1).unwrap();
    r.gpu.wait(A, 1).unwrap();
    r.gpu.unplace(old).unwrap();
    let p = r.place(0);
    r.submit(A, p, AccessKind::WritePart);
    r.submit(B, p, AccessKind::WriteAll);
    assert_eq!(r.unordered(), [([(B, 1), (A, 2)], Earlier::Writes)]);
    // The latest write of each queue counts.
    let r = rig(FaultPlan::default());
    r.gpu.copy_zeros(A, r.heap, 4096, 4096).unwrap();
    r.gpu.copy_zeros(A, r.heap, 0, 4096).unwrap();
    r.submit(B, r.place(0), AccessKind::WriteAll);
    assert_eq!(r.unordered(), [([(B, 1), (A, 2)], Earlier::Writes)]);
    // Zeros are written, too.
    let r = rig(FaultPlan::default());
    r.gpu.copy_zeros(A, r.heap, 0, 8192).unwrap();
    r.submit(B, r.place(0), AccessKind::WriteAll);
    assert_eq!(r.unordered(), [([(B, 1), (A, 1)], Earlier::Writes)]);
}

#[test]
fn a_write_may_follow_reads_after_a_wait_or_a_fence() {
    let r = rig(FaultPlan::default());
    let p = r.place(0);
    r.submit(A, p, AccessKind::Read);
    r.gpu.signal(A, 1).unwrap();
    r.gpu.queue_wait(B, A, 1).unwrap();
    r.submit(B, p, AccessKind::WriteAll);
    r.gpu.signal(B, 1).unwrap();
    r.gpu.queue_wait(A, B, 1).unwrap();
    r.submit(A, p, AccessKind::Read);
    r.gpu.signal(A, 2).unwrap();
    r.gpu.wait(A, 2).unwrap();
    r.submit(B, p, AccessKind::WritePart);
    assert!(r.unordered().is_empty());
    // A new resource in the same place has nothing to do with old reads.
    r.submit(A, p, AccessKind::Read);
    r.gpu.unplace(p).unwrap();
    r.submit(B, r.place(0), AccessKind::WriteAll);
    assert!(r.unordered().is_empty());
}

#[test]
fn zeros_that_race_with_a_write_do_not_count() {
    let r = rig(FaultPlan::default());
    let old = r.place(0);
    r.submit(B, old, AccessKind::WriteAll);
    r.gpu.copy_zeros(A, r.heap, 0, 8192).unwrap(); // B may write after this
    let new = r.place(0);
    r.submit(A, new, AccessKind::Read);
    assert_eq!(r.stale(), [StaleCause::OldContents { written_by: old }]);
}

#[test]
fn a_failed_signal_leaves_the_work_running() {
    let r = rig(FaultPlan {
        failing_calls: vec![FailCall {
            call: Call::Signal,
            nth: 0,
            error: BackendError::Failed,
        }],
        ..FaultPlan::default()
    });
    r.submit(A, r.place(0), AccessKind::Touch);
    assert_eq!(r.gpu.signal(A, 1), Err(BackendError::Failed));
    r.clock.advance_to(10 * LATENCY);
    assert_eq!(r.gpu.completed(A), Ok(0));
    // The queue is idle, so it reaches this one at once.
    r.gpu.signal(A, 2).unwrap();
    assert_eq!(r.gpu.completed(A), Ok(2));
}

#[test]
fn a_late_queue_does_not_delay_the_other() {
    let late = LateFence {
        queue: A,
        from: 0,
        until: 1,
        extra: 50 * LATENCY,
    };
    let r = rig(FaultPlan {
        late_fences: vec![late],
        ..FaultPlan::default()
    });
    for queue in [A, B] {
        r.submit(queue, r.place(0), AccessKind::Touch);
        r.gpu.signal(queue, 1).unwrap();
    }
    r.clock.advance_to(LATENCY);
    assert_eq!((r.gpu.completed(A), r.gpu.completed(B)), (Ok(0), Ok(1)));
    r.clock.advance_to(51 * LATENCY);
    assert_eq!(r.gpu.completed(A), Ok(1));
}

#[test]
fn memory_runs_out() {
    let r = rig(FaultPlan::default());
    let oom = Err(BackendError::OutOfMemory);
    assert_eq!(r.gpu.create_heap(POOL, 1 << 30), oom);
    assert_eq!(r.gpu.free_memory(POOL), Ok((1 << 30) - (1 << 20)));
    r.gpu.refuse_memory([MemoryRefusal {
        from: 10,
        until: 20,
        pool: Some(POOL),
        at_least: 4096,
    }]);
    r.clock.advance_to(10);
    assert_eq!(r.gpu.free_memory(PoolId(1)), Ok(1 << 20));
    assert_eq!(r.gpu.create_heap(POOL, 4096), oom);
    assert!(r.gpu.create_heap(POOL, 4095).is_ok());
    r.clock.advance_to(20);
    assert!(r.gpu.create_heap(POOL, 4096).is_ok());
    assert!(r.gpu.create_heap(PoolId(1), 1 << 20).is_ok());
    assert_eq!(r.gpu.create_heap(PoolId(1), 1), oom);
}

#[test]
fn wrong_use_is_an_error() {
    let r = rig(FaultPlan::default());
    let invalid = |e: Result<(), BackendError>| e == Err(BackendError::Invalid);
    let p = r.place(0);
    assert!(invalid(r.gpu.destroy_heap(r.heap)));
    r.gpu.unplace(p).unwrap();
    assert!(invalid(r.gpu.unplace(p)));
    r.gpu.destroy_heap(r.heap).unwrap();
    assert!(invalid(r.gpu.destroy_heap(r.heap)));
    assert_eq!(r.gpu.signal(QueueId(2), 1), Err(BackendError::Invalid));
    let nowhere = r.gpu.create_heap(PoolId(2), 1);
    assert_eq!(nowhere, Err(BackendError::Invalid));
}
