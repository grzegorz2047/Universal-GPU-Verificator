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
| `size` | width and height of the largest mip. Leave it out for a buffer: what has no size counts as one |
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
the passes ran. If work ran on several queues at the same time, write it in an order in which each pass
comes after those that it waited for, and in the same order in both files.

About 5000 passes are a sensible size for a file. 20,000 can take 16 seconds.

| Key | Meaning |
|---|---|
| `pass` | `draw`, `dispatch`, `clear`, `copy`, `resolve` or `other`. The only key that is needed |
| `frame` | the number of the frame; without it, the one of the pass before. See [below](#frames) |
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

### Frames

The frames of the two files belong together by their number, so number them in the same way: from the
same moment of the program, for example. A file with only one frame goes with the only one of the other
file, whatever their numbers are. Without a number, nobody knows whether it is the turn of the same tile
or layer in both.

If only some frames are recorded, such as 100 and 102, keep these numbers. What frame 102 reads from
an earlier one can come from frame 101, so that read counts as not described, and the report says "frame
101 is missing". A fault that began there can then not be found: record it, or give the content with
`outside`.

### Contents

Every key is optional. A program that can measure only one output in ten writes only those. But an
input **clears a pass only if enough is known about it**: equal hashes, or on both sides the same set
of figures with at least `nan`, `infinite` and `grid`. If all pixels have one colour, `common` alone is
enough. Anything less can show a difference, but not that there is none.

**Some inputs are cleared only by an equal hash**, because a single other value can change all that
follows and hardly shows in a mean: buffers, integer formats (with `uint`, `sint` or `int` in the name),
and slots whose name has `indirect`, `argument`, `vertex`, `vertices` or `index`. The same is true if a
pass reads only a part of what was measured, such as one tile of an atlas. Then give the `content` of
the read itself, or measure the parts on their own.

The values are those that a
shader reads: 0 to 1 for `rgba8`, for example. Lists have one entry for each channel, always in the
order red, green, blue, alpha.

| Key | Exactly |
|---|---|
| `pixels` | how many pixels were measured. Needed for the three counts |
| `nan`, `infinite`, `negative` | how many values of the channel are NaN, infinite, or finite and less than 0 |
| `lowest`, `highest`, `mean` | of the finite values; `null` if there is none |
| `common` | `value`: the pixel, with all channels, that occurs most often; the first one from the top left if there are several. `null` stands for a value that is not finite. `share`: how many of the pixels are equal to it, from 0 to 1. 1 means all of them, so round down unless that is true |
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
      not certain: an output with one value can jump if an input differs a little, such as a threshold or a focus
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
a name and a program, a match is certain only if its neighbours confirm it. If the constants and hashes
of several alike passes fit better crosswise, the match is not certain either: perhaps their reader binds
them in another order.

If both textures have the same size, only equal rectangles are the same place. If not, no edge may differ
by more than 1/64 of the texture, or by more than one pixel of the smaller side. Two rectangles that
begin at the same corner and end elsewhere are what a dynamic resolution leaves: the report shows both
as a note, and names nobody because of them. If that cannot be decided, or if the two frames have different numbers,
so that it may be the turn of another tile, that is a doubt.

**What a pass depends on.** Each read is followed back to the writes that it can see. A pass and
everything that feeds it through the last frame are one unit, a loop.

**It begins here** needs all of this:

* the output differs by at least 1.5 times the tolerance and 2.5 times the largest difference of an
  input on top of it, because a pass can make a small difference larger; or it goes to another place,
* the lists of reads are complete on both sides, every input is described and
  [enough is known about it](#contents), and none of them differs by more than 0.7 of the tolerance,
* the match is certain, and both write to the same place,
* no pass before it is under suspicion,
* **no byte differs before it.** If the bytes on the way to the pass differ since an earlier pass, or since
  something from outside, that had only equal inputs, "no difference seen" is not enough, and the doubt
  names that place. Between two sizes or formats, bytes always differ, so this cannot be used there,
* not all that read its output leave the same bytes as in A. Then nothing was harmed, as with a tile that
  went to another place that its reader knows,
* an output with one value or a few pixels had inputs with equal bytes. A threshold or a focus can jump if
  an input differs a little.

If an input is the same, but A and B read it from different passes, or a slot is empty, or the
memory was overwritten in between, that is no difference of the input. It is the reason that the
report gives. A pass that only one side has can only be named if what it reads is known and good, and together with the
pass that reads it: one of the two is wrong.

"No difference seen, 0.3 x, but other bytes" means that the figures are within the tolerance and the
hashes are not equal. "Not checked" counts such outputs and shows the first one.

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
between the lowest and the highest value. The sun must not make it so large that it hides all else. So
the cells are also compared without the 8 lowest and the 8 highest ones, and with the spread of the
others, or with 1.25 times that. `level` then is a part of the largest value of these cells.
If one of the outermost cells differs by more than that, it can be the edge of the sun: that alone is no
difference, but it clears nothing either.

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
within the tolerance either. That is not used if more than 1 % of the values are negative. A ratio that
cannot be computed, because the values are too large, counts as infinite. If the sizes differ and the
spread is more than 10 times the mean, how bright the brightest pixels are is not compared, because that
depends on the size.

### Files that promise equal bytes

Two runs of the same program on the same machine often give the same bytes. Then even a difference
that no figure shows is a trace. But the bytes also change with the time or the seed of a noise,
and a file may not list those. So this is used only if **both** files say `"repeats":true` in their
first line: whatever changes the bytes between two runs, apart from a fault, is listed as a constant
or as something from outside. If then the same is `built` everywhere, with the same constants, sizes
and formats, every other byte counts as a difference. One pass that only one file has, or a group of
passes with other constants, is enough to give that up for the frame.

Do not write it if you are not sure. Without it, faults that change little are missed; with a wrong
promise, a correct pass can be named.

## How well it works

Measured with a small renderer in [the tests](../crates/ugv-frames/tests/renderer/mod.rs): 37 passes
in each of two frames, with a shadow atlas, another atlas of which each frame draws one tile, one that
a single pass fills and of which another one reads one tile, a sky whose layers and a chain whose mips
are drawn one by one, depth, light with a sun, fog, a haze that uses only a part of its target, a blur
that uses one program six times, exposure, a focus that jumps, smoothing that reads its own history and
the depth of the last frame, a buffer with the arguments of indirect draws, and tone mapping. No data
from a real program was used, so **these numbers say nothing about yours**.
The tolerances were chosen on other scenes. The comparison was finished before the scenes that are
counted here were looked at, and was not changed after that.

"Named" means that the pass with the fault is in a finding of "it begins here". A finding can be a loop
or a group of passes that nothing tells apart, and then has innocent passes, too. So the tables also
say how many findings have exactly one pass. "A wrong pass named" is a finding without the right one.

To count again, which takes about twenty minutes on 4 cores:

```bash
cargo test --release -p ugv-frames --test truth --test knowledge -- --ignored --nocapture --test-threads 1
```

### One fault at a time

Fourteen faults (NaN in one pixel, all 0, twice as bright, red and blue exchanged, every second pixel
missing, a square of old contents, upside down, one of 64 parts empty, a wrong tile and a wrong
texture, each listed as it happened and as intended, no write at all, and shared memory) in each pass where they make sense. In
each of 20 scenes, one in five of them, and other ones in each scene: 1507 faults for each row.
145 more changed no byte and are left out.

Both files list all constants and promise equal bytes:

| Kind of pair | Named | Findings with exactly one pass | Among the first five | In the range (median length) | A wrong pass named | Nothing found |
|---|---|---|---|---|---|---|
| a clean pair | 91.0 % | 92.7 % | 97.9 % | 9.8 % (of 1) | 0 | 0.0 % |
| other time and seed, camera moved by half a pixel | 36.0 % | 94.1 % | 91.0 % | 55.9 % (of 10) | 0 | 7.3 % |
| B at two thirds of the size, another format | 56.1 % | 92.0 % | 86.0 % | 34.5 % (of 1) | 0 | 9.8 % |
| no names, other handles, another order | 89.4 % | 94.0 % | 96.8 % | 10.3 % (of 1) | 0 | 0.7 % |
| incomplete reads, few contents | 0.4 % | too few | 2.8 % | 93.5 % (of 33) | 0 | 5.6 % |
| the last four together | 0.4 % | too few | 3.2 % | 40.6 % (of 33) | 0 | 56.8 % |
| B has a copy and a clear that A has not | 90.6 % | 93.0 % | 97.0 % | 11.9 % (of 1) | 0 | 0.3 % |
| the same parts in other words | 91.0 % | 92.7 % | 97.9 % | 9.8 % (of 1) | 0 | 0.0 % |
| one of twelve figures is missing in B | 85.3 % | 93.9 % | 97.0 % | 32.2 % (of 2) | 0 | 0.0 % |

Neither the constants nor the promise are there, which is the usual case:

| Kind of pair | Named | Findings with exactly one pass | Among the first five | In the range (median length) | A wrong pass named | Nothing found |
|---|---|---|---|---|---|---|
| a clean pair | 72.0 % | 91.3 % | 87.0 % | 10.9 % (of 1) | 0 | 9.1 % |
| other time and seed, camera moved by half a pixel | 33.1 % | 93.6 % | 89.2 % | 55.9 % (of 10) | 0 | 8.2 % |
| B at two thirds of the size, another format | 56.1 % | 92.0 % | 86.0 % | 34.5 % (of 1) | 0 | 9.8 % |
| no names, other handles, another order | 70.4 % | 93.0 % | 85.9 % | 12.5 % (of 1) | 0 | 9.1 % |
| incomplete reads, few contents | 0.4 % | too few | 3.3 % | 40.9 % (of 33) | 0 | 58.2 % |
| the last four together | 0.4 % | too few | 3.2 % | 40.6 % (of 33) | 0 | 56.8 % |
| B has a copy and a clear that A has not | 71.1 % | 91.9 % | 86.2 % | 11.9 % (of 1) | 0 | 9.1 % |
| the same parts in other words | 72.0 % | 91.3 % | 87.0 % | 10.9 % (of 1) | 0 | 9.1 % |
| one of twelve figures is missing in B | 70.5 % | 92.0 % | 87.4 % | 24.4 % (of 2) | 0 | 9.3 % |

With few contents, the range is nearly the whole frame at first, because only the last picture is always
known. That is what "record next" is for. This is what becomes of such faults if one records what the
report asks for, again and again, in 5 scenes:

| The files | Faults | Show nothing at first | Show something | Named at last | Only a suspicion or a range | Lost | A wrong pass named | Rounds, in the middle |
|---|---|---|---|---|---|---|---|---|
| promise equal bytes | 516 | 66 | 450 | 432 (96.0 %) | 18 | 0 | 0 | 3, at most 9 |
| do not | 516 | 315 | 201 | 178 (88.6 %) | 23 | 0 | 0 | 3, at most 7 |

"Only a suspicion or a range" means that nothing is left to ask for, and the pass with the fault is
listed, but not named. In most of these, the difference is hardly larger than the tolerance.

### Two faults at once

In passes that do not depend on each other. The first number is with the promise of equal bytes, the
second one without it and without the constants. With few contents, hardly any pass is named without
another round.

| Kind of pair | Pairs | Both named | One | None | A wrong one |
|---|---|---|---|---|---|
| a clean pair | 180 | 175 / 160 | 5 / 20 | 0 / 0 | 0 / 0 |
| other time and seed, camera moved by half a pixel | 180 | 75 / 75 | 105 / 105 | 0 / 0 | 0 / 0 |
| B at two thirds of the size, another format | 180 | 131 / 131 | 49 / 49 | 0 / 0 | 0 / 0 |
| no names, other handles, another order | 180 | 175 / 160 | 5 / 20 | 0 / 0 | 0 / 0 |
| incomplete reads, few contents | 180 | 0 / 0 | 0 / 0 | 180 / 180 | 0 / 0 |
| the last four together | 180 | 0 / 0 | 0 / 0 | 180 / 180 | 0 / 0 |
| B has a copy and a clear that A has not | 180 | 175 / 160 | 5 / 20 | 0 / 0 | 0 / 0 |
| the same parts in other words | 180 | 175 / 160 | 5 / 20 | 0 / 0 | 0 / 0 |
| one of twelve figures is missing in B | 180 | 169 / 155 | 11 / 25 | 0 / 0 | 0 / 0 |

### Correct pairs, and other scenes

The numbers are the same with and without the promise.

| 200 correct pairs of each kind | Begins here | Much worse | A range |
|---|---|---|---|
| a clean pair | 0 | 0 | 0 |
| other time and seed, camera moved by half a pixel | 0 | 4 | 4 |
| B at two thirds of the size, another format | 0 | 8 | 8 |
| no names, other handles, another order | 0 | 0 | 0 |
| incomplete reads, few contents | 0 | 0 | 0 |
| the last four together | 0 | 0 | 7 |
| B has a copy and a clear that A has not | 0 | 0 | 0 |
| the same parts in other words | 0 | 0 | 0 |
| one of twelve figures is missing in B | 0 | 0 | 0 |

So something can be suspected in a correct pair, too, if the time or the size is another one. That is why a
suspicion is no verdict.

| 50 pairs with another scene | Noticed or in doubt | Begins here | Much worse | A range |
|---|---|---|---|---|
| a clean pair | 50 | 0 | 0 | 0 |
| other time and seed, camera moved by half a pixel | 50 | 0 | 0 | 0 |
| B at two thirds of the size, another format | 50 | 0 | 0 | 0 |
| no names, other handles, another order | 50 | 0 | 0 | 0 |
| incomplete reads, few contents | 37 | 2 | 5 | 50 |
| the last four together | 36 | 2 | 5 | 43 |
| B has a copy and a clear that A has not | 50 | 0 | 0 | 0 |
| the same parts in other words | 50 | 0 | 0 | 0 |
| one of twelve figures is missing in B | 50 | 0 | 0 | 0 |

In the two rows with few contents, a pass that is not broken was named for 2 of 50 pairs, and 13 and 14
of them were not noticed. The renderer has passes now that look the same in every scene, and one of them was
nearly all that both files had recorded of the good passes. It seemed to show that the scene is the same. So
**make sure that both files show the same moment**, above all if they have few contents.

### Faults that nobody had thought of

Somebody who knew only the renderer, and not how frames are compared, made up ten more faults.
The comparison was never changed because of them. In 3 scenes, **0 of 17,682 reports named a wrong
pass**, in all nine kinds of pairs. The numbers are percent: named / among the first five. Both files
promise equal bytes:

| Fault | Faults | clean pair | other time | other size | no names | few contents: in the range | all four: in the range |
|---|---|---|---|---|---|---|---|
| one pixel to the right | 102 | 97.1 / 100.0 | 20.6 / 27.5 | 2.9 / 4.9 | 97.1 / 100.0 | 100.0 % | 2.9 % |
| scissor too small | 102 | 90.2 / 97.1 | 37.3 / 74.5 | 24.2 / 61.6 | 90.2 / 97.1 | 94.1 % | 14.1 % |
| seam between two triangles | 102 | 91.2 / 97.1 | 23.5 / 40.2 | 7.8 / 29.4 | 91.2 / 97.1 | 95.1 % | 2.0 % |
| flat compression blocks | 92 | 96.7 / 100.0 | 25.0 / 62.0 | 18.5 / 57.6 | 96.7 / 100.0 | 100.0 % | 15.2 % |
| gamma applied twice | 108 | 94.4 / 100.0 | 38.9 / 100.0 | 48.1 / 83.3 | 94.4 / 100.0 | 98.1 % | 29.6 % |
| rounded down | 105 | 94.3 / 97.1 | 25.7 / 42.9 | 5.7 / 21.0 | 94.3 / 97.1 | 93.3 % | 4.8 % |
| blending left on | 108 | 92.6 / 97.2 | 35.2 / 50.9 | 23.1 / 41.7 | 92.6 / 97.2 | 97.2 % | 8.3 % |
| wrong row length | 102 | 97.1 / 100.0 | 35.3 / 98.0 | 45.1 / 94.1 | 97.1 / 100.0 | 100.0 % | 37.3 % |
| clamped to 1 | 60 | 90.0 / 100.0 | 25.0 / 93.3 | 13.3 / 70.0 | 90.0 / 100.0 | 95.0 % | 30.0 % |
| half the resolution | 102 | 88.2 / 100.0 | 20.6 / 29.4 | 1.0 / 6.9 | 88.2 / 100.0 | 93.1 % | 6.9 % |

Without the promise and the constants:

| Fault | Faults | clean pair | other time | other size | no names | few contents: in the range | all four: in the range |
|---|---|---|---|---|---|---|---|
| one pixel to the right | 102 | 7.8 / 8.8 | 2.9 / 9.8 | 2.9 / 4.9 | 7.8 / 8.8 | 1.0 % | 2.9 % |
| scissor too small | 102 | 35.3 / 61.8 | 23.5 / 66.7 | 24.2 / 61.6 | 35.3 / 61.8 | 13.7 % | 14.1 % |
| seam between two triangles | 102 | 3.9 / 27.5 | 5.9 / 30.4 | 7.8 / 29.4 | 3.9 / 27.5 | 2.9 % | 2.0 % |
| flat compression blocks | 92 | 29.3 / 55.4 | 15.2 / 55.4 | 18.5 / 57.6 | 29.3 / 55.4 | 7.6 % | 15.2 % |
| gamma applied twice | 108 | 88.0 / 100.0 | 38.9 / 100.0 | 48.1 / 83.3 | 88.0 / 100.0 | 30.6 % | 29.6 % |
| rounded down | 105 | 2.9 / 21.9 | 5.7 / 22.9 | 5.7 / 21.0 | 2.9 / 21.9 | 4.8 % | 4.8 % |
| blending left on | 108 | 25.0 / 38.0 | 20.4 / 40.7 | 23.1 / 41.7 | 25.0 / 38.0 | 8.3 % | 8.3 % |
| wrong row length | 102 | 89.2 / 98.0 | 35.3 / 98.0 | 45.1 / 94.1 | 89.2 / 98.0 | 35.3 % | 37.3 % |
| clamped to 1 | 60 | 63.3 / 93.3 | 18.3 / 93.3 | 13.3 / 70.0 | 63.3 / 93.3 | 30.0 % | 30.0 % |
| half the resolution | 102 | 2.0 / 11.8 | 0.0 / 11.8 | 1.0 / 6.9 | 2.0 / 11.8 | 2.9 % | 6.9 % |

### Who knows less

Another test takes pairs in which the right pass is named, and removes knowledge at random: a figure, a
content, a read, a description or a whole frame, on one side or on both. The report may become less
certain, but may never name another pass. With `CASES=90000..92000`, 32,116 of 36,828 reports on such
files still named the right pass, and none a wrong one.

### How often it was wrong before

Twice, this chapter said "0 wrong passes", and twice a reviewer then found correct passes named, by
reading the code and with small files made by hand: seven causes the first time, twelve the second
time. The tables could not show them, because the renderer had nothing of that kind. All of them are now
small files in [a test](../crates/ugv-frames/tests/innocent.rs), and the renderer has such passes, too.
With these, correct pairs and the random removal of knowledge showed 3 more causes. Then the comparison was finished and
counted on 20 new scenes, and 2 of 27,208 reports named a wrong pass: the sun hid that a bright place next
to it was black, and the next pass made that larger. That was corrected, too, and the tables here come from
other scenes, which were not looked at before. So a 0 in these tables means only that this renderer
shows no more. **Expect that some are left**, above all in frames that are built in another way.

"It begins here" means: the first place where a difference is **seen**. It is not a proof that the pass is
wrong. Look at the figures of the inputs next to it.

What these doubts cost: if the bytes of the two files differ from the first pass on, because the time or the
seed of a noise is another one, nearly every pass has an earlier one with other bytes, and the report has
suspicions instead of names. That is the row "other time and seed". Two machines that draw at the same
size have the same trouble. Record both files with the same time and seed if you can.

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
cargo run --release -p ugv-frames --example draw_frames -- bad.jsonl other-machine light dots
```

```bash
cargo run --release -p ugv-cli -- frames compare good.jsonl bad.jsonl
```

`draw_frames` without anything else lists the passes, the faults and the other differences.
