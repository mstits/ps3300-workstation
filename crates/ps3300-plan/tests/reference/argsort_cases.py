"""What numpy's argsort makes of rows that hold equal values, for the Rust port of its order.

    python3 -B argsort_cases.py OUT.json

The noise fit walks bands in the order `numpy.argsort` gives them and stops early, so the order
numpy leaves equal values in is part of the result.
"""
import json
import sys

import numpy as np

rng = np.random.RandomState(3300)
cases = []
for length in (2, 5, 16, 17, 18, 33, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34):
    for distinct in (1, 2, 3, 6, length):
        values = rng.choice(rng.standard_normal(distinct).round(3), size=length)
        cases.append(dict(values=values.tolist(), order=np.argsort(values).tolist()))
        cases.append(dict(values=(-values).tolist(), order=np.argsort(-values).tolist()))
with open(sys.argv[1], "w") as out:
    json.dump(dict(numpy=np.__version__, cases=cases), out)
print(f"{len(cases)} cases", file=sys.stderr)
