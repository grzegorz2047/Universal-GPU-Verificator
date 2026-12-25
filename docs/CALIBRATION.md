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
| `fence-published-before-signal` | thread switch | 1 reuse-after-fence | 49 of 50 |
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
| `last-queue-only` | late fence | 1 reuse-after-fence | **6 of 50** |

`last-queue-only` is missed for most seeds. The slot remembers only the queue that used
it last, and work on other queues is forgotten. To see whose fault the misses are, the
author's own observer was compared with the judge for 200 seeds: the mistake did harm in
25 of them, and the judge named the rule in exactly these 25. So the judge does not
overlook it, but **the generated workload seldom provokes it**: it rarely uses one
resource on two queues at the same time. Run more seeds, or a recording of your own, if
your code shares resources between queues a lot.

In the same comparison, no seed was found in which any of the other lifetime mistakes
did harm without being named.

## False alarms

* ✓ None in 2,800 replays (200 seeds, 7 kinds of faults, 2 configurations) and 400
  runs for rule 5.
* None in 2,800 more with a grace period of 1 ms, and none in 5,600 with four designs
  written by the author of the judge. These were run once.

## Known gaps

No rule covers these mistakes yet:

* A resource is freed although a view outside the code still pins it.
* Free neighbours are never merged, so memory fragments. The books still add up; look
  at the curves of `ugv compare`.
* A resource comes back between the decision to free it and the act. A forced thread
  switch runs maintenance, never an input of the application, so a replay cannot
  produce this order.

The top of [`ugv-judge/src/lib.rs`](../crates/ugv-judge/src/lib.rs) lists what the judge
does not see within its rules.

## What it found by itself

The texture cache in `examples/attach-gpu-alloc` had a real mistake when it was first
attached: it cleared memory with a copy and did not signal a fence for it, so other
queues could not wait for the zeros. Rule 2 found it in the first run.
