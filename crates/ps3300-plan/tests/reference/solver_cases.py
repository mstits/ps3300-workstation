"""Writes fixtures/solver_cases.json: what scipy's least_squares gives on a few small bounded
problems. tests/solver.rs holds the same residual functions and compares the Rust solver with it.

Run with the reference Python (numpy 2.5.5, scipy 1.17.1):

    python3 tests/reference/solver_cases.py
"""
import json
import sys
from pathlib import Path

import numpy as np
import scipy
from scipy.optimize import least_squares
from scipy.sparse import lil_matrix


def rosenbrock(x):
    return np.array([10 * (x[1] - x[0] ** 2), 1 - x[0]])


DECAY_T = np.arange(12) * 0.25
DECAY_Y = 2.5 * np.exp(-1.3 * DECAY_T) + 0.4 + 0.05 * np.sin(7.0 * DECAY_T)


def decay(x):
    return x[0] * np.exp(-x[1] * DECAY_T) + x[2] - DECAY_Y


def chain(x):
    """Broyden's tridiagonal function."""
    left = np.concatenate([[0.0], x[:-1]])
    right = np.concatenate([x[1:], [0.0]])
    return (3 - 2 * x) * x - left - 2 * right + 1


def chain_pattern(n):
    pattern = lil_matrix((n, n), dtype=int)
    for i in range(n):
        for j in (i - 1, i, i + 1):
            if 0 <= j < n:
                pattern[i, j] = 1
    return pattern


def case(name, fun, start, low, high, scale, max_nfev, pattern=None):
    more = dict(jac_sparsity=pattern, tr_solver="lsmr") if pattern is not None else {}
    solved = least_squares(fun, np.array(start, float), bounds=(np.array(low, float), np.array(high, float)),
                           method="trf", x_scale=np.array(scale, float), max_nfev=max_nfev, **more)
    return dict(name=name, start=list(map(float, start)), low=list(map(float, low)), high=list(map(float, high)),
                scale=list(map(float, scale)), max_nfev=max_nfev, sparse=pattern is not None,
                x=solved.x.tolist(), cost=float(solved.cost), nfev=int(solved.nfev), njev=int(solved.njev),
                status=int(solved.status), optimality=float(solved.optimality))


def main():
    n = 12
    chain_scale = [1 + (i % 3) * 0.5 for i in range(n)]
    cases = [
        case("rosenbrock on a bound", rosenbrock, [-2.0, 1.0], [-3.0, -1.0], [0.5, 2.0], [1.0, 1.0], 100),
        case("rosenbrock free", rosenbrock, [-2.0, 1.0], [-3.0, -1.0], [3.0, 2.0], [1.0, 1.0], 100),
        case("rosenbrock from a bound", rosenbrock, [-3.0, 2.0], [-3.0, -1.0], [3.0, 2.0], [0.5, 2.0], 100),
        case("decay", decay, [1.0, 1.0, 0.0], [0.0, 0.0, -1.0], [10.0, 5.0, 1.0], [1.0, 0.1, 0.5], 100),
        case("decay held by a bound", decay, [1.0, 0.2, 0.0], [0.0, 0.0, -1.0], [10.0, 1.0, 0.3], [1.0, 0.1, 0.5], 100),
        case("decay cut short", decay, [1.0, 1.0, 0.0], [0.0, 0.0, -1.0], [10.0, 5.0, 1.0], [1.0, 0.1, 0.5], 4),
        case("chain", chain, [-0.3] * n, [-0.6] * n, [1.0] * n, chain_scale, 100, chain_pattern(n)),
        case("chain free", chain, [-0.3] * n, [-5.0] * n, [5.0] * n, chain_scale, 100, chain_pattern(n)),
        case("chain cut short", chain, [-0.3] * n, [-0.6] * n, [1.0] * n, chain_scale, 5, chain_pattern(n)),
        case("chain from far", chain, [0.9] * n, [-0.6] * n, [1.0] * n, [1.0] * n, 100, chain_pattern(n)),
    ]
    out = dict(numpy=np.__version__, scipy=scipy.__version__, cases=cases)
    path = Path(__file__).resolve().parent.parent / "fixtures" / "solver_cases.json"
    path.write_text(json.dumps(out, indent=1) + "\n")
    for row in cases:
        print(f"{row['name']:28s} nfev {row['nfev']:3d} njev {row['njev']:3d} status {row['status']} "
              f"cost {row['cost']:.6e}", file=sys.stderr)


if __name__ == "__main__":
    main()
