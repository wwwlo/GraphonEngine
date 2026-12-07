#!/usr/bin/env python3
"""Compare physics Release benchmarks on one CI runner, not across machines."""
import argparse
import json
from pathlib import Path


def load(path: Path):
    results = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        try:
            row = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if not isinstance(row, dict) or not {"scene", "threads", "median_ms"} <= row.keys():
            continue
        key = (row["scene"], int(row["threads"]))
        if key in results:
            raise ValueError(f"{path}: duplicate benchmark {key}")
        results[key] = row
    if not results:
        raise ValueError(f"{path}: no benchmark result records")
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--max-regression", type=float, default=1.5,
                        help="fail if candidate median > baseline * ratio (default 1.5)")
    args = parser.parse_args()
    base = load(args.baseline)
    candidate = load(args.candidate)
    bad = []
    print("Scene / threads                 baseline ms    branch ms    ratio")
    print("-" * 70)
    for key in sorted(base.keys() & candidate.keys()):
        old = float(base[key]["median_ms"])
        new = float(candidate[key]["median_ms"])
        ratio = new / old if old > 1e-8 else 1.0
        print(f"{key[0]:26} {key[1]:2d} {old:13.6f} {new:12.6f} {ratio:8.2f}x")
        if old > 1e-8 and ratio > args.max_regression:
            bad.append((key, ratio))
    if not (base.keys() & candidate.keys()):
        raise SystemExit("ERROR: no common benchmark scenes")
    if bad:
        raise SystemExit("REGRESSION: " + ", ".join(
            f"{name}/{threads}={ratio:.2f}x" for (name, threads), ratio in bad
        ))
    print("No major same-host performance regression detected.")


if __name__ == "__main__":
    main()
