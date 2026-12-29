# Does a texture hold the right data when it is read?

```bash
ugv contents check run.jsonl
```

This is for programs that keep copies of an application's memory in GPU textures and decide
themselves what to send, and when. There is one rule:

> When submitted work reads a level of a texture, that level holds what the application's memory held
> in the level's range at that moment.

Two textures may lie on the same range. As long as nobody reads a level, it may be missing, old or
overwritten. The checker never asks which texture owns a range.

## A first recording

This is the least that finds a level that never arrived, and one that is old:

```json
{"ugv_contents":1,"contains":["textures","writes","fills","gpu-writes","submissions"]}
{"type":"texture","id":1,"levels":[[0,65536],[65536,16384]]}
{"type":"written","start":0,"bytes":81920}
{"type":"filled","texture":1,"levels":[1,1],"from":"memory","queue":0}
{"type":"read","texture":1,"levels":[0,1],"queue":0}
{"type":"submitted","queue":0,"submission":1}
{"type":"end","records":5}
```

Level 0 never arrived. So a program needs five types: `texture`, `written`, `filled`, `read` and
`submitted`. Three more are needed if they apply to it:

* `hash`, if it knows only that a page was written, and not whether these bytes changed. Without it, such a
  program finds what never arrived, but an old level stays an open case. It is enough to record the hash
  that it computes anyway to decide whether to send a level again.
* `gpu-written`, if the application's work on the GPU writes to textures.
* `discarded`, if command lists are thrown away. If your program resets a list and uses it again, write a
  `discarded` at every reset. Without it, the old work in the list would run once more.

List a kind in `contains` if you record all of it, **also if there is none in your program**. Without
`gpu-writes`, for example, any level could have been drawn, and nothing is certain.

## The file

One JSON object per line, in the order in which things happened. An unknown key or type is an error.
Names that [`FORMAT.md`](FORMAT.md) has as well mean the same here. Any record can have a time `t`, which
is not used. A complete example:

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
example: 2 textures, 4 levels

RULES
  arrived          kept
  up-to-date       BROKEN, 1 read
  not-overwritten  kept

FAULTS
  1. texture 1 "wall", level 1: old since line 14. 1 read of 1 level
       line   4  filled from memory, queue 1, submission 1. This is what the level holds
       line  13  decided: ended, because another texture lies on it (texture 2 "sign")
       line  14  the application wrote all 16384 bytes of it. No upload brought this state
       line  15  decided: left-out, because the texture has ended
       line  16  read by queue 0, submission 2

5 levels were read: 4 right, 1 wrong, 0 open
```

### Records

`levels` is `[first,last]`. `part` is `[from,bytes]` inside the level's range; without it, all of the
level is meant. `"part":"some"` means that nobody knows which part. `list` may be missing, as in
`FORMAT.md`.

| Type | Keys | Meaning |
|---|---|---|
| `texture` | `id`, `levels`, `name`? | It exists and holds nothing yet. For each level `[start,bytes]` in the application's memory, in any order; ranges may overlap. Array layers count as further levels |
| | `loose`? | The ranges are larger than the levels, for example because small levels share a block. `true` for all levels, or `[first,last]`. What the GPU writes to such a level goes to a part of the range that nobody knows, for every other level there. A `part` of it has to contain something of the level |
| | `older`? | `true`: it existed before the recording, so its content is not known |
| `released` | `id` | It is gone. The `id` can be used again |
| `written` | `start`, `bytes` | The application's processor wrote there. 0 bytes are refused, here and in all other records |
| | `zeros`?, `possible`? | It wrote only zeros. Perhaps nothing changed, or only a part: for example, only the page is known |
| | `queue`?, `list`? | Not the processor wrote there, but work on the GPU, straight into the memory: [see below](#work-that-writes-into-the-memory-itself) |
| `hash` | `start`, `bytes`, `hash`, `zeros`? | The bytes that are there now have this hash, and all of them are zero, or not: [see below](#hashes). `hash` is any text. With `zeros`, it may be missing |
| `staged` | `stage`, `start`, `bytes` | The program copied the application's memory into a buffer of its own, for a later upload. `stage` is any number that you give to this copy |
| `filled` | `texture`, `levels`, `part`?, `queue`, `list`?, `from` | **The program** gives a level its content. `from` is `"memory"` (read at this line), `"memory-when-run"` (the GPU reads it itself), `{"stage":7}`, `"zeros"`, `"nothing"` (new memory, old content lost) or `{"texture":2,"level":0,"part":[0,4096]}` |
| `gpu-written` | the same; `from`? | **The application's** work on the GPU writes a level. With `from`, it is a copy or a clear, and a copy is also a certain read of its source |
| `read` | `texture`, `levels`, `part`?, `queue`, `list`? | Work that certainly uses these levels |
| | `possible`? | `true`: it is only bound, or a view of it exists somewhere. It is never a fault |
| `read-back`, `written-back` | `texture`, `level`, `queue`, `list`?, `stage`; `stage` | The GPU copies a level into a buffer; the program writes this buffer into the application's memory |
| `submitted`, `discarded`, `fence-completed` | as in `FORMAT.md`; no `delay_ns` needed | A submission number is used once for each queue. There can be 64 queues |
| `queue-waits` | `queue`, `for`, `submission` | What is submitted to `queue` from here on runs after this submission of queue `for`. A queue that waits for itself is refused. Leave out a wait for work from before the recording: if the file never shows the submission, all reads that come after it are open |
| `decided` | `texture`, `levels`, `what`, `why`?, `other`? | A decision of the program, in its own words. It explains a fault and never makes or clears one |
| `frame` | `frame` | A number for the report |

A copy moves bytes unchanged. If it does not, because the two textures see memory in different ways,
it says `"converts":true`. A copy between a `loose` level and one that is not brings the bytes of the range as they lie
there; if that is not so, it converts, too.

`stage` is a name for the data, not for the buffer. It may be used again: a `filled` gets what was `staged`
last with this number **before its own line**, and a later `staged` does not change it, even if the
upload has not run yet. If your program really overwrites the buffer too early, that is a mistake in the use of
that buffer, which `ugv judge` looks for. The same is true for `read-back` and `written-back`.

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

A level that holds nothing, or only zeros that the program itself put there, has not `arrived` as soon as
its range was written, **perhaps** written, or has a `hash`: whatever is there, it was not sent. For such
zeros, that needs to be known a little better, because the application may have written zeros, too. If its
writes are only possible, a `hash` with `"zeros":false` makes it a fault, one with `true` makes it right, and
without any it is open.

A write by the GPU counts as new bytes. If the work that wrote them had read something wrong, the report names
that read, and not all that follows from it.

The report also looks for the upload that should have been: none, thrown away with its list, never
submitted, or run only after the read. Reads with the same rule, the same such reason and the same
decision are one entry with counts; without a decision, there is one entry for each texture.

### Hashes

Without any hash, two writes count as different. That is a convention: nobody records a write to say that nothing
changed. As soon as a hash covers a state, the hashes decide about it, and only **two hashes of one range** prove
something: one of the state that the level holds, computed when that was in the memory, and one of the state that it
should hold. The range has to be that of the level or lie inside it.

* **Equal**: the level is right there, whatever was written in between.
* **Different**: the level is wrong for certain, if nothing uncertain lies between the hash and what it is used for.
* **Only one of them**, or none of exactly the same range: open ("no two hashes show whether the bytes differ").
  `"zeros"` counts like a hash, and all zeros are the same.

So a program that decides by hashes records one for each state that it sends, and one for the state at a read. For
each upload it computes one anyway. A program that has only a hash at each upload finds an old level only after the
next hash.

The checker does not conclude anything from several hashes together: that A equals B here and B equals C there, that a
range that was copied has the hash of its source, or that a small range is equal because a larger one is. All that is
open. A write that is only `possible` after a hash makes the case open again, until there is a new hash.

If the **same** state of a range has two hashes that differ, a write is missing in the recording. The report has a
note with both lines, and all that depends on this state is open, before the second hash and after it. The same goes for
every place in the recording where a copy between levels went: it can have brought the changed bytes along.
Contradictions that need more than two hashes to be seen are not noticed.

### Work that writes into the memory itself

A job on the GPU can write straight into the application's memory, and textures are sent from there afterwards.
This is a `written` with a `queue` and, if you have any, a `list`. It happens when that work runs, and is ordered
like all other work on the GPU. An upload for which the **processor** reads the memory sees it only after a
`fence-completed` that shows it finished. If the work was submitted and there was no fence yet, nobody knows, and
the case is open. The same goes if the processor writes there before the fence.

### A recording that starts in the middle

A `fence-completed` for a submission that is not in the file is accepted and counted: that work came before. A
`written-back` of a copy that is not in the file is accepted, too, but nobody knows which range it changed. So
`write-backs` counts as missing then. Give a texture that existed before `"older":true`.

## What comes first

The **line** decides between the application's processor and anything else: a write counts for a read,
an upload or a write by the GPU if its line comes before theirs. So write a `read` where the
application asks for the work. A program that records lists long before it submits them
puts `"moment":"submitted"` into the first line: then the line of the `submitted` counts for reads
and for writes by the GPU. That is always so if a list is submitted again.

Between two pieces of work on the **GPU**, the line does not count. One runs before the other only if

* it comes earlier in the same list, or its list was submitted earlier to the same queue, or
* the other one's queue had to wait for it (`queue-waits`), also through a third queue, or
* its `fence-completed` comes before the `submitted` of the other one.

A queue may wait for a submission that comes later in the file. Work in a list that was thrown away
never runs: it fills nothing, changes nothing and reads nothing. Without any of these, the order is not
known, and the checker takes every write that could be the last one before the read.

If a submission has several lists, one `fence-completed` can stand for all of them, or each list has its own.
A single one counts for all if a later submission of the same queue has one, too. Otherwise the recording can
have ended before the others came, and only the first list is finished for certain.

## Fault, right or open

For each piece of a level, the checker keeps the **set of names** that it may hold, and the set that it
should hold. The piece is wrong only if the two sets have nothing in common, and right only if both are the
same single name. A level is a **fault** if one piece is wrong, and **right** if all are. Anything else is an
**open case**, counted by its reason. Links between pieces, or between the two sets, are not followed:
"either both are new, or both are old" is open, although it is right in both cases. This can only turn a
fault or a right level into an open case, never the other way round. The reasons:

* the read is only `possible`, and the level would be wrong. The report lists these reads like the faults, under
  a title of their own, but they break no rule and do not change the exit status. If it is not even certain that
  the level would be wrong, the reason is one of the others;
* the order of two queues is not known, or the lines and the queues contradict each other about which of
  two writes came last, and it matters;
* a write is only `possible`, and no `hash` settles it;
* the level is `loose`, and not all pieces of its range are wrong. The others could be the level;
* `"part":"some"`, if the wrong bytes could lie in this part or outside it. Work that writes to an unknown part may
  also have changed nothing. So it is open, too, if an old upload replaces the whole level afterwards;
* the GPU reads the application's memory itself, and it is written before the fence;
* the level holds a **newer** state than the one in the line of the read;
* the content comes from before the recording or from a copy that converts, or the application never
  wrote to the range;
* a hash covers one of the two states, but no two hashes show whether they differ, [as above](#hashes);
* two hashes of the same state contradict each other;
* the work ran after a submission that the file never shows.

`contains` is required and lists what is recorded **completely**. If a name is missing:

| Missing | Then |
|---|---|
| `textures` | records with an unknown `id`, a level that does not exist, or a size that does not fit are counted and not checked. Otherwise they are an error. A known `id` can belong to a new texture, so all three rules are `SKIPPED` |
| `writes`, `fills`, `gpu-writes`, `submissions` | all three rules are `SKIPPED`, with this reason. What looks wrong is open |
| `write-backs` | for a range that a level drew to anywhere in the file, an upload after that is open, and hashes prove nothing there: neither a fault nor a right level. It is assumed that the program writes back only what the application's GPU work wrote. If a list that is submitted again could hold a `read-back`, see below |
| `waits`, `fences` | with several queues, more orders stay unknown, and so more cases are open. Without `waits`, work of queues that really wait for each other forever counts as work that ran |
| `reads` | what is recorded is checked; the report says that there were more reads |
| `reads` or `write-backs`, and a list is submitted twice | it could be a new list with the same number, so all three rules are `SKIPPED`. Use each number once, or write `discarded` before a new list |

If records were `dropped`, or if `end` gives another number of records than there are, everything counts as
missing. If the last line is cut off or `end` is missing, that is a warning, and all lines before it count.

In a recording with `SKIPPED` rules, "right" means only: as far as the file shows.

If the file ends before the submissions of all queues, work of another queue that is not in the file could still have come
in between. A recording that is cut off is checked as if there was none.

The exit status is 0 if no rule was broken, 1 if one was, and 2 if the file is refused. Look for `SKIPPED`
and for the open cases: 0 says nothing about them.

## How well it works

Measured with [a simulated machine](../crates/ugv-contents/tests/machine/mod.rs) that has real bytes, so the
truth about each read is known, and a program that streams textures: small textures packed closely, levels
that lie on unread levels of their neighbours, new textures at old addresses, views that grow and shrink or
are left behind, copies, writes by the GPU, two queues, and too little memory. No data from a real program was
used, so **these numbers say nothing about yours**. To count again, which takes a few minutes:

```bash
CASES=0..3000 cargo test --release -p ugv-contents --test streaming a_correct -- --nocapture
CASES=0..1000 cargo test --release -p ugv-contents --test streaming planted -- --nocapture
CASES=0..600 cargo test --release -p ugv-contents --test streaming nobody_had -- --nocapture
CASES=0..300 cargo test --release -p ugv-contents --test streaming without_exact -- --nocapture
CASES=0..20000 cargo test --release -p ugv-contents --test soup -- --nocapture
cargo test --release -p ugv-contents --test size -- --ignored --nocapture
```

**Correct programs.** Four strategies (send everything, only what is read, as late as possible, share between
textures) in 3000 runs each: 0 faults and 0 open cases in 1,266,576 certain reads.

**Mistakes.** Nine mistakes, one at a time, in 1000 runs each with 105,168 certain reads. The first number is
for a program with a queue of its own for uploads, the second one for a single queue:

<!-- mistakes -->
| Mistake | Wrong reads | Named, with the right reason | With another reason | Open | Called right | Right, but open |
|---|---|---|---|---|---|---|
| replaced as soon as another texture overlaps the range, although only unread levels do | 18,484 / 18,509 | 18,363 / 18,396 | 9 / 9 | 112 / 104 | 0 / 0 | 0 / 0 |
| a finer level was written before the view that needs it, and never sent | 5,797 / 6,412 | 5,651 / 6,273 | 0 / 0 | 146 / 139 | 0 / 0 | 0 / 0 |
| of two textures in use, the older one wins | 15,938 / 15,938 | 15,938 / 15,938 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| the newer one wins, although only the older one is read | 14,065 / 14,067 | 14,065 / 14,067 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| comes back into use, marked as sent | 37,246 / 29,239 | 37,246 / 29,239 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| an upload taken off the list stays marked as done | 10,997 / 9,995 | 10,943 / 9,924 | 0 / 0 | 54 / 71 | 0 / 0 | 0 / 0 |
| an upload has the old memory, and the new state is marked | 540 / 787 | 433 / 641 | 0 / 0 | 107 / 146 | 0 / 0 | 0 / 0 |
| a copy reads a level that was never sent | 611 / 611 | 609 / 609 | 2 / 2 | 0 / 0 | 0 / 0 | 0 / 0 |
| an old upload replaces what the GPU wrote | 11,330 / 11,330 | 11,330 / 11,330 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
<!-- end of mistakes -->

A read with "another reason" is a fault, but the report names a rule that does not fit the mistake. Open are the
reads where a hash covers one of the two states and not the other one. This program records a hash when bytes were
written that were there before.

**Mistakes that nobody had thought of.** Somebody who knew only the simulated program, and not the checker,
made up fifteen more, in 600 runs each with 63,902 certain reads. The checker was finished before. Later it was
changed because of the recordings below and of two reviews, which made more cases open:

<!-- more mistakes -->
| Mistake | Wrong reads | Named, with the right reason | With another reason | Open | Called right | Right, but open |
|---|---|---|---|---|---|---|
| the draws do not wait for the queue of the uploads | 30,229 / 0 | 0 / 0 | 0 / 0 | 30,229 / 0 | 0 / 0 | 12,727 / 0 |
| the uploads do not wait for the draws before them | 11,189 / 0 | 0 / 0 | 0 / 0 | 11,189 / 0 | 0 / 0 | 14,877 / 0 |
| the upload takes the memory, although the GPU has a newer state | 3,483 / 3,483 | 3,483 / 3,483 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| the copy for a write-back is made before the draw | 2,569 / 3,078 | 2,569 / 3,078 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| a staged copy ends too early | 683 / 3,553 | 655 / 3,396 | 28 / 157 | 0 / 0 | 0 / 0 | 0 / 0 |
| a staging buffer is used again too early | 216 / 3,292 | 216 / 3,292 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| the last level is forgotten | 26,339 / 26,339 | 26,339 / 26,339 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| a new texture takes over the content of an old one at its address | 2,420 / 2,392 | 1,994 / 1,992 | 0 / 0 | 426 / 400 | 0 / 0 | 0 / 0 |
| the end of a write is rounded down | 6,150 / 6,297 | 5,587 / 5,728 | 0 / 0 | 563 / 569 | 0 / 0 | 0 / 0 |
| only the last of several writes is sent | 162 / 165 | 98 / 102 | 1 / 1 | 63 / 62 | 0 / 0 | 161 / 186 |
| the GPU reads the memory itself, too late | 7,211 / 4,992 | 4 / 4 | 0 / 0 | 7,207 / 4,988 | 0 / 0 | 1,623 / 2,244 |
| new data is sent behind the draw | 4,111 / 4,544 | 3,922 / 4,303 | 189 / 59 | 0 / 182 | 0 / 0 | 0 / 0 |
| all levels are marked as sent, not only the visible ones | 561 / 624 | 559 / 622 | 2 / 2 | 0 / 0 | 0 / 0 | 0 / 0 |
| overlapping textures share one mark for changes | 195 / 61 | 195 / 61 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| small levels are thought to stay when a texture is evicted | 15,790 / 11,330 | 15,790 / 11,330 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
<!-- end of more mistakes -->

If only the last of several writes is sent, many wrong reads are open: 44 % in 4,700 runs (1,155 of 2,628), and none of
them was called right. The level then holds a mixture of an old state and a new one. No hash was ever computed of this
mixture, and one covers what should be there, before or after the read. So the file does not show whether the old part
has other bytes, and 2,385 right reads are open for the same reason. The exact judge below got the 125 such reads of the
600 runs, each with the lines about its range, and leaves all of them open, too. With a hash of each part, one for the
state that is sent and one for the state at the read, this can be decided.

Three of them are hardly ever blamed. Without a wait between two queues, or if the GPU reads memory while it changes,
the draw *can* get the right bytes, so the checker cannot call it wrong. The report counts these cases as "the
order of the work is not known" and "the memory was written while the GPU could read it". **If a program that waits
correctly has many open cases with these two reasons, a wait is missing**, in the program or in the recording.

**Without exact writes.** Here a write is only known to be somewhere in a block, and a hash settles it, in 300 runs:

<!-- hashes -->
| Mistake | Wrong reads | Named, hash at each upload | Named, hash at each read | Called right | Right, but open |
|---|---|---|---|---|---|
| replaced as soon as another texture overlaps the range, although only unread levels do | 5,579 / 5,579 | 99.1 % | 99.8 % | 0 / 0 | 94 / 16 |
| a finer level was written before the view that needs it, and never sent | 1,516 / 1,516 | 94.6 % | 99.9 % | 0 / 0 | 9 / 7 |
| of two textures in use, the older one wins | 4,869 / 4,869 | 100.0 % | 100.0 % | 0 / 0 | 18 / 18 |
| the newer one wins, although only the older one is read | 4,401 / 4,401 | 100.0 % | 100.0 % | 0 / 0 | 18 / 18 |
| comes back into use, marked as sent | 8,696 / 8,696 | 100.0 % | 100.0 % | 0 / 0 | 16 / 16 |
| an upload taken off the list stays marked as done | 2,229 / 2,229 | 100.0 % | 100.0 % | 0 / 0 | 17 / 17 |
| an upload has the old memory, and the new state is marked | 589 / 589 | 47.2 % | 99.7 % | 0 / 0 | 236 / 20 |
| a copy reads a level that was never sent | 169 / 169 | 91.1 % | 95.3 % | 0 / 0 | 17 / 17 |
| an old upload replaces what the GPU wrote | 2,537 / 2,537 | 0.0 % | 0.0 % | 0 / 0 | 6 / 6 |
<!-- end of hashes -->

The rest is open, because the state that was sent, or the one that was read, has no hash. The last mistake is never
named: the old state has a hash, and what the GPU wrote has none, so nothing shows that the bytes differ. A program
that wants to find it needs a `written-back` and a `hash` after such work.

**All possible runs.** For short recordings there is [an exact judge](../crates/ugv-contents/tests/exact/mod.rs). It
shares no code with the checker, and goes through everything that can have happened: each order that the queues allow,
each choice for a write that is only possible, for an unknown part and for a `loose` level, and what a kind that is not
in the file can hide. An answer of the checker is accepted only if it is so in all of these runs. The judge takes one
thing from this document: that two writes without a hash differ. It looked at all 184,470 recordings of up to five
steps out of fifteen, of which 1,007 cannot happen at all, and at 5,895 random ones with up to ten steps:

```bash
LONG=1 cargo test --release -p ugv-contents --test small short -- --nocapture
CASES=0..20000 cargo test --release -p ugv-contents --test small random -- --nocapture
FILES=some/folder cargo test --release -p ugv-contents --test small files -- --ignored --nocapture
```

**Random recordings.** Another test makes longer recordings without any sense, in which every kind of record meets
every other one, and compares each answer with the bytes: 600,000 seeds in five mixtures, with 6,617,442 reads.
None of the wrong ones was called right, and none of the right ones wrong. Many are open, because these recordings are
made to be unclear: 45 % in four mixtures, and 72 % in the fifth one, where writes are missing although the file claims
to be complete. The same is done without one kind of record, or without half of it.

These tests are only as good as their mixtures. Twice, a reader still found recordings with a wrong answer after
hundreds of thousands of seeds without a complaint. That is why the judge was written, and why the checker now
concludes so little from hashes. **Expect that some are left**, above all in long recordings where partial writes,
write-backs, `loose` levels and jobs that write into the memory come together.

**Size.** Three large recordings, on an ordinary computer:

| Recording | File | Time | Memory |
|---|---|---|---|
| 20,000 textures, 200,000 uploads, 2,000,000 reads | 140 MB | 2.5 s | 240 MB |
| 200,000 levels, writes only known by page and all of them possible, a hash for each, work on the GPU | 123 MB | 4 s | 600 MB |
| one level of 16,384 pages, which change one by one in 3,600 frames, and a read in each | 1.6 MB | 14 s | 40 MB |

The last one is the slowest kind: each read looks at all pages of its level.

**Rules switched off.** 60 parts of the checker were switched off, one at a time. The everyday tests noticed 51 of them,
and 10,000 random recordings two more. **Nobody noticed the other seven**, so no test guards them:

* two levels that nobody filled are not known to be equal;
* what should be in a `loose` level counts as known only if hashes cover all of it, not a part;
* after two hashes contradicted each other, the next one can do so again;
* a state with two such hashes proves nothing;
* work that follows, after work that waited for something unknown is open, too;
* a `written-back` can be missing for a level from before the recording;
* a list number that comes again can be a new list with work by the GPU.

All seven only turn a certain answer into an open one. Some of them were added because of single random recordings, which
the shorter counts do not contain.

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
* Two writes of the same bytes count as different, unless a hash covers one of them. If a program skips an upload
  because the bytes have not changed, record a `hash` of the **same range** before and after, or it is blamed. Hashes
  of ranges that only overlap, or that lie elsewhere, are not compared.
* Without `write-backs` in the recording, nobody can tell that a write-back brought old content into the memory. A
  level that holds what was there before it can then be called right.
* If more than eight writes could be the last one, or copies form a chain that is too long to follow, the
  case is open ("too many writes could be the last one").
