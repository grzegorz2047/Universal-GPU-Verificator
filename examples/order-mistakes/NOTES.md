# Notes

`order`, `finding`, `switches` and `moved_fences` of each mistake in `src/planted.rs` were written
and committed before anything in this package was run. They are never changed after that. What
turned out to be different is listed here.

## What was different

No mistake and no repair breaks a rule in a plain replay of the 50 seeds of its short workload, so the
code is as it was before the first run. That is the workload in which `ugv explore` looks for them.

In the **longer** workload of the same name, `room-before-unplace` breaks rule 4 in a plain replay of
each of the 50 seeds, without any switch: "the heap still holds resources". The other 14 mistakes
break no rule there. `thread-switch` runs that workload, too, so its 50 of 50 for this mistake say
nothing about its switches.

## What was looked at by running it

* `tests/plain.rs`: all variants in plain replays. The correct copy also in the longer workloads,
  with calls that fail, and with switches at its two named points.
* `tests/held.rs`: a step that is held up at its named point while the next frame begins. It shows
  `busy-lists-left-alone` and `newcomers-overwritten` with rule 3 in all 50 seeds, and nothing in
  the correct copy or in the moved gaps of these two. Also the correct copy with real threads.
* `tests/situations.rs`: how many of the 50 workloads contain what a mistake needs, by the inputs
  and a plain replay. It is an estimate: whether the rest of the frame leaves room for the order
  was not tried.

| Mistake | Seeds |
|---|---|
| `value-chosen-early` | 41 |
| `values-not-compared-again` | 31 |
| `never-below-the-start` | 49 |
| `only-uses-looked-at` | 36 |
| `flag-instead-of-count` | 23 |
| `too-young-to-be-done` | 24 |
| `locks-crossed` | 50 |
| `busy-lists-left-alone` | 50 |
| `newcomers-overwritten` | 50 |
| `room-before-unplace` | 48 |
| `memory-made-twice` | 13 |

The orders of the other nine mistakes, and all orders of the moved gaps, are found by reasoning
alone.

## What else can show

* Rule 3 is broken only two seconds after the last frame, so the run has to go on with steps that
  long. If the resource comes back in time, nothing is seen.
* `flag-instead-of-count`: if B is held before its `submit` and not after it, the submission names
  a placement that is gone. Then rule 4 is broken as well as rule 1.
* `value-chosen-early`: the same value that is too low can also free a slot too early in a later
  frame, which is rule 1. With one queue nobody waits for another, so only that is left.
* The moved gap of `never-below-the-start` can also set the number too low. Then a slot can be freed
  while a batch is under way, which is rule 1.

## Named points

There are two: `step begun`, after a step has looked whose turn has come, and `memory looked up`,
before a use is recorded. Neither lies in the gap of `value-chosen-early`,
`never-below-the-start`, `flag-instead-of-count` and `room-before-unplace`. In
`values-not-compared-again`, the step can be held at a point, but the submission cannot.

## Second set

`SECOND` in `src/planted.rs` has four more mistakes. Their author did not know how the search works,
nor how well it finds the first eleven. Their fields were written and committed before any of the
four was run, and so was this table. It says in how many of the seeds 1 to 50 of its short workload
the author expects what a mistake needs, by reading the generator and with the table above for
comparison.

| Mistake | Expected seeds |
|---|---|
| `same-sum-nothing-changed` | 35 |
| `enough-batches-are-over` | 20 |
| `clean-before-it-is` | 15 |
| `newcomers-by-position` | 46 |

What else they can show, by reasoning:

* `same-sum-nothing-changed`: if the work that uses the first resource in that place is submitted
  already, rule 1 is broken as well as rule 4.
* `enough-batches-are-over`: if A is held before its `submit`, that names a placement that is gone.
  Then rule 4 is broken as well as rule 1.
* `clean-before-it-is`: if A is held before `copy_zeros`, the zeros come while B reads. Then rule 1 is
  broken, with rule 2 or, if nobody has written there before, without it.
* `newcomers-by-position`: if another resource dies while the step is held, the step takes that one
  out instead, and does not panic. Then rule 3 is broken, unless it comes back.

### What was different

* No variant of the four breaks a rule in a plain replay of the 50 seeds, so the code is as it was
  before the first run.
* `tests/situations.rs` finds what they need in a different number of seeds than expected. As above,
  this is an estimate from the inputs and a plain replay:

| Mistake | Expected | Found |
|---|---|---|
| `same-sum-nothing-changed` | 35 | 44 |
| `enough-batches-are-over` | 20 | 22 |
| `clean-before-it-is` | 15 | 11 |
| `newcomers-by-position` | 46 | 46 |

* `newcomers-by-position` breaks rule 3 at least as easily as it panics: in almost every frame, a
  resource dies soon after another one came back, so the step has to go on before that to panic.
* `same-sum-nothing-changed` can break rule 2 as well as rules 4 and 1: the two resources in one
  place overwrite each other.

The author also looked whether the mistakes can happen at all, with code that is not kept: the calls
of a frame, or of two, on real threads that sleep at random places, and for
`enough-batches-are-over` the order of the three calls by hand. Each mistake was seen with the rule
or the panic that is predicted, and each moved gap with the same, apart from the one of
`newcomers-by-position`, which was only seen to break rule 3. `switches`, `moved_fences` and
`threads` are found by reasoning alone. The repairs and the correct copy broke no rule there.

All events of plain replays, also with calls that fail, are the same as before the second set was
added, for the correct copy and for all variants of the first eleven.

## The workloads changed after a review

The short workloads could submit a list again whose resource had gone away in between, and no queue
ever wrote what another one had used before. Both were corrected. So `tests/situations.rs` finds
what the mistakes need in another number of seeds than when they were written, always of 50:

| Mistake | Before | Now |
|---|---|---|
| `value-chosen-early` | 41 | 46 |
| `values-not-compared-again` | 31 | 29 |
| `never-below-the-start` | 49 | 48 |
| `only-uses-looked-at` | 36 | 35 |
| `flag-instead-of-count` | 23 | 31 |
| `too-young-to-be-done` | 24 | 21 |
| `locks-crossed` | 50 | 50 |
| `busy-lists-left-alone` | 50 | 50 |
| `newcomers-overwritten` | 50 | 50 |
| `room-before-unplace` | 48 | 47 |
| `memory-made-twice` | 13 | 11 |
| `same-sum-nothing-changed` | 44 | 44 |
| `enough-batches-are-over` | 22 | 31 |
| `clean-before-it-is` | 11 | 14 |
| `newcomers-by-position` | 46 | 46 |

The mistakes, their repairs and the predictions are as they were.

## One moved gap was none

The code of `value-chosen-early:moved` was correct until a review found it: `prepare` chose the value
early only for the mistake and for its right repair. So the third variant chose it after the
submission, as the correct copy does, and nothing could be found in it. Now it is chosen early there,
too, as `planted.rs` says. All other parts of the variant were there: a step does not signal while a
batch is under way, and another queue that has to wait still does.

The other 14 moved gaps were read again for this. Each of them has its gap. `tests/explore.rs` finds
each of the 15, so that another variant without a gap would be noticed: eight of the first set in the
small workload of the mistake, the four of the second set in a workload of their own, and also these
three, which are not found again in the small one:

* `value-chosen-early`: somebody has to make the queue signal in the middle of the submission, and only
  another queue that has to wait does that now. The small workload has nothing for it to wait for.
* `too-young-to-be-done`: the resource has to die after the submission of the list that uses it. In the
  mistake, it dies before.
* `flag-instead-of-count`: two batches have to be under way at once, and the second one still is when
  the step comes. That needs 2 switches, and the mistake needs 1. After a fix, only orders with as many
  as the finding needed are tried. In a workload of 8 inputs, a search with 2 switches finds it.
