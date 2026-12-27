//! Event streams written by hand.
#![allow(dead_code)] // no test uses everything

use std::cell::{Cell, RefCell};
use ugv_core::{
    Access, AccessKind, BackendOp, CallId, Event, Observed, Observer, PlacementId, QueuePoints,
    Stage,
};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::{
    HeapId, Input, Outcome, PoolId, QueueId, ResourceId, Snapshot, SubmissionId, UseKind,
};

pub const MS: u64 = 1_000_000;
pub const HEAP: HeapId = HeapId(1);
pub const Q0: QueueId = QueueId(0);
pub const Q1: QueueId = QueueId(1);

pub fn points(values: [u64; 2]) -> QueuePoints {
    values.to_vec()
}

pub struct Script {
    pub judge: Judge,
    index: Cell<u64>,
    at: Cell<u64>,
    calls: Cell<u64>,
    /// The calls that did not return yet. The last one is where things happen.
    open: RefCell<Vec<CallId>>,
}

impl Script {
    pub fn with(config: JudgeConfig) -> Self {
        Self {
            judge: Judge::new(config),
            index: Cell::new(0),
            at: Cell::new(0),
            calls: Cell::new(0),
            open: RefCell::default(),
        }
    }

    /// Every resource must be reclaimed within 100 ms. Heap 1 of 1 MiB exists.
    pub fn new() -> Self {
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

    pub fn add(&self, what: Observed) {
        if let Observed::Begin(_) = what {
            self.calls.set(self.calls.get() + 1);
            self.open.borrow_mut().push(CallId(self.calls.get()));
        }
        let call = self.open.borrow().last().copied();
        if let Observed::End(_) = what {
            self.open.borrow_mut().pop();
        }
        self.add_in(call, what);
    }

    fn add_in(&self, call: Option<CallId>, what: Observed) {
        let index = self.index.replace(self.index.get() + 1);
        self.judge.observe(&Event {
            index,
            at_ns: self.at.get(),
            seq: index,
            call,
            what,
        });
    }

    /// A call begins on a thread of its own and stays open.
    pub fn begin(&self, stage: Stage) -> CallId {
        self.add(Observed::Begin(stage));
        CallId(self.calls.get())
    }

    /// The same for an input.
    pub fn begin_told(&self, input: Input) -> CallId {
        let call = self.begin(Stage::Input);
        self.add(Observed::Input(input));
        call
    }

    /// The next things happen in this call, until another one is chosen or begins.
    pub fn go_on(&self, call: CallId) -> &Self {
        let mut open = self.open.borrow_mut();
        let at = open.iter().position(|c| *c == call);
        let call = open.remove(at.expect("the call is open"));
        open.push(call);
        self
    }

    /// The call returns, whatever others are open.
    pub fn end(&self, call: CallId, stage: Stage) {
        self.go_on(call).add(Observed::End(stage));
    }

    /// Something happens on a thread that no call came from.
    pub fn elsewhere(&self, op: BackendOp) {
        self.add_in(None, Observed::Op(op));
    }

    pub fn op(&self, op: BackendOp) {
        self.add(Observed::Op(op));
    }

    pub fn report(&self, outcome: Outcome) {
        self.add(Observed::Outcome(outcome));
    }

    pub fn call(&self, run: impl FnOnce(&Self)) {
        self.stage(Stage::Input, run);
    }

    /// The application does something, and the code does `run` about it.
    pub fn told(&self, input: Input, run: impl FnOnce(&Self)) {
        self.stage(Stage::Input, |s| {
            s.add(Observed::Input(input));
            run(s);
        });
    }

    pub fn pin(&self, id: u64) {
        self.told(pinned(id), |_| {});
    }

    pub fn unpin(&self, id: u64) {
        let id = ResourceId(id);
        self.told(Input::Unpinned { id }, |_| {});
    }

    pub fn stage(&self, stage: Stage, run: impl FnOnce(&Self)) {
        self.add(Observed::Begin(stage));
        run(self);
        self.add(Observed::End(stage));
    }

    pub fn wait(&self, ms: u64) {
        self.at.set(self.at.get() + ms * MS);
    }

    /// Idles with maintenance steps.
    pub fn idle(&self, ms: u64) {
        for _ in 0..ms / 10 {
            self.wait(10);
            self.stage(Stage::Maintain, |_| {});
        }
    }

    pub fn place(&self, id: u64, offset: u64, bytes: u64) {
        self.op(BackendOp::Placed {
            placement: PlacementId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    pub fn unplace(&self, id: u64) {
        let placement = PlacementId(id);
        self.op(BackendOp::Unplaced { placement });
    }

    pub fn submit(&self, queue: QueueId, point: u64, id: u64, kind: AccessKind, after: [u64; 2]) {
        let placement = PlacementId(id);
        self.op(BackendOp::Submitted {
            queue,
            point,
            accesses: vec![Access { placement, kind }],
            after: points(after),
        });
    }

    pub fn zero(&self, queue: QueueId, point: u64, offset: u64, bytes: u64, after: [u64; 2]) {
        self.op(BackendOp::ZerosCopied {
            queue,
            point,
            heap: HEAP,
            offset,
            bytes,
            after: points(after),
        });
    }

    pub fn reached(&self, queue: QueueId, point: u64) {
        let value = point;
        self.op(BackendOp::FenceReached {
            queue,
            value,
            point,
            at_ns: self.at.get(),
        });
    }

    pub fn known(&self, queue: QueueId, finished: [u64; 2]) {
        self.op(BackendOp::FenceObserved {
            queue,
            value: 1,
            finished: points(finished),
        });
    }

    pub fn slot(&self, id: u64, offset: u64, bytes: u64) {
        self.report(Outcome::SlotAllocated {
            resource: ResourceId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    pub fn free(&self, id: u64, offset: u64, bytes: u64) {
        self.report(Outcome::SlotFreed {
            resource: ResourceId(id),
            heap: HEAP,
            offset,
            bytes,
        });
    }

    pub fn ended(&self, id: u64) {
        let resource = ResourceId(id);
        self.report(Outcome::ResourceEnded { resource });
    }

    pub fn revived(&self, id: u64) {
        let resource = ResourceId(id);
        self.report(Outcome::ResourceRevived { resource });
    }

    pub fn figures(&self, heap_bytes: u64, dead_bytes: u64, free_bytes: u64) {
        self.report(Outcome::Snapshot(Snapshot {
            streamed_bytes: 0,
            heap_bytes,
            dead_bytes,
            free_bytes,
        }));
    }

    pub fn verdict(&self) -> Verdict {
        self.judge.verdict()
    }

    pub fn times(&self, rule: Rule) -> u64 {
        match self.verdict().status(rule) {
            Some(Status::Broken { times }) => *times,
            _ => 0,
        }
    }

    #[track_caller]
    pub fn passed(&self, rule: Rule) {
        let verdict = self.verdict();
        let status = verdict.status(rule);
        assert!(
            matches!(status, Some(Status::Passed { .. })),
            "{status:?} {:#?}",
            verdict.violations
        );
    }

    #[track_caller]
    pub fn clean(&self) {
        assert_eq!(self.verdict().violations, []);
    }

    #[track_caller]
    pub fn skipped(&self, rule: Rule) -> &'static str {
        match self.verdict().status(rule) {
            Some(Status::Skipped { why }) => why,
            other => panic!("{other:?}"),
        }
    }
}

pub fn pinned(id: u64) -> Input {
    Input::Pinned { id: ResourceId(id) }
}

pub fn released(id: u64) -> Input {
    Input::Released { id: ResourceId(id) }
}

/// Resource 1 has been used by work that the code knows to be finished.
pub fn one_in_use() -> Script {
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

pub fn free_one(s: &Script) {
    s.free(1, 0, 4096);
    s.unplace(1);
}

pub fn viewed(id: u64) -> Input {
    Input::FirstUse {
        id: ResourceId(id),
        queue: Q0,
        kind: UseKind::View,
        list: None,
    }
}

pub fn submitted(queue: QueueId) -> Input {
    let submission = SubmissionId(9);
    Input::Submitted {
        queue,
        submission,
        list: None,
    }
}

/// Resource 1 is in use, and more work with it has been recorded for queue 0.
pub fn one_recorded() -> Script {
    let s = one_in_use();
    s.told(viewed(1), |_| {});
    s
}

/// The code submits something else.
pub fn submit_other(s: &Script) {
    s.place(9, 1 << 19, 4096);
    s.submit(Q0, 2, 9, AccessKind::WriteAll, [0, 0]);
}
