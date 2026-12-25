//! Replay: repeatable, and usable with code that knows nothing of `ugv`'s types
//! for resources.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use ugv_core::live::{LiveConfig, run_and_record};
use ugv_core::*;
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::*;

/// The simplest code there is: a heap for every resource, and it waits for the
/// GPU before it frees one.
struct Naive {
    harness: Harness,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    sizes: BTreeMap<ResourceId, u64>,
    slots: BTreeMap<ResourceId, (HeapId, PlacementId, u64)>,
    work: BTreeMap<QueueId, Vec<Access>>,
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
        let bytes = *state.sizes.get(&id)?;
        let heap = self.harness.backend.create_heap(bytes).ok()?;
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
        let (id, queue, kind) = match *input {
            Input::ResourceCreated { id, desc } => {
                state.sizes.insert(id, desc.bytes);
                return;
            }
            Input::Covered { id, .. } | Input::Released { id } => return self.free(state, id),
            Input::WholeUpload { id, queue } => (id, queue, AccessKind::WriteAll),
            Input::FirstUse { id, queue, kind } => {
                let kind = match kind {
                    UseKind::Barrier => AccessKind::Touch,
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                };
                (id, queue, kind)
            }
            Input::Submitted { queue, .. } => {
                let accesses = &state.work.remove(&queue).unwrap_or_default()[..];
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
                .entry(queue)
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
            faults: FaultPlan::seeded(profile, 5, 6_000_000_000),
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
    let id = ResourceId(1);
    let input = |seq| Recorded {
        seq,
        at_ns: 0,
        what: Input::Pinned { id },
    };
    let trace = InputTrace::new((0..10).map(input).collect(), 0);
    let config = ReplayConfig {
        settle_ns: 0,
        faults: FaultPlan {
            switches: vec![Switch {
                point: Some("here"),
                first: 2,
                every: 4,
            }],
            ..FaultPlan::default()
        },
        ..ReplayConfig::default()
    };
    replay(&trace, &config, &make, &[]).unwrap();
    // Hits 3 and 7 of 10.
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(!seen.contains(&std::thread::current().id()));
}

#[test]
fn a_live_run_can_be_recorded_and_replayed() {
    let mut settings = Streaming::quick(2);
    settings.duration_ms = 600;
    settings.small = 200;
    settings.large = 1;
    let script = streaming(settings);
    let recorder = Arc::new(Recorder::new(Vec::new(), DEFAULT_MEMORY_BYTES).unwrap());
    let config = LiveConfig {
        snapshot_ns: 200_000_000,
        ..LiveConfig::default()
    };
    run_and_record(&script, config, &Naive::build, &recorder);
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
