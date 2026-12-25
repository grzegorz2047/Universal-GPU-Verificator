//! A texture cache on top of `gpu-alloc`.
//!
//! The design is a common one, and different from the reference implementation of
//! `ugv` on purpose: work goes to each queue in numbered batches, and a texture
//! remembers the last batch of each queue that uses it. One that goes away is
//! destroyed by the first maintenance step after these batches. It never comes back,
//! unless a view from outside still needs it.
//! Every new texture is cleared unless its first use is an upload of all of it.

use gpu_alloc::{
    AllocationFlags, Config, DeviceMapError, DeviceProperties, GpuAllocator, MappedMemoryRange,
    MemoryBlock, MemoryDevice, MemoryHeap, MemoryPropertyFlags, MemoryType, OutOfMemory, Request,
    UsageFlags,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use ugv_core::{
    Access, AccessKind, Backend, BackendError, Clock, OutcomeSink, Placement, PlacementId, Work,
};
use ugv_trace::{HeapId, Outcome, PoolId, QueueId, ResourceId, Settings};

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

struct Texture {
    /// Later textures have higher numbers.
    number: u64,
    placement: PlacementId,
    block: MemoryBlock<DeviceMemory>,
    /// The queue and the batch that fill the memory for the first time.
    upload: Option<(usize, u64)>,
    /// For each queue, the last batch that uses the texture.
    used: Vec<u64>,
}

/// Work goes to a queue in batches, numbered from 1. A batch is over when the GPU has
/// finished it, or when it was thrown away.
#[derive(Default)]
struct Queue {
    /// Batches that are closed, submitted or not.
    closed: u64,
    /// The last batch that is over.
    over: u64,
    /// Closed batches that are not over, each with the fence value to wait for.
    running: VecDeque<(u64, u64)>,
    /// Dead textures by the batch that they wait for.
    waiting: BTreeMap<u64, Vec<(Key, Texture)>>,
    /// Uses that wait for the next submission.
    pending: Vec<Access>,
    /// Batches that were thrown away or could not be submitted.
    lost: BTreeSet<u64>,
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
    textures: BTreeMap<Key, Texture>,
    /// How many textures were created.
    created: u64,
    /// Thrown away since the last maintenance.
    fresh: Vec<(Key, Texture)>,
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
            created: 0,
            fresh: Vec::new(),
            live_bytes: 0,
            dead_bytes: 0,
            trimmed_at: 0,
        }
    }

    /// Notes that the next submission on `queue` uses a texture, which is created
    /// if it is not in the cache. Does nothing if there is no memory.
    pub fn use_texture(&mut self, key: Key, shape: Shape, queue: usize, how: Use) {
        if !self.textures.contains_key(&key) {
            let Some(texture) = self.create(key, shape, queue, how) else {
                return;
            };
            self.textures.insert(key, texture);
        }
        let kind = match how {
            Use::Sample => AccessKind::Read,
            Use::Update => AccessKind::WritePart,
            Use::Upload => AccessKind::WriteAll,
            Use::Transition => AccessKind::Touch,
        };
        let texture = &self.textures[&key];
        let placement = texture.placement;
        if self.lacks_contents(texture, queue) {
            let block = &texture.block;
            let (heap, offset, bytes) = (block.memory().heap, block.offset(), block.size());
            if self.clear(queue, heap, offset, bytes).is_err() {
                return;
            }
            if let Some(texture) = self.textures.get_mut(&key) {
                texture.upload = None;
            }
        }
        let batch = self.queues[queue].closed + 1;
        if let Some(texture) = self.textures.get_mut(&key) {
            texture.used[queue] = batch;
        }
        self.queues[queue].pending.push(Access { placement, kind });
    }

    /// Whether work on `queue` would find what an older texture left in the memory.
    fn lacks_contents(&self, texture: &Texture, queue: usize) -> bool {
        texture.upload.is_some_and(|(on, batch)| {
            // If the upload is not submitted yet, another queue may get there first.
            let open = batch > self.queues[on].closed;
            open && on != queue || self.queues[on].lost.contains(&batch)
        })
    }

    fn create(&mut self, key: Key, shape: Shape, queue: usize, how: Use) -> Option<Texture> {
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
        let placed = retry(|| self.device.gpu.place(&place)).and_then(|placement| {
            if how != Use::Upload
                && let Err(error) = self.clear(queue, heap, offset, bytes)
            {
                let _ = retry(|| self.device.gpu.unplace(placement));
                return Err(error);
            }
            Ok(placement)
        });
        let Ok(placement) = placed else {
            // Safety: as above, and the block is not used by anything.
            unsafe { self.allocator.dealloc(&self.device, block) };
            return None;
        };
        self.live_bytes += bytes;
        self.created += 1;
        self.device.outcomes.report(Outcome::SlotAllocated {
            resource: ResourceId(key),
            heap,
            offset,
            bytes,
        });
        let batch = self.queues[queue].closed + 1;
        Some(Texture {
            number: self.created,
            placement,
            block,
            upload: (how == Use::Upload).then_some((queue, batch)),
            used: vec![0; self.queues.len()],
        })
    }

    /// Lets `queue` overwrite memory with zeros.
    fn clear(
        &mut self,
        queue: usize,
        heap: HeapId,
        offset: u64,
        bytes: u64,
    ) -> Result<(), BackendError> {
        let id = QueueId(queue as u32);
        retry(|| self.device.gpu.copy_zeros(id, heap, offset, bytes))?;
        // Other queues can only wait for the zeros if a signal follows.
        self.queues[queue].owes_signal = true;
        self.device.outcomes.report(Outcome::ZeroingIssued {
            queue: id,
            heap,
            offset,
            bytes,
        });
        Ok(())
    }

    /// Throws a texture away.
    pub fn discard(&mut self, key: Key) {
        if let Some(texture) = self.textures.remove(&key) {
            let bytes = texture.block.size();
            self.live_bytes -= bytes;
            self.dead_bytes += bytes;
            self.fresh.push((key, texture));
            let resource = ResourceId(key);
            self.device
                .outcomes
                .report(Outcome::ResourceEnded { resource });
        }
    }

    /// A view from outside refers to the texture. If it was discarded and still
    /// exists, it comes back.
    pub fn keep(&mut self, key: Key) {
        if self.textures.contains_key(&key) {
            return;
        }
        // The newest one: there can be older textures with the same name.
        let waiting = self.queues.iter_mut();
        let waiting = waiting.flat_map(|q| q.waiting.values_mut());
        let found = std::iter::once(&mut self.fresh)
            .chain(waiting)
            .filter_map(|list| {
                let same = (0..list.len()).filter(|i| list[*i].0 == key);
                let index = same.max_by_key(|i| list[*i].1.number)?;
                Some((list[index].1.number, list, index))
            })
            .max_by_key(|(number, ..)| *number);
        if let Some((_, list, index)) = found {
            let (_, texture) = list.remove(index);
            let bytes = texture.block.size();
            self.dead_bytes -= bytes;
            self.live_bytes += bytes;
            self.textures.insert(key, texture);
            let resource = ResourceId(key);
            self.device
                .outcomes
                .report(Outcome::ResourceRevived { resource });
        }
    }

    /// Forgets the uses noted for `queue`.
    pub fn throw_away(&mut self, queue: usize) {
        self.queues[queue].pending.clear();
        self.close_batch(queue, false);
    }

    /// The batch of `queue` is on its way, or will never be. In both cases, everything
    /// that the queue has got so far ends before the next signal.
    fn close_batch(&mut self, queue: usize, submitted: bool) {
        let q = &mut self.queues[queue];
        q.closed += 1;
        if !submitted {
            q.lost.insert(q.closed);
        }
        let value = q.signaled + u64::from(q.owes_signal);
        q.running.push_back((q.closed, value));
    }

    /// Submits the uses noted for `queue`.
    pub fn submit(&mut self, queue: usize) {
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
        let accesses = std::mem::take(&mut self.queues[queue].pending);
        let work = Work {
            accesses: &accesses,
            token: 0,
        };
        let gpu = &self.device.gpu;
        let submitted = retry(|| gpu.submit(id, &work)).is_ok();
        self.queues[queue].owes_signal |= submitted;
        self.close_batch(queue, submitted);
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
        for (key, texture) in turn {
            examined += 1;
            let mut queues = self.queues.iter_mut().zip(&texture.used);
            match queues.find(|(q, batch)| **batch > q.over) {
                Some((q, &batch)) => q.waiting.entry(batch).or_default().push((key, texture)),
                None => self.destroy(key, texture),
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

    fn destroy(&mut self, key: Key, texture: Texture) {
        let Texture {
            placement, block, ..
        } = texture;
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
        for queue in 0..self.queues.len() {
            self.throw_away(queue);
            self.signal(queue);
            let value = self.queues[queue].signaled;
            let _ = retry(|| self.device.gpu.wait(QueueId(queue as u32), value));
        }
        let mut rest = std::mem::take(&mut self.fresh);
        for queue in &mut self.queues {
            let waiting = std::mem::take(&mut queue.waiting);
            rest.extend(waiting.into_values().flatten());
        }
        for (key, texture) in rest {
            self.destroy(key, texture);
        }
        // Safety: always the same device.
        unsafe { self.allocator.cleanup(&self.device) };
    }
}
