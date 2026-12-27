# Does a texture hold the right data when it is read?

**Draft of the design. Nothing of it is written yet.**

```bash
ugv contents check run.jsonl
```

This is for programs that keep copies of an application's memory in GPU textures and decide
themselves what to send, and when. There is one rule:

> When submitted work reads a level of a texture, that level holds what the application's memory held
> in the level's range at that moment.

Two textures may lie on the same range. As long as nobody reads a level, it may be missing, old or
overwritten. The checker never asks which texture owns a range.

## The file

One JSON object per line, in the order in which things happened. An unknown key or type is an error.
Names that [`FORMAT.md`](FORMAT.md) has as well mean the same here. A complete example:

```json
{"ugv_contents":1,"name":"example","contains":["textures","writes","fills","gpu-writes","write-backs","reads","submissions","waits","fences"]}
{"type":"texture","id":1,"name":"wall","levels":[[0,65536],[65536,16384],[81920,4096]]}
{"type":"written","start":0,"bytes":86016}
{"type":"filled","texture":1,"levels":[1,2],"from":"memory","queue":1,"list":1}
{"type":"submitted","queue":1,"submission":1,"list":1}
{"type":"queue-waits","queue":0,"for":1,"submission":1}
{"type":"read","texture":1,"levels":[1,2],"queue":0,"list":1}
{"type":"submitted","queue":0,"submission":1,"list":1}
{"type":"fence-completed","queue":0,"submission":1}
{"type":"texture","id":2,"name":"sign","levels":[[0,4096]]}
{"type":"written","start":0,"bytes":4096}
{"type":"filled","texture":2,"levels":[0,0],"from":"memory","queue":0,"list":2}
{"type":"decided","texture":1,"levels":[0,2],"what":"ended","why":"another texture lies on it","other":2}
{"type":"written","start":65536,"bytes":16384}
{"type":"decided","texture":1,"levels":[1,1],"what":"left-out","why":"the texture has ended"}
{"type":"read","texture":1,"levels":[1,2],"queue":0,"list":2}
{"type":"read","texture":2,"levels":[0,0],"queue":0,"list":2}
{"type":"submitted","queue":0,"submission":2,"list":2}
{"type":"end","records":17,"dropped":0}
```

The sign lies on level 0 of the wall, which nobody reads. That is fine. Level 1 is old:

```text
RULES
  arrived          kept
  up-to-date       BROKEN, 1 read
  not-overwritten  kept

FAULTS
  1. texture 1 "wall", level 1: old since line 14. 1 read, 1 level
       line  4  filled from memory, queue 1, submission 1. This is what the level holds
       line 13  decided: ended, because another texture lies on it (texture 2 "sign")
       line 14  the application wrote all 16384 bytes of it. No upload after that
       line 15  decided: left-out, because the texture has ended
       line 16  read by queue 0, submission 2

5 levels were read: 4 right, 1 wrong, 0 open
```

### Records

`levels` is `[first,last]`. `part` is `[from,bytes]` inside the level's range; without it, all of the
level is meant. `"part":"some"` means that nobody knows which part. `list` may be missing, as in
`FORMAT.md`.

| Type | Keys | Meaning |
|---|---|---|
| `texture` | `id`, `levels`, `name`? | It exists and holds nothing yet. For each level `[start,bytes]` in the application's memory, in any order; ranges may overlap. Array layers count as further levels |
| | `loose`? | `true`: the ranges are larger than the levels, for example because small levels share a block |
| | `older`? | `true`: it existed before the recording, so its content is not known |
| `released` | `id` | It is gone. The `id` can be used again |
| `written` | `start`, `bytes` | The application's processor wrote there |
| | `zeros`?, `possible`? | It wrote only zeros. Perhaps nothing changed, or only a part: for example, only the page is known |
| `hash` | `start`, `bytes`, `hash` | The bytes that are there now have this hash. Equal hashes of a range are equal bytes, so writing the same again makes nothing old |
| `staged` | `stage`, `start`, `bytes` | The program copied the application's memory into a buffer of its own, for a later upload |
| `filled` | `texture`, `levels`, `part`?, `queue`, `list`?, `from` | **The program** gives a level its content. `from` is `"memory"` (read at this line), `"memory-when-run"` (the GPU reads it itself), `{"stage":7}`, `"zeros"`, `"nothing"` (new memory, old content lost) or `{"texture":2,"level":0,"part":[0,4096]}` |
| `gpu-written` | the same; `from`? | **The application's** work on the GPU writes a level. With `from`, it is a copy or a clear, and a copy is also a certain read of its source |
| `read` | `texture`, `levels`, `part`?, `queue`, `list`? | Work that certainly uses these levels |
| | `possible`? | `true`: it is only bound, or a view of it exists somewhere |
| `read-back`, `written-back` | `texture`, `level`, `queue`, `list`?, `stage`; `stage` | The GPU copies a level into a buffer; the program writes this buffer into the application's memory |
| `submitted`, `discarded`, `fence-completed` | as in `FORMAT.md`; no `delay_ns` needed | A submission number is used once for each queue |
| `queue-waits` | `queue`, `for`, `submission` | What is submitted to `queue` from here on runs after this submission of queue `for` |
| `decided` | `texture`, `levels`, `what`, `why`?, `other`? | A decision of the program, in its own words. It explains a fault and never makes or clears one |
| `frame` | `frame` | A number for the report |

A copy moves bytes unchanged. If it does not, because the two textures see memory in different ways,
it says `"converts":true`.

## What a level holds, and what it should hold

Every write gets a name: the application's write in line 14, the GPU's write in line 30, zeros. The
checker follows names, not bytes. For each piece of a level it knows two of them:

* **What it holds**: the name that the last `filled` or `gpu-written` left there. An upload brings the
  names that the application's memory had when it was **read**, so in the line of `staged` or of
  `filled`, not at the submission. A copy brings those that its source had when the copy ran.
* **What it should hold**: the last write to this range before the read, by the application's processor
  or by its GPU work through *any* texture on this range. A write by the GPU is not in the
  application's memory until a `written-back`, so an upload brings what was there before.

If the two are equal in every piece, the level is right. If not, the rule that is broken says why:

| Rule | The level |
|---|---|
| `arrived` | got nothing, or something that never belonged to this range |
| `up-to-date` | holds an earlier state; the report names the first write that is missing |
| `not-overwritten` | held the right state, and something was written over it |

The report also looks for the upload that should have been: none, thrown away with its list, never
submitted, or run only after the read. Reads with the same rule, the same such reason and the same
decision are one entry with counts; without a decision, there is one entry for each texture.

## What comes first

The **line** decides between the application's processor and anything else: a write counts for a read,
an upload or a write by the GPU if its line comes before theirs. So write a `read` where the
application asks for the work. A program that records lists long before it submits them
puts `"moment":"submitted"` into the first line: then the line of the `submitted` counts for reads.
That is always so if a list is submitted again.

Between two pieces of work on the **GPU**, the line does not count. One runs before the other only if

* it comes earlier in the same list, or its list was submitted earlier to the same queue, or
* the other one's queue had to wait for it (`queue-waits`), also through a third queue, or
* its `fence-completed` comes before the `submitted` of the other one.

A queue may wait for a submission that comes later in the file. Work in a list that was thrown away
never runs: it fills nothing, changes nothing and reads nothing. Without any of these, the order is not
known, and the checker takes every write that could be the last one before the read.

## Fault, right or open

A read is a **fault** only if the level is wrong in every reading of the file, and **right** only if it
is right in all of them. Anything else is an **open case**, counted by its reason:

* the read is only `possible`, and the level would be wrong;
* the order of two queues is not known, or the lines and the queues contradict each other about which of
  two writes came last, and it matters;
* a write is only `possible`, or touches a part of a `loose` range, and no `hash` settles it;
* `"part":"some"`, if the wrong bytes could lie in this part or outside it. If an old upload replaces the
  whole level afterwards, that is a fault, wherever the part was;
* the GPU reads the application's memory itself, and it is written before the fence;
* the level holds a **newer** state than the one in the line of the read;
* the content comes from before the recording or from a copy that converts, or the application never
  wrote to the range.

`contains` is required and lists what is recorded **completely**. If a name is missing:

| Missing | Then |
|---|---|
| `textures` | records with an unknown `id` are counted and not checked. Otherwise they are an error |
| `writes`, `fills`, `gpu-writes`, `submissions` | all three rules are `SKIPPED`, with this reason. What looks wrong is open |
| `write-backs` | an upload over something that the GPU wrote is open |
| `waits`, `fences` | with several queues, more orders stay unknown, and so more cases are open |
| `reads` | what is recorded is checked; the report says that there were more reads |

If records were `dropped`, everything counts as missing. If the last line is cut off or `end` is
missing, that is a warning, and all lines before it count.

## What part 2 will add

Here, each level has memory of its own that nothing else touches, and `"from":"nothing"` is all that can
happen to it. Part 2 adds one record, `bound`: these pieces of a heap, or none, are now bound to pieces of
a level, on a queue like all other work. What a level holds is then kept for each piece of a heap, and a level
looks through its bindings. That gives two more rules: the level has memory (`has-memory`), and nobody wrote
to it through another texture (`not-shared-over`). Two textures on one piece with the same names in it stay
right. No record of part 1 changes. If `bound` never occurs, nothing changes.

## What it cannot see

* It knows only what the file says. A write that the program did not notice is only found if somebody
  else records it.
* A wrong conversion of the right bytes, such as a wrong format.
* A read of a level counts for the whole level, unless it has a `part`. Whether a draw used exactly the
  wrong pixels is not known.
* A write while another thread reads the same bytes. Record such a write twice, before its first byte and
  after its last one.
