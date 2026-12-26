# Finding the pass that broke the picture first

```bash
ugv frames compare good.jsonl bad.jsonl
```

A frame is drawn in many passes: shadows, light, blur, exposure, colours. If the picture is
wrong, one of them went wrong first, and the others only pass the damage on. This command reads
a short description of what each pass read and wrote, from a good frame (A) and a bad one (B),
and says where the damage begins. It draws nothing, needs no GPU and knows no program.

The good frame may come from another machine: another size, another time, other formats, no
names, and reads that nobody knows. That is the usual case here, and not an error.

## The file

One JSON object per line. A key that is not described here is an error, so that a slip does not
pass unnoticed. A complete example, with one frame:

```json
{"ugv_frames":1,"name":"good"}
{"texture":"g","name":"geometry"}
{"outside":"g","content":{"hash":"51aa"}}
{"texture":"s","name":"shadow map","size":[1024,1024],"format":"r32f","memory":"heap 1","offset":0,"bytes":4194304}
{"texture":"d","name":"depth","size":[1920,1080],"format":"r32f"}
{"texture":"c","name":"colour","size":[1920,1080],"format":"rgba16f"}
{"texture":"b","name":"blurred","size":[960,540],"format":"rgba16f","memory":"heap 1","offset":0,"bytes":4147200}
{"texture":"e","name":"exposure","size":[1,1],"format":"r32f"}
{"texture":"o","name":"picture","size":[1920,1080],"format":"rgba8"}
{"pass":"draw","frame":100,"name":"shadow","program":"p1","reads":[{"slot":"vertices","texture":"g"}],"writes":[{"texture":"s","replaces":"all","content":{"pixels":1048576,"lowest":[0.21],"highest":[1],"mean":[0.83],"nan":[0],"infinite":[0],"negative":[0],"common":{"value":[1],"share":0.61},"neighbours":[0.004],"hash":"07c1"}}]}
{"pass":"draw","frame":100,"name":"depth","program":"p2","reads":[{"slot":"vertices","texture":"g"}],"writes":[{"texture":"d","replaces":"all","content":{"pixels":2073600,"lowest":[0.08],"highest":[1],"mean":[0.52],"nan":[0],"infinite":[0],"negative":[0],"common":{"value":[1],"share":0.22},"neighbours":[0.002],"hash":"9b3e"}}]}
{"pass":"draw","frame":100,"name":"light","program":"p3","built":"x77","constants":{"sun":[0.3,0.9,0.1],"bias":0.002},"programs":{"p3":1},"reads":[{"slot":"0","texture":"d"},{"slot":"1","texture":"s"}],"writes":[{"texture":"c","replaces":"all","content":{"pixels":2073600,"lowest":[0,0,0,1],"highest":[9.4,9.1,8.2,1],"mean":[0.41,0.4,0.37,1],"nan":[0,0,0,0],"infinite":[0,0,0,0],"negative":[0,0,0,0],"common":{"value":[0,0,0,1],"share":0.03},"neighbours":[0.021,0.02,0.019,0],"hash":"e410"}}]}
{"pass":"dispatch","frame":100,"name":"blur","program":"p4","reads":[{"slot":"0","texture":"c"}],"writes":[{"texture":"b","replaces":"all","content":{"pixels":518400,"lowest":[0.01,0.01,0.01,1],"highest":[5.2,5,4.6,1],"mean":[0.41,0.4,0.37,1],"nan":[0,0,0,0],"infinite":[0,0,0,0],"negative":[0,0,0,0],"common":{"value":[0.12,0.12,0.11,1],"share":0.001},"neighbours":[0.004,0.004,0.003,0],"hash":"8812"}}]}
{"pass":"dispatch","frame":100,"name":"exposure","program":"p5","reads":[{"slot":"0","texture":"c"},{"slot":"1","texture":"e","last_frame":true}],"writes":[{"texture":"e","replaces":"all","content":{"pixels":1,"lowest":[1.9],"highest":[1.9],"mean":[1.9],"nan":[0],"infinite":[0],"negative":[0],"hash":"1d02"}}]}
{"pass":"draw","frame":100,"name":"tone mapping","program":"p6","reads":[{"slot":"0","texture":"c"},{"slot":"1","texture":"b"},{"slot":"2","texture":"e"},{"slot":"3","empty":true}],"writes":[{"texture":"o","replaces":"all","content":{"pixels":2073600,"lowest":[0,0,0,1],"highest":[0.98,0.97,0.96,1],"mean":[0.38,0.37,0.35,1],"nan":[0,0,0,0],"infinite":[0,0,0,0],"negative":[0,0,0,0],"common":{"value":[0,0,0,1],"share":0.03},"neighbours":[0.012,0.012,0.011,0],"hash":"b3f0"}}]}
```

There are four kinds of lines. The first line has `"ugv_frames":1` and, if you like, a `name`, and
[`"repeats":true`](#files-that-promise-equal-bytes). The others are:

### A texture

`"texture"` is a handle: any text that means the same texture everywhere in this file. Handles are
never compared between two files. A buffer can be described in the same way. The line has to come
before the first use of the texture. A second line with the same handle begins a new texture.
All keys but the handle are optional:

| Key | Meaning |
|---|---|
| `name` | only shown |
| `size` | width and height of the largest mip |
| `format` | free text |
| `memory`, `offset`, `bytes` | where the texture lies: the name of a piece of memory, and the place in it. If another texture was written there between a write and a read, the report says so |

### Something from outside

`"outside"` names a texture whose content comes from a file or from the CPU, from here on. It can
have a `part` and a `content`. If a texture is read, but nobody wrote it and there is no such line,
the read counts as **not described**.

### A pass

A pass is a run of draws or dispatches with the same outputs. The lines are in the order in which
the passes were submitted.

| Key | Meaning |
|---|---|
| `pass` | `draw`, `dispatch`, `clear`, `copy`, `resolve` or `other`. The only key that is needed |
| `frame` | the number of the frame; without it, the one of the pass before, and 0 at first |
| `name` | optional |
| `program` | a hash of what the application delivered, which is the same on both sides |
| `built` | a hash of what really runs. It may differ and blames nobody. It is shown, and used if both files [promise equal bytes](#files-that-promise-equal-bytes) |
| `constants` | names with a number, a list of numbers, a text, `true` or `false` |
| `programs` | for each program of the pass how often it ran |
| `reads` | a list, see below. `[]` means that it reads nothing. Without the key, nobody knows, except for a `clear` |
| `more_reads` | `true`: the list of reads is not complete |
| `writes` | a list, see below |

| In `reads` | Meaning |
|---|---|
| `texture` | what is read |
| `slot` | where it is bound: any text. Without it, the place in the list counts |
| `part` | which part, see below |
| `possible` | `true`: it is bound, but perhaps not used |
| `empty` | `true`, instead of `texture`: nothing is bound there |
| `last_frame` | `true`: it reads what an earlier frame has left |
| `content` | what the pass saw there. Only needed if it can differ from what was written |

| In `writes` | Meaning |
|---|---|
| `texture`, `part` | what is written |
| `replaces` | `all`: every pixel of the part is replaced. `part`: not all of them. Without it, nobody knows |
| `blends` | `true`: the old content shines through |
| `content` | the content of the part **after** the pass, including what remained of the old one |

If not everything is replaced, if that is not known, or if the pass blends, the old content is an
input of the pass.

A `part` is `{"mip":0,"layer":2,"rect":[x,y,width,height]}`, in pixels of that mip. What is left
out means all of them. A read depends on every write that overlaps its part, back to the last one
whose part covers it completely.

### Contents

Every key is optional. A program that can measure only one output in ten writes only those. The
values are those that a shader reads: 0 to 1 for `rgba8`, for example. Lists have one entry for
each channel, always in the order red, green, blue, alpha.

| Key | Exactly |
|---|---|
| `pixels` | how many pixels were measured. Needed for the three counts |
| `nan`, `infinite`, `negative` | how many values of the channel are NaN, infinite, or finite and less than 0 |
| `lowest`, `highest`, `mean` | of the finite values; `null` if there is none |
| `common` | `value`: the pixel, with all channels, that occurs most often; the first one from the top left if there are several. `null` stands for a value that is not finite. `share`: how many of the pixels are equal to it, from 0 to 1 |
| `grid` | for each channel 256 means of finite values, row by row from the top left. Cell `i` of 16 covers the columns from `floor(i*width/16)` up to, but not including, `floor((i+1)*width/16)`, and at least one. The rows are divided in the same way. `null` if there is no finite value |
| `neighbours` | the mean of the differences, without sign, between each pixel and the one to its right, and between each pixel and the one below. Pairs with a value that is not finite do not count. `null` if there is no pair |
| `hash` | a hash of the bytes, without padding at the end of the rows. Any text; it has to be the same function in both files |

The numbers may be rounded: the tolerance is much larger than an error of 32-bit sums. The
function `ugv_frames::measure` computes all of this from rows of pixels.

## The report

This is the report on the example and [`bad.jsonl`](../crates/ugv-frames/tests/bad.jsonl), which
comes from a machine that draws at two thirds of the size and gives no names. One pixel of `light`
is NaN there.

```text
A  good: 1 frame, 6 passes
B  bad: 1 frame, 6 passes

FRAME 100

HOW WELL THEY CAN BE COMPARED
  passes: 6 in A, 6 in B, 6 matched, 6 of them with certainty
    how: 6 by program
  contents: 6 of 6 outputs are known on both sides
  size or format differs for 4 textures, so shares and the relative area are compared there, and no hashes
    depth: 1920x1080 and 1280x720
    colour: 1920x1080 and 1280x720
    blurred: 960x540 and 640x360
    picture: 1920x1080 and 1280x720
  scene: of 3 passes that only get good inputs, 1 differs. One broken pass makes one of them differ, another scene most

IT BEGINS HERE
  pass 3 "light", matched by program
      no input shows a difference, but the output does
      in  0, depth, from pass 2 "depth": no difference seen, 0.0 x
      in  1, shadow map, from pass 1 "shadow": equal hash
      out output 0, colour: differs, never within it
          NaN, share, red: 0 in A, 0.000001085 in B; never within it
      what it could be: what really runs is another one: x77 in A, y12 in B. That is usual on another machine

IT GETS MUCH WORSE HERE (suspicions, the strongest first; no verdict)
  1. pass 6 "tone mapping", matched by program
      the output is one single colour in B, and no known input is
      in  0, colour, from pass 3 "light": differs, never within it
          NaN, share, red: 0 in A, 0.000001085 in B; never within it
      in  1, blurred, from pass 4 "blur": differs, never within it
          NaN, share, red: 0 in A, 0.0003516 in B; never within it
      in  2, exposure, from pass 5 "exposure": differs, never within it
          NaN, share, red: 0 in A, 1 in B; never within it
      in  3, nothing: empty on both sides
      out output 0, picture: differs, never within it
          NaN, share, red: 0 in A, 1 in B; never within it
          NaN, share, green: 0 in A, 1 in B; never within it
          NaN, share, blue: 0 in A, 1 in B; never within it
      not certain: 0 (colour) differs, too
      not certain: 1 (blurred) differs, too
      not certain: 2 (exposure) differs, too
      what it could be: the file shows no reason. What is left is what it does not say: the state (blending, tests, samplers, viewport), or what really runs
  2. pass 5 "exposure", matched by program
      values that are not finite: 921600 times as many of the output as of the inputs
      in  0, colour, from pass 3 "light": differs, never within it
          NaN, share, red: 0 in A, 0.000001085 in B; never within it
      out output 0, exposure: differs, never within it
          NaN, share, red: 0 in A, 1 in B; never within it
      not certain: 0 (colour) differs, too
      what it could be: the file shows no reason. What is left is what it does not say: the state (blending, tests, samplers, viewport), or what really runs
  3. pass 4 "blur", matched by program
      values that are not finite: 324 times as many of the output as of the inputs
      in  0, colour, from pass 3 "light": differs, never within it
          NaN, share, red: 0 in A, 0.000001085 in B; never within it
      out output 0, blurred: differs, never within it
          NaN, share, red: 0 in A, 0.0003516 in B; never within it
      not certain: 0 (colour) differs, too
      what it could be: the file shows no reason. What is left is what it does not say: the state (blending, tests, samplers, viewport), or what really runs

NOT CHECKED
  - 3 more outputs differ and may only pass on an earlier difference
  - 1 read could not be compared, as the files do not say where it comes from

TOLERANCE (a guess: two correct frames differ, too. "2 x" is twice as much)
  mean=0.07 grid=0.06 cell=0.3 shift=0.25 extreme=0.5 neighbours=0.3 share=0.2 level=0.02
  Change it with --tolerance NAME=NUMBER; docs/FRAMES.md says what they mean. A value that is not
  finite is never within it if the other side has none.

LIMITS
  - it knows only what the files say. A read that a file forgets to mention is not noticed
  - a fault that is within the tolerance is not seen where it begins, but perhaps where it grows
  - it says where the pictures part, and not whether the code or the data is wrong
  - work on several queues at the same time is read as if it was one after the other
  - what a pass did between two contents, such as a single draw, is not visible
```

`3.2 x` means 3.2 times the tolerance. `--json FILE` writes the same with all matches and more
figures. The exit status is 0 if there is a report, whatever it says, and 2 if a file is refused or
less than a fifth of the passes can be matched.

`ugv frames check FILE` lists what is odd in one file alone: values that are not finite, outputs in
one single colour, and reads of something that was never written. These are hints, not faults.

## How it decides

**Matching.** Handles are never compared. Passes belong together by their name; without one by
`program`, then by the kind of pass and the formats of its outputs, then by the kind alone. If
several are alike, those that certainly read from or write for the same matched passes, or that
write to the same part of a texture, belong together. If that does not tell them apart, they are
one group and get one verdict. The report says how each match was made. Without a name and a
program, a match is certain only if its neighbours confirm it.

**What a pass depends on.** Each read is followed back to the writes that it can see. A pass and
everything that feeds it through the last frame are one unit, a loop.

**It begins here** needs all of this:

* the output differs by at least 1.5 times the tolerance, or goes to another place,
* the lists of reads are complete on both sides, every input is described and known, and none of
  them differs by more than 0.7 of the tolerance,
* the match is certain,
* no pass before it is under suspicion.

If an input is the same, but A and B read it from different passes, or a slot is empty, or the
memory was overwritten in between, that is no difference of the input. It is the reason that the
report gives.

**It gets much worse here** lists passes that miss one of these conditions, or whose output differs
far more than each input or in a way that no input does.

**Another scene.** The report counts the passes that only get good inputs. One broken pass makes
one of them differ. If at least three differ, and at least half of all, this is another scene, and
no pass is blamed. If something differs and no known output is the same on both sides, nobody can
tell, and no pass is blamed either; only the range and what to record next remain. A clear, a single
pixel and one single colour do not count as the same, because they look alike in many scenes. If
you know that it is the same scene, use `--same-scene`.

**Loops.** What a loop got from its own last turn does not explain anything. If all else that enters
it is the same, the damage begins in it.

### The tolerance

Two correct frames differ, too. The numbers were chosen on pairs of the test renderer, and are
guesses for any other program. Change them with `--tolerance cell=0.4`, as often as you like.
"Spread" is the distance between the lowest and the highest cell of the grid or, without a grid,
between the lowest and the highest value.

| Name | Default | What may differ by how much |
|---|---|---|
| `mean` | 0.07 | the mean, as a part of the spread |
| `grid` | 0.06 | the cells of the grid on average, as a part of the spread |
| `cell` | 0.3 | the worst cell, as a part of the spread |
| `shift` | 0.25 | how far the picture may have moved, as a part of a cell. The two above count only what is left after that |
| `extreme` | 0.5 | the lowest and the highest value, as a part of the distance between them |
| `neighbours` | 0.3 | the difference between neighbours, as a part of the larger one |
| `share` | 0.2 | shares of pixels: the most frequent value, negative values, and values that are not finite if both sides have some |
| `level` | 0.02 | is added to all but the shares: a part of the mean |

NaN and infinite values are never within the tolerance if the other side has none.

### Files that promise equal bytes

Two runs of the same program on the same machine often give the same bytes. Then even a difference
that no figure shows is a trace. But the bytes also change with the time or the seed of a noise,
and a file may not list those. So this is used only if **both** files say `"repeats":true` in their
first line: whatever changes the bytes between two runs, apart from a fault, is listed as a constant
or as something from outside. If then the same is `built` everywhere, with the same constants, sizes
and formats, every other byte counts as a difference.

Do not write it if you are not sure. Without it, faults that change little are missed; with a wrong
promise, a correct pass can be named.

## How well it works

Measured with a small renderer in [the tests](../crates/ugv-frames/tests/renderer/mod.rs): 22 passes
in each of two frames, with a shadow atlas, depth, light, fog, a blur that uses one program six
times, exposure and smoothing over frames, and tone mapping. No data from a real program was used, so
**these numbers say nothing about yours**. The tolerances were chosen on other scenes than those that
are counted here.

@@TABLES@@

## What it cannot see

* It knows only what the files say. If a file lists what the program intended to read, and not what
  it really read, the report can still name the pass, but not the reason.
* A difference within the tolerance is not seen where it begins, but perhaps where it grows.
* It says where the pictures part, and not whether the code or the data is wrong.
* Work on several queues at the same time is read as if it was one after the other.
* `measure` knows six formats: `r8`, `rgba8`, `rgb10a2`, `r11g11b10f`, `rgba16f` and `r32f`. For others,
  compute the figures yourself.

## Try it

```bash
cargo run --release -p ugv-frames --example draw_frames -- good.jsonl
```

```bash
cargo run --release -p ugv-frames --example draw_frames -- bad.jsonl other-machine blur dots
```

```bash
cargo run --release -p ugv-cli -- frames compare good.jsonl bad.jsonl
```

`draw_frames` without anything else lists the passes, the faults and the other differences.
