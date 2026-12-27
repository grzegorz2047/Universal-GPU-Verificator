# C and C++

There are two ways, for two different places:

| | A recorder | The fake GPU |
|---|---|---|
| **Where** | in the real program, also in production | in a test |
| **What you add** | two C files: [`c/ugv_record.h`](../c/ugv_record.h) and [`c/ugv_record.c`](../c/ugv_record.c) | the header [`ugv.h`](../crates/ugv-c/include/ugv.h) and a library, written in Rust |
| **What it tells** | whether what the program did on a real GPU keeps the rules, as far as a recording shows it | all rules, with injected faults and forced thread switches, over hundreds of workloads |
| **What it needs** | calls where the program does something with memory | that your code reaches the GPU and the time through functions that you can replace |

Begin with the recorder if you want to look at a program as it is. Take the fake GPU if you
work on the allocator itself. A recording of the first can be replayed with the second.

A third way needs neither: write the [text form](FORMAT.md#the-text-form) with `printf`, as
[`pool.c`](../examples/c-writer/pool.c) does. That is easy, but slow.

## The recorder

```c
#include "ugv_record.h"
#include <stdio.h>

static int write_file(void *file, const void *bytes, size_t count)
{
    return fwrite(bytes, 1, count, (FILE *)file) == count ? 0 : 1;
}

int main(void)
{
    static uint64_t memory[(2 << 20) / sizeof(uint64_t)];
    ugv_recorder_config config = {0};
    ugv_recorder *rec;
    FILE *file = fopen("my.ugv", "wb");
    if (!file) {
        return 1;
    }
    /* So that nothing is lost in a buffer if the program crashes. */
    setvbuf(file, NULL, _IONBF, 0);
    config.memory = memory;
    config.memory_bytes = sizeof(memory);
    config.settings = "{\"ugv\":1,\"contains\":"
                      "[\"allocations\",\"submissions\",\"fences\",\"shutdown\"]}";
    config.write = write_file;
    config.user = file;
    if (ugv_recorder_open(&rec, &config) != UGV_RECORD_OK) {
        return 1;
    }
    ugv_record_slot_allocated(rec, 0, 1, 0, 0, 65536);
    ugv_record_submitted(rec, 1000, 0, 1, 0);
    ugv_record_slot_freed(rec, 2000, 1, 0, 0, 65536);
    ugv_record_fence_completed(rec, 900000, 0, 1, 899000);
    ugv_recorder_flush(rec); /* for example once per frame */
    return ugv_recorder_close(rec) != UGV_RECORD_OK || fclose(file) != 0;
}
```

Then:

```bash
ugv judge my.ugv
```

* The records can come from any number of threads. They take a place in a queue in the
  memory that you gave, and never wait. If the queue is full, the record is dropped and
  counted, and reports begin with a warning.
* `ugv_recorder_flush` writes, in the thread that calls it. Call it often enough.
* If the program crashes, everything up to the last flush can be read. The report says that
  the end is missing, and does not take what was left for a leak.
* [FORMAT.md](FORMAT.md) says what each record means, and what to put into `contains`: **only
  what you record completely.**
* **Try it with a short recording first**, and look at it with `ugv judge`. The recorder does
  not check the settings, and a mistake in them makes the whole recording unreadable. The report
  also says how many records were dropped. If there are some although the queue is large
  enough, a call has a wrong value: `ugv_record.h` lists what is not accepted.
* `UGV_RECORD_NOW` as the time asks your function `now`.
* With `UGV_RECORD_OFF` defined for the whole program, all calls disappear.

## The fake GPU

This is a `ugv` for code in C, with all commands. Only `create` to `destroy` are yours:

```c
#include "ugv.h"

/* Here, the code under test is only the harness itself. It would be your allocator. */
static ugv_status create(void *user, const ugv_setup *setup, void **subject)
{
    (void)user;
    *subject = (void *)(uintptr_t)setup->harness;
    return UGV_OK;
}

static ugv_status input(void *subject, const ugv_input *in)
{
    const ugv_harness *gpu = (const ugv_harness *)subject;
    if (in->type == UGV_SUBMITTED && ugv_submit(gpu, in->queue, NULL, 0) != UGV_OK) {
        /* Calls can fail, and your code has to cope with it. */
    }
    return UGV_OK;
}

static ugv_status maintain(void *subject)
{
    (void)subject;
    return UGV_OK;
}

static ugv_status memory(void *subject, ugv_memory *figures)
{
    (void)subject;
    figures->heap_bytes = 0;
    return UGV_OK;
}

static ugv_status destroy(void *subject)
{
    (void)subject;
    return UGV_OK;
}

int main(int argc, char **argv)
{
    static const char *const configs[] = {"default"};
    ugv_target target = {0};
    target.struct_bytes = sizeof(target);
    target.version = UGV_VERSION;
    target.name = "my allocator";
    target.configs = configs;
    target.config_count = 1;
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;
    return ugv_main(argc, argv, &target);
}
```

Build the library first. Rust is needed for this, but not for using it:

```bash
cargo build --release -p ugv-c
```

Then link it, statically on Linux:

```bash
cc -I crates/ugv-c/include my.c target/release/libugv_c.a -lm -lpthread -ldl -o my-ugv
```

On Windows, in a developer command prompt:

```bash
cl /MD /I crates\ugv-c\include my.c target\release\ugv_c.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib synchronization.lib
```

(If the linker misses something, a later version of Rust needs more. This names it all:
`cargo rustc --release -p ugv-c --crate-type staticlib -- --print native-static-libs`.)

Or use the shared library, `libugv_c.so` or `ugv_c.dll` with `ugv_c.dll.lib`. Now
`my-ugv replay` and `my-ugv calibrate` test your code.

How to attach an allocator is the same as in Rust, step by step in
[ARCHITECTURE.md](../ARCHITECTURE.md#attach-your-code). Read there which **three things are
easily overlooked**. Two complete examples:

| Example | Code under test |
|---|---|
| [`attach-vma`](../examples/attach-vma) | a texture cache in C++ on the published [VulkanMemoryAllocator](https://github.com/GPUOpen-LibrariesAndSDKs/VulkanMemoryAllocator), of which not a line is changed |
| [`twin.c`](../crates/ugv-c/tests/c/twin.c) | a small allocator in plain C, which a test compares with the same one in Rust |

What to know:

* **Errors.** Every call returns a status. A wrong call, such as a null pointer or an unknown
  kind of access, does nothing, and the run fails with a message that names the call. An unknown
  queue, pool, heap or placement only returns `UGV_INVALID`, and the run goes on. A failure in
  the library never reaches your code as a crash or an exception.
* **Texts are UTF-8.** On Windows, `main` gets its arguments in the code page of the system, so
  the program above cannot open a path with letters outside ASCII.
* **Your functions** may be called from several threads. They must not throw, and must not
  leave with `longjmp`: that cannot be caught.
* **An `assert` of your code ends the whole program**, not only the run, and there is no report.
* **What cannot be noticed:** a pointer that is neither null nor valid, a count that is too
  large, and a harness that is used after `destroy`.
* **If a run fails, `destroy` is not called for it.** What it had is leaked, and
  AddressSanitizer will say so. Threads of yours may go on using the harness: every call
  returns `UGV_STOPPED`.
* **Locks.** For the command `explore`, code can announce its locks with four functions that need
  no harness. [`locks.h`](../examples/attach-vma/src/locks.h) wraps `std::mutex` and
  `std::shared_mutex` with them, and [EXPLORE.md](EXPLORE.md) says what it brings.
* Rules of your own ([`CustomRule`](../ARCHITECTURE.md#rules-of-your-own)) can be written in
  Rust only.
