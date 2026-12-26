# The recording format, version 1

This is all you need to write recordings from any language. There are two forms
with the same contents:

* **Text**: one JSON object per line, usually `*.jsonl`. The easiest to write.
* **Binary**: records of 64 bytes, usually `*.ugv`. For recording at full speed.

`ugv convert IN OUT` turns one into the other without loss, and every command reads
both. The files in [`format-examples`](format-examples) exist in both forms:

| File | Contents |
|---|---|
| `minimal` | 6 records: the least that is worth judging |
| `every-record` | every record type and every setting once; values are arbitrary and make no sense together |

If you write the binary form, convert both `.jsonl` files with your own writer and
compare with the `.ugv` files. (The JSON of the settings may differ in the order of
its keys and in spaces.) A test in this repository keeps the files up to date.

## A first recording

```json
{"ugv":1,"contains":["allocations","submissions","fences","shutdown"]}
{"t":0,"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}
{"t":1000,"type":"submitted","queue":0,"submission":1}
{"t":2000,"type":"slot-freed","resource":1,"heap":0,"offset":0,"bytes":65536}
{"t":900000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":899000}
{"t":950000,"type":"slot-allocated","resource":2,"heap":0,"offset":0,"bytes":65536}
{"t":960000,"type":"slot-freed","resource":2,"heap":0,"offset":0,"bytes":65536}
{"type":"end","records":6,"dropped":0}
```

`ugv judge` checks here that memory was not reused before the fence (rule 1) and
that slots do not overlap, are freed once and are all gone at the end (rule 4). The
other rules are `SKIPPED`, because the recording does not have what they need.

## The parts of a recording

1. **Settings**: a JSON object about the system and the recording.
2. **Records**, each with a sequence number and a time.
3. **The end**: how many records there are, and how many were dropped.

Numbers are unsigned 64-bit integers unless said otherwise. JSON writers have to
write them as integers, never as `1e9` or `1.0`. Times are nanoseconds since the
recording began. Never write absolute addresses: a range is an offset from a base
of your choice.

### Rules for writers

* The order of the sequence numbers is the order in which things happened. No number
  occurs twice; gaps are fine.
* Times do not go back when records are read in sequence order. If they do,
  the earlier time counts as the time of the record before.
* Record `fence-completed` when your program learns of it and **before** anything it
  does because of it. The best place is where the fence is read.
* Record a decision (`slot-allocated`, `slot-freed`, …) right after it took effect.
* Records from several threads need one common counter for the sequence number. If your
  code has a lock, record inputs while holding it. Otherwise two threads can be recorded
  in one order and get the lock in the other. Mostly that is harmless, with two
  exceptions: a replay of an allocator that depends on who comes first can drift away,
  and if a `pinned` is recorded before a `covered` or `released` of the same resource
  that your code got first, freeing the resource looks as if it ignored the pin.
* If you cannot keep up, drop records and count them. Reports on such recordings
  begin with a warning, and `shutdown` does not count: what seems to be left at the end
  may just have lost its record. The same goes for a recording without an end record,
  which was cut off.
* Recorded work that is never submitted needs a `discarded`. Without it, everything the
  work uses counts as in use, and a leak of it is hidden from rule 3.
* If a submission fails and you try again later, write nothing until it succeeds.

### Settings

All keys but `ugv` are optional.

| Key | Meaning | Default |
|---|---|---|
| `ugv` | version of the format, `1` | |
| `producer` | the program that wrote the recording | none |
| `unit_bytes` | smallest amount of memory that is managed, a power of two | 4096 |
| `alignment` | least alignment of anything in a heap, a power of two | 4096 |
| `heap_bytes` | usual size of a shared heap | 16 MiB |
| `pools` | list of memory pools: `name`, `bytes`, `access` | one with 4 GiB |
| `queues` | list of queue names; queues are numbered from 0 | none |
| `contains` | what the recording contains, see below | what is in it |
| `kinds` | names for your kinds of resource, by number: `{"3":"example.light-map"}` | none |
| `records` | numbers for your record types: `{"example.frame":40000}` | none |

`access` is `device-only` (the default), `cpu-visible` (belongs to the GPU, but the
CPU reaches it) or `shared` (one memory for both). Pools are numbered from 0 in the
order of the list.

### `contains`

This list tells the judge what it can rely on. If `heaps` is listed and a slot lies
in an unknown heap, that is a violation; if `heaps` is not listed, nobody checks.
**List only what you record completely.**

| Name | You record | Used by |
|---|---|---|
| `allocations` | every `slot-allocated`, `slot-freed` | rules 1, 3, 4 |
| `submissions` | every `submitted` | rules 1, 3 |
| `fences` | every `fence-completed` | rules 1, 3 |
| `uses` | every `first-use`, `whole-upload` | rule 3; makes rule 1 exact |
| `heaps` | every `heap-created`, `heap-destroyed` | rule 4 |
| `lifetimes` | every `resource-ended`, `resource-revived` | rule 3 |
| `shutdown` | a run to its end, where everything is freed; what is left was leaked | rule 4 |
| `resources` | what the application does with resources: `resource-created` to `released` | replay, pins in rule 1 |
| `zeroing` | every `zeroing-issued` | rule 3, comparisons |
| `steps`, `snapshots` | the records of that name | comparisons, your own rules |

Without `uses`, a submission is taken to use everything that is allocated at that
moment. That is right for most code, and wrong for code that knows better and reuses
memory which no submission ever touched. Rule 3 is skipped then: dead memory may have to
stay for work that is recorded and not submitted, and nothing would tell.

With `uses`, a use counts from its record on, not only from the submission. If the slot is
freed before the submission, the memory still must not go to another resource before the
fence, and its heap must not be destroyed before the submission. A new resource with the same
`id` counts as another resource. For this, the judge has to know two things: which work the
use is part of, and which slot it means.

#### Submissions and fences

**Give every submission a number of its own, and use it only once for each queue.** This is
what makes the verdict certain: the order of the queue then tells what each
`fence-completed` means, and `delay_ns` is not needed for it.

* If several lists go to the queue at once, write one `submitted` for each, in their order
  and with the same `submission`. No other `submitted` on this queue may come between them.
* Then write either one `fence-completed` for all of them, after the last one is finished and
  with `delay_ns` from the last `submitted`, or one for each, in the order of submission, with
  `delay_ns` from its own `submitted`. Do not leave any out: a single one that is left would
  count as the end of all.
* A single `fence-completed` finishes all lists of the submission. If its time points to an
  earlier one of them, memory of the later lists that is reused is an open case until later
  work is finished on the queue. The same goes for dead memory of the later lists, as their
  own `fence-completed` can be missing if the recording ends there or lost records. If there
  are several, each finishes one list for certain, and memory of a later list that is given
  away between them is an open case.
* Completions of different numbers may be recorded in any order, for example newest first if
  your program learns of several at once. Those with the same number have to stay in the
  order of submission.
* Write 0 as `delay_ns` if you do not measure it. It counts as measured from 1 µs.

A number can be used again without harm once every `fence-completed` for it was recorded. If
it was used for several lists with a single `fence-completed`, work that was submitted after
them has to be finished before that, too. If a number is used again **earlier**, mostly while
work with it still runs, only measured times can tell what a `fence-completed` means:

* `delay_ns` has to be the time from the `submitted` to the `t` of the `fence-completed`, not
  the time on the GPU: if you learn of the end later, a shorter time can point to later work.
* The submissions have to be at least 1 ms apart, and the time may be off by a quarter of the
  distance. The lists of one submission have to be less than 1 ms apart.
* The times have to name the submissions one after the other, none left out, and none more
  often than it has lists. Do not record a `fence-completed` twice.
* If they do not, or nothing was measured, each `fence-completed` finishes only one more list
  for certain, in the order of submission. Memory that is reused before the rest is certain,
  and dead memory that stays too long, are open cases.
  One thing cannot be noticed then: a number that is used again between two
  `fence-completed` of one submission, after later work was finished. The first of them looks
  like the end of all lists, and a correct program can be **blamed**.

#### Command lists

If your program can have several command lists open for one queue, give each a number and
name it with `list` in every record that has this field.

* Numbers count for each queue separately and begin at 1. It is best to use a new one for
  each list that you record, also if the object in your program is the same.
* A list can be submitted again, with a new `submission`. It does the same work again, in
  the same slots. So these must still exist then. In between, the list does not keep them.
* Write `discarded` when you reset a list, also after it was submitted. If you record a
  use for a list that was submitted, that begins a new list with this number.

Without `list`, a use belongs to the next `submitted` without `list` on its queue. That is
enough for a program that never has two lists open for the same queue.

#### Which slot

Mostly, a resource has one slot when a use is recorded, or gets one right after that, and
the use means this slot. Not always: some programs give a resource new memory when it is
overwritten, move it and change the recorded work, leave work out if there is no memory,
or look for memory only when the work is submitted. If yours does any of this, write a
`slot-used` when it is clear which slot a list uses. Without it, some of these programs are
judged wrongly. For example, if a resource has a slot when the work is submitted and gets
another one for this work after that, the judge takes the old slot. It can then blame correct
code by rule 3, or not notice that the new slot is reused too early.

* It counts for all uses of this resource in the list since the last `slot-used` for it.
* If there are none, your program has changed the recorded work: the list uses this slot
  now, and not the one named last. Record such a change before the `submitted`. After it,
  it means the next submission of the list.
* The first one for a use may come at any time after the use, also after the `submitted`, but
  before the slot is freed. If it comes after the `submitted` and names a slot that was
  allocated after it, although the resource had one before, or something else was submitted on
  this queue or recorded about the resource in between, it is certain only for the next
  submission of the list.
* Without `list`, it is about the last work on the queue that uses the resource and was not
  discarded, also after the `submitted`. There is no next submission of that work, so record
  changes before the `submitted`. After it, another slot than the one named before does not
  fit, and neither does one that was allocated after the work had finished. The report counts
  such records, and they change nothing else.
* `heap` and `offset` have to be those of a `slot-allocated` of this resource, **not the place
  of the data inside it**, and the use has to be recorded before, in the same list. A
  `slot-used` that does not fit is ignored. The report counts such records and shows the first
  ones, and the uses that they were perhaps meant for are open cases until a right one comes.
  With a wrong resource, list or queue, these can also be uses that already have a name, in
  other lists as well.
* If it names a slot that the resource had and lost before, there are two reasons: the record
  is wrong, or the work uses memory that was given up, for example with a handle that is out
  of date. The report counts these records separately and says when the slot was freed and who
  has the memory now. If another resource got the memory before the work was finished, that
  is an open case.

#### What is left open

If the recording does not say which list or which slot is meant, the judge looks at every
reading of it that makes sense. If a rule is broken in one of them and kept in another,
that is not a violation. It is an **open case**, and the report says how many there are for
each rule. This happens if

* a use has no `list`, and its slot is freed before the next submission on the queue: maybe
  the work was thrown away, and something else was submitted. A `slot-used` does not
  settle this;
* uses without `list` were `discarded`, and the next `submitted` on the queue has no `list`
  either: maybe only some of them were thrown away, or all were submitted after all;
* records with and without `list` are mixed on one queue;
* a `slot-used` does not fit, or the first one for a use comes after the submission and names a
  newer slot, see above;
* several lists have the same `submission` and more than one `fence-completed`, and memory of a
  later list is given away between them;
* a number is used again while earlier work with it still runs, and the times do not tell which
  work a `fence-completed` is about, see above;
* several lists have the same `submission`, there is not one `fence-completed` for each, and
  dead memory stays too long after one that perhaps means its work;
* a resource is used again after `resource-ended`, and the slot is chosen only later or when
  the work is submitted: its dead slot may stay until then;
* the `id` of a resource is used again, and a `resource-ended` can mean either resource. Write
  one for each slot. If the resource is pinned after such a report and loses its memory, that
  is open, too;
* a `slot-used` names a slot that the resource has lost, see above;
* a use is submitted for a resource that had lost all its slots when the use was recorded, no
  `slot-used` names one, and it gets none: maybe the use was left out, maybe the work uses
  the slot that the resource lost last, whose memory belongs to somebody else now;
* there is no `slot-used`, the newest slot of the resource was reported dead before the use,
  and an older one was not;
* there is no `slot-used`, memory is refused between the use and the `submitted`, and the slot
  is freed before the `submitted`: maybe the use was left out;
* there is no `slot-used`, and the resource gets another slot between the use and the
  submission, or lost its newest one before the use and still has an older one;
* there is no `slot-used`, and the resource has a slot when the use is recorded, but was
  dead, covered or released, and no `resource-revived` follows;
* there is no `slot-used`, the slot is freed before the submission, and right after the
  submission the resource gets another one or memory is refused. Further `submitted` with the
  same number, or on another queue, may come in between;
* there is no `slot-used`, the resource has no slot when the use is recorded, and before it
  gets one, memory is refused, something else is recorded about the resource, or any work
  is submitted.

So a program that never has two lists open and keeps its slots until the submission needs
neither field. For all others they are worth it: in 200,000 careless programs of a test,
55,236 of 66,371 recordings with both fields that broke rule 1 were named with certainty. With
`list` alone, it was 28,555 of 59,316, with `slot-used` alone, 21,542 of 45,284, and with
neither, 13,893 of 36,148. The others were open cases; with both fields because some of these
programs name wrong slots or slots that they have lost, leave uses out, do not measure
`delay_ns`, or write one `fence-completed` for each list of a submission. No correct program
was blamed in any of the four.

A use that the program left out for lack of memory looks like one without a `slot-used`, and
none can be written for it. So it can remain an open case. And it can be **blamed** if no
refusal is recorded right after it: write the `out-of-memory` between the use and its
`submitted`, before the slot goes to somebody else. A use of lost memory that nothing names is not noticed if the
resource has another slot or gets one later.

Two resources on the same memory at the same time, such as temporary render targets that
take turns, are **not supported yet**, even if the work is in order: rule 4 calls every
overlap of slots a mistake.

A recording does not say which queue waits for which. So a write that does not wait for
a read or a write on another queue is found only in a replay, and so are reads of old
contents.

Rule 1 also says that a pinned resource keeps its memory. This is checked if the
recording has `pinned` records and contains `resources`, besides what rule 1 needs
anyway. Two things are allowed, and need no record of their own:

* **Moving** a pinned resource: record the new `slot-allocated` and the old
  `slot-freed`, in any order. If the old slot is freed first, the new one has to come
  before the next input with the `id` of this resource. Inputs about others may come in
  between.
* **Freeing** pinned resources when the program ends: after such a `slot-freed`, there
  is no input any more but `fence-completed`, `out-of-memory` and `maintenance`.

Rule 3 does not blame anyone for keeping a pinned resource. It trusts every `pinned`,
also if the recording does not contain `resources` or the resource was released before.
A forgotten `unpinned` therefore hides a leak from rule 3.

If the key is missing, the recording is taken to contain whatever is found in it,
except `shutdown`, and the report says so.

## Record types

*Inputs* are what the application and the GPU did; `ugv replay` reads only these.
*Outcomes* are what the code under test decided. The type decides which it is.

`resource`, `id`, `by`, `heap` and `submission` are names that you give: any 64-bit
number, and any but 0 for `list`. Do not use an address of your program for them. `queue`
and `pool` count from 0 and have 32 bits. A recording whose inputs name a queue above
1023 is refused.

A **slot** is the piece of a heap that belongs to one resource. A slot is dead when
its resource is not wanted any more but the memory cannot be reused yet.

### Inputs

| No. | Type | Fields | Meaning |
|---|---|---|---|
| 1 | `resource-created` | `id`, `desc` | A resource exists. It needs no memory before its first use. |
| 2 | `range-assigned` | `id`, `start`, `bytes` | It stands for this range of the application's memory. |
| 3 | `covered` | `id`, `by` | `by` took over the range of `id`, which is out of use for now. |
| 4 | `uncovered` | `id`, `by` | The range belongs to `id` again. |
| 5 | `first-use` | `id`, `queue`, `kind`, `list`? | First use by this command list, or by the next submission on the queue. |
| 6 | `whole-upload` | `id`, `queue`, `list`? | The list, or the next submission, overwrites all of it. |
| 7 | `pinned` | `id` | Something outside the code under test refers to it, for example a view. Its memory has to stay, even if it is covered or released. Pins count. |
| 8 | `unpinned` | `id` | One pin is over. |
| 9 | `released` | `id` | The application gave it up for good. |
| 10 | `submitted` | `queue`, `submission`, `list`? | This command list was submitted, or everything recorded for the queue so far without a list. Only if it succeeded: otherwise the judge waits for a fence that never comes. |
| 11 | `fence-completed` | `queue`, `submission`, `delay_ns` | The GPU finished it, this long after the submission, or after the last list of it. |
| 12 | `out-of-memory` | `pool` (0), `requested_bytes` | The system refused to provide memory. Record every refusal: in a replay, those less than 40 ms apart make one period in which requests of this size or more fail. |
| 13 | `maintenance` | | The code under test gets time for its regular work now, for example once per frame. Fences recorded right after it, up to 1 ms later, finished while that work ran. Without any of these, a replay does it every 10 ms. |
| 14 | `discarded` | `queue`, `list`? | What was recorded for this command list, or since the last submission without a list, was thrown away. The GPU never sees it, and it uses nothing any more. If the list was submitted before, that work still runs. |

`list`? may be missing, see [Command lists](#command-lists).

Every input can also have `thread`, a number from 1 to 65535: the thread of your program on
which it happened. Only `ugv explore` uses it, which otherwise has to guess which thread did
what. Give it to all inputs or to none, but not to `fence-completed` and `out-of-memory`, which
happen on no thread. Versions of `ugv` from before this field **refuse** such a file with a
message, in both forms, and never misread it. If you need them, leave the field out.

`kind` in `first-use`: `upload` (writes a part, the rest keeps its contents), `view`
(reads), `barrier` (neither reads nor writes), `copy` (reads as the source of a
copy).

`desc` describes the resource. Only `bytes` is required:

| Field | Meaning | Default |
|---|---|---|
| `bytes` | size in memory | |
| `alignment` | alignment it needs, a power of two | 1 |
| `kind` | `"texture"`, `"buffer"` or `{"other":N}`, 32 bits | `"texture"` |
| `memory` | `"placed"` in a heap with others, `"dedicated"` heap of its own, `"page-mapped"` | `"placed"` |
| `pool` | the pool its memory comes from | 0 |
| `width`, `height`, `depth` | in texels, 32 bits; `depth` also for array layers | 0 |
| `mips` | mip levels, 8 bits | 0 |
| `format` | any number, 32 bits, never interpreted | 0 |

Page-mapped resources can be described, but version 1 of `ugv` does not judge them.

### Outcomes

| No. | Type | Fields | Meaning |
|---|---|---|---|
| 257 | `slot-allocated` | `resource`, `heap`, `offset`, `bytes` | The resource got a slot. `bytes` includes padding at the end and is not 0. |
| 258 | `slot-freed` | `resource`, `heap`, `offset`, `bytes` | The slot was given back, with the same numbers. It may still be in use by the GPU. |
| 259 | `heap-created` | `heap`, `pool` (0), `bytes` | |
| 260 | `heap-destroyed` | `heap`, `bytes` | |
| 261 | `resource-ended` | `resource` | It is dead but still has its slot. If it has several, the others stay what they are: this means the newest one that is not dead. |
| 262 | `resource-revived` | `resource` | It is wanted again and keeps its slot, the newest one. |
| 263 | `zeroing-issued` | `queue`, `heap`, `offset`, `bytes` | The queue copies zeros over a range. The copy counts as finished when something that was submitted after it on this queue is completed; until then, rule 3 blames nobody for the memory. |
| 264 | `step-done` | `examined` | A maintenance step ended after looking at this many bookkeeping entries. |
| 265 | `snapshot` | `streamed_bytes`, `heap_bytes`, `dead_bytes`, `free_bytes` | Memory in total: all resources created so far, all heaps, all dead slots, and what belongs to no slot. |
| 266 | `slot-used` | `resource`, `queue`, `list`?, `heap`, `offset` | The command list uses this slot of the resource, see [Which slot](#which-slot). |

A number in brackets is the default in the text form.

### Your own record types

Choose a name with a dot, such as `example.frame`. `ugv` keeps such records in every
conversion and otherwise skips them; rules of your own can look at them.

* With a number from 32768 to 65535 under `records` in the settings, they have a
  field `small` (32 bits) and up to five numbers in `data`. Both forms can hold them:
  `{"type":"example.frame","small":6,"data":[1,2,3,4,5]}`
* Without a number they may have any fields, but only the text form can hold them.

Settings of your own work the same way: any key with a dot is kept.

## The text form

UTF-8, one JSON object per line. Empty lines are skipped, and `\r\n` is fine.

* The first line is the settings. The key `ugv` makes it a recording.
* Each further line is a record: `seq`, `t` (the time), `type` and the fields of the
  type. `seq` may be missing and is then the one before plus 1, from 0. `t` may be
  missing and is then the one before.
* The last line is `{"type":"end","records":N,"dropped":D}` with the number of
  records and of dropped records. If it is missing, for example because the program
  crashed, the recording can still be used, and reports say that it may be cut off. They
  also warn if sequence numbers before the last record are missing.
* In a type that is defined here, an unknown field is an error, so that a typing
  mistake is not overlooked. An unknown type without a dot is kept and skipped, and
  reports mention it.
* A record that has no name, such as one of a later version read from the binary
  form, has the type `"#"` and its number: `{"type":"#700","small":0,"data":[…]}`.

## The binary form

Everything is little-endian, in blocks of 64 bytes. Words have 8 bytes.

**Header**, one block:

| Bytes | Contents |
|---|---|
| 0–7 | the ASCII letters `UGVTRACE` |
| 8–11 | version, 1 |
| 12–15 | size of a block, 64 |
| 16–23 | length of the settings in bytes |
| 24–63 | 0 |

**Settings**: the JSON text, UTF-8, filled up with zero bytes to whole blocks.

**Records**, one block each:

| Word | Contents |
|---|---|
| 0 | sequence number |
| 1 | time |
| 2 | bits 0–15: number of the type; bits 16–31: `thread` of an input or 0; bits 32–63: *small* |
| 3–7 | *a*, *b*, *c*, *d*, *e* |

Records may be in any order in the file. Fields that are not listed are 0.

| Type | small | a | b | c | d | e |
|---|---|---|---|---|---|---|
| 1 `resource-created` | see below | `id` | `bytes` | `width`, `height` | `depth`, `format` | number of an `other` kind, `pool` |
| 2 `range-assigned` | | `id` | `start` | `bytes` | | |
| 3 `covered`, 4 `uncovered` | | `id` | `by` | | | |
| 5 `first-use` | `queue` | `id` | 0 `upload`, 1 `view`, 2 `barrier`, 3 `copy` | `list` | | |
| 6 `whole-upload` | `queue` | `id` | | `list` | | |
| 7 `pinned`, 8 `unpinned`, 9 `released` | | `id` | | | | |
| 10 `submitted` | `queue` | `submission` | | `list` | | |
| 11 `fence-completed` | `queue` | `submission` | `delay_ns` | | | |
| 12 `out-of-memory` | `pool` | `requested_bytes` | | | | |
| 13 `maintenance` | | | | | | |
| 14 `discarded` | `queue` | | | `list` | | |
| 257 `slot-allocated`, 258 `slot-freed` | | `resource` | `heap` | `offset` | `bytes` | |
| 259 `heap-created` | `pool` | `heap` | `bytes` | | | |
| 260 `heap-destroyed` | | `heap` | `bytes` | | | |
| 261 `resource-ended`, 262 `resource-revived` | | `resource` | | | | |
| 263 `zeroing-issued` | `queue` | `heap` | `offset` | `bytes` | | |
| 264 `step-done` | | `examined` | | | | |
| 265 `snapshot` | | `streamed_bytes` | `heap_bytes` | `dead_bytes` | `free_bytes` | |
| 266 `slot-used` | `queue` | `resource` | `heap` | `offset` | `list` | |

A `list` that is missing is 0.

Two names in one word: the first is the low half, the second the high half.

*small* of `resource-created`: bits 0–7 hold the exponent of the alignment (16 for
64 KiB), bits 8–15 the kind (0 texture, 1 buffer, 2 other), bits 16–23 `mips`, bits
24–31 the memory (0 placed, 1 dedicated, 2 page-mapped).

**Footer**, one block:

| Bytes | Contents |
|---|---|
| 0–7 | the ASCII letters `UGVTRFTR` |
| 8–15 | number of records |
| 16–23 | number of dropped records |
| 24–31 | checksum |
| 32–63 | 0 |

The checksum is FNV-1a with 64 bits over the header, the settings with their zero
bytes, all records, and bytes 8–23 of the footer. Start with
`0xcbf29ce484222325`; for each byte, XOR it into the low bits, then multiply by
`0x100000001b3`, dropping the overflow.

A file with a wrong checksum or with an impossible value is rejected with a message.

If the footer is missing, for example because the program crashed, the recording can still be
used up to its last whole record, and reports say that it may be cut off. They also warn if
sequence numbers before the last record are missing. The checksum is missing, too, so damage
can remain unnoticed. Blocks of zeros at the end, which a loss of power can leave in a file, are
left out, and reports say how many there were. Anywhere else they are an error.

## What may change

As long as the version is 1:

* New record types, settings and names in `contains` may appear. A reader keeps the
  ones it does not know, skips them and says so. It never fails because of them.
* The types, numbers, fields and meanings defined here stay as they are. An existing type
  may only get a field that can be missing, so that older recordings stay valid. (`list`
  is such a field. Programs that read recordings and were written before it refuse the
  text form if it occurs, and do not notice it in the binary form.)
* Names with a dot and numbers from 32768 are yours. `ugv` never defines any.
* New defaults may only appear together with new settings.

Anything else gets a new version number. A reader refuses versions it does not know.
