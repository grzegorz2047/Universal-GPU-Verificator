# Comparing two runs of a real program

```bash
ugv runs compare before.jsonl after.jsonl
```

This compares what a program wrote down about itself in two runs, for example before and
after a change. It runs no code, replays nothing and knows no rules. (`ugv compare` is
something else: it replays **one** recording against two configurations of an allocator.)

It compares at equal **progress**, for example after the same number of bytes loaded, and
not at equal time: a slower run has loaded less by then, and lower memory would look like
a gain.

## The file

One JSON object per line. A complete example:

```json
{"ugv_run":1,"name":"before","axis":"loaded","settings":{"cache":512,"build":"a1"},"figures":{"free":{"kind":"level","unit":"MiB","better":"more"},"loaded":{"kind":"total","unit":"MiB"},"evicted":{"kind":"amount","unit":"MiB","better":"less"}}}
{"t":0.5,"values":{"free":3000,"loaded":12,"evicted":0}}
{"t":1.0,"values":{"free":2950,"loaded":60,"evicted":0}}
{"t":1.5,"values":{"free":2890,"loaded":118}}
{"t":1.6,"mark":"loading finished"}
{"t":2.0,"values":{"free":null,"loaded":118,"evicted":7}}
{"t":2.5,"values":{"free":2904,"loaded":131,"evicted":2}}
{"t":2.6,"end":"closed by the user"}
```

`t` is the time in seconds, from any starting point. Only the first line and the samples
are needed, and in the first line only `"ugv_run":1`.

| In the first line | Meaning |
|---|---|
| `name` | what the report calls the run; otherwise the name of the file |
| `axis` | the total that measures progress, or `time` |
| `settings` | names and values of what was set for this run. Write whole numbers with more than 19 digits as text |
| `known_for` | how many seconds may lie between two values, see [Gaps](#gaps) |
| `figures` | for each name what it is, see below |

| Other lines | Meaning |
|---|---|
| `values` | samples: names and numbers. A line can have one or many. `null` means that the value is not known from here to the next one |
| `mark` | a named moment |
| `end` | the end of the run, with the reason in free text. Without it, the report says that the log may be cut off |

A key that is not in these tables is an error, so that a slip does not pass unnoticed. There
are [a few more keys](#what-the-file-says-about-the-budget) for `ugv runs forecast`.

### What a figure is

You choose the names; only `time` is taken. For each one:

| | |
|---|---|
| `kind` | `level`: how much there is now. `total`: a sum that only grows. `amount`: how much was added since the last sample |
| `unit` | free text |
| `better` | `more` or `less`. Without it, the report never says better or worse |

A figure without a `kind` is treated as a level, and the report says so. Nothing is guessed
from the values. The report shows an amount as the **sum since the beginning of the compared
part**, because a single amount depends on how often the program takes a sample. After a
`null`, that sum is not known any more.

### What is refused, and what is only counted

* **A total that falls**, a time that goes back by more than 1 s, a second first line, and
  anything more than 1 s after the `end` mean that the program started again or that two logs
  were mixed. The file is refused with the number of the line. If the program did start
  again, add the number of the part to the name: `log.jsonl#1`, `log.jsonl#2`. A part begins
  exactly at the restart if the program writes a new first line there.
* Lines that are up to 1 s late are sorted, and counted.
* A number above 10^100 is refused. Some programs write the largest number for "not set";
  that is `null`.
* A broken last line is ignored with a warning. Any other broken line is an error.

## How it compares

**The axis** is a total that both files have. Name it in the files or with `--axis`; one of
the two files is enough. There is no default, and if the files name different ones, `ugv`
asks for `--axis`. With `--axis time` the report begins with a warning.

**The marks** are listed with the progress and time at which each run reached them. One that
only one run has is "not reached" in the other. If a run has the same mark again, that is
`NAME (2)`, and is compared with the second one of the other run.

**Between two samples** the report reads the straight line between them over the time, for the
figures and for the axis. Samples with the same time belong together if they are in the same
line. A value in a line of its own belongs to the last progress with the same time before it in
the file or, if there is none, to the first one after it.

### Gaps

A value is never carried on. If two values of a figure are more than `known_for` seconds
apart, there is a gap between them: nothing is compared there, and the curve is
interrupted. Without `known_for`, it is three times the usual (median) distance between the
values of this figure. The report says which it was. Write values at regular times, also if
nothing has changed.

### When the axis stands still

If the program waits, many samples have the same progress. At this point of the axis, the
**first** one counts: what the program had when it got there, however long it waited after
that. If it is not known then, the table shows a gap. The lowest and highest value include all
of them. The report lists the longest pauses of each run, because they are often what matters.
If a program goes on for long after its progress has ended, for example after loading, the
report says so: `--axis time` compares that part.

### Where two runs part

The part of the axis that both runs reached is divided into 100 steps, and each figure is
averaged in every step. Two runs part at the first step from which their difference stays
larger than the scatter, always on the same side, until the end of that part, for at least
three steps. A jump is found within about one step, a hundredth of the compared part. If a
difference grows slowly, the point is where it leaves the scatter, and that is later than
where it began. If that never happens, the report says "no difference that can be told from
the scatter", and how large a difference it would have noticed.

A difference can also go away again, for example a peak that is over before the end. The
report names the longest one for each figure, if it lasts for at least 15 steps.

**With further runs of each side**, the scatter is measured between runs:

```bash
ugv runs compare a1.jsonl b1.jsonl --same-a a2.jsonl a3.jsonl --same-b b2.jsonl b3.jsonl
```

The averages of all runs of A are then compared with those of all runs of B; the table and
the curves still show the two runs themselves. The scatter is the standard deviation between
runs of the same kind, in each step together with the five steps before and after it. The
difference has to be larger than this deviation times a factor, which is so large that only
one of a hundred pairs without a difference exceeds it (Student's t). With few runs it is
large, because the scatter itself is not well known then:

| Runs of each side, with A and B | 2 | 3 | 4 | 5 |
|---|---|---|---|---|
| Factor | 9.9 | 3.8 | 2.6 | 2.1 |

So three runs of each side are a good beginning.

This is measured with generated programs, in `crates/ugv-runs/tests/truth.rs`. The size of a
difference is given in standard deviations of a single value between runs:

| Runs of each side | False: called different by chance, worst figure | Found: 5 deviations | Found: 15 deviations |
|---|---|---|---|
| 2 | 0.99 % | 34 % | 98 % |
| 3 | 0.57 % | 95 % | 100 % |
| 5 | 0.73 % | 99 % | 100 % |

(20,000 pairs without a difference; 500 pairs in which one figure jumps at a known point.)

If the settings of the two sides differ, `--same FILE...` is enough for all further runs:
each belongs to the side with the same `settings`, that is, all names and all values are
equal. If they fit both sides or none, `ugv` asks for `--same-a` and `--same-b`.

**Without further runs**, the report only knows how much a figure moves from sample to sample
within one run: the scatter is four times the mean distance of a sample from the straight
line between its neighbours. Two runs of the same program differ by more than that. So the
point where they part then only says where to look: one run on each side proves little. In
the same generated programs, 94 of 100 such reports name a difference where there is none.

**The time** is shown at equal progress, too, but not judged: a few long pauses can make any
two runs differ, and a few runs cannot tell how often that happens.

**Many figures.** One figure in a hundred looks different by chance alone, so 20 figures give
a false difference in about one of five comparisons. The report says how many it checked, and
how many differences chance alone would give.

**Runs that end early or have gaps.** Each step is judged with the runs that are known there,
as long as there is one of each side and a second one of at least one side: with fewer runs,
the difference has to be larger. The report says where fewer runs were used, if that is more
than 5 of the 100 steps. Where fewer than that are known, nothing is judged, and the report
says which part was judged.

### How each run ended

If one run got further, the rest of it is not compared. The report shows it for each run by
itself: the last value of each figure, and the lowest and highest value of the whole run, with
the progress where it was reached.

## Exit status

0 if the comparison could be made, whatever it says, and 2 if not. For use in CI:

```bash
ugv runs compare a1.jsonl b1.jsonl --same-a a2.jsonl a3.jsonl --same-b b2.jsonl b3.jsonl \
  --fail-if 'free worse by 5%'
```

This gives 1 if the two part in the worse direction **and** the second run is worse by more
than 5 % of the first one, on average from the point where they part. If the figure cannot be
judged up to the end of the compared part, the exit status is 2: a check that was not made
does not pass.

# Where a budget goes, and when it is used up

```bash
ugv runs forecast now.jsonl earlier1.jsonl earlier2.jsonl
```

A program loads more and more, and at some point its budget is used up: memory, disk space,
handles. This command says what took it, when it will be used up, and what a change would
bring. It reads the same files as `ugv runs compare`, with the same axis, the same rules for
gaps, and a few keys more. It runs no code either.

The **first** file is the run that you ask about. It may have ended or not. The others are
earlier runs of the same program, and show what comes later. They are not needed.

## What the file says about the budget

```json
{"ugv_run":1,"axis":"loaded","budget":{"used":"used","whole":12000,"used_up_at":"used 11800"},"figures":{"loaded":{"kind":"total","unit":"MiB"},"used":{"kind":"level","unit":"MiB"},"textures":{"kind":"level","unit":"MiB","part_of":"budget"},"streamed":{"kind":"level","unit":"MiB","part_of":"textures"},"buffers":{"kind":"level","unit":"MiB","part_of":"budget"}}}
{"t":0.5,"values":{"loaded":0,"used":1900,"textures":900,"streamed":100,"buffers":400}}
{"t":60.0,"values":{"loaded":9000,"used":11200,"textures":7600,"streamed":6800,"buffers":1500}}
{"t":60.1,"mark":"textures get smaller","saves":true}
{"t":95.0,"values":{"loaded":11000,"used":11790,"textures":7500,"streamed":6700,"buffers":1900}}
{"t":95.2,"end":"an allocation failed","used_up":true}
```

There are four additions:

| Key | Where | Meaning |
|---|---|---|
| `budget` | first line | which figure counts the budget, see below |
| `part_of` | in `figures` | this figure is a part of `budget`, or of another part. Parts are levels or totals, in the unit of the budget |
| `used_up` | next to `end` | `true`: the run ended because the budget was used up. `false`: it ended for another reason |
| `saves` | with a `t`, alone or next to `mark` | `true`: from here on the program tries to need less. `false`: it has stopped doing so |

| In `budget` | Meaning |
|---|---|
| `used` or `free` | the name of the level that counts what is used, or what is free. One of the two |
| `whole` | how large the budget is: a number, or the name of a level if it can change |
| `used_up_at` | when it counts as used up: a figure and a number, such as `"free 100"` or `"largest free piece 64"`. Without it, when nothing is free |

* **The limit** can be on any figure. For what is used, it is reached from below, and for what
  is free from above. Any other figure needs `better`, which tells the direction.
  `--used-up-at 'free 100'` replaces the limit of the files. The limit of the first file is used
  for all of them. An earlier file without `budget` is read with that of the first one.
* **`budget`** is no name for a figure in a file that has this key, just as `time` is none.
* **What is used and has no name** is what the parts leave over. Nothing has to be written for
  it. A part can also have parts that do not add up to it.
* **A run without `used_up`** counts as one that ended for another reason, unless it reached the
  limit. The budget lasted *at least* that long. The same goes for a run without an `end`.
* **If an earlier run passed the limit and stayed past it** until its end, it was used up where it
  passed it, whatever the file says. If it never reached the limit, or was below it again at its end,
  `used_up` in the file counts: `true` means that it was used up at its end.

### What an older `ugv` does with such a file

It refuses the file and names the key, for example ``line 1: unknown field `budget` ``. It never
reads it in a wrong way, as a key that is not known was always an error. Without these keys,
nothing about a file has changed. From this version on, `ugv runs compare` reads files with
them, checks them, and does not use them.

## What the report says

1. **Where it went.** Each part with its first, last and highest value, how much was **taken
   once**, and how much it **grows** with each unit of the axis; largest growth first. What the
   parts leave over has a row of its own, `without a name`. If it is among the three that grow
   most, this is the first thing that the report says. A value that is not known is `-`. If a part is
   known only in a piece of the run, less than 90 of 100 of it, the report says from where to where,
   and nothing about its growth.
2. **When it is used up,** as an interval and the most likely progress. The time is a side note.
3. **What a change would bring.** Without an option, 100 units less and 10 % less growth for each
   of the three parts that grow most. With `--what-if`, which can be given several times:

   ```bash
   ugv runs forecast now.jsonl --what-if 'textures -200' --what-if 'without a name growth -50%'
   ```

   A change holds from the beginning of the run: `growth -50%` also takes away half of what the
   part has grown so far. This is arithmetic. A program that has more may also load more, and
   then the change brings less. A part and a part of it cannot be changed together.
4. **What this rests on:** the runs, how far each one goes, and those that were not used.

`--json FILE` writes the same as data, and `--html FILE` a page with curves. The exit status is 0
if there is a report, also if it says "that cannot be said", and 2 if the files do not fit.

## How it forecasts

The known part of the run is cut into 40 equal steps of the axis. All that follows is about how
much more is in use after each step.

* **What was taken at once** is no growth: a step that is farther from the median step than eight
  standard deviations, estimated from the median distance. If more than 15 of 100 steps are like
  that, this is how the program grows, and none is left out.
* **The rate** is the average of the other steps. What is taken once is what remains.
* **Without earlier runs,** the rate goes on as it is, from the last known value.
* **With earlier runs,** the forecast follows what they did at the same progress, on average. So
  a large scene is expected where they had it. If this run has grown faster or slower than they
  did, **half** of that difference goes on: some of it is chance. After the end of the last
  earlier run, their usual rate goes on, and still half of the difference.
* **Where earlier runs were used up** counts, too. The most likely end is between that place (the
  middle one, if there are several) and the end that this run points to by itself. After a quarter
  of the way there, the run itself counts for a quarter, after half of the way for a half.
* **The interval** has two sources: how much the steps scatter, what was taken at once included,
  and how far off the rate can be because of that. If steps next to each other tend to be off in
  the same direction, two, four or five together show more scatter, and the largest counts. The
  interval ends at one and a half standard deviations to both sides. It gets wider with the
  distance: the longer the way, the more an error of the rate counts.
* **If the program saves,** the steps from there on tell nothing about what it would like to have,
  and are left out. If it still does so at the end, no upper end is named. Only a `saves` in the
  file says so; nothing is guessed. If a run grows more slowly while little is left, and there is no
  `saves`, the report asks for one, and all numbers stay as they are.
* **It cannot be said** if fewer than 10 values or 10 steps are known, if nothing grows, if the end
  would be more than ten times as far away as what is known, or if the run already got further than
  the whole interval.

What is **without a name** is worked out only in lines that have a value for every part. A part that
is written less often makes it known less often, too. If there are hardly any such lines, less than
one for ten values of the part that has the fewest, the values between two lines count instead.

**If the budget of an earlier run had another size,** the report says so. Sizes that differ by less
than 1 of 100 are the same. If the size changes, the one at the end of the known part of this run
counts, and what the earlier run had at that progress.

* **It was larger:** what counts is where that run first reached the limit of *this* run, as it could
  go on only because it had more. If it never did, `used_up` counts.
* **It was smaller:** that it was used up only says that this run lasts at least that long. Where it
  saved, this run would not, so its usual rate counts there.
* If the limit is on a figure that does not count the budget, the end of that run is not used.
* If the size is in the `settings`, too, they differ, and it takes `--mix-settings` to use that run.

A run that was closed early is never taken for an end. It shows what comes as far as it goes, and
that is all. Earlier runs whose `settings` differ are named and not used, unless `--mix-settings`
is given.

If the limit is on a figure that is not the budget, such as the largest free piece, the same is
done with that figure. There is no what-if then: how it depends on the parts is not known.

### How well this works

This was measured on generated programs, with seeds that were run once, after the last change of the
method. It is compared with two trivial methods: a straight line through the last third of what is
known, and "it ends where the earlier runs ended". The numbers say how far the most likely end is
from the real one: the median, and what 95 of 100 programs stay below. There are 2,000 programs of
each kind. A row counts only those for which every method in it has an answer, and says how
many these are: the rows without earlier runs rest on about 400 of the 2,000.

| Programs of many kinds | Known | Programs that count | `ugv` | A straight line | As the earlier runs |
|---|---|---|---|---|---|
| with 1 to 5 earlier runs that were used up | 25 % | 1,503 | 4.5 %, 26 % | 23.3 %, 137 % | 5.0 %, 31 % |
| | 50 % | 1,563 | 3.8 %, 22 % | 12.7 %, 90 % | 5.0 %, 31 % |
| | 75 % | 1,573 | 2.5 %, 18 % | 6.3 %, 41 % | 5.0 %, 26 % |
| without | 25 % | 398 | 18.0 %, 52 % | 23.5 %, 144 % | - |
| | 50 % | 419 | 11.5 %, 34 % | 12.2 %, 90 % | - |
| | 75 % | 419 | 6.3 %, 23 % | 5.8 %, 37 % | - |

| Programs that take most of the budget at the beginning, and then grow slowly | Known | Programs that count | `ugv` | A straight line | As the earlier runs |
|---|---|---|---|---|---|
| with 1 to 5 earlier runs that were used up | 25 % | 1,547 | 7.3 %, 35 % | 17.5 %, 117 % | 7.2 %, 31 % |
| | 50 % | 1,586 | 5.3 %, 23 % | 9.5 %, 45 % | 7.2 %, 31 % |
| | 75 % | 1,593 | 3.5 %, 18 % | 4.8 %, 28 % | 7.2 %, 26 % |
| without | 25 % | 397 | **65 %**, 73 % | 16.6 %, 97 % | - |
| | 50 % | 407 | **27 %**, 47 % | 10.0 %, 47 % | - |
| | 75 % | 407 | **8.5 %**, 23 % | 4.9 %, 26 % | - |

* **Give it an earlier run.** That helps far more than any method. After a quarter of the run, the
  earlier ends alone say as much: in another set of programs, those that react when little is left,
  they were better, 4.4 % against 4.9 %.
* **Without an earlier run, a straight line is nearly as good** in the usual case, and only worse in the bad
  ones. If a program takes most of its budget at the beginning, the line is much better: as long as
  the beginning is more than 15 of 100 known steps, it counts as growth, and the end is named far too
  early.
* **The interval** is meant to hold in 80 of 100 cases. For the programs of many kinds with
  earlier runs, it held in 82 to 92, and those with both ends in 81 to 91. The weak places are all
  without earlier runs:
  * Programs that react when little is left: 74 of 100 after a quarter of the run and 76 after
    half of it. On the seeds that decided before these, it was 67 after half.
  * Programs that take most at the beginning, after a quarter of the run: of the intervals with
    both ends, only 29 of 100 held.
* **With earlier runs, programs that take most at the beginning** get an interval that nearly always
  holds, but says little: it is half as wide as the whole run after 75 % of it, and wider before.

How alike the runs of a real program are decides how well this works for it, and the generator can
only guess that.

## Try it

[`examples/compare-runs`](../examples/compare-runs) has a script that turns lines like
`[12.5] free=300 loaded=1200` into this format, and a small program that writes such lines.

```bash
python3 examples/compare-runs/program.py 1 > log.txt
```

```bash
python3 examples/compare-runs/to_runs.py log.txt build=old > old.jsonl
```

[`examples/forecast-runs`](../examples/forecast-runs) has a program that uses up a budget. This is
the first half of one run, and an earlier one:

```bash
python3 examples/forecast-runs/program.py 1 0.5 > now.jsonl
```

```bash
python3 examples/forecast-runs/program.py 2 > earlier.jsonl
```

```bash
ugv runs forecast now.jsonl earlier.jsonl --html forecast.html
```
