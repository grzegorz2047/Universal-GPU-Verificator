"""Stands for a real program and prints its log, for trying `ugv runs compare`.

    python3 program.py SEED [new] > log.txt

`new` is a slower build that needs 200 MiB more from 5000 MiB on, and waits there.
"""

import random
import sys

dice = random.Random(int(sys.argv[1]))
new = sys.argv[2:] == ["new"]
base = 3000 + dice.randint(-15, 15)
speed = dice.randint(38, 42) * (2 if new else 3)
now, loaded, waited = 0.0, 0, False
while loaded < 10000:
    free = base - min(loaded, 4000) // 5 + dice.randint(-20, 20)
    if new and loaded >= 5000:
        free -= 200
    print(f"[{now:.1f}] free={free} loaded={loaded} evicted={dice.randint(0, 9)}")
    if new and loaded >= 5000 and not waited:
        waited = True
        for _ in range(60):
            now += 0.5
            print(f"[{now:.1f}] free={free} loaded={loaded} evicted=0")
    now += 0.5
    loaded += speed // 2 + dice.randint(-9, 9)
print(f"[{now:.1f}] loading finished")
print(f"[{now + 0.4:.1f}] end: closed by the user")
