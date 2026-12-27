# Universal-GPU-Verificator (`ugv`)

`ugv` tests code that manages GPU memory: allocators, texture caches, anything that
decides when memory can be reused. It replays a workload against that code on a fake
GPU and tells you in seconds which rule was broken, where, and what happened just
before. No graphics card, driver or game is needed.

It does not contain an allocator to use. The allocator in here exists to calibrate
the test.

## The rules

| | Name | Rule |
|---|---|---|
| 1 | `reuse-after-fence` | A freed slot is not reused before every queue that used it has passed its fence. A resource that something outside still refers to (pinned), or that recorded work will use, is not freed at all. A write waits for reads and writes on other queues. |
| 2 | `clean-before-read` | No queue reads a reused slot before its zeroing or a full overwrite is complete and visible to that queue. |
| 3 | `reclaim-in-time` | A resource that stays dead, and that no recorded work needs, is reclaimed within a set time (2 s). |
| 4 | `books-balance` | Units, heaps and handles add up at every step, and nothing is left at the end. |
| 5 | `bounded-work` | Work per maintenance step does not grow with the number of waiting resources. It is counted, not timed. |

A rule that had nothing to check is `SKIPPED`, with the reason. That is not a pass.

If a recording does not say which command list or which slot is meant, and a rule is broken
in one reading and kept in another, nobody is blamed. The report counts these **open
cases** for each rule and says what is missing.

## Try it

```bash
cargo run --release -p ugv-cli -- calibrate
```

This takes about a minute on 4 cores. It checks that `ugv` finds the mistakes built into
the reference allocator, stays silent about the correct one, and gives the same results
as a run in real time.

```bash
cargo run --release -p ugv-cli -- replay --bug reuse-without-zeroing
```

```bash
cargo run --release -p ugv-cli -- compare --html compare.html
```

To compare two logs of a real program, before and after a change, use `ugv runs compare`.
It needs no recording of allocations, only a small text file with your own figures:
[`docs/RUNS.md`](docs/RUNS.md). With the same files, `ugv runs forecast` says where a budget
such as memory went, when it will be used up, and what a saving would bring.

If a picture is wrong, `ugv frames compare` finds the pass that broke it first. It needs a short
description of what each pass read and wrote, from a good frame and a bad one, and the good one
may come from another machine: [`docs/FRAMES.md`](docs/FRAMES.md).

If textures are old, black or belong to something else, `ugv contents check` finds the reads that got
the wrong data, and what should have been uploaded. It needs a recording of what was written, uploaded
and read: [`docs/CONTENTS.md`](docs/CONTENTS.md).

Some mistakes show only if one thread is held up at the wrong moment. `ugv explore` looks for
them, shows step by step what happened, and writes a file that repeats it each time:
[`docs/EXPLORE.md`](docs/EXPLORE.md).

```bash
cargo run --release -p ugv-cli -- explore --bug revived-while-being-freed --config first-fit,grace-ms=1
```

There are two generated workloads: `streaming`, and `shared-queues`, in which two or
three queues use the same resources while one of them is late, or busy for seconds. In
both, several command lists are open for a queue at the same time; some are thrown away and
some are submitted twice. Choose with `--workload`; `calibrate` uses both.

`ugv help` lists everything. The commands:

| Command | What it does |
|---|---|
| `judge FILE` | applies the rules to the decisions in a recording; runs no code |
| `replay [FILE]` | replays a workload against the code and applies all rules |
| `compare [FILE]` | replays in two configurations and plots heap and dead memory against streamed data |
| `runs compare A B` | compares two logs of a real program at equal progress; replays nothing |
| `runs forecast RUN...` | says where the budget of a run goes and when it is used up; replays nothing |
| `frames compare GOOD BAD` | says in which pass a bad frame begins to differ from a good one; draws nothing |
| `frames check FILE` | lists what is odd in one frame, such as NaN |
| `contents check FILE` | says which reads of a texture level got old, foreign or no data, and why |
| `explore [FILE]` | tries many orders of the threads, and repeats a mistake that depends on them |
| `calibrate` | checks the harness and the attached code over many seeds |
| `synth OUT` | writes a generated workload |
| `convert IN OUT` | turns a recording into text or binary |

The exit status is 0 if nothing was found, 1 if a rule was broken, 2 if the command
could not run. `explore` has one more: [`docs/EXPLORE.md`](docs/EXPLORE.md). For `runs compare` it is 1 only if a limit given with `--fail-if` is
exceeded, and for `frames` never.

## Test your own code

**In any language, without linking anything:** write a recording and run `ugv judge`.
The text form is one JSON object per line, and allocations, frees, submissions and
fences are enough for rules 1 and 4. A program that has several command lists open at a
time gives each a number. [`docs/FORMAT.md`](docs/FORMAT.md) has it all;
[`examples/c-writer`](examples/c-writer/pool.c) is a complete program in C.

**In C or C++, at full speed:** copy two files, [`c/ugv_record.h`](c/ugv_record.h) and
[`c/ugv_record.c`](c/ugv_record.c), and record from any number of threads.
[`docs/C.md`](docs/C.md) shows it in 20 lines.

**With all rules and injected faults:** let your code talk to the two traits `Backend`
and `Clock`, and write a small adapter. [`ARCHITECTURE.md`](ARCHITECTURE.md) goes
through it step by step. This works in Rust, and in C and C++ with the header
[`ugv.h`](crates/ugv-c/include/ugv.h), see [`docs/C.md`](docs/C.md). The examples:

| Example | Code under test |
|---|---|
| [`attach-vma`](examples/attach-vma) | in C++: a texture cache on the published [VulkanMemoryAllocator](https://github.com/GPUOpen-LibrariesAndSDKs/VulkanMemoryAllocator) |
| [`attach-gpu-alloc`](examples/attach-gpu-alloc) | a texture cache on the published allocator [`gpu-alloc`](https://crates.io/crates/gpu-alloc) |
| [`attach-regions`](examples/attach-regions) | an allocator without free lists that recycles whole heaps, with a rule of its own and a settings file |

### Settings for the rules

`--rules FILE` switches rules off or changes their limits. What the file does not
mention stays as it is:

```json
{
  "rules": {
    "reclaim-in-time": { "within_ms": 5000 },
    "bounded-work": { "enabled": false }
  }
}
```

## Limits

Every report ends with this list:

* no real driver was involved
* driver memory overhead and page tables are not counted
* no shaders ran and no picture was checked
* nothing here says how fast real hardware is
* the application's reaction to different memory behaviour is not simulated

What the judge is known to miss is listed at the top of
[`crates/ugv-judge/src/lib.rs`](crates/ugv-judge/src/lib.rs), and how it did with
mistakes it was not written for in [`docs/CALIBRATION.md`](docs/CALIBRATION.md).

The time to judge a recording grows with its length. Two shapes are known in which it grows
with the square, and neither matters in practice:

* Tens of thousands of uses of the same resource that are not submitted yet, in many open
  command lists or in one: 40,000 take about 6 s.
* An id that is used again and again, in a recording that names no slot for its uses but
  slots for resources that no list uses: 100,000 records take about 2 s.

Not supported yet:

* Resources that are mapped page by page can be recorded but are not judged.
* Resources that share memory on purpose, such as temporary render targets that take
  turns. Rule 4 calls that a mistake.

## Reports

`--json FILE` writes a report with two parts. `result` is the same in every byte for
the same input, on Linux and Windows; CI compares them. `timing` holds everything that
was measured in real time and never decides anything except in the check of the live
run.

## Licence

MIT or Apache-2.0, at your option. All test data comes from the generator in this
repository. Please keep it that way: no recordings, code or names from games,
consoles, emulators or vendor SDKs.
