# How well the judge does

Measured with the reference implementation on Linux with 4 cores.
`ugv calibrate` repeats the parts marked with ✓ and prints current numbers.

## The mistakes ✓

Each mistake is built into the reference allocator and has a rule that has to name it.
The seeds take turns with three memory layouts and the configurations in which the
mistake matters. `calibrate` asks for 80 % of 50 seeds.

| Mistake | What goes wrong | Workload | Faults | Expected rule | 50 seeds | 200 seeds |
|---|---|---|---|---|---|---|
| `lost-revived-candidate` | a resource that came back is never reclaimed | `streaming` | none | 3 | 50 | 200 |
| `early-return-after-signal-failure` | a failed signal leaves old fence values behind | `streaming` | failed signal | 1 | 40 | 174 |
| `fence-published-before-signal` | others see a fence value before it is signalled | `streaming` | thread switch | 1 | 49 | 193 |
| `rebuild-and-sort-every-step` | maintenance looks at everything that waits | `waiting` | none | 5 | 50 | 200 |
| `reuse-without-zeroing` | reused memory is not cleared | `streaming` | none | 2 | 50 | 200 |
| `leak-after-failed-placement` ¹ | a heap stays behind | `streaming` | flaky calls | 4 | 50 | 200 |
| `upload-trusted-too-early` ¹ | memory counts as overwritten before the submission | `streaming` | flaky calls | 2 | 50 | 199 |
| `last-queue-only` ¹ | a slot remembers only the last queue | `shared-queues` | late fence | 1 | 50 | 200 |
| `clear-not-announced` | other queues do not wait for the zeros | `shared-queues` | none | 2 | 50 | 200 |
| `revived-while-being-freed` | a decision to free is not checked again | `shared-queues` | thread switch | 1 | 50 | 200 |
| `pins-ignored` | views from outside do not count | `shared-queues` | none | 1 | 50 | 200 |
| `one-unpin-ends-all` | taking back one of two pins takes back both | `shared-queues` | none | 1 | 50 | 200 |
| `write-ignores-reads` | a write waits for the last write, not for reads | `shared-queues` | none | 1 | 50 | 199 |
| `waits-in-order` | one list in order of death, stops at the first that waits | `shared-queues` | none | 3 | 49 | 199 |
| `discarded-upload-trusted` | an upload counts although it was thrown away | `streaming` | none | 2 | 47 | 185 |

¹ Added after the first version of the judge by an author who did not know it.

The mistakes about fences, `last-queue-only` and `revived-while-being-freed` run with a
grace period of 1 ms. With the usual 500 ms, little work runs long enough for them to do
harm.

`early-return-after-signal-failure` is at the limit with the first 50 seeds, and at 87 %
with 200. In the other 26 seeds, no rule is broken.

**The judge has been changed since.** The numbers of the first version, 50, 41, 50, 50
and 50 for the first five mistakes, came from a judge that had been finished before
anybody saw a result. Later reviews found errors in it. Pinned resources, recorded
work that is not submitted yet, and writes that overtake reads were added to rules 1 and
3 because of them. The author of the judge was told which case is judged wrongly, but
does not write the mistakes and has not read the reference implementation.

## The workloads ✓

| Workload | Layouts (memory unit, queues, pools) |
|---|---|
| `streaming` | 4 KiB, 2, 2 · 64 KiB, 3, 2 · 2 MiB, 1, 1 |
| `shared-queues` | 4 KiB, 2, 2 · 64 KiB, 3, 2 · 2 MiB, 3, 2 |

`streaming` rarely uses one resource on two queues at the same time. It named
`last-queue-only` in 6 of 50 seeds and `clear-not-announced` in 4 of 50, which is why
`shared-queues` exists: there, two or three queues use the same resources and one of
them is late.

What the workloads contain because a mistake was missed without it:

* `shared-queues`: a second pin on half of the pinned resources; overwrites of resources
  that other queues read; and one job of 4.5 to 6 s on one queue while the others go on.
* `streaming` with three queues: work that is recorded and submitted 2.5 to 3.5 s later.
  Half of it is thrown away instead, and some is still open at the end.
* `streaming`: 2 % of the batches of uploads are thrown away, and the resources used
  anyway.

**A thread switch in maintenance** hands over the next 24 to 128 inputs, but the next
maintenance step ends it, so it covers about the rest of one frame. A switch used to
hand over 1 to 64 inputs, and `revived-while-being-freed` was named in 40 of 50 seeds.
One reason was an error in the judge, which forgot recorded work if its slot was freed
before the submission. Without this error, the old number finds the mistake in 168 of
200 seeds. In 31 of the other 32, no slot was taken away from recorded work, so no rule
was broken. In the last one, the resource got new memory for a second use before the
same submission, which looks like a move.

## False alarms

* ✓ None in 2,800 replays (200 seeds, 2 workloads, 7 kinds of faults) and 200 runs for
  rule 5. Four configurations take turns: two strategies, each with a grace period of
  500 ms and of 1 ms. Without a grace period, slots are reused as soon as possible, and
  that is where most mistakes in waiting show.
* None in 9,800 replays with 700 seeds, and none in 1,400 of each example. These were run
  once.
* None in 252 recordings of each example. They were made from replays and then judged as
  recordings.
* None in 24,000 random recordings that were compared with a second, independent
  implementation of rule 1. No mistake was missed there either.

The workload with held back work found real errors in the judge: 90 false alarms in 840
runs, all by rule 3, before it knew about recorded work, and one more in the cache of
`attach-gpu-alloc` after that.

## Known gaps

No rule covers this mistake yet: free neighbours are never merged, so memory fragments.
The books still add up; look at the curves of `ugv compare`.

Resources that share memory on purpose are not supported. Rule 4 calls that a mistake.

The generated workloads do not pin a resource in the very moment in which it is being
freed. Tests of the judge with written scripts do.

Four more mistakes were put into a copy of the reference allocator. Two were never named
in 672 runs each: a pin does not bring a dead resource back, and neither does uncovering
it. The resource then loses its slot although it is needed, which to the judge looks
like a move. The other two are named by rule 1. A slot that remembers only two of three
queues: in all 112 runs of `shared-queues` with three queues and a grace period of 1 ms,
and in 100 of 112 with the usual one. Thrown away work that takes the work of all other
queues with it: in half of the runs of `streaming` with three queues.

The top of [`ugv-judge/src/lib.rs`](../crates/ugv-judge/src/lib.rs) lists what the judge
does not see within its rules.

## Replay against a run in real time ✓

A run of 12 s with real threads is recorded and replayed. Heap and dead memory are
compared at every snapshot (every 2 s), and all decisions with their order.

| | Code that records its inputs itself | Other code |
|---|---|---|
| Decisions | all the same, in the same order | the number of equal ones is only printed |
| Heap | no difference | 3 % or one heap, whichever is more |
| Dead memory | 1 MiB (`--live-allow-mib`) | 1 MiB |

If a figure never gets larger than its limit, the report says that the check means
nothing for it. That is so for the dead memory of the cache in `attach-gpu-alloc`, which
is never more than 0.4 MiB at a snapshot.

64 runs, up to eight at a time, half of them with only two cores and three other busy
programs:

| Code | Runs | All decisions the same | Largest difference, heap | Dead memory | Most dead memory |
|---|---|---|---|---|---|
| region allocator, records under its lock | 16 | **16** | none | none | 1,051 MiB |
| the same, recorded outside the lock | 8 | 1 | none | none | 1,051 MiB |
| reference implementation | 24 | 2 | none | none | 176 MiB |
| cache in `attach-gpu-alloc` | 16 | 0 | none | none | 0.4 MiB |

**Why the decisions.** Memory alone does not show that the order is lost: the second row
would pass. If two threads come within microseconds, a recorder outside of the lock does
not know which of them got the lock first. The region allocator depends on that order. One
test makes the same comparison and fails if two inputs are swapped, but it does not always
notice that the allocator records outside of its lock. Another test does: it holds one
thread just before or just after its record is written, and lets a second one overtake it
if it can.

**Why 1 MiB.** An input that arrives between the end of a maintenance step and the
snapshot can count in one run and not in the other. Before the generated frames were
moved away from the snapshots by 6 ms, 48 runs differed by up to 0.44 MiB for that
reason. An earlier version allowed one heap (64 MiB) or 3 %, which would have passed
every run from before the recording moved under the lock.

**A fence in the middle of a step.** A fence can finish after a maintenance step was
recorded and before the code looks at the fence. With a pause of 0.5 ms put in between,
6 of 6 runs differed from their replay. The recording does show such a fence, and a
replayed step sees fences that finished after its beginning, if nothing else was
recorded before them.

A fence can also finish between the looks at two queues. The replay then showed it to
both looks, and about 1 of 340 runs on a busy computer failed, or 4 of 4 with a pause of
0.5 ms after each look. In a run in real time, the fake GPU now stands still from the
first look of a step to its end, unless the code waits for a fence. With the pause, 6 of
6 runs then made the same decisions.

CI runs this check for the reference implementation and both examples.

## What it found by itself

The texture cache in `examples/attach-gpu-alloc` had two real mistakes when it was first
attached. Rule 2 found both:

* It cleared memory with a copy and did not signal a fence for it, so other queues could
  not wait for the zeros.
* It did not clear memory whose first use was an upload, although another queue could
  read the texture before the upload was submitted. This showed for some seeds only.

The long job in `shared-queues` showed a third, by rule 3. The cache kept its dead
textures in one list and stopped at the first one that had to wait. While one queue was
busy for five seconds, everything that died after that waited as well, also what this
queue had never used. A texture now waits only for the work that uses it. The region
allocator in `examples/attach-regions` did the same with its regions, and its own rule
found it in 2 of 2,800 runs.

What it did **not** find: a reviewer read the cache and found that a pin could bring back
the older of two textures with one name, and that the cache forgot whether the first
upload of a texture had taken place if the texture was dead at that time or the
submission failed. The generated workloads do not contain these cases. Tests with written
recordings now do.
