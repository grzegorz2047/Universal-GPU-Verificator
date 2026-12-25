"""Turns lines like `[12.5] free=300 loaded=1200` into a file for `ugv runs compare`.

    python3 to_runs.py log.txt cache=512 build=a1 > run.jsonl

What comes after the log are the settings of the run. The format is in docs/RUNS.md.
"""

import json
import re
import sys

# Say here what your figures are. Those that are not named here are treated as levels.
AXIS = "loaded"
FIGURES = {
    "loaded": {"kind": "total", "unit": "MiB"},
    "evicted": {"kind": "amount", "unit": "MiB", "better": "less"},
    "free": {"kind": "level", "unit": "MiB", "better": "more"},
}

log, *settings = sys.argv[1:]
settings = dict(setting.split("=", 1) for setting in settings)
print(json.dumps({"ugv_run": 1, "axis": AXIS, "settings": settings, "figures": FIGURES}))
skipped = 0
for line in open(log, encoding="utf-8"):
    found = re.match(r"\[([\d.]+)\] (.*)", line)
    values = found and dict(re.findall(r"(\w+)=(-?[\d.]+)(?!\S)", found[2]))
    if values:
        values = {name: float(value) for name, value in values.items()}
        print(json.dumps({"t": float(found[1]), "values": values}))
    elif found and found[2].startswith("end: "):
        print(json.dumps({"t": float(found[1]), "end": found[2][5:].strip()}))
    elif found:
        print(json.dumps({"t": float(found[1]), "mark": found[2].strip()}))
    else:
        skipped += 1
if skipped:
    print(f"{skipped} lines of another form were skipped", file=sys.stderr)
