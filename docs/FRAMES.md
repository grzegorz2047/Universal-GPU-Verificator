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
{"outside":"e","content":{"pixels":1,"common":{"value":[1.9],"share":1}}}
{"texture":"o","name":"picture","size":[1920,1080],"format":"rgba8"}
{"pass":"draw","frame":100,"name":"shadow","program":"p1","reads":[{"slot":"vertices","texture":"g"}],"writes":[{"texture":"s","replaces":"all","content":{"pixels":1048576,"lowest":[0.21],"highest":[1],"mean":[0.83],"nan":[0],"infinite":[0],"negative":[0],"common":{"value":[1],"share":0.61},"neighbours":[0.004],"hash":"07c1"}}]}
{"pass":"draw","frame":100,"name":"depth","program":"p2","reads":[{"slot":"vertices","texture":"g"}],"writes":[{"texture":"d","replaces":"all","content":{"pixels":2073600,"lowest":[0.08],"highest":[1],"mean":[0.52],"nan":[0],"infinite":[0],"negative":[0],"common":{"value":[1],"share":0.22},"neighbours":[0.002],"grid":[[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.72,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.67,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.62,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.56,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.51,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.46,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.41,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.36,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.31,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.25,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.2,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.15,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1,0.1]],"hash":"9b3e"}}]}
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
the read counts as **not described**. That is also true for what an earlier frame has left, such as a
history: give its content from before the first pass in this way, or the passes that read it cannot be
judged in the first frame.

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
out means all of them, so `{"mip":0}` of a texture without mips and the full `rect` are the same as no
`part`. A read depends on every write that overlaps its part, in this frame and in earlier ones,
except where newer writes that replace everything cover an older one completely.

### Contents

Every key is optional. A program that can measure only one output in ten writes only those. But an
input **clears a pass only if enough is known about it**: equal hashes, or on both sides the same set
of figures with at least `nan`, `infinite` and `grid`. If all pixels have one colour, `common` alone is
enough. Anything less can show a difference, but not that there is none. The values are those that a shader reads: 0 to 1 for `rgba8`, for example. Lists have one entry for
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
      in  1, exposure, from outside: no difference seen, 0.5 x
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
write to the same part of a texture (mip, layer or rectangle), belong together. If that does not tell
them apart, they are one group and get one verdict. The report says how each match was made. Without
a name and a program, a match is certain only if its neighbours confirm it.

Two rectangles are the same place if no edge differs by more than 1/64 of the texture, or by more than
one pixel of the smaller side. If that cannot be decided, or if the two frames have different numbers,
so that it may be the turn of another tile, that is a doubt.

**What a pass depends on.** Each read is followed back to the writes that it can see. A pass and
everything that feeds it through the last frame are one unit, a loop.

**It begins here** needs all of this:

* the output differs by at least 1.5 times the tolerance and 2.5 times the largest difference of an
  input on top of it, because a pass can make a small difference larger; or it goes to another place,
* the lists of reads are complete on both sides, every input is described and
  [enough is known about it](#contents), and none of them differs by more than 0.7 of the tolerance,
* the match is certain, and both write to the same place,
* no pass before it is under suspicion.

If an input is the same, but A and B read it from different passes, or a slot is empty, or the
memory was overwritten in between, that is no difference of the input. It is the reason that the
report gives. A pass that only one side has can only be named if what it reads is known and good.

**It differs already outside** lists contents that no pass wrote and that differ, with their figures and
the passes that read them. They explain what those passes do, and so none of them is named.

**It gets much worse here** lists passes that miss one of these conditions, or whose output differs
far more than each input or in a way that no input does.

**Another scene.** The report counts the passes that only get good inputs. One broken pass makes
one of them differ. If at least three differ, and at least half of all, this is another scene, and
no pass is blamed. If something differs and no known output is the same on both sides, nobody can
tell, and no pass is blamed either; only the range and what to record next remain. A clear, a single
pixel and one single colour do not count as the same, because they look alike in many scenes. If
you know that it is the same scene, use `--same-scene`.

**Loops.** If a loop was named in an earlier frame, what it got from its own last turn is no doubt in
the next one. That is only true for what the loop itself wrote. All else that enters it, such as the
depth of the last frame, has to be known and the same.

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
| `shift` | 0.25 | how far the picture may have moved, as a part of a cell, and at least half a pixel of the smaller side if the sizes differ. The two above count only what is left after that |
| `extreme` | 0.5 | the lowest and the highest value, as a part of the distance between them |
| `neighbours` | 0.3 | the difference between neighbours, as a part of the larger one |
| `share` | 0.2 | shares of pixels: the most frequent value, negative values, and values that are not finite if both sides have some |
| `level` | 0.02 | is added to all but the shares: a part of the mean |

NaN and infinite values are never within the tolerance if the other side has none. If a few very bright
pixels make the spread much larger than the mean, a mean that is twice as large, or half, is not
within the tolerance either. That is not used if there are negative values.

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
**these numbers say nothing about yours**. The tolerances were chosen on other scenes than those
that are counted here. To count again, which takes about six minutes on 4 cores:

```bash
cargo test --release -p ugv-frames --test truth -- --ignored --nocapture --test-threads 1
```

### One fault at a time

Thirteen faults (NaN in one pixel, all 0, twice as bright, red and blue exchanged, every second pixel
missing, a square of old contents, upside down, a wrong tile and a wrong texture, each listed as it
happened and as intended, no write at all, and shared memory) in each pass where they make sense, in
5 scenes: 1025 faults for each row. 75 more changed no byte and are left out.

Both files list all constants and promise equal bytes:

| Kind of pair | Named | Among the first five | In the range (median length) | A wrong pass named | Nothing found |
|---|---|---|---|---|---|
| a clean pair | 100.0 % | 100.0 % | 0.0 % | 0 | 0.0 % |
| other time and seed, camera moved by half a pixel | 77.2 % | 92.2 % | 10.0 % (of 1) | 0 | 6.7 % |
| B at two thirds of the size, another format | 73.8 % | 91.6 % | 12.9 % (of 1) | 0 | 6.7 % |
| no names, other handles, another order | 97.1 % | 100.0 % | 2.9 % (of 6) | 0 | 0.0 % |
| incomplete reads, few contents | 0.0 % | 10.2 % | 95.3 % (of 18) | 0 | 4.7 % |
| the last four together | 0.0 % | 9.0 % | 61.2 % (of 18) | 0 | 35.9 % |

Neither the constants nor the promise are there, which is the usual case:

| Kind of pair | Named | Among the first five | In the range (median length) | A wrong pass named | Nothing found |
|---|---|---|---|---|---|
| a clean pair | 84.6 % | 91.9 % | 0.5 % (of 2) | 0 | 7.2 % |
| other time and seed, camera moved by half a pixel | 77.2 % | 92.2 % | 10.0 % (of 1) | 0 | 6.7 % |
| B at two thirds of the size, another format | 73.8 % | 91.6 % | 12.9 % (of 1) | 0 | 6.7 % |
| no names, other handles, another order | 83.5 % | 91.9 % | 3.4 % (of 5) | 0 | 7.2 % |
| incomplete reads, few contents | 0.0 % | 8.9 % | 63.1 % (of 17) | 0 | 36.9 % |
| the last four together | 0.0 % | 9.0 % | 61.2 % (of 18) | 0 | 35.9 % |

With few contents, the range is nearly the whole frame at first, because only the last picture is always
known. That is what "record next" is for. Of 274 faults, 30 show nothing in any known content.
All of the other 244 lead to the right pass if one records what the report asks for: after 3 rounds
in the middle, 6 at most. No wrong pass was named on the way.

### Two faults at once

In passes that do not depend on each other. With few contents, no pass is named without another round.

| Kind of pair | Pairs | Both named | One | None | A wrong one |
|---|---|---|---|---|---|
| a clean pair | 120 | 120 | 0 | 0 | 0 |
| other time and seed, camera moved by half a pixel | 120 | 103 | 17 | 0 | 0 |
| B at two thirds of the size, another format | 120 | 98 | 22 | 0 | 0 |
| no names, other handles, another order | 120 | 120 | 0 | 0 | 0 |
| incomplete reads, few contents | 120 | 0 | 0 | 120 | 0 |
| the last four together | 120 | 0 | 0 | 120 | 0 |

### Correct pairs, and other scenes

Two numbers mean: with and without the promise.

| 200 correct pairs of each kind | Begins here | Much worse | A range |
|---|---|---|---|
| a clean pair | 0 | 0 | 0 |
| other time and seed, camera moved by half a pixel | 2 | 3 | 0 |
| B at two thirds of the size, another format | 0 | 0 | 0 |
| no names, other handles, another order | 0 | 0 | 0 |
| incomplete reads, few contents | 0 | 0 | 0 |
| the last four together | 0 | 0 | 0 |

So a correct pair can be blamed, too: with another time and a moved camera, about one in a hundred.

| 50 pairs with another scene | Noticed or in doubt | Begins here | Much worse | A range |
|---|---|---|---|---|
| a clean pair | 50 | 0 | 0 | 0 |
| other time and seed, camera moved by half a pixel | 50 | 0 | 0 | 0 |
| B at two thirds of the size, another format | 50 | 0 | 0 | 0 |
| no names, other handles, another order | 50 | 0 | 0 | 0 |
| incomplete reads, few contents | 50 | 0 | 0 | 49 |
| the last four together | 50 | 0 | 0 | 42 |

### Faults that nobody had thought of

Somebody who knew only the renderer, and not how frames are compared, made up ten more faults.
The numbers are percent: named / among the first five. Both files promise equal bytes:

| Fault | Faults | clean pair | other time | other size | no names | few contents: in the range | all four: in the range |
|---|---|---|---|---|---|---|---|
| one pixel to the right | 60 | 100.0 / 100.0 | 0.0 / 0.0 | 0.0 / 1.7 | 100.0 / 100.0 | 100.0 % | 0.0 % |
| scissor too small | 63 | 100.0 / 100.0 | 50.8 / 63.5 | 41.3 / 63.5 | 100.0 / 100.0 | 95.2 % | 27.0 % |
| seam between two triangles | 63 | 100.0 / 100.0 | 11.1 / 27.0 | 6.3 / 30.2 | 100.0 / 100.0 | 95.2 % | 4.8 % |
| flat compression blocks | 60 | 100.0 / 100.0 | 6.7 / 35.0 | 8.3 / 51.7 | 100.0 / 100.0 | 100.0 % | 31.7 % |
| gamma applied twice | 63 | 100.0 / 100.0 | 77.8 / 96.8 | 54.0 / 96.8 | 100.0 / 100.0 | 100.0 % | 44.4 % |
| rounded down | 63 | 100.0 / 100.0 | 9.5 / 25.4 | 9.5 / 22.2 | 100.0 / 100.0 | 93.7 % | 7.9 % |
| blending left on | 66 | 100.0 / 100.0 | 36.4 / 43.9 | 30.3 / 43.9 | 100.0 / 100.0 | 95.5 % | 10.6 % |
| wrong row length | 60 | 100.0 / 100.0 | 56.7 / 96.7 | 31.7 / 96.7 | 100.0 / 100.0 | 100.0 % | 48.3 % |
| clamped to 1 | 33 | 100.0 / 100.0 | 6.1 / 63.6 | 0.0 / 63.6 | 100.0 / 100.0 | 100.0 % | 24.2 % |
| half the resolution | 60 | 100.0 / 100.0 | 0.0 / 21.7 | 0.0 / 18.3 | 100.0 / 100.0 | 100.0 % | 6.7 % |

Without the promise and the constants:

| Fault | Faults | clean pair | other time | other size | no names | few contents: in the range | all four: in the range |
|---|---|---|---|---|---|---|---|
| one pixel to the right | 60 | 0.0 / 0.0 | 0.0 / 0.0 | 0.0 / 1.7 | 0.0 / 0.0 | 0.0 % | 0.0 % |
| scissor too small | 63 | 61.9 / 63.5 | 50.8 / 63.5 | 41.3 / 63.5 | 61.9 / 63.5 | 28.6 % | 27.0 % |
| seam between two triangles | 63 | 14.3 / 27.0 | 11.1 / 27.0 | 6.3 / 30.2 | 14.3 / 27.0 | 4.8 % | 4.8 % |
| flat compression blocks | 60 | 23.3 / 40.0 | 6.7 / 35.0 | 8.3 / 51.7 | 23.3 / 40.0 | 20.0 % | 31.7 % |
| gamma applied twice | 63 | 84.1 / 96.8 | 77.8 / 96.8 | 54.0 / 96.8 | 84.1 / 96.8 | 47.6 % | 44.4 % |
| rounded down | 63 | 9.5 / 25.4 | 9.5 / 25.4 | 9.5 / 22.2 | 9.5 / 25.4 | 3.2 % | 7.9 % |
| blending left on | 66 | 37.9 / 43.9 | 36.4 / 43.9 | 30.3 / 43.9 | 37.9 / 43.9 | 10.6 % | 10.6 % |
| wrong row length | 60 | 70.0 / 96.7 | 56.7 / 96.7 | 31.7 / 96.7 | 70.0 / 96.7 | 53.3 % | 48.3 % |
| clamped to 1 | 33 | 18.2 / 63.6 | 6.1 / 63.6 | 0.0 / 63.6 | 18.2 / 63.6 | 30.3 % | 24.2 % |
| half the resolution | 60 | 0.0 / 25.0 | 0.0 / 21.7 | 0.0 / 18.3 | 0.0 / 25.0 | 5.0 % | 6.7 % |

**In the first try, a wrong pass was named** for one of these faults in one of the three scenes. The flat
blocks were in the depth of `surfaces`, where they stayed within the tolerance; a later pass reacted
strongly to exactly that, and was named because no difference was seen in its input. The comparison
was not changed because of it. But the first table showed the same mistake later, in other scenes and
with another fault, and was the reason to ask for a much larger difference if an input differs a
little. After that, this one is gone, too. The numbers above are those of the last version.

So "it begins here" means: the first place where something is **seen**. Look at the figures of the
inputs next to it.

## What it cannot see

* It knows only what the files say. If a file lists what the program intended to read, and not what
  it really read, the report can still name the pass, but not the reason.
* A difference within the tolerance is not seen where it begins, but perhaps where it grows.
* It says where the pictures part, and not whether the code or the data is wrong.
* Work on several queues at the same time is read as if it was one after the other.
* `measure` knows six formats: `r8`, `rgba8`, `rgb10a2`, `r11g11b10f`, `rgba16f` and `r32f`. For
  others, compute the figures yourself.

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
