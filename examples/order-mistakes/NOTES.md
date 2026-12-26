# Notes

`order`, `finding`, `switches` and `moved_fences` of each mistake in `src/planted.rs` were written
and committed before anything in this package was run. They are never changed after that. What
turned out to be different is listed here.

## What was different

Nothing so far. No mistake and no repair breaks a rule in a plain replay of the 50 seeds, so the
code is as it was before the first run, too.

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
