//! A texture cache on top of `gpu-alloc`.
//!
//! The design is a common one, and different from the reference implementation of
//! `ugv` on purpose: work goes to each queue in numbered batches, and a texture
//! remembers the last batch of each queue that uses it. One that goes away is
//! destroyed by the first maintenance step after these batches, if no open command list
//! uses it. It never comes back, unless a view from outside still needs it.
//! Every new texture is cleared unless its first use is an upload of all of it.

use gpu_alloc::{
    AllocationFlags, Config, DeviceMapError, DeviceProperties, GpuAllocator, MappedMemoryRange,
    MemoryBlock, MemoryDevice, MemoryHeap, MemoryPropertyFlags, MemoryType, OutOfMemory, Request,
    UsageFlags,
};
use std::collections::{BTreeMap, VecDeque};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use ugv_core::{
    Access, AccessKind, Backend, BackendError, Clock, OutcomeSink, Placement, PlacementId, Work,
};
use ugv_trace::{HeapId, ListId, Outcome, PoolId, QueueId, ResourceId, Settings};

/// The name of a texture in the cache.
pub type Key = u64;

/// What the cache has to know to create a texture.
#[derive(Clone, Copy)]
pub struct Shape {
    /// Size in memory.
    pub bytes: u64,
    /// Alignment, a power of two.
    pub align: u64,
    /// The pool, by number.
    pub pool: u32,
}

/// How the first use of a texture treats its memory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Reads it.
    Sample,
    /// Writes a part of it.
    Update,
    /// Writes all of it.
    Upload,
    /// Changes its state only.
    Transition,
}

/// `gpu-alloc` asks a `MemoryDevice` for large blocks. In production this would
/// call the graphics API; here it calls the backend.
struct Device {
    gpu: Arc<dyn Backend>,
    outcomes: Arc<dyn OutcomeSink>,
    heap_bytes: AtomicU64,
}

/// A block of device memory.
#[derive(Debug)]
struct DeviceMemory {
    heap: HeapId,
    bytes: u64,
}

impl MemoryDevice<DeviceMemory> for Device {
    unsafe fn allocate_memory(
        &self,
        size: u64,
        memory_type: u32,
        _flags: AllocationFlags,
    ) -> Result<DeviceMemory, OutOfMemory> {
        // There is one memory type for each pool, with the same number.
        let pool = PoolId(memory_type);
        let heap = retry(|| self.gpu.create_heap(pool, size));
        let heap = heap.map_err(|_| OutOfMemory::OutOfDeviceMemory)?;
        self.heap_bytes.fetch_add(size, Ordering::Relaxed);
        let bytes = size;
        self.outcomes
            .report(Outcome::HeapCreated { heap, pool, bytes });
        Ok(DeviceMemory { heap, bytes: size })
    }

    unsafe fn deallocate_memory(&self, memory: DeviceMemory) {
        let DeviceMemory { heap, bytes } = memory;
        if retry(|| self.gpu.destroy_heap(heap)).is_ok() {
            self.heap_bytes.fetch_sub(bytes, Ordering::Relaxed);
            self.outcomes.report(Outcome::HeapDestroyed { heap, bytes });
        }
    }

    // Textures are never mapped.
    unsafe fn map_memory(
        &self,
        _memory: &mut DeviceMemory,
        _offset: u64,
        _size: u64,
    ) -> Result<NonNull<u8>, DeviceMapError> {
        Err(DeviceMapError::MapFailed)
    }

    unsafe fn unmap_memory(&self, _memory: &mut DeviceMemory) {}

    unsafe fn invalidate_memory_ranges(
        &self,
        _ranges: &[MappedMemoryRange<'_, DeviceMemory>],
    ) -> Result<(), OutOfMemory> {
        Ok(())
    }

    unsafe fn flush_memory_ranges(
        &self,
        _ranges: &[MappedMemoryRange<'_, DeviceMemory>],
    ) -> Result<(), OutOfMemory> {
        Ok(())
    }
}

/// Repeats a call that failed for no lasting reason.
fn retry<T>(mut call: impl FnMut() -> Result<T, BackendError>) -> Result<T, BackendError> {
    for _ in 0..8 {
        match call() {
            Err(BackendError::Failed) => {}
            result => return result,
        }
    }
    call()
}

/// What the memory of a texture holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contents {
    /// Something that an older texture left there.
    Old,
    /// The same, until this command list has been submitted.
    ComesWith(List),
    /// What belongs there.
    Own,
}

struct Texture {
    key: Key,
    placement: PlacementId,
    block: MemoryBlock<DeviceMemory>,
    contents: Contents,
    /// Thrown away, but not destroyed yet.
    dead: bool,
    /// How often command lists use it that are not submitted yet.
    open: u32,
    /// For each queue, the last batch that uses the texture.
    used: Vec<u64>,
}

/// A command list: its queue, and the number that the application gave it. An
/// application with one open list for each queue uses 0.
pub type List = (usize, u64);

/// What is known about a command list. It is kept until the list is reset, because it can
/// be submitted again.
#[derive(Default)]
struct Recorded {
    uses: Vec<(u64, AccessKind)>,
    submitted: bool,
}

/// Work goes to a queue in batches, numbered from 1.
#[derive(Default)]
struct Queue {
    /// The last batch.
    submitted: u64,
    /// The last batch that the GPU has finished.
    over: u64,
    /// Batches that are not over, each with the fence value to wait for.
    running: VecDeque<(u64, u64)>,
    /// Dead textures by the batch that they wait for.
    waiting: BTreeMap<u64, Vec<u64>>,
    /// The last value that was signalled.
    signaled: u64,
    /// Work was submitted, but its signal failed.
    owes_signal: bool,
}

/// The cache. Callers put it behind a lock.
pub struct TextureCache {
    device: Device,
    allocator: GpuAllocator<DeviceMemory>,
    usage: UsageFlags,
    clock: Arc<dyn Clock>,
    queues: Vec<Queue>,
    unit: u64,
    /// The number of each living texture.
    textures: BTreeMap<Key, u64>,
    /// All textures that exist, by number. Later ones have higher numbers.
    all: BTreeMap<u64, Texture>,
    /// How many textures were created.
    created: u64,
    lists: BTreeMap<List, Recorded>,
    /// Dead textures to look at in the next maintenance step.
    fresh: Vec<u64>,
    live_bytes: u64,
    dead_bytes: u64,
    trimmed_at: u64,
}

impl TextureCache {
    /// An empty cache. `transient` selects the free-list allocator of `gpu-alloc`
    /// instead of its buddy allocator.
    pub fn new(
        settings: &Settings,
        queues: u32,
        gpu: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
        outcomes: Arc<dyn OutcomeSink>,
        transient: bool,
    ) -> Self {
        // `gpu-alloc` needs powers of two here.
        let unit = settings.unit_bytes.max(settings.alignment);
        let heap = settings.heap_bytes.next_power_of_two().max(unit);
        let small = (heap / 4).max(unit);
        let config = Config {
            dedicated_threshold: heap / 16,
            preferred_dedicated_threshold: heap / 16,
            transient_dedicated_threshold: heap / 16,
            starting_free_list_chunk: small,
            final_free_list_chunk: heap,
            minimal_buddy_size: unit,
            initial_buddy_dedicated_size: small,
        };
        let props = MemoryPropertyFlags::DEVICE_LOCAL;
        let properties = DeviceProperties {
            memory_types: (0..settings.pools.len() as u32)
                .map(|heap| MemoryType { heap, props })
                .collect(),
            memory_heaps: settings
                .pools
                .iter()
                .map(|pool| MemoryHeap { size: pool.bytes })
                .collect(),
            max_memory_allocation_count: 4096,
            max_memory_allocation_size: u64::MAX,
            non_coherent_atom_size: 1,
            buffer_device_address: false,
        };
        let usage = if transient {
            UsageFlags::FAST_DEVICE_ACCESS | UsageFlags::TRANSIENT
        } else {
            UsageFlags::FAST_DEVICE_ACCESS
        };
        Self {
            device: Device {
                gpu,
                outcomes,
                heap_bytes: AtomicU64::new(0),
            },
            allocator: GpuAllocator::new(config, properties),
            usage,
            clock,
            queues: (0..queues).map(|_| Queue::default()).collect(),
            unit,
            textures: BTreeMap::new(),
            all: BTreeMap::new(),
            created: 0,
            lists: BTreeMap::new(),
            fresh: Vec::new(),
            live_bytes: 0,
            dead_bytes: 0,
            trimmed_at: 0,
        }
    }

    /// Notes that something is recorded into a command list. If it was submitted, it was
    /// reset before this, and what was in it is gone.
    pub fn begin(&mut self, list: List) {
        if let Some(recorded) = self.lists.get_mut(&list)
            && std::mem::take(&mut recorded.submitted)
        {
            recorded.uses.clear();
        }
    }

    /// Notes that a command list uses a texture, which is created if it is not in the
    /// cache. If there is no memory, the use is left out.
    pub fn use_texture(&mut self, key: Key, shape: Shape, list: List, how: Use) {
        // Before anything can go wrong: the list must not be sent with its old contents.
        self.begin(list);
        let number = match self.textures.get(&key) {
            Some(number) => *number,
            None => {
                let Some(texture) = self.create(key, shape, list, how) else {
                    return;
                };
                self.created += 1;
                self.all.insert(self.created, texture);
                self.textures.insert(key, self.created);
                self.created
            }
        };
        let kind = match how {
            Use::Sample => AccessKind::Read,
            Use::Update => AccessKind::WritePart,
            Use::Upload => AccessKind::WriteAll,
            Use::Transition => AccessKind::Touch,
        };
        let texture = &self.all[&number];
        // An upload in another list can come later than this use, or never.
        if texture.contents != Contents::Own && texture.contents != Contents::ComesWith(list) {
            let block = &texture.block;
            let (heap, offset, bytes) = (block.memory().heap, block.offset(), block.size());
            let Ok(batch) = self.clear(list.0, heap, offset, bytes) else {
                return;
            };
            if let Some(texture) = self.all.get_mut(&number) {
                texture.contents = Contents::Own;
                texture.used[list.0] = batch;
            }
        }
        if let Some(texture) = self.all.get_mut(&number) {
            texture.open += 1;
            self.device.outcomes.report(Outcome::SlotUsed {
                resource: ResourceId(key),
                queue: QueueId(list.0 as u32),
                list: ListId::new(list.1),
                heap: texture.block.memory().heap,
                offset: texture.block.offset(),
            });
        }
        let recorded = self.lists.entry(list).or_default();
        recorded.uses.push((number, kind));
    }

    fn create(&mut self, key: Key, shape: Shape, list: List, how: Use) -> Option<Texture> {
        let request = Request {
            size: shape.bytes.next_multiple_of(self.unit),
            align_mask: shape.align.max(self.unit) - 1,
            usage: self.usage,
            memory_types: 1 << shape.pool,
        };
        // Safety: it is always the same device, with the properties given above.
        let block = unsafe { self.allocator.alloc(&self.device, request) }.ok()?;
        let (heap, offset, bytes) = (block.memory().heap, block.offset(), block.size());
        let place = Placement {
            heap,
            offset,
            bytes,
            token: key,
        };
        let mut used = vec![0; self.queues.len()];
        let placed = retry(|| self.device.gpu.place(&place)).and_then(|placement| {
            if how != Use::Upload {
                match self.clear(list.0, heap, offset, bytes) {
                    Ok(batch) => used[list.0] = batch,
                    Err(error) => {
                        let _ = retry(|| self.device.gpu.unplace(placement));
                        return Err(error);
                    }
                }
            }
            Ok(placement)
        });
        let Ok(placement) = placed else {
            // Safety: as above, and the block is not used by anything.
            unsafe { self.allocator.dealloc(&self.device, block) };
            return None;
        };
        self.live_bytes += bytes;
        self.device.outcomes.report(Outcome::SlotAllocated {
            resource: ResourceId(key),
            heap,
            offset,
            bytes,
        });
        Some(Texture {
            key,
            placement,
            block,
            contents: match how {
                Use::Upload => Contents::ComesWith(list),
                _ => Contents::Own,
            },
            dead: false,
            open: 0,
            used,
        })
    }

    /// Lets `queue` overwrite memory with zeros. Returns the batch.
    fn clear(
        &mut self,
        queue: usize,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<u64, BackendError> {
        let id = QueueId(queue as u32);
        retry(|| self.device.gpu.copy_zeros(id, heap, offset, bytes))?;
        let batch = self.new_batch(queue);
        self.device.outcomes.report(Outcome::ZeroingIssued {
            queue: id,
            heap,
            offset,
            bytes,
        });
        Ok(batch)
    }

    /// The queue has got something. The next signal comes after it.
    fn new_batch(&mut self, queue: usize) -> u64 {
        let q = &mut self.queues[queue];
        q.owes_signal = true;
        q.submitted += 1;
        q.running.push_back((q.submitted, q.signaled + 1));
        q.submitted
    }

    /// Throws a texture away.
    pub fn discard(&mut self, key: Key) {
        if let Some(number) = self.textures.remove(&key)
            && let Some(texture) = self.all.get_mut(&number)
        {
            texture.dead = true;
            let bytes = texture.block.size();
            self.live_bytes -= bytes;
            self.dead_bytes += bytes;
            self.fresh.push(number);
            let resource = ResourceId(key);
            self.device
                .outcomes
                .report(Outcome::ResourceEnded { resource });
        }
    }

    /// How many textures there were so far.
    pub fn created(&self) -> u64 {
        self.created
    }

    /// A view from outside refers to the texture. If it was discarded and still
    /// exists, it comes back. The first `others` textures had the name for something else.
    pub fn keep(&mut self, key: Key, others: u64) {
        if self.textures.contains_key(&key) {
            return;
        }
        // The newest one: there can be older textures with the same name.
        let mut newest = self.all.range_mut(others + 1..).rev();
        if let Some((number, texture)) = newest.find(|(_, t)| t.key == key) {
            texture.dead = false;
            let bytes = texture.block.size();
            self.dead_bytes -= bytes;
            self.live_bytes += bytes;
            self.textures.insert(key, *number);
            let resource = ResourceId(key);
            self.device
                .outcomes
                .report(Outcome::ResourceRevived { resource });
        }
    }

    /// A command list was reset. It will not be submitted, or not again.
    pub fn throw_away(&mut self, list: List) {
        let recorded = self.lists.remove(&list);
        let waiting = recorded.filter(|recorded| !recorded.submitted);
        for (number, kind) in waiting.into_iter().flat_map(|recorded| recorded.uses) {
            self.close_use(number, |texture| {
                if kind == AccessKind::WriteAll && texture.contents != Contents::Own {
                    texture.contents = Contents::Old;
                }
            });
        }
    }

    /// A list that uses a texture is not open any more.
    fn close_use(&mut self, number: u64, change: impl FnOnce(&mut Texture)) {
        if let Some(texture) = self.all.get_mut(&number) {
            change(texture);
            texture.open -= 1;
            if texture.dead && texture.open == 0 {
                self.fresh.push(number);
            }
        }
    }

    /// Submits a command list, for the first time or once more.
    pub fn submit(&mut self, list: List) {
        let recorded = self.lists.entry(list).or_default();
        let mut uses = recorded.uses.clone();
        if std::mem::replace(&mut recorded.submitted, true) {
            // Between two submissions, a list keeps nothing.
            uses.retain(|(number, _)| self.all.contains_key(number));
            for (number, _) in &uses {
                if let Some(texture) = self.all.get_mut(number) {
                    texture.open += 1;
                }
            }
        }
        let queue = list.0;
        let id = QueueId(queue as u32);
        // Simple and coarse: start after everything the other queues have.
        for other in (0..self.queues.len()).filter(|q| *q != queue) {
            self.signal(other);
            let gpu = &self.device.gpu;
            let (on, value) = (QueueId(other as u32), self.queues[other].signaled);
            if retry(|| gpu.queue_wait(id, on, value)).is_err() {
                let _ = gpu.wait(on, value);
            }
        }
        let access = |(number, kind): &(u64, AccessKind)| Access {
            placement: self.all[number].placement,
            kind: *kind,
        };
        let accesses: Vec<Access> = uses.iter().map(access).collect();
        let work = Work {
            accesses: &accesses,
            token: 0,
        };
        let gpu = &self.device.gpu;
        let submitted = retry(|| gpu.submit(id, &work)).is_ok();
        let batch = submitted.then(|| self.new_batch(queue));
        for (number, kind) in uses {
            self.close_use(number, |texture| {
                if let Some(batch) = batch {
                    texture.used[queue] = batch;
                }
                if kind == AccessKind::WriteAll && texture.contents != Contents::Own {
                    texture.contents = match batch {
                        Some(_) => Contents::Own,
                        None => Contents::Old,
                    };
                }
            });
        }
        self.signal(queue);
    }

    /// Makes good for a signal that is missing.
    fn signal(&mut self, queue: usize) {
        let q = &mut self.queues[queue];
        let value = q.signaled + 1;
        let id = QueueId(queue as u32);
        if q.owes_signal && retry(|| self.device.gpu.signal(id, value)).is_ok() {
            q.signaled = value;
            q.owes_signal = false;
        }
    }

    /// Destroys the textures that the GPU is done with, and gives spare memory back
    /// about once a second. Returns how many entries it looked at.
    ///
    /// A texture waits for one queue after the other, so one that takes long holds back
    /// only what it uses itself.
    pub fn maintain(&mut self) -> u64 {
        let mut examined = 0;
        let mut turn = std::mem::take(&mut self.fresh);
        for queue in 0..self.queues.len() {
            self.signal(queue);
            let reached = self.device.gpu.completed(QueueId(queue as u32));
            let q = &mut self.queues[queue];
            while let (Some(&(batch, value)), Ok(reached)) = (q.running.front(), reached) {
                if value > reached {
                    break;
                }
                q.over = batch;
                q.running.pop_front();
            }
            let still = q.waiting.split_off(&(q.over + 1));
            let done = std::mem::replace(&mut q.waiting, still);
            turn.extend(done.into_values().flatten());
        }
        for number in turn {
            examined += 1;
            let Some(texture) = self.all.get(&number) else {
                continue;
            };
            if !texture.dead || texture.open > 0 {
                // It comes back here when it dies, or when the last list is closed.
                continue;
            }
            let mut queues = self.queues.iter_mut().zip(&texture.used);
            match queues.find(|(q, batch)| **batch > q.over) {
                Some((q, &batch)) => q.waiting.entry(batch).or_default().push(number),
                None => self.destroy(number),
            }
        }
        let now = self.clock.now();
        if now >= self.trimmed_at + 1_000_000_000 {
            self.trimmed_at = now;
            // Safety: always the same device.
            unsafe { self.allocator.cleanup(&self.device) };
        }
        examined
    }

    fn destroy(&mut self, number: u64) {
        let Some(Texture {
            key,
            placement,
            block,
            ..
        }) = self.all.remove(&number)
        else {
            return;
        };
        let _ = retry(|| self.device.gpu.unplace(placement));
        self.dead_bytes -= block.size();
        self.device.outcomes.report(Outcome::SlotFreed {
            resource: ResourceId(key),
            heap: block.memory().heap,
            offset: block.offset(),
            bytes: block.size(),
        });
        // Safety: always the same device, and the fences have passed.
        unsafe { self.allocator.dealloc(&self.device, block) };
    }

    /// Bytes in heaps, in dead textures and unused.
    pub fn memory(&self) -> (u64, u64, u64) {
        let heaps = self.device.heap_bytes.load(Ordering::Relaxed);
        let free = heaps - self.live_bytes - self.dead_bytes;
        (heaps, self.dead_bytes, free)
    }

    /// Waits for the GPU and destroys everything.
    pub fn shut_down(&mut self) {
        for key in self.textures.keys().copied().collect::<Vec<_>>() {
            self.discard(key);
        }
        for list in self.lists.keys().copied().collect::<Vec<_>>() {
            self.throw_away(list);
        }
        for queue in 0..self.queues.len() {
            self.signal(queue);
            let value = self.queues[queue].signaled;
            let _ = retry(|| self.device.gpu.wait(QueueId(queue as u32), value));
        }
        for number in self.all.keys().copied().collect::<Vec<_>>() {
            self.destroy(number);
        }
        // Safety: always the same device.
        unsafe { self.allocator.cleanup(&self.device) };
    }
}
