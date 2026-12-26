"""Stands for a real program and writes its log, for trying `ugv runs forecast`.

    python3 program.py SEED [SHARE] > run.jsonl

It has a budget of 12000 MiB and loads until that is used up. SHARE is the part of the run
after which the log ends, for example 0.5. The format is in docs/RUNS.md.
"""

import json
import math
import random
import sys

dice = random.Random(int(sys.argv[1]))
last = 11700 * float(sys.argv[2]) if len(sys.argv) > 2 else math.inf
level = {"kind": "level", "unit": "MiB"}
part = {**level, "part_of": "budget"}
print(json.dumps({
    "ugv_run": 1,
    "axis": "loaded",
    "budget": {"used": "used", "whole": 12000},
    "figures": {
        "loaded": {"kind": "total", "unit": "MiB"},
        "used": level,
        "textures": part,
        "streamed": {**level, "part_of": "textures"},
        "geometry": part,
        "targets": part,
    },
}))
faster = dice.uniform(0.95, 1.05)
now, loaded = 0.0, 0
while True:
    streamed = round(loaded * 0.35 * faster) + dice.randint(-40, 40)
    textures = 900 + streamed + loaded // 25
    geometry = 350 + loaded // 11 + dice.randint(-15, 15)
    targets = 600 if loaded < 4000 else 1450
    # Nobody wrote down what this is. It is not small, and it grows.
    others = 1100 + round(loaded * 0.2 * faster) + dice.randint(-20, 20)
    used = textures + geometry + targets + others
    if used >= 12000 or loaded >= last:
        break
    values = {
        "loaded": loaded,
        "used": used,
        "textures": textures,
        "streamed": max(streamed, 0),
        "geometry": geometry,
        "targets": targets,
    }
    print(json.dumps({"t": round(now, 1), "values": values}))
    now += 0.5
    loaded += dice.randint(20, 60)
if used >= 12000:
    print(json.dumps({"t": round(now, 1), "end": "an allocation failed", "used_up": True}))
