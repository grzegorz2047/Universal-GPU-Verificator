# Architecture

```text
  recording ──► inputs ───► replay ──► your code ──► fake GPU
     │                         │           │            │
     │                         └──── journal of all events
     │                                     │
     └──► outcomes ──► play back ──► judge, your own rules ──► report
```

| Crate | Contents |
|---|---|
| `ugv-trace` | the format, the recorder, the workload generator |
| `ugv-core` | the traits `Clock`, `Backend` and `Subject`, the virtual clock, the fake GPU, faults, replay |
| `ugv-judge` | the rules; it depends on the two above and knows nothing about any code under test |
| `ugv-reference` | a small allocator with optional mistakes, to calibrate the judge |
| `ugv-runs` | the comparison of two logs of a real program; it depends on none of the others |
| `ugv-cli` | the commands, also as a library for other targets |

Four decisions hold it together:

* **Inputs and outcomes are different types.** Replay takes an `InputTrace`. Using a
  recorded decision to make a decision in a replay does not compile.
* **Sizes, pools and queues come from the recording.** There is no constant for a page,
  a heap or a number of queues in any crate.
* **Replay is deterministic.** Time is virtual, nothing reads the wall clock (clippy
  forbids it), and nothing depends on the order of a hash map.
* **The judge keeps its own books** from what the GPU saw, and compares them with what
  the code reports.

## Words

`ugv` uses its own words, because every API has different ones.

| Here | D3D12 | Vulkan | Metal |
|---|---|---|---|
| heap | `ID3D12Heap` | `VkDeviceMemory` | `MTLHeap` |
| pool | heap type and memory pool | memory type | storage mode |
| slot | range of a heap | range bound with `vkBind…Memory` | range of a placement heap |
| place, unplace | `CreatePlacedResource`, `Release` | `vkCreate…` and `vkBind…Memory`, `vkDestroy…` | `newTextureWithDescriptor:offset:`, `release` |
| dedicated | committed resource | dedicated allocation | resource made by the device |
| page-mapped | reserved (tiled) resource | sparse resource | sparse texture |
| queue | `ID3D12CommandQueue` | `VkQueue` | `MTLCommandQueue` |
| command list | `ID3D12GraphicsCommandList` | `VkCommandBuffer` | `MTLCommandBuffer` |
| submission | `ExecuteCommandLists` | `vkQueueSubmit2` | `commit` |
| fence with values | `ID3D12Fence` | timeline semaphore | `MTLSharedEvent` |
| signal | queue `Signal` | signal operation of a submit | `encodeSignalEvent:value:` |
| queue wait | queue `Wait` | wait operation of a submit | `encodeWaitForEvent:value:` |
| CPU wait | `SetEventOnCompletion` | `vkWaitSemaphores` | `waitUntilSignaledValue:timeoutMS:` |
| completed | `GetCompletedValue` | `vkGetSemaphoreCounterValue` | `signaledValue` |
| barrier (kind of use) | resource barrier | image memory barrier | fence, or tracked hazards |

APIs that have fences without values, such as a Vulkan `VkFence`, fit as well: keep a
counter per queue and note which fence stands for which value.

## Attach your code

The example is [`attach-gpu-alloc`](examples/attach-gpu-alloc): a texture cache that
could be part of any project. The steps are the same for every project.

### 1. Find the calls

List each place where the code that manages memory calls the graphics API or asks for
the time. For the cache it is a short list: allocate and free device memory, create and
destroy a texture in it, submit, signal, wait, read the fence, clear a texture, and one
timestamp. Everything else (drawing, state, views) stays as it is and is not part of
the test.

### 2. Put the traits in between

Suppose the code looks like this:

```rust,ignore
fn maintain(&mut self) {
    let reached = unsafe { self.device.get_semaphore_counter_value(self.timeline) }?;
    // … destroy what is older than `reached` …
    if self.last_trim.elapsed() > Duration::from_secs(1) {
        self.last_trim = Instant::now();
        self.allocator.cleanup();
    }
}
```

Give the struct two fields, and replace each call:

```rust,ignore
struct TextureCache {
    gpu: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    // …
}

fn maintain(&mut self) {
    let reached = self.gpu.completed(self.queue)?;
    // … destroy what is older than `reached` …
    let now = self.clock.now();
    if now >= self.trimmed_at + 1_000_000_000 {
        self.trimmed_at = now;
        self.allocator.cleanup();
    }
}
```

The old lines move into an implementation of `Backend` for the real API, one line per
method:

```rust,ignore
impl Backend for RealGpu {
    fn completed(&self, queue: QueueId) -> Result<u64, BackendError> {
        let timeline = self.queues[queue.0 as usize].timeline;
        unsafe { self.device.get_semaphore_counter_value(timeline) }
            .map_err(|_| BackendError::Failed)
    }
    // …
}
```

`Placement::token` and `Work::token` are numbers of yours that the fake GPU ignores.
The real implementation uses them to find what does not cross the interface: the
description of the texture, or the recorded command lists.

You can do this in small commits, one call at a time, and the program keeps working
after each. If you do not want a virtual call in production, make the code generic over
`B: Backend` instead of using `Arc<dyn Backend>`.

If the code uses an allocator crate, look for its own seam first. `gpu-alloc` asks for
memory through its trait `MemoryDevice`; implementing that with `create_heap` and
`destroy_heap` was all it needed ([`cache.rs`](examples/attach-gpu-alloc/src/cache.rs),
`impl MemoryDevice for Device`).

### 3. Report what the code decides

Call `OutcomeSink::report` where a decision takes effect: slot allocated and freed, heap
created and destroyed, resource ended and revived, slot used by a command list, zeroing
issued, step done. The judge compares these reports with what the GPU saw. Kinds of report
that never come are not compared, and rules that need them are skipped, so you can start
with none. "Slot used by a command list" is only needed to judge recordings, since a replay
sees the use itself. `calibrate` fails if such a report names no slot of the resource.

### 4. Write the adapter

Implement [`Subject`](crates/ugv-core/src/subject.rs): `input` turns a recorded event
into a call of your code, `maintain` runs your regular work, `memory` returns your own
figures, `finish` shuts down. In the example this is a `match` with one short arm per
event ([`adapter.rs`](examples/attach-gpu-alloc/src/adapter.rs)). Ignore the events that
mean nothing to your code.

Three things are easily overlooked:

* **Your side orders the queues.** The harness never makes one queue wait for another, and
  a recording does not contain such waits. The fake GPU sees only the `queue_wait` calls
  that arrive at it: a read has to wait for the last write on other queues, zeros included,
  and a write for reads and writes. If your code does this itself, there is nothing to do.
  If it leaves the order to its caller, for example a render graph, the adapter has to play
  that part. The simplest way is to let each submission wait for everything that the other
  queues have, as `submit` in [`cache.rs`](examples/attach-gpu-alloc/src/cache.rs) does.
  Otherwise rules 1 and 2 blame your allocator for what its caller has forgotten.
* **Several command lists are open for a queue at the same time.** `FirstUse`,
  `WholeUpload`, `Submitted` and `Discarded` say which one is meant (`list`, or `None` in
  recordings of programs that have only one). Keep the uses of each list apart, and submit
  only those of the list that is named. A list can be submitted again: the same uses, in
  the same slots. The first use that comes after a submission begins the list anew. Empty
  it at that moment, before you ask for memory: if there is none, the next submission would
  otherwise repeat the old work, such as an old upload over newer contents. The generated
  workloads do all of this but one: they never record into a list that was submitted, so
  test that yourself. [`again.rs`](crates/ugv-reference/tests/common/again.rs) shows how.
* **`Discarded` means that a list was reset.** If it was not submitted, the GPU never sees
  its work. So let go of every slot that your code keeps for this list, but not of those
  that other lists use as well, and do not take an upload in it for done. A resource whose
  only upload was thrown away still has old contents. If the list was submitted before, its
  work goes on: wait for its fence as usual, and forget only that it can be submitted
  again. Code that never holds anything for recorded work can ignore this event, but then
  memory can be reused before a list that uses it is submitted, and rule 1 will say so.

### 5. Get the commands

Implement `Target` (a name, a list of configurations, a factory) and call `main_with`:

```rust,ignore
fn main() -> ExitCode {
    ugv_cli::main_with(&CacheTarget)
}
```

Now `calibrate`, `replay` and `compare` work with your code. Begin with
`replay`, then run `calibrate`, which adds faults, 200 seeds and a run in real time.

The run in real time is compared with its replay. Dead memory may differ by 1 MiB
(`--live-allow-mib`), and heaps by 3 % or by one heap, whichever is more. If your
allocator depends on which of two threads comes first, record the inputs under its lock.
Then the replay has to make every decision of the run in the same order, and the heaps
may not differ at all. For that, call
`Harness::inputs.record(input)` right after taking the lock, the same with
`Input::Maintenance` in `maintain`, and return true from `Subject::records_inputs`. The
region example does this ([`adapter.rs`](examples/attach-regions/src/adapter.rs)). If your
code reads the clock after that, it sees another time than in the replay, so a decision by
the time can differ. The measurements are in [`docs/CALIBRATION.md`](docs/CALIBRATION.md).

### 6. Mark the dangerous moments (optional)

Threads that switch at an unlucky moment are hard to provoke. Call
`SyncPoints::hit("after submit")` between two steps that belong together, and the
harness runs another thread right there. While an input is handled, that thread does a
maintenance step. During maintenance, it hands over the next inputs of the recording,
for example between the decision to free something and the act. **Hold no lock at that
point that the other thread needs**, or it cannot run; the harness reports that after
20 s.
In production, `SyncPoints::none()` costs one branch, and building `ugv-core` without
the feature `sync-points` removes even that.

### 7. Record your own workload (optional)

Write inputs with `Recorder` where the application calls your code, inside its lock if
it has one, so that the recording has the order that the code saw. It takes about
30 ns per record, never blocks, uses 2 MiB and counts what it had to drop. Then use the
file in place of the generated workload: `replay my.ugv`. If you record outcomes as
well, `ugv judge my.ugv` applies the rules to what really happened. Never commit
recordings of software that is not yours; `.gitignore` excludes `*.ugv`.

## Rules of your own

Implement `CustomRule` from `ugv-judge` and return it from `Target::rules`. It sees the
same events as the built-in rules.
[`rule.rs`](examples/attach-regions/src/rule.rs) replaces rule 3 for an allocator that
only recycles whole heaps, and
[`rules.json`](examples/attach-regions/rules.json) switches the original off.

## From C and other languages

A crate `ugv-capi` does not exist yet, but the traits are made so that it only has to
translate, not to design. Nothing crosses them but integers, plain structs, slices and
status codes.

| Rust | C |
|---|---|
| `HeapId`, `PlacementId`, `ResourceId` | `uint64_t` |
| `QueueId`, `PoolId` | `uint32_t` |
| `Result<T, BackendError>` | `uint32_t` status (0 is success, 1 out of memory, 2 failed, 3 not signalled, 4 invalid) and an out-pointer |
| `&Placement` | pointer to a struct of four `uint64_t` |
| `&Work` | pointer to a struct: accesses, count, token |
| `Access` | struct: `uint64_t` placement, `uint32_t` kind (`AccessKind` as numbered) |
| `Nanos` | `uint64_t` |
| `Backend`, `Clock`, `OutcomeSink` | a context pointer with a table of function pointers |
| `Subject` | the same in the other direction: five function pointers from the C side |
| `InputLog::record` | function that takes the same record as `Subject::input` |
| `Input`, `Outcome` | the 64-byte record of the [binary format](docs/FORMAT.md#the-binary-form), so there is one definition for files and calls |
| `Settings` | its JSON text |
| `Option<ListId>` | `uint64_t`, 0 for none |
| `SyncPoints::hit` | function with a `const char *` |

For example:

```c
typedef struct ugv_backend {
    void *context;
    uint32_t (*create_heap)(void *context, uint32_t pool, uint64_t bytes, uint64_t *heap);
    uint32_t (*completed)(void *context, uint32_t queue, uint64_t *value);
    /* … */
} ugv_backend;
```

What the C side has to promise: its functions can be called from any thread, do not
unwind, and do not keep pointers after they return.

Until then, programs in other languages write a recording and use `ugv judge`.
