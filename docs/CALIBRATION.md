# How well the judge does

Measured with the reference implementation on Linux with 4 cores.
`ugv calibrate` repeats the parts marked with ✓ and prints current numbers.

## Mistakes that were planned from the start ✓

The rule that has to be named was fixed for each before the judge was finished. The
seeds take turns with three memory layouts and the configurations in which the mistake
matters.

| Mistake | Faults | Expected rule | Named in |
|---|---|---|---|
| `lost-revived-candidate` | none | 3 reclaim-in-time | 50 of 50 seeds |
| `early-return-after-signal-failure` | failed signal | 1 reuse-after-fence | 41 of 50 |
| `fence-published-before-signal` | thread switch | 1 reuse-after-fence | 50 of 50 |
| `rebuild-and-sort-every-step` | none | 5 bounded-work | 50 of 50 |
| `reuse-without-zeroing` | none | 2 clean-before-read | 50 of 50 |

The two fence mistakes run with a grace period of 1 ms. With the usual 500 ms, no work
of the generator runs long enough for them to do harm under rule 1, and what remains is
mostly found by rule 2.

## Mistakes the judge was not written for ✓

After the judge was finished, three more were added by an author who did not know it
and had fixed the expected rule before anybody saw a result. The judge was not changed
afterwards.

| Mistake | Faults | Expected rule | Named in |
|---|---|---|---|
| `leak-after-failed-placement` | flaky calls | 4 books-balance | 50 of 50 seeds |
| `upload-trusted-too-early` | flaky calls | 2 clean-before-read | 47 of 50 |

A third, `last-queue-only`, was named in only 6 of 50 seeds at first; see the next
section.

The author's own observer was compared with the judge for 200 seeds of each. No seed was
found in which a lifetime mistake did harm without being named.

## Mistakes that need a workload of their own ✓

The workload `streaming` rarely uses one resource on two queues at the same time, so it
seldom provokes two mistakes. `last-queue-only`, for example, did harm in 25 of 200 seeds,
and the judge named the rule in exactly these 25.
In the workload `shared-queues`, two or three queues use the same resources and one of
them is late. The judge was not changed for it.

| Mistake | Faults | Expected rule | `streaming` | `shared-queues` |
|---|---|---|---|---|
| `last-queue-only` | late fence | 1 reuse-after-fence | 6 of 50 | **50 of 50** |
| `clear-not-announced` | none | 2 clean-before-read | 4 of 50 | **50 of 50** |

`last-queue-only`: the slot remembers only the queue that used it last.
`clear-not-announced`: memory is cleared on one queue, and the others are not told to
wait for it.

Two more also use `shared-queues`:

| Mistake | Faults | Expected rule | Named in |
|---|---|---|---|
| `revived-while-being-freed` | thread switch | 1 reuse-after-fence | 50 of 50 |
| `pins-ignored` | none | 1 reuse-after-fence | 50 of 50 |

`revived-while-being-freed`: maintenance decides under a lock what to free, lets go of
the lock, and frees without looking again. A forced switch lets the next inputs of the
recording arrive in between. At first, a switch delivered 1 to 64 inputs, and the
mistake was named in 40 of 50 seeds. In the others, the resource came back but the work
that uses it was not submitted before the slot was freed, so no rule was broken.
A switch now delivers up to 24 to 128 inputs, which is mostly the rest of a frame. The
next maintenance step ends it in any case.

`pins-ignored`: a view outside of the code still refers to a resource, and the code frees
it as soon as it is covered or released. The author of the judge added this case to
rule 1 without knowing the mistake; it was written by somebody else, who did not know
how the judge does it. All other numbers were the same before and after.

## False alarms

* ✓ None in 5,600 replays (200 seeds, 2 workloads, 7 kinds of faults, 2 configurations)
  and 400 runs for rule 5.
* None in 2,800 replays of `streaming` with a grace period of 1 ms, and none in 5,600
  with four designs written by the author of the judge. These were run once.

## Known gaps

No rule covers this mistake yet: free neighbours are never merged, so memory fragments.
The books still add up; look at the curves of `ugv compare`.

The generated workloads do not pin a resource in the very moment in which it is being
freed. Tests of the judge with written scripts do.

A review of phase 1 found these errors, which are not fixed yet:

* `ugv judge` ignores work on queues numbered 1024 and above, without a word. Rule 1 can
  then pass a recording that breaks it. `ugv replay` refuses such a recording.
* `ugv judge` forgets a recorded use if the slot is freed before the submission that
  contains the use. Rule 1 then misses that the slot is reused too early.
* A recording that ends with a use that was never submitted, for example because it was
  cut off, makes rule 3 blame correct code in a replay.
* A recording without an end record that promises `shutdown` is reported as a leak.

The top of [`ugv-judge/src/lib.rs`](../crates/ugv-judge/src/lib.rs) lists what the judge
does not see within its rules.

## Replay against a run in real time ✓

A run of 12 s with real threads is recorded and replayed. Heap and dead memory are
compared at every snapshot (every 2 s). They may differ by 3 % or by a fixed amount,
whichever is more. The amount is one heap (64 MiB here) unless `--live-allow-mib` says
otherwise, and the report prints both. Four runs each, three programs at a time:

| Code | Heap | Dead memory | Runs over 3 % | Runs over the limit |
|---|---|---|---|---|
| reference implementation | equal | up to 8.4 MiB (8.6 %) | 1 of 4 | 0 of 4 |
| cache in `attach-gpu-alloc` | equal | up to 0.12 MiB (12.5 %) | 2 of 4 | 0 of 4 |
| region allocator in `attach-regions` | equal | up to 0.06 MiB (0.01 %) | 0 of 4 | 0 of 4 |

One heap is a generous limit. The cache never has as much dead memory at a snapshot, so
for its dead memory the check says nothing; for the heaps of all three it does.

**Recording inside the lock.** The recorder usually sits outside of the lock of the code
under test. If two threads come within microseconds, the recording does not tell which
of them got the lock first. The region allocator depends on that order, so it now
records its inputs itself, under its lock. 36 runs each way:

| | Outside the lock | Inside |
|---|---|---|
| Runs whose replay made the same decisions in the same order (over 15,000) | 0 | **36** |
| Runs with a difference at a snapshot | 16 | 10 |
| Largest difference, heap | 64 MiB | none |
| Largest difference, dead memory | 28 MiB | 24 MiB |

So the differences in what the code does disappear. What remains is the moment of the
snapshot: an input can arrive between the end of a maintenance step and the snapshot.
The generated workload gives up 24 MiB at the very moment of the first snapshot, and
sometimes these count already in one of the two runs. The limit of one heap allows that.

The lock alone was not enough on slower machines. In CI, the heap was still off by 64 MiB
once. A fence can finish after a maintenance step was recorded and before the code looks
at the fence. With a pause of 0.5 ms put in between, 6 of 6 runs differed from their
replay. The recording does show such a fence, and a replayed step now sees fences that
finished up to 1 ms after its beginning, if nothing else was recorded before them. After
that, 8 of 8 runs with the pause made the same decisions.

CI runs this check for the reference implementation and both examples.

## What it found by itself

The texture cache in `examples/attach-gpu-alloc` had two real mistakes when it was first
attached. Rule 2 found both:

* It cleared memory with a copy and did not signal a fence for it, so other queues could
  not wait for the zeros.
* It did not clear memory whose first use was an upload, although another queue could
  read the texture before the upload was submitted. This showed for some seeds only.
