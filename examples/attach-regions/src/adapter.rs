//! What has to be written to attach [`Regions`] to `ugv`.

use crate::regions::Regions;
use crate::rule::{NAME, RecycleEmpty};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use ugv_cli::{RuleSettings, Target};
use ugv_core::{AccessKind, Factory, Harness, InputLog, MemoryReport, OutcomeSink, Subject};
use ugv_judge::CustomRule;
use ugv_trace::{Input, Memory, Outcome, ResourceDesc, ResourceId, UseKind};

struct Adapter {
    outcomes: Arc<dyn OutcomeSink>,
    inputs: InputLog,
    state: Mutex<State>,
}

struct State {
    regions: Regions,
    known: BTreeMap<ResourceId, Known>,
}

struct Known {
    desc: ResourceDesc,
    /// How many views outside refer to it.
    pins: u32,
    /// The application does not want it any more.
    gone: bool,
}

impl Adapter {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn change(&mut self, id: ResourceId, change: impl FnOnce(&mut Known)) {
        if let Some(known) = self.known.get_mut(&id) {
            change(known);
            if known.gone && known.pins == 0 {
                self.regions.discard(id);
            } else {
                self.regions.revive(id);
            }
        }
    }

    fn use_resource(&mut self, id: ResourceId, queue: u32, kind: AccessKind) {
        if let Some(known) = self.known.get_mut(&id) {
            known.gone = false;
            let shape = (known.desc.bytes, known.desc.alignment, known.desc.pool);
            self.regions.use_resource(id, shape, queue as usize, kind);
        }
    }
}

impl Subject for Adapter {
    fn input(&self, input: &Input) {
        let mut state = self.lock();
        self.inputs.record(input);
        match *input {
            // There is no code for these.
            Input::ResourceCreated { desc, .. } if desc.memory == Memory::PageMapped => {}
            Input::ResourceCreated { id, desc } => {
                let known = Known {
                    desc,
                    pins: 0,
                    gone: false,
                };
                state.known.insert(id, known);
            }
            Input::Covered { id, .. } | Input::Released { id } => {
                state.change(id, |known| known.gone = true);
            }
            Input::Uncovered { id, .. } => state.change(id, |known| known.gone = false),
            Input::Pinned { id } => state.change(id, |known| known.pins += 1),
            Input::Unpinned { id } => {
                state.change(id, |known| known.pins = known.pins.saturating_sub(1));
            }
            Input::WholeUpload { id, queue, .. } => {
                state.use_resource(id, queue.0, AccessKind::WriteAll);
            }
            Input::FirstUse {
                id, queue, kind, ..
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                state.use_resource(id, queue.0, kind);
            }
            Input::Submitted { queue, .. } => state.regions.submit(queue.0 as usize),
            Input::Discarded { queue, .. } => state.regions.throw_away(queue.0 as usize),
            _ => {}
        }
    }

    fn maintain(&self) {
        let mut state = self.lock();
        self.inputs.record(&Input::Maintenance);
        let examined = state.regions.maintain();
        drop(state);
        self.outcomes.report(Outcome::StepDone { examined });
    }

    /// Resources lie next to each other in the order in which they come, and the
    /// neighbours decide when a region is recycled. So the recording needs the order
    /// in which threads got the lock.
    fn records_inputs(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        let (heap_bytes, dead_bytes, free_bytes) = self.lock().regions.memory();
        MemoryReport {
            heap_bytes,
            dead_bytes,
            free_bytes,
        }
    }

    fn finish(&self) {
        self.lock().regions.shut_down();
    }
}

/// The allocator as a target for the commands of `ugv`.
pub struct RegionTarget;

impl Target for RegionTarget {
    fn name(&self) -> &str {
        "region allocator"
    }

    fn configs(&self) -> Vec<String> {
        vec!["whole-heap".into(), "quarter-heap".into()]
    }

    fn rules(&self, settings: &RuleSettings) -> Vec<Arc<dyn CustomRule>> {
        let within_ms = settings.limit(NAME, "within_ms").unwrap_or(1000);
        vec![Arc::new(RecycleEmpty::new(within_ms * 1_000_000))]
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let divisor = match config {
            "whole-heap" => 1,
            "quarter-heap" => 4,
            _ => return Err(format!("`{config}` is neither whole-heap nor quarter-heap")),
        };
        if let Some(bug) = bug {
            return Err(format!("`{bug}`: this allocator has no bugs to switch on"));
        }
        Ok(Box::new(move |h: Harness| {
            let regions = Regions::new(
                &h.settings,
                h.queues,
                divisor,
                h.backend,
                h.outcomes.clone(),
            );
            Box::new(Adapter {
                outcomes: h.outcomes,
                inputs: h.inputs,
                state: Mutex::new(State {
                    regions,
                    known: BTreeMap::new(),
                }),
            })
        }))
    }
}
