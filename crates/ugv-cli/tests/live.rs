//! Runs in real time: code that fails, and fences that pass at a bad moment.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::thread::sleep;
use std::time::Duration;
use ugv_cli::{Checker, LiveRun, RuleSettings, Target};
use ugv_core::{Factory, Harness, MemoryReport, Subject};
use ugv_trace::synth::{Streaming, streaming};
use ugv_trace::{
    HeapId, Input, InputTrace, Kind, Memory, Outcome, PoolId, QueueId, Recorded, ResourceDesc,
    ResourceId, Settings, SubmissionId, UseKind,
};

/// The function of the subject that panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Create,
    Input,
    Maintain,
    Finish,
}

impl In {
    fn reached(self, here: Self) {
        if self == here {
            panic!("the books are wrong in {here:?}");
        }
    }
}

impl Subject for In {
    fn input(&self, _: &Input) {
        self.reached(Self::Input);
    }
    fn maintain(&self) {
        self.reached(Self::Maintain);
    }
    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }
    fn finish(&self) {
        self.reached(Self::Finish);
    }
}

struct Panics(In);

impl Target for Panics {
    fn name(&self) -> &str {
        "panics"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let place = self.0;
        Ok(Box::new(move |_: Harness| {
            place.reached(In::Create);
            Box::new(place)
        }))
    }
}

#[test]
fn a_panic_in_a_live_run_is_an_error_with_its_message() {
    let script = streaming(Streaming {
        duration_ms: 100,
        ..Streaming::quick(1)
    });
    let rules = RuleSettings::default();
    for place in [In::Create, In::Input, In::Maintain, In::Finish] {
        let target = Panics(place);
        let checker = Checker::new(&target, "default", None, &rules).unwrap();
        let error = LiveRun::of_script(&checker, &script).unwrap_err();
        let expected = format!("the code under test panicked: the books are wrong in {place:?}");
        assert_eq!(error.to_string(), expected);
    }
}

const MS: u64 = 1_000_000;

/// It clears memory with a copy of its own for each use, and "frees" the resource in the
/// first step that sees the end of that copy. No submission of the application tells a
/// recording when this work was over.
struct Clears {
    harness: Harness,
    heap: HeapId,
    records: bool,
    /// Each resource whose copy may still run. The fence value after it is its number.
    running: Mutex<VecDeque<ResourceId>>,
}

impl Clears {
    fn record(&self, input: &Input) {
        if self.records {
            self.harness.inputs.record(input);
        }
    }
}

impl Subject for Clears {
    fn input(&self, input: &Input) {
        let mut running = self.running.lock().unwrap();
        self.record(input);
        if let Input::FirstUse { id, .. } = *input {
            let backend = &self.harness.backend;
            // Takes 7 ms, so it ends 2 ms after the next step has begun.
            backend
                .copy_zeros(QueueId(0), self.heap, 0, 111 << 20)
                .unwrap();
            backend.signal(QueueId(0), id.0).unwrap();
            running.push_back(id);
        }
    }

    fn maintain(&self) {
        let mut running = self.running.lock().unwrap();
        self.record(&Input::Maintenance);
        // Busy with something else, which the clock of a replay does not know. The fence passes
        // now.
        #[allow(clippy::disallowed_methods)]
        sleep(Duration::from_millis(4));
        let reached = self.harness.backend.completed(QueueId(0)).unwrap();
        while running.front().is_some_and(|id| id.0 <= reached) {
            let resource = running.pop_front().unwrap();
            self.harness
                .outcomes
                .report(Outcome::ResourceEnded { resource });
        }
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}

    fn records_inputs(&self) -> bool {
        self.records
    }
}

struct ClearsTarget {
    records: bool,
}

impl Target for ClearsTarget {
    fn name(&self) -> &str {
        "clears"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let records = self.records;
        Ok(Box::new(move |harness: Harness| {
            let heap = harness.backend.create_heap(PoolId(0), 128 << 20).unwrap();
            Box::new(Clears {
                harness,
                heap,
                records,
                running: Mutex::default(),
            })
        }))
    }
}

/// A step begins every 10 ms. A resource is made and used in the middle between two of them. The
/// only submission comes at the end.
fn one_use_between_two_steps() -> InputTrace {
    let mut records = Vec::new();
    let mut add = |at_ns, what| {
        let seq = records.len() as u64;
        records.push(Recorded { seq, at_ns, what });
    };
    let (queue, list) = (QueueId(0), None);
    for n in 1..40 {
        let (id, at_ns) = (ResourceId(n), n * 10 * MS + 5 * MS);
        let desc = small_buffer();
        add(at_ns, Input::ResourceCreated { id, desc });
        let kind = UseKind::View;
        add(
            at_ns,
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            },
        );
    }
    let submission = SubmissionId(1);
    add(
        405 * MS,
        Input::Submitted {
            queue,
            submission,
            list,
        },
    );
    InputTrace::new(Settings::default(), records, 0)
}

/// A replay begins a step at its recorded time. So the live step must not see a fence that
/// passed after this time, also if the code looks later.
#[test]
fn a_fence_that_passes_before_the_first_look_of_a_step_is_not_seen_by_the_step() {
    let rules = RuleSettings::default();
    for records in [true, false] {
        let target = ClearsTarget { records };
        let checker = Checker::new(&target, "default", None, &rules).unwrap();
        let run = LiveRun::of_script(&checker, &one_use_between_two_steps()).unwrap();
        let compared = run.compare(&checker, 0).unwrap();
        assert!(compared.decisions > 20, "{compared:?}");
        assert_eq!(
            [compared.same_decisions, compared.replayed_decisions],
            [compared.decisions; 2],
            "records its inputs: {records}{}",
            compared.text()
        );
    }
}

/// Whoever reads a difference has to see which fences each run had seen.
#[test]
fn a_difference_shows_the_fences_around_it() {
    let rules = RuleSettings::default();
    let target = ClearsTarget { records: true };
    let checker = Checker::new(&target, "default", None, &rules).unwrap();
    let mut run = LiveRun::of_script(&checker, &one_use_between_two_steps()).unwrap();
    // Without one of the uses, the replay leaves a resource out.
    let inputs = &run.recording.inputs;
    let mut records = inputs.records().to_vec();
    let is_use = |i: &usize| matches!(records[*i].what, Input::FirstUse { .. });
    let middle = (0..records.len()).filter(is_use).nth(20).unwrap();
    records.remove(middle);
    run.recording.inputs = InputTrace::new(inputs.settings().clone(), records, 0);
    let compared = run.compare(&checker, 0).unwrap();
    let difference = compared.difference.expect("a use is missing");
    for fences in [&difference.live_fences, &difference.replayed_fences] {
        // Two that were seen before it, and the next one.
        assert_eq!(fences.len(), 3, "{difference}");
        assert!(
            fences.iter().all(|f| f.contains("FenceReached")),
            "{difference}"
        );
        assert!(fences[2].starts_with('+'), "{difference}");
    }
    assert!(
        difference
            .to_string()
            .contains("the fences around it in the live run")
    );
}

fn small_buffer() -> ResourceDesc {
    ResourceDesc {
        bytes: 1 << 16,
        alignment: 1 << 16,
        kind: Kind::Buffer,
        memory: Memory::Placed,
        pool: PoolId(0),
        width: 0,
        height: 0,
        depth: 0,
        mips: 0,
        format: 0,
    }
}
