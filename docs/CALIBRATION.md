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
| `early-return-after-signal-failure` | a failed signal leaves old fence values behind | `streaming` | failed signal | 1 | 45 | 183 |
| `fence-published-before-signal` | others see a fence value before it is signalled | `streaming` | thread switch | 1 | 50 | 199 |
| `rebuild-and-sort-every-step` | maintenance looks at everything that waits | `waiting` | none | 5 | 50 | 200 |
| `reuse-without-zeroing` | reused memory is not cleared | `streaming` | none | 2 | 50 | 200 |
| `leak-after-failed-placement` ¹ | a heap stays behind | `streaming` | flaky calls | 4 | 50 | 200 |
| `upload-trusted-too-early` ¹ | memory counts as overwritten before the submission | `streaming` | flaky calls | 2 | 50 | 199 |
| `last-queue-only` ¹ | a slot remembers only the last queue | `shared-queues` | late fence | 1 | 50 | 200 |
| `clear-not-announced` | other queues do not wait for the zeros | `shared-queues` | none | 2 | 50 | 200 |
| `revived-while-being-freed` | a decision to free is not checked again | `shared-queues` | thread switch | 1 | 50 | 198 |
| `pins-ignored` | views from outside do not count | `shared-queues` | none | 1 | 50 | 200 |
| `one-unpin-ends-all` | taking back one of two pins takes back both | `shared-queues` | none | 1 | 50 | 200 |
| `write-ignores-reads` | a write waits for the last write, not for reads | `shared-queues` | none | 1 | 50 | 200 |
| `waits-in-order` | one list in order of death, stops at the first that waits | `shared-queues` | none | 3 | 50 | 200 |
| `discarded-upload-trusted` | an upload counts although it was thrown away | `streaming` | none | 2 | 49 | 190 |
| `discard-drops-other-holds` | throwing one command list away drops the hold of others | `shared-queues` | none | 1 | 50 | 200 |
| `write-ignores-writes` | a write waits for reads, not for a write | `shared-queues` | none | 1 | 50 | 200 |
| `resubmission-forgotten` | a list that is submitted again is not waited for | `shared-queues` | none | 1 | 50 | 199 |

¹ Added after the first version of the judge by an author who did not know it.

The mistakes about fences, `last-queue-only` and `revived-while-being-freed` run with a
grace period of 1 ms. With the usual 500 ms, little work runs long enough for them to do
harm.

`early-return-after-signal-failure` is the rarest, with 183 of 200.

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
  that other queues read; one job of 4.5 to 6 s on one queue while the others go on; and
  command lists that stay open for some frames next to others, of which some are thrown
  away. Without these, the last three mistakes in the table were named rarely or never.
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
* None in 9,800 replays with 700 seeds and 700 runs for rule 5, and none in 1,400 replays
  of each example. These were run once.

### Recordings

A recording is judged without running any code, so what it says about command lists and
slots matters. The author of the judge wrote random programs that know themselves what they
did wrong. They have up to three open lists for a queue, submit lists again, throw some
away, move resources, have several slots for one resource, and get memory late or not at
all. Half of them last longer than 2 s, so that rule 3 has something to check. Some use the
`id` of a resource or a submission number again, learn of the newest completion first, write
one `fence-completed` for each list, round `delay_ns`, measure it from the first of several
lists or not at all, name a wrong slot, list or queue, or use memory that a resource has
lost. A test runs 2,000 of them, and 200,000 correct and 200,000 careless ones were run once
for each recording:

| Recorded | Rule | Correct programs blamed | With open cases | Careless programs that broke the rule | Named with certainty | Open cases only |
|---|---|---|---|---|---|---|
| `list` and `slot-used` | 1 | 0 | 18,794 | 66,371 | 55,236 | 11,135 |
| | 3 | 0 | 3,048 | 11,367 | 9,540 | 1,827 |
| `list` | 1 | 0 | 82,847 | 59,316 | 28,555 | 30,761 |
| | 3 | 0 | 17,198 | 11,356 | 7,664 | 3,692 |
| `slot-used` | 1 | 0 | 61,974 | 45,284 | 21,542 | 23,742 |
| | 3 | 0 | 2,666 | 15,326 | 10,761 | 4,565 |
| neither | 1 | 0 | 105,175 | 36,148 | 13,893 | 22,255 |
| | 3 | 0 | 12,830 | 15,288 | 9,154 | 6,134 |

With both fields, the open cases come from programs that name wrong slots or slots that they
have lost, leave uses out, do not measure how long work took, write one `fence-completed`
for each list of a submission, use an `id` again, or choose slots late. No mistake was
passed over without a word.

A list that is submitted again and again costs memory only once. A recording of 1,000 uses in
one list and 10,000 submissions needs 13 MiB. Before, it was 318 MiB.

A second generator, by the author of the reference implementation, agrees: with both
fields, none of 1,200 correct programs was blamed and none of 537 mistakes missed; with
less, nobody was blamed, and every mistake that was not named was counted as open.

* None in 252 recordings of the reference implementation and of each example. They were
  made from replays, faults included, and then judged as recordings. This found an error in
  the judge that no other test had shown: rule 3 blamed memory that a busy queue was still
  clearing.

The workload with held back work found real errors in the judge: 90 false alarms in 840
runs, all by rule 3, before it knew about recorded work, and one more in the cache of
`attach-gpu-alloc` after that.

## Known gaps

No rule covers this mistake yet: free neighbours are never merged, so memory fragments.
The books still add up; look at the curves of `ugv compare`.

Resources that share memory on purpose are not supported. Rule 4 calls that a mistake.

The generated workloads do not pin a resource in the very moment in which it is being
freed. Tests of the judge with written scripts do.

More mistakes were put into a private copy of the reference allocator, some of them by a
reviewer. With correct code, 280 runs of this copy gave no alarm.

| Mistake | Named in |
|---|---|
| a slot remembers only two of three queues | 57 of 280 |
| maintenance does not look whether it is still the same death | 7 of 280 |
| other queues wait for the fence value before the one that covers the zeros | 175 of 280 |
| recorded work is protected by the grace period only | 165 of 280 |
| the hold of a list that is thrown away is never dropped | 280 of 280 |
| a resource whose last pin goes after its release is never queued | 140 of 280 |
| only the last use of a submission gets the fence value | 264 of 280 |
| closing one use of a resource drops all holds on it | 138 of 280 |

Two were never named in 672 runs each: a pin does not bring a dead resource back, and
neither does uncovering it. The resource then loses its slot although it is needed, which
to the judge looks like a move.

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
nothing for it.

44 runs on Linux, eleven at a time:

| Code | Runs | All decisions the same | Largest difference, heap | Dead memory | Most dead memory |
|---|---|---|---|---|---|
| region allocator, records under its lock | 16 | **16** | none | none | 1,086 MiB |
| the same, recorded outside the lock | 8 | 0 | none | none | 1,086 MiB |
| reference implementation | 12 | 0 | none | none | 258 MiB |
| cache in `attach-gpu-alloc` | 8 | 0 | none | none | 201 MiB |

An earlier version of this table said 16 of 16 as well, and then the test failed on Windows.
A run on an idle computer hits the bad moments rarely, so threads are now held up on purpose.
The test `a_replay_repeats_a_live_run_with_threads_that_are_held_up` makes one run of 3 s for
each of these moments. It holds up the first thread that comes there, and then one at regular
intervals:

| Moment | Held up | For |
|---|---|---|
| an input is recorded, and the GPU has not been called yet | every 101st | 6 ms |
| before a look at a fence | every third | 3 ms |
| between a submission and its signal | every seventh | 5 ms |
| a step is over, and the fences do not move again yet | every second | 9 ms |
| a heap was refused | each | 0.4 ms |
| the memory report is made, and the snapshot is not recorded yet | every second | 50 ms |

CI does this once on each system. After the last change, the live tests of the example were
repeated 48 times on each, eight of them at the same time in the end:

| Runs in CI | Linux | Windows | All decisions the same |
|---|---|---|---|
| held up as above | 288 | 288 | 576 |
| not held up | 48 | 48 | 96 |
| cut off while work is running | 144 | 144 | 288 |
| two lists submitted together, one much longer | 48 | 48 | 96 |

A program that is not part of the repository chose at random instead: at one kind of moment,
15 % of the threads were held up, for any time up to 7 ms. On Linux, with 24 runs of 3 s at
once and both configurations in turn:

| Threads held up | Runs | All decisions the same |
|---|---|---|
| between the recorded input and the call to the GPU | 96 | 96 |
| before a submission | 96 | 96 |
| between the submission and the signal | 96 | 96 |
| after the record of a maintenance step | 48 | 48 |
| after a step, before the fences move again | 48 | 48 |
| after a refused heap | 96 | 96 |
| around other calls to the GPU | 192 | 192 |
| nowhere | 48 | 48 |

Another 1,160 runs were cut off after 0.3 to 1.8 s, in the middle of work, with both workloads
and many seeds: all the same, too.
Before the shutdown was left out of the comparison, 2 of 160 such runs differed, although
nothing was wrong with them. The memory at the snapshots was the same in all runs.

What the code does to shut down is not compared. It waits for the GPU then, and the replay need
not wait at the same places. Everything before that counts, also if only the replay does it.

**Why the decisions.** Memory alone does not show that the order is lost: the second row
would pass. If two threads come within microseconds, a recorder outside of the lock does
not know which of them got the lock first. The region allocator depends on that order. One
test makes the same comparison and fails if two inputs are swapped, but it does not always
notice that the allocator records outside of its lock. Another test does: it holds one
thread just before or just after its record is written, and lets a second one overtake it
if it can.

**The failure on Windows.** One run of the region allocator took another way than its replay
after 624 of 4,808 decisions. No record was missing. The gap was in the replay: it made
periods out of the recorded refusals of memory, 1 ms longer on both sides, because a record
marks only a moment. In the live run, a thread was a little late, and its request was granted
less than 1 ms after a refused one. The replay refused it. With a pause of up to 1 ms after
each refusal, 8 of 24 runs of the old version differed, on Linux too. For code that records
its inputs, the replay now answers each request as it was answered while the same input was
handled. Other code asks at other times, so for it the periods are still used.

The work after that found two more gaps. Command lists that go to a queue together had only
one common completion in the recording, although the first can be finished long before the
last if a thread is held up in between. Now each has its own. And if a thread recorded an
input between the answer of the code about its memory and the record of the snapshot, the
snapshot stood behind that input. With threads held up there, dead memory at a snapshot
differed now and then, by up to 0.94 MiB. The live run now asks again. Each of these has a
test that fails without the fix.

A fourth gap could only be seen by code that clears memory with a copy of its own. A step was
recorded with one time, and the fences stood still from the first look of the step on. A fence
that passed in between was seen by the live step. If no submission of the application ended
with it, no record told the replay. Now it is the same moment, and the test
`a_fence_that_passes_before_the_first_look_of_a_step_is_not_seen_by_the_step` puts a fence there
each time.

**What cannot be compared exactly**, also for code that records its inputs:

* Code that clears memory with a copy of its own and gives the memory back before other work
  reached that queue. No record says when such a copy is finished, so the replay can see the
  fence earlier or later. A hand-made case with a pause of 7 ms made the same decisions in 9
  of 15 runs. The generated workload has never contained this.
* Code that looks at fences outside of its maintenance steps. It can see a fence that finished
  after the recorded time of the input. This follows from the design and was not measured; no
  attached code does it and records its inputs.
* Code in which two calls overlap in a way that matters. A replay makes one call after the
  other, and a recording does not say how far each one was. The test allocator in
  `crates/ugv-c/tests/c/twin.c` gives its lock back while it submits, and each submission waits
  for everything that the other queues have by then. If one is held up before its signal, the
  next one does not wait for it, but in the replay it does. With every seventh submission held
  up for 5 ms there, 5 of 8 live runs differed from their replay. An input that comes in while a
  maintenance step has given its lock back can have the same effect.
* Code that asks how much memory is free. The answers are not recorded. No attached code does
  this either.
* Code that reads the clock after it has recorded an input. The replay has the recorded time,
  and the live run is already a little later. In a maintenance step it can be the other way
  round: a replay begins the step at the time of the last fence that it saw in the live run.
  If a limit lies in between, the decision differs. This follows from the design, too. The
  reference implementation and the cache read the clock, but neither records its inputs.

All of them count as different; nothing is left out of the comparison for them.

**Why 1 MiB.** This is for code that does not record its inputs itself. An input that arrives
between the end of a maintenance step and the snapshot can count in one run and not in the
other. Before the generated frames were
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
