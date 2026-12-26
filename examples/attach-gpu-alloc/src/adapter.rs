//! What has to be written to attach [`TextureCache`] to `ugv`.

use crate::cache::{List, Shape, TextureCache, Use};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_cli::Target;
use ugv_core::locks::{self, Held};
use ugv_core::{Factory, Harness, MemoryReport, OutcomeSink, Subject, SyncPoints};
use ugv_trace::{Input, ListId, Memory, Outcome, QueueId, ResourceDesc, ResourceId, UseKind};

/// Tells the cache what a recording contains.
struct Adapter {
    outcomes: std::sync::Arc<dyn OutcomeSink>,
    points: SyncPoints,
    state: Mutex<State>,
}

struct State {
    cache: TextureCache,
    known: BTreeMap<ResourceId, Known>,
}

/// What the cache expects its caller to remember about a texture.
struct Known {
    desc: ResourceDesc,
    /// How many textures there were before.
    others: u64,
    /// How many views outside refer to it.
    pins: u32,
    /// The application does not want it any more.
    gone: bool,
}

impl Adapter {
    fn lock(&self) -> Held<MutexGuard<'_, State>> {
        locks::hold("cache", &self.state, || {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        })
    }
}

impl State {
    fn change(&mut self, id: ResourceId, change: impl FnOnce(&mut Known)) {
        if let Some(known) = self.known.get_mut(&id) {
            change(known);
            if known.gone && known.pins == 0 {
                self.cache.discard(id.0);
            } else if known.pins > 0 {
                self.cache.keep(id.0, known.others);
            }
        }
    }

    fn use_texture(&mut self, id: ResourceId, list: List, how: Use) {
        if let Some(known) = self.known.get_mut(&id) {
            known.gone = false;
            let shape = Shape {
                bytes: known.desc.bytes,
                align: known.desc.alignment,
                pool: known.desc.pool.0,
            };
            self.cache.use_texture(id.0, shape, list, how);
        } else {
            // Not ours, but the list is recorded anew all the same.
            self.cache.begin(list);
        }
    }
}

/// The cache takes 0 for the list of an application that has only one for each queue.
fn name(queue: QueueId, list: Option<ListId>) -> List {
    (queue.0 as usize, list.map_or(0, ListId::number))
}

impl Subject for Adapter {
    fn input(&self, input: &Input) {
        let mut state = self.lock();
        match *input {
            Input::ResourceCreated { id, desc } => {
                // An application can use a name again.
                state.cache.discard(id.0);
                state.known.remove(&id);
                if desc.memory == Memory::PageMapped {
                    // The cache cannot do that, so it never hears of such resources.
                    return;
                }
                let known = Known {
                    desc,
                    others: state.cache.created(),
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
                state.use_texture(id, name(queue, list), Use::Upload);
            }
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let how = match kind {
                    UseKind::Upload => Use::Update,
                    UseKind::View | UseKind::Copy => Use::Sample,
                    UseKind::Barrier => Use::Transition,
                };
                state.use_texture(id, name(queue, list), how);
            }
            Input::Submitted { queue, list, .. } => {
                state.cache.submit(name(queue, list));
                if list.is_none() {
                    // The next uses belong to another list, which has no number either.
                    state.cache.throw_away(name(queue, list));
                }
                drop(state);
                self.points.hit("after submit");
            }
            Input::Discarded { queue, list } => state.cache.throw_away(name(queue, list)),
            // The cache does not care about addresses. Fences and refused memory
            // are the business of the backend.
            _ => {}
        }
    }

    fn maintain(&self) {
        let examined = self.lock().cache.maintain();
        self.outcomes.report(Outcome::StepDone { examined });
    }

    /// There is only one.
    fn announces_all_locks(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        let (heap_bytes, dead_bytes, free_bytes) = self.lock().cache.memory();
        MemoryReport {
            heap_bytes,
            dead_bytes,
            free_bytes,
        }
    }

    fn finish(&self) {
        self.lock().cache.shut_down();
    }
}

/// The cache as a target for the commands of `ugv`.
pub struct CacheTarget;

impl Target for CacheTarget {
    fn name(&self) -> &str {
        "texture cache on gpu-alloc"
    }

    fn configs(&self) -> Vec<String> {
        vec!["buddy".into(), "free-list".into()]
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let transient = match config {
            "buddy" => false,
            "free-list" => true,
            _ => return Err(format!("`{config}` is neither buddy nor free-list")),
        };
        if let Some(bug) = bug {
            return Err(format!("`{bug}`: the cache has no bugs to switch on"));
        }
        Ok(Box::new(move |h: Harness| {
            let cache = TextureCache::new(
                &h.settings,
                h.queues,
                h.backend,
                h.clock,
                h.outcomes.clone(),
                transient,
            );
            Box::new(Adapter {
                outcomes: h.outcomes,
                points: h.points,
                state: Mutex::new(State {
                    cache,
                    known: BTreeMap::new(),
                }),
            })
        }))
    }
}
