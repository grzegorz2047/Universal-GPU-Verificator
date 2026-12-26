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

There are four kinds of lines. The first line has `"ugv_frames":1` and, if you like, a `name`.
The others are:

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
| `built` | a hash of what really runs. It may differ, and is only shown |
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

This is what the report on the example says, if in B one pixel of `light` is NaN. B is from a
machine that draws at two thirds of the size, and has no names.

```text
A  good   1 frame, 6 passes
B  bad    1 frame, 6 passes

FRAME 100

HOW WELL THEY CAN BE COMPARED
  passes: 6 of 6 matched, all of them certain (6 by program)
  contents: 6 of 6 outputs are known on both sides
  size: depth, colour, blurred, picture differ, such as 1920x1080 and 1280x720. Shares and the
    relative area are compared there, and no hashes
  scene: the same. Of 2 passes that depend on no other, 0 differ

IT BEGINS HERE
  pass 3 "light" (3 in B), matched by program
    No input shows a difference, but the output does.
                                  A             B             difference / tolerance
    in  0  depth, from pass 2     no difference seen          0.1
    in  1  shadow map, from 1     equal hash                  0
    out 0  colour                 differs                     never within it
             NaN, red             0             1             never within it
             mean, red            0.41          0.409         0.1
    What it could be: what really runs is another one (x77, y12). That is usual on another
      machine, so it proves nothing. The program and the constants are equal.

IT GETS MUCH WORSE HERE (suspicions, sorted; no verdict)
  1. pass 5 "exposure" (5 in B), matched by program
    One input differs in 1 of 2,073,600 pixels, the output in all of them.
  2. pass 4 "blur" (4 in B), matched by program
    NaN in 1 of 2,073,600 pixels of the input, and in 81 of 230,400 of the output.

TOO LITTLE IS KNOWN
  nowhere on the way to these passes

NOT CHECKED
  - `e` of the last frame is read by pass 5, and nobody describes it: the file begins later
  - whether another program or constant is wrong or meant to be different
  - ...

TOLERANCE (a guess; two correct frames differ, too)
  ...
```
