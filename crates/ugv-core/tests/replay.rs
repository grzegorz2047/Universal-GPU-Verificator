//! Replay: repeatable, and usable with code that knows nothing of `ugv`'s types
//! for resources.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use ugv_core::live::{LiveConfig, SystemClock, run_and_record, settings};
use ugv_core::*;
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::*;

const MS: Nanos = 1_000_000;

/// The simplest code there is: a heap for every resource, and it waits for the
/// GPU before it frees one.
struct Naive {
    harness: Harness,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    sizes: BTreeMap<ResourceId, (PoolId, u64)>,
    slots: BTreeMap<ResourceId, (HeapId, PlacementId, u64)>,
    work: BTreeMap<(QueueId, Option<ListId>), Vec<Access>>,
    signaled: BTreeMap<QueueId, u64>,
}

impl Naive {
    fn build(harness: Harness) -> Box<dyn Subject> {
        let state = Mutex::default();
        Box::new(Self { harness, state })
    }

    fn free(&self, state: &mut State, id: ResourceId) {
        let Some((heap, placement, _)) = state.slots.remove(&id) else {
            return;
        };
        let gpu = &self.harness.backend;
        for list in state.work.values_mut() {
            list.retain(|a| a.placement != placement);
        }
        for (&queue, &value) in &state.signaled {
            gpu.wait(queue, value).unwrap();
        }
        gpu.unplace(placement).unwrap();
        gpu.destroy_heap(heap).unwrap();
    }

    fn slot(&self, state: &mut State, id: ResourceId) -> Option<PlacementId> {
        if let Some((_, placement, _)) = state.slots.get(&id) {
            return Some(*placement);
        }
        let (pool, bytes) = *state.sizes.get(&id)?;
        let heap = self.harness.backend.create_heap(pool, bytes).ok()?;
        let placement = Placement {
            heap,
            offset: 0,
            bytes,
            token: 0,
        };
        let placement = self.harness.backend.place(&placement).unwrap();
        state.slots.insert(id, (heap, placement, bytes));
        Some(placement)
    }
}

impl Subject for Naive {
    fn input(&self, input: &Input) {
        let state = &mut *self.state.lock().unwrap();
        let (id, list, kind) = match *input {
            Input::ResourceCreated { id, desc } => {
                state.sizes.insert(id, (desc.pool, desc.bytes));
                return;
            }
            Input::Covered { id, .. } | Input::Released { id } => return self.free(state, id),
            Input::WholeUpload { id, queue, list } => (id, (queue, list), AccessKind::WriteAll),
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Barrier => AccessKind::Touch,
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                };
                (id, (queue, list), kind)
            }
            Input::Discarded { queue, list } => {
                state.work.remove(&(queue, list));
                return;
            }
            Input::Submitted { queue, list, .. } => {
                // The work stays there, in case it is submitted again.
                let accesses = &state.work.get(&(queue, list)).cloned().unwrap_or_default()[..];
                if list.is_none() {
                    state.work.remove(&(queue, list));
                }
                let gpu = &self.harness.backend;
                // Every queue waits for everything on the others.
                for (&on, &value) in &state.signaled {
                    gpu.queue_wait(queue, on, value).unwrap();
                }
                gpu.submit(queue, &Work { accesses, token: 0 }).unwrap();
                let value = state.signaled.entry(queue).or_default();
                *value += 1;
                return gpu.signal(queue, *value).unwrap();
            }
            _ => return,
        };
        if let Some(placement) = self.slot(state, id) {
            state
                .work
                .entry(list)
                .or_default()
                .push(Access { placement, kind });
        }
    }

    fn maintain(&self) {}

    fn memory(&self) -> MemoryReport {
        let slots = &self.state.lock().unwrap().slots;
        MemoryReport {
            heap_bytes: slots.values().map(|s| s.2).sum(),
            ..MemoryReport::default()
        }
    }

    fn finish(&self) {
        let state = &mut *self.state.lock().unwrap();
        for id in state.slots.keys().copied().collect::<Vec<_>>() {
            self.free(state, id);
        }
    }
}

#[derive(Default)]
struct Totals(Mutex<BTreeMap<String, u64>>);

impl Observer for Totals {
    fn observe(&self, event: &Event) {
        if let Observed::Op(op) = &event.what {
            let name = format!("{op:?}");
            let name = name.split([' ', '{']).next().unwrap().to_owned();
            *self.0.lock().unwrap().entry(name).or_default() += 1;
        }
    }
}

#[test]
fn a_replay_repeats_itself() {
    let trace = streaming(Streaming::quick(5));
    let run = |profile| {
        let config = ReplayConfig {
            faults: FaultPlan::seeded(profile, 5, 1, 6_000_000_000),
            ..ReplayConfig::default()
        };
        replay(&trace, &config, &Naive::build, &[]).unwrap()
    };
    let first = run(Profile::None);
    assert_eq!(first, run(Profile::None));
    assert_eq!(first.snapshots.len(), 4);
    assert_ne!(first.digest, run(Profile::LateFence).digest);
}

#[test]
fn a_workload_does_what_it_promises() {
    let totals = Arc::new(Totals::default());
    let watch: [Arc<dyn Observer>; 1] = [totals.clone()];
    let trace = streaming(Streaming::quick(1));
    replay(&trace, &ReplayConfig::default(), &Naive::build, &watch).unwrap();
    let totals = totals.0.lock().unwrap();
    assert!(totals["HeapCreated"] > 1_500, "{totals:?}");
    assert_eq!(totals["HeapCreated"], totals["HeapDestroyed"]);
    assert!(totals["Failed"] > 0, "no memory pressure: {totals:?}");
    // One heap per resource and complete waits: nothing to complain about.
    assert!(!totals.contains_key("StaleRead"), "{totals:?}");
}

#[test]
fn a_panic_is_reported_with_its_place() {
    struct Bad;
    impl Subject for Bad {
        fn input(&self, input: &Input) {
            assert!(
                !matches!(input, Input::Submitted { .. }),
                "no submissions please"
            );
        }
        fn maintain(&self) {}
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let trace = streaming(Streaming::quick(1));
    let error = replay(&trace, &ReplayConfig::default(), &|_| Box::new(Bad), &[]).unwrap_err();
    let ReplayError::Panicked { seq, message } = error else {
        panic!("{error}")
    };
    assert_eq!(message, "no submissions please");
    let at = trace.records().iter().find(|r| r.seq == seq).unwrap();
    assert!(matches!(at.what, Input::Submitted { .. }));
}

#[test]
fn a_forced_switch_runs_maintenance_on_another_thread() {
    struct Pointed {
        points: SyncPoints,
        seen: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    }
    impl Subject for Pointed {
        fn input(&self, _: &Input) {
            self.points.hit("here");
        }
        fn maintain(&self) {
            self.points.hit("ignored during a switch");
            self.seen.lock().unwrap().push(std::thread::current().id());
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let make = |h: Harness| -> Box<dyn Subject> {
        let (points, seen) = (h.points, seen.clone());
        Box::new(Pointed { points, seen })
    };
    // The least that can be replayed, and enough hits.
    let file = r#"{"ugv":1}
        {"type":"resource-created","id":1,"desc":{"bytes":4096}}
        {"type":"first-use","id":1,"queue":0,"kind":"view"}
        {"type":"submitted","queue":0,"submission":1}"#;
    let pinned = "\n{\"type\":\"pinned\",\"id\":1}".repeat(7);
    let trace = Recording::read(format!("{file}{pinned}").as_bytes())
        .unwrap()
        .inputs;
    let config = ReplayConfig {
        settle_ns: 0,
        faults: FaultPlan {
            switches: vec![Switch {
                point: Some("here"),
                first: 2,
                every: 4,
                inputs: 0,
            }],
            ..FaultPlan::default()
        },
        ..ReplayConfig::default()
    };
    replay(&trace, &config, &make, &[]).unwrap();
    // Hits 3 and 7 of 10. Without the feature, the points are not there at all.
    let expected = if cfg!(feature = "sync-points") { 2 } else { 0 };
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), expected);
    assert!(!seen.contains(&std::thread::current().id()));
}

/// At a point inside a maintenance step, another thread delivers the next inputs:
/// in order, at their own times, each once, and none beyond the next step.
#[test]
fn a_forced_switch_delivers_inputs_during_maintenance() {
    type Seen = Vec<(&'static str, u64, bool)>;
    struct Pointed {
        clock: Arc<dyn Clock>,
        points: SyncPoints,
        seen: Arc<Mutex<Seen>>,
        test: std::thread::ThreadId,
    }
    impl Pointed {
        fn note(&self, what: &'static str) {
            let here = std::thread::current().id() == self.test;
            let mut seen = self.seen.lock().unwrap();
            seen.push((what, self.clock.now() / MS, here));
        }
    }
    impl Subject for Pointed {
        fn input(&self, input: &Input) {
            self.note(match input {
                Input::Pinned { .. } => "pin",
                Input::Unpinned { .. } => "unpin",
                _ => "other",
            });
            self.points.hit("ignored during a switch");
        }
        fn maintain(&self) {
            self.note("decide");
            self.points.hit("decided");
            self.note("act");
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let file = r#"{"ugv":1}
        {"t":0,"type":"resource-created","id":1,"desc":{"bytes":4096}}
        {"t":0,"type":"first-use","id":1,"queue":0,"kind":"view"}
        {"t":0,"type":"submitted","queue":0,"submission":1}
        {"t":12000000,"type":"pinned","id":1}
        {"t":13000000,"type":"unpinned","id":1}
        {"t":14000000,"type":"pinned","id":1}
        {"t":21000000,"type":"unpinned","id":1}"#;
    let trace = Recording::read(file.as_bytes()).unwrap().inputs;
    let run = |inputs| {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let make = |h: Harness| -> Box<dyn Subject> {
            Box::new(Pointed {
                clock: h.clock,
                points: h.points,
                seen: seen.clone(),
                test: std::thread::current().id(),
            })
        };
        let config = ReplayConfig {
            settle_ns: 0,
            faults: FaultPlan {
                switches: vec![Switch {
                    point: Some("decided"),
                    first: 0,
                    every: 1,
                    inputs,
                }],
                ..FaultPlan::default()
            },
            ..ReplayConfig::default()
        };
        let summary = replay(&trace, &config, &make, &[]).unwrap();
        assert_eq!((summary.inputs, summary.steps), (7, 2));
        let seen = seen.lock().unwrap().clone();
        seen[3..].to_vec()
    };
    if !cfg!(feature = "sync-points") {
        assert_eq!(run(2)[1], ("act", 10, true));
        return;
    }
    // The next step is due at 20 ms, and again at 30 ms.
    let all = [
        ("decide", 10, true),
        ("pin", 12, false),
        ("unpin", 13, false),
        ("pin", 14, false),
        ("act", 14, true),
        ("decide", 20, true),
        ("unpin", 21, false),
        ("act", 21, true),
    ];
    assert_eq!(run(100), all);
    let two = [
        ("decide", 10, true),
        ("pin", 12, false),
        ("unpin", 13, false),
        ("act", 13, true),
        ("pin", 14, true),
    ];
    assert_eq!(run(2)[..5], two);
}

#[test]
fn a_live_run_can_be_recorded_and_replayed() {
    let script = streaming(Streaming {
        duration_ms: 600,
        small: 200,
        large: 1,
        ..Streaming::quick(2)
    });
    let recorder =
        Arc::new(Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES).unwrap());
    let config = LiveConfig {
        snapshot_ns: 200_000_000,
        ..LiveConfig::default()
    };
    run_and_record(&script, config, &Naive::build, &recorder).unwrap();
    let file = recorder.finish().unwrap().unwrap();
    let recording = Recording::read(&file[..]).unwrap();
    assert_eq!(recording.inputs.dropped(), 0);
    let count =
        |t: &InputTrace, f: fn(&Input) -> bool| t.records().iter().filter(|r| f(&r.what)).count();
    let submitted = |i: &Input| matches!(i, Input::Submitted { .. });
    assert_eq!(
        count(&recording.inputs, submitted),
        count(&script, submitted)
    );
    assert!(recording.outcomes.snapshots().len() >= 2);
    replay(
        &recording.inputs,
        &ReplayConfig::default(),
        &Naive::build,
        &[],
    )
    .unwrap();
}

/// A request for memory was granted less than a millisecond after another one was refused,
/// and between two that were. The refusals alone do not show that.
#[test]
fn requests_for_heaps_can_be_answered_as_they_were() {
    let text = r#"{"ugv":1}
        {"t":0,"type":"resource-created","id":1,"desc":{"bytes":4096}}
        {"t":0,"type":"resource-created","id":2,"desc":{"bytes":4096}}
        {"t":0,"type":"resource-created","id":3,"desc":{"bytes":4096}}
        {"t":10000000,"type":"first-use","id":1,"queue":0,"kind":"view"}
        {"t":10000000,"type":"out-of-memory","pool":0,"requested_bytes":4096}
        {"t":10300000,"type":"first-use","id":2,"queue":0,"kind":"view"}
        {"t":20000000,"type":"first-use","id":3,"queue":0,"kind":"view"}
        {"t":20000000,"type":"out-of-memory","pool":0,"requested_bytes":4096}
        {"t":50000000,"type":"submitted","queue":0,"submission":1}"#;
    let inputs = Recording::read(text.as_bytes()).unwrap().inputs;
    let request = |seq, refused| HeapRequest {
        seq,
        pool: PoolId(0),
        bytes: 4096,
        refused,
    };
    let recorded = vec![request(4, true), request(5, false), request(7, true)];
    #[derive(Default)]
    struct Created(Mutex<Vec<Nanos>>);
    impl Observer for Created {
        fn observe(&self, event: &Event) {
            if let Observed::Op(BackendOp::HeapCreated { .. }) = event.what {
                self.0.lock().unwrap().push(event.at_ns);
            }
        }
    }
    let created = |heap_requests| {
        let created = Arc::new(Created::default());
        let watch: [Arc<dyn Observer>; 1] = [created.clone()];
        let config = ReplayConfig {
            heap_requests,
            ..ReplayConfig::default()
        };
        replay(&inputs, &config, &Naive::build, &watch).unwrap();
        created.0.lock().unwrap().clone()
    };
    assert_eq!(created(Some(recorded)), [10_300_000]);
    // Other code can ask at any time, so the refusals make a period.
    assert!(created(None).is_empty());
}

/// A live run hands command lists that are submitted together to the GPU one after the
/// other. If a thread is held in between, the first one is finished long before the second
/// one, and the recording and its replay show that.
#[test]
fn lists_that_are_submitted_together_can_be_finished_one_by_one() {
    struct Held(Harness);
    impl Subject for Held {
        fn input(&self, input: &Input) {
            if let Input::Submitted { queue, list, .. } = *input {
                let list = list.map_or(0, ListId::number);
                if list == 2 {
                    let clock = &self.0.clock;
                    clock.sleep_until(clock.now() + 50 * MS);
                }
                let work = Work {
                    accesses: &[],
                    token: 0,
                };
                self.0.backend.submit(queue, &work).unwrap();
                self.0.backend.signal(queue, list).unwrap();
            }
        }
        fn maintain(&self) {
            let _ = self.0.backend.completed(QueueId(0));
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    /// When fences are reached.
    #[derive(Default)]
    struct Reached(Mutex<Vec<(u64, Nanos)>>);
    impl Observer for Reached {
        fn observe(&self, event: &Event) {
            if let Observed::Op(BackendOp::FenceReached { value, at_ns, .. }) = event.what {
                self.0.lock().unwrap().push((value, at_ns));
            }
        }
    }

    let text = r#"{"ugv":1}
        {"t":0,"type":"resource-created","id":1,"desc":{"bytes":4096}}
        {"t":0,"type":"first-use","id":1,"queue":0,"kind":"view","list":1}
        {"t":0,"type":"first-use","id":1,"queue":0,"kind":"view","list":2}
        {"t":0,"type":"submitted","queue":0,"submission":7,"list":1}
        {"t":0,"type":"submitted","queue":0,"submission":7,"list":2}
        {"t":10000000,"type":"fence-completed","queue":0,"submission":7,"delay_ns":10000000}
        {"t":200000000,"type":"released","id":1}"#;
    let script = Recording::read(text.as_bytes()).unwrap().inputs;
    let recorder =
        Arc::new(Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES).unwrap());
    let build = |harness: Harness| -> Box<dyn Subject> { Box::new(Held(harness)) };
    run_and_record(&script, LiveConfig::default(), &build, &recorder).unwrap();
    let file = recorder.finish().unwrap().unwrap();
    let recorded = Recording::read(&file[..]).unwrap().inputs;
    let finished = recorded.records().iter().filter_map(|r| match r.what {
        Input::FenceCompleted { submission, .. } => Some((submission.0, r.at_ns)),
        _ => None,
    });
    let finished: Vec<_> = finished.collect();
    let [(7, first), (7, second)] = finished[..] else {
        panic!("{finished:?}");
    };
    assert!(second > first + 30 * MS, "{finished:?}");

    // Without the pause, but with the times of the recording.
    let unheld = |mut harness: Harness| -> Box<dyn Subject> {
        harness.clock = Arc::new(VirtualClock::new());
        Box::new(Held(harness))
    };
    let reached = Arc::new(Reached::default());
    let watch: [Arc<dyn Observer>; 1] = [reached.clone()];
    replay(&recorded, &ReplayConfig::default(), &unheld, &watch).unwrap();
    assert_eq!(*reached.0.lock().unwrap(), [(1, first), (2, second)]);
}

#[test]
fn a_recording_without_uses_cannot_be_replayed() {
    let file = include_bytes!("../../../docs/format-examples/minimal.jsonl");
    let inputs = Recording::read(&file[..]).unwrap().inputs;
    let error = replay(&inputs, &ReplayConfig::default(), &Naive::build, &[]).unwrap_err();
    assert_eq!(error, ReplayError::Missing(Content::Resources));
}

#[test]
fn too_many_queues_are_refused_and_not_ignored() {
    let with_queue = |queue: u32| {
        let text = format!(
            "{{\"ugv\":1}}\n{{\"type\":\"submitted\",\"queue\":{queue},\"submission\":1}}\n\
             {{\"type\":\"end\"}}\n"
        );
        Recording::read(text.as_bytes()).unwrap()
    };
    assert!(play_back(&with_queue(1023), &[]).is_ok());
    for queue in [1024, u32::MAX] {
        let recording = with_queue(queue);
        assert_eq!(play_back(&recording, &[]), Err(ReplayError::TooManyQueues));
        let error = replay(
            &recording.inputs,
            &ReplayConfig::default(),
            &Naive::build,
            &[],
        );
        assert_eq!(error, Err(ReplayError::TooManyQueues));
    }
}

#[test]
fn a_recording_can_be_shown_as_it_is() {
    #[derive(Default)]
    struct Ops(Mutex<Vec<BackendOp>>);
    impl Observer for Ops {
        fn observe(&self, event: &Event) {
            if let Observed::Op(op) = &event.what {
                self.0.lock().unwrap().push(op.clone());
            }
        }
    }
    let file = include_bytes!("../../../docs/format-examples/minimal.jsonl");
    let recording = Recording::read(&file[..]).unwrap();
    let ops = Arc::new(Ops::default());
    let watch: [Arc<dyn Observer>; 1] = [ops.clone()];
    play_back(&recording, &watch).unwrap();
    let (queue, point) = (QueueId(0), 1);
    let first = PlacementId(1);
    let ops = ops.0.lock().unwrap();
    assert!(matches!(ops[0], BackendOp::Placed { placement, .. } if placement == first));
    // Without uses, the submission is taken to use all there is.
    let accesses = vec![Access {
        placement: first,
        kind: AccessKind::Touch,
    }];
    let after = vec![0];
    assert_eq!(
        ops[1],
        BackendOp::Submitted {
            queue,
            point,
            accesses,
            after
        }
    );
    assert_eq!(ops[3], BackendOp::Unplaced { placement: first });
    let finished = vec![1];
    let value = 1;
    assert_eq!(
        ops[5],
        BackendOp::FenceObserved {
            queue,
            value,
            finished
        }
    );
}

/// Code that records its inputs under its own lock: the recording has each input
/// once, in the order in which the threads got the lock.
#[test]
fn code_can_record_its_inputs_itself() {
    struct Own {
        inputs: InputLog,
        handled: Arc<Mutex<Vec<Input>>>,
    }
    impl Own {
        fn handle(&self, input: &Input) {
            let mut handled = self.handled.lock().unwrap();
            self.inputs.record(input);
            handled.push(*input);
        }
    }
    impl Subject for Own {
        fn input(&self, input: &Input) {
            self.handle(input);
        }
        fn maintain(&self) {
            self.handle(&Input::Maintenance);
        }
        fn records_inputs(&self) -> bool {
            true
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let script = synth::Scenario::Sharing.quick(1);
    let script = InputTrace::new(
        script.settings().clone(),
        script.records().iter().take(1500).copied().collect(),
        0,
    );
    let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
    let recorder = Arc::new(recorder.unwrap());
    let handled = Arc::new(Mutex::new(Vec::new()));
    let make = |h: Harness| -> Box<dyn Subject> {
        Box::new(Own {
            inputs: h.inputs,
            handled: handled.clone(),
        })
    };
    run_and_record(&script, LiveConfig::default(), &make, &recorder).unwrap();
    let file = recorder.finish().unwrap().unwrap();
    let recording = Recording::read(&file[..]).unwrap();
    let recorded = recording.inputs.records().iter().map(|r| r.what);
    let recorded: Vec<Input> = recorded
        .filter(|i| !matches!(i, Input::FenceCompleted { .. }))
        .collect();
    let handled = handled.lock().unwrap();
    assert!(handled.len() > 1000 && handled.contains(&Input::Maintenance));
    assert_eq!(recorded, *handled);
}

/// A recorded maintenance step sees a fence that finished just after its beginning,
/// but not one that finished long after.
#[test]
fn a_step_sees_fences_that_finish_while_it_runs() {
    struct Polls(Arc<dyn Backend>, Arc<Mutex<Vec<u64>>>);
    impl Subject for Polls {
        fn input(&self, input: &Input) {
            if let Input::Submitted {
                queue, submission, ..
            } = *input
            {
                let work = Work {
                    accesses: &[],
                    token: 0,
                };
                self.0.submit(queue, &work).unwrap();
                self.0.signal(queue, submission.0).unwrap();
            }
        }
        fn maintain(&self) {
            let value = self.0.completed(QueueId(0)).unwrap();
            self.1.lock().unwrap().push(value);
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let id = ResourceId(1);
    let queue = QueueId(0);
    let script = streaming(Streaming::quick(1));
    let created = script.records().iter().find_map(|r| match r.what {
        Input::ResourceCreated { desc, .. } => Some(desc),
        _ => None,
    });
    let desc = created.unwrap();
    let seen = |late: Nanos, step_sees_ns: Nanos| {
        let step = 10 * MS;
        let submission = SubmissionId(1);
        let inputs = [
            (0, Input::ResourceCreated { id, desc }),
            (
                0,
                Input::FirstUse {
                    id,
                    queue,
                    kind: UseKind::View,
                    list: None,
                },
            ),
            (
                0,
                Input::Submitted {
                    queue,
                    submission,
                    list: None,
                },
            ),
            (step, Input::Maintenance),
            (
                step + late,
                Input::FenceCompleted {
                    queue,
                    submission,
                    delay_ns: step + late,
                },
            ),
            (step + 8 * MS, Input::Released { id }),
        ];
        let records = (0..)
            .zip(inputs)
            .map(|(seq, (at_ns, what))| Recorded { seq, at_ns, what });
        let trace = InputTrace::new(Settings::default(), records.collect(), 0);
        let values = Arc::new(Mutex::new(Vec::new()));
        let make = |h: Harness| -> Box<dyn Subject> { Box::new(Polls(h.backend, values.clone())) };
        let config = ReplayConfig {
            step_sees_ns,
            ..ReplayConfig::default()
        };
        replay(&trace, &config, &make, &[]).unwrap();
        values.lock().unwrap()[0]
    };
    let usual = ReplayConfig::default().step_sees_ns;
    assert_eq!(seen(MS / 2, usual), 1);
    assert_eq!(seen(5 * MS, usual), 0);
    // Unless the caller knows better.
    assert_eq!(seen(5 * MS, 5 * MS), 1);
}

/// Snapshots at given places in the order of the inputs, whatever the time.
#[test]
fn snapshots_can_be_taken_after_given_inputs() {
    let script = streaming(Streaming::quick(1));
    let created = |r: &Recorded<Input>| match r.what {
        Input::ResourceCreated { desc, .. } => Some((r.seq, desc.bytes)),
        _ => None,
    };
    let created: Vec<(u64, u64)> = script.records().iter().filter_map(created).collect();
    let config = ReplayConfig {
        snapshots_after: vec![created[4].0 - 1, created[4].0, u64::MAX - 1],
        ..ReplayConfig::default()
    };
    let summary = replay(&script, &config, &Naive::build, &[]).unwrap();
    let seen: Vec<u64> = (summary.snapshots.iter())
        .map(|(_, s)| s.streamed_bytes)
        .collect();
    let sum = |count: usize| -> u64 { created[..count].iter().map(|c| c.1).sum() };
    assert_eq!(seen, [sum(4), sum(5), sum(created.len())]);
}

/// Code that says it records its inputs but leaves some out, or records them although
/// the harness does it, too.
#[test]
fn a_wrong_use_of_the_input_log_is_an_error() {
    struct Wrong {
        inputs: InputLog,
        says: bool,
    }
    impl Subject for Wrong {
        fn input(&self, input: &Input) {
            self.inputs.record(input);
        }
        fn maintain(&self) {}
        fn records_inputs(&self) -> bool {
            self.says
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let script = streaming(Streaming::quick(1));
    let records = script.records().iter().take(300).copied().collect();
    let script = InputTrace::new(script.settings().clone(), records, 0);
    for says in [true, false] {
        let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
        let make = |h: Harness| -> Box<dyn Subject> {
            Box::new(Wrong {
                inputs: h.inputs,
                says,
            })
        };
        let recorder = Arc::new(recorder.unwrap());
        let result = run_and_record(&script, LiveConfig::default(), &make, &recorder);
        let message = result.unwrap_err().to_string();
        let expected = if says {
            "inputs, 0 of "
        } else {
            "records_inputs"
        };
        assert!(message.contains(expected), "{message}");
    }
}

/// The threads of a live run that call the code under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Caller {
    Application,
    /// One of the further queues.
    Queue,
    Maintenance,
}

/// Fails on one thread. If there is a `second`, a call on that thread is open meanwhile, and
/// fails a little later because of it, as with a lock that is poisoned.
struct Fails {
    first: Caller,
    second: Option<Caller>,
    clock: Arc<dyn Clock>,
    open: AtomicBool,
    failed: AtomicBool,
}

impl Fails {
    fn wait_for(&self, flag: &AtomicBool) {
        let limit = self.clock.now() + 20_000 * MS;
        while !flag.load(Ordering::SeqCst) {
            let now = self.clock.now();
            assert!(now < limit, "the other thread did not come");
            self.clock.sleep_until(now + MS);
        }
    }

    fn called_by(&self, caller: Caller) {
        if caller == self.first && !self.failed.load(Ordering::SeqCst) {
            if self.second.is_some() {
                self.wait_for(&self.open);
            }
            self.failed.store(true, Ordering::SeqCst);
            panic!("the books are wrong");
        } else if Some(caller) == self.second {
            self.open.store(true, Ordering::SeqCst);
            self.wait_for(&self.failed);
            // Long enough for the harness to see the first one, also on a busy computer.
            self.clock.sleep_until(self.clock.now() + 500 * MS);
            panic!("the other thread has failed");
        }
    }
}

impl Subject for Fails {
    fn input(&self, input: &Input) {
        let further = matches!(
            *input,
            Input::FirstUse { queue, .. }
            | Input::WholeUpload { queue, .. }
            | Input::Submitted { queue, .. }
            | Input::Discarded { queue, .. } if queue.0 > 0
        );
        self.called_by(if further {
            Caller::Queue
        } else {
            Caller::Application
        });
    }
    fn maintain(&self) {
        self.called_by(Caller::Maintenance);
    }
    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }
    fn finish(&self) {}
}

#[test]
fn a_live_run_that_fails_stops_soon_and_says_what_was_wrong_first() {
    use Caller::*;
    let script = streaming(Streaming {
        duration_ms: 60_000,
        ..Streaming::quick(1)
    });
    assert!(script.queues() > 1 && script.records().last().unwrap().at_ns > 50_000 * MS);
    for (first, second) in [
        (Maintenance, None),
        (Application, None),
        (Queue, None),
        (Maintenance, Some(Application)),
        (Application, Some(Maintenance)),
        (Queue, Some(Maintenance)),
    ] {
        let make = |h: Harness| -> Box<dyn Subject> {
            Box::new(Fails {
                first,
                second,
                clock: h.clock,
                open: AtomicBool::new(false),
                failed: AtomicBool::new(false),
            })
        };
        let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
        let recorder = Arc::new(recorder.unwrap());
        let clock = SystemClock::new();
        let run = || run_and_record(&script, LiveConfig::default(), &make, &recorder);
        let panic = catch_unwind(AssertUnwindSafe(run)).unwrap_err();
        let what = format!("{first:?}, then {second:?}");
        assert_eq!(panic_message(&*panic), "the books are wrong", "{what}");
        // The script takes a minute.
        let took = clock.now() / MS;
        assert!(took < 20_000, "{what}: {took} ms");
    }
}

/// In a real run, time passes while a step looks at one queue after the other. It sees
/// the same fences all the time, unless it waits for one, because in a replay it does.
#[test]
fn a_live_step_sees_one_state_of_the_gpu() {
    struct Slow(
        Arc<dyn Backend>,
        Mutex<u64>,
        Arc<Mutex<[u64; 3]>>,
        Arc<dyn Clock>,
    );
    impl Subject for Slow {
        fn input(&self, input: &Input) {
            if let Input::Submitted { .. } = input {
                let mut value = self.1.lock().unwrap();
                let work = Work {
                    accesses: &[],
                    token: 0,
                };
                self.0.submit(QueueId(0), &work).unwrap();
                *value += 1;
                self.0.signal(QueueId(0), *value).unwrap();
            }
        }
        fn maintain(&self) {
            let look = || self.0.completed(QueueId(0)).unwrap();
            let first = look();
            self.3.sleep_until(self.3.now() + 4 * MS);
            let second = look();
            let next = *self.1.lock().unwrap();
            self.0.wait(QueueId(0), next).unwrap();
            let mut count = self.2.lock().unwrap();
            count[0] += 1;
            count[1] += u64::from(first != second);
            count[2] += u64::from(look() < next);
        }
        fn memory(&self) -> MemoryReport {
            MemoryReport::default()
        }
        fn finish(&self) {}
    }
    let inputs = (0..500).map(|i| {
        let queue = QueueId(0);
        let submission = SubmissionId(i);
        let list = None;
        let submitted = Input::Submitted {
            queue,
            submission,
            list,
        };
        (i * 2 * MS, submitted)
    });
    let done = (0..500).map(|i| Input::FenceCompleted {
        queue: QueueId(0),
        submission: SubmissionId(i),
        delay_ns: MS,
    });
    let records = inputs.chain(done.map(|d| (1000 * MS, d)));
    let records = (0..)
        .zip(records)
        .map(|(seq, (at_ns, what))| Recorded { seq, at_ns, what });
    let script = streaming(Streaming::quick(3));
    let script = InputTrace::new(script.settings().clone(), records.collect(), 0);
    let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
    let recorder = Arc::new(recorder.unwrap());
    let count = Arc::new(Mutex::new([0; 3]));
    let make = |h: Harness| -> Box<dyn Subject> {
        Box::new(Slow(h.backend, Mutex::new(0), count.clone(), h.clock))
    };
    run_and_record(&script, LiveConfig::default(), &make, &recorder).unwrap();
    let [steps, changed, too_early] = *count.lock().unwrap();
    assert!(steps > 20, "{steps}");
    assert_eq!((changed, too_early), (0, 0), "in {steps} steps");
}

/// A queue is busy for longer than the application has something to do.
#[test]
fn maintenance_can_go_on_until_the_queues_are_empty() {
    let text = r#"{"ugv":1}
        {"t":0,"type":"resource-created","id":1,"desc":{"bytes":4096}}
        {"t":0,"type":"first-use","id":1,"queue":0,"kind":"view"}
        {"t":0,"type":"submitted","queue":0,"submission":1}
        {"t":150000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":150000000}"#;
    let script = Recording::read(text.as_bytes()).unwrap().inputs;
    let last_step = |settle_ns| {
        let recorder = Recorder::new(Vec::new(), &settings(&script), DEFAULT_MEMORY_BYTES);
        let recorder = Arc::new(recorder.unwrap());
        let config = LiveConfig {
            settle_ns,
            ..LiveConfig::default()
        };
        run_and_record(&script, config, &Naive::build, &recorder).unwrap();
        let file = recorder.finish().unwrap().unwrap();
        let recorded = Recording::read(&file[..]).unwrap().inputs;
        let steps = recorded.records().iter();
        let steps = steps.filter(|r| r.what == Input::Maintenance);
        steps.map(|r| r.at_ns).max().unwrap_or(0)
    };
    assert!(last_step(None) < 100 * MS);
    // One step is each 10 ms.
    assert!(last_step(Some(100 * MS)) >= 240 * MS);
}
