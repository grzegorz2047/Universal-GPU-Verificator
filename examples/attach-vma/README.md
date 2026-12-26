# A texture cache on VulkanMemoryAllocator

Tests C++ code that uses a published allocator,
[VulkanMemoryAllocator](https://github.com/GPUOpen-LibrariesAndSDKs/VulkanMemoryAllocator)
3.3.0, against the fake GPU of `ugv`. Not a line of the allocator is changed, and no Vulkan
driver or loader is needed.

| File | What it is |
|---|---|
| [`fetch.sh`](fetch.sh) | downloads the allocator and the Vulkan headers into `target/vma` and checks them |
| [`cache.h`](src/cache.h), [`cache.cpp`](src/cache.cpp) | the code under test, as a renderer could have it; it knows nothing of `ugv` |
| [`fake_vulkan.h`](src/fake_vulkan.h), [`fake_vulkan.cpp`](src/fake_vulkan.cpp) | the few Vulkan functions that the allocator calls, on top of `ugv.h` |
| [`adapter.cpp`](src/adapter.cpp) | inputs become calls, decisions become reports, and `main` |
| [`vma.h`](src/vma.h), [`vma.cpp`](src/vma.cpp) | include and compile the allocator, without its warnings |
| [`locks.h`](src/locks.h) | locks that announce themselves, for the cache and, through `VMA_MUTEX` and `VMA_RW_MUTEX`, for the allocator |

For your own code on the same allocator, copy `fake_vulkan`, `vma` and `locks.h`, and write an adapter.
Two things tie `fake_vulkan` to this cache:

* It includes `cache.h` for the interface `Queues`, through which the cache submits, signals and
  waits, and for `Access` and `ImageUse`. Put yours in their place.
* An image has no size of its own there. Each `VkImageCreateInfo` needs an `ImageSize` in
  `pNext`, or `vkCreateImage` fails.

**One mistake cannot be found in this way:** new memory from the fake GPU is full of zeros, but
Vulkan does not promise that. Code that reads the first image in a new `VkDeviceMemory` without
clearing it gets no alarm. The cache here clears every image that it has not written.

## Build and run

From the root of the repository, on Linux:

```bash
examples/attach-vma/fetch.sh
cargo build --release -p ugv-c
c++ -std=c++17 -O2 -pthread -I crates/ugv-c/include -I target/vma examples/attach-vma/src/*.cpp \
    target/release/libugv_c.a -lm -ldl -o target/attach-vma
target/attach-vma calibrate --bug-seeds 50 --clean-seeds 15
```

On Windows, run `fetch.sh` in Git Bash, and the rest in a developer command prompt:

```bash
cargo build --release -p ugv-c
cl /std:c++17 /O2 /MD /EHsc /I crates\ugv-c\include /I target\vma examples\attach-vma\src\*.cpp /Fo:target\ /Fe:target\attach-vma.exe target\release\ugv_c.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib synchronization.lib
target\attach-vma calibrate --bug-seeds 50 --clean-seeds 15
```

`cargo test -p ugv-c --test vma` builds it with each compiler that is there. It checks that no
correct run gives an alarm, and that each mistake is found in as many seeds as the table "The
mistakes" says. It is skipped, and says so, if `fetch.sh` did not run.

## The correct cache

210 runs with both workloads and all kinds of faults, and 15 runs for rule 5: no alarm. Rules 1
to 4 had something to check in each of the 210 runs. The two configurations are two ways in which
the allocator looks for a place: the best one, or the first one.

Refused memory only matters in the workload `streaming`. In 15 runs with the faults
`out-of-memory`, 247 uses had to be left out because the allocator got nothing. In
`shared-queues`, everything fits into the blocks that the allocator has already.

## The mistakes

Each can be switched on in the cache, with `--bug`. The rule, the workload and the faults were
chosen before the first run and not changed after it.

| Mistake | What goes wrong | Rule | Workload, faults | Why there | Found in 50 seeds |
|---|---|---|---|---|---|
| `freed-at-submission` | memory is freed when the work is submitted, not when its fence is reached | 1 | `streaming`, none | textures die all the time while work runs | 50 |
| `wrong-fence` | the fence of queue 0 is read for every queue | 1 | `shared-queues`, `late-fence` | needs queues that are not equally fast | 49 |
| `freed-after-coming-back` | a texture that is wanted again stays on the list and is destroyed | 1 | `shared-queues`, none | there, textures come back and are pinned | **2** |
| `not-cleared` | contents that nobody has written are read | 2 | `streaming`, none | memory is reused all the time | 50 |
| `forgotten-after-reset` | a dead texture is not looked at again when its last open command list is thrown away | 3 | `streaming`, none | lists are thrown away there | 45 |
| `looks-at-all` | each step looks at every texture that waits | 5 | (its own) | | 50 |

`calibrate` demands 80 % and therefore reports one check as `FAILED`, with exit status 1.

**Why one of them is found so rarely.** The mistake happens in 39 of the 50 seeds. But in nearly
all of these cases, no command list uses the texture at that moment and nothing has pinned it.
The cache then creates it anew at the next use and clears it. No memory is used too early, and
nothing old is read: the texture has only lost its contents, and no rule of `ugv` covers that.
Only a texture that is pinned, or that a command list uses which is submitted afterwards, breaks
rule 1. The same mistake is found more often in other places. This was measured afterwards, and
the choice above was left as it was:

| 50 seeds | none | `late-fence` | `out-of-memory` | `thread-switch` | `everything` |
|---|---|---|---|---|---|
| `streaming` | 15 | 18 | 19 | 50 | 50 |
| `shared-queues` | 2 | 2 | 2 | 9 | 16 |

So look at more than one workload and kind of faults before you believe that a mistake is not
there.

## The run in real time

The cache does not record its inputs itself, so the replay of the run in real time may differ
by 3 % or one heap. The allocator asks how much memory is left (`VK_EXT_memory_budget`), and
does not try to get any while the answer is 0. A recording does not contain these answers, so
the replay sees shorter periods without memory. The heaps differ by about 4 %, or 12 MiB of 300.
Without that extension, it is less than 1 MiB.
