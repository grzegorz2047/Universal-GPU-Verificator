//! What has to be written to attach [`Regions`] to `ugv`.

use crate::regions::Regions;
use crate::rule::{NAME, RecycleEmpty};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use ugv_cli::{RuleSettings, Target};
use ugv_core::locks::{self, Held};
use ugv_core::{AccessKind, Factory, Harness, InputLog, MemoryReport, OutcomeSink, Subject};
use ugv_judge::CustomRule;
use ugv_trace::{Input, ListId, Memory, Outcome, ResourceDesc, ResourceId, UseKind};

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
    fn lock(&self) -> Held<MutexGuard<'_, State>> {
        locks::hold("regions", &self.state, || {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        })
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

    fn use_resource(&mut self, id: ResourceId, list: (usize, Option<ListId>), kind: AccessKind) {
        if let Some(known) = self.known.get_mut(&id) {
            known.gone = false;
            let shape = (known.desc.bytes, known.desc.alignment, known.desc.pool);
            self.regions.use_resource(id, shape, list, kind);
        } else {
            // Not ours, but the list is recorded anew all the same.
            self.regions.begin(list.0, list.1);
        }
    }
}

impl Subject for Adapter {
    fn input(&self, input: &Input) {
        let mut state = self.lock();
        self.inputs.record(input);
        match *input {
            Input::ResourceCreated { id, desc } => {
                // An application can use a name again.
                state.regions.forget(id);
                state.known.remove(&id);
                if desc.memory == Memory::PageMapped {
                    // There is no code for these.
                    return;
                }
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
            Input::WholeUpload { id, queue, list } => {
                let list = (queue.0 as usize, list);
                state.use_resource(id, list, AccessKind::WriteAll);
            }
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                state.use_resource(id, (queue.0 as usize, list), kind);
            }
            Input::Submitted { queue, list, .. } => {
                state.regions.submit(queue.0 as usize, list);
                if list.is_none() {
                    // The next uses belong to another list, which has no number either.
                    state.regions.throw_away(queue.0 as usize, list);
                }
            }
            Input::Discarded { queue, list } => {
                state.regions.throw_away(queue.0 as usize, list);
            }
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

    /// There is only one.
    fn announces_all_locks(&self) -> bool {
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
            // Not in the list above. A region is only used again when it is full and then empty, and
            // in the short workloads of `ugv explore`, only regions as small as these come that far.
            "eighth-heap" => 8,
            "sixteenth-heap" => 16,
            _ => {
                return Err(format!(
                    "`{config}` is none of whole-heap, quarter-heap, eighth-heap, sixteenth-heap"
                ));
            }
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
