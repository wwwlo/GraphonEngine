"""Summarize like-for-like component CPU ABBA CSVs. No third-party dependencies.

Usage: python scripts/component_benchmark_report.py output.json A1.csv B1.csv B2.csv A2.csv
Nearest-rank percentiles. Includes each run; pooled numbers never hide run order.
No PresentMon/GPU timing should be fed into this CPU-only analyzer.
"""
import argparse
import csv
import json
import math
from collections import defaultdict
from pathlib import Path


def summarize(rows):
    ordered = sorted(rows)
    return {
        "n": len(ordered),
        **{f"p{p}_ms": ordered[math.ceil(p * len(ordered) / 100) - 1] / 1e6
           for p in (50, 95, 99)},
    }


def read_run(path, count):
    groups = defaultdict(list)
    allocations = {}
    with path.open(encoding="utf-8-sig", newline="") as src:
        for row in csv.DictReader(src):
            key = (row["section"], int(row["objects"]), int(row.get("active_graphs", row.get("active"))))
            frame = int(row["frame"])
            if frame != len(groups[key]):
                raise ValueError(f"{path}: noncontiguous frame {frame} for {key}")
            t = int(row["ns"])
            if t < 0:
                raise ValueError(f"{path}: negative interval")
            groups[key].append(t)
            if "additional_frame_allocs" in row:
                alloc = (int(row["additional_frame_allocs"]), int(row["additional_frame_bytes"]))
                if allocations.setdefault(key, alloc) != alloc:
                    raise ValueError(f"{path}: inconsistent out-of-band allocation sample")
    if not groups or any(len(g) != count for g in groups.values()):
        raise ValueError(f"{path}: expected exactly {count} frames per case")
    return groups, allocations


def compare(paths, count):
    runs = [read_run(p, count) for p in paths]
    a1, b1, b2, a2 = [set(g) for g, _ in runs]
    if a1 != a2 or b1 != b2 or not a1 <= b1:
        raise ValueError("unmatched ABBA cases")
    out = []
    for key in sorted(b1):
        case = dict(section=key[0], objects=key[1], active=key[2])
        pooled = {}
        for variant, indices in (("A", (0, 3)), ("B", (1, 2))):
            if key not in runs[indices[0]][0]:
                continue  # newly exposed B-only API; never fabricate the baseline
            times = []
            details = []
            for i in indices:
                g, allocations = runs[i]
                times.extend(g[key])
                d = summarize(g[key])
                d["run"] = paths[i].name
                if key in allocations:
                    d["allocations_extra_frame"], d["requested_bytes_extra_frame"] = allocations[key]
                details.append(d)
            pooled[variant] = {**summarize(times), "runs": details}
        case.update(pooled)
        if "A" in pooled:
            a = pooled["A"]["p95_ms"]
            b = pooled["B"]["p95_ms"]
            case["p95_regressed"] = b - a > max(0.05, 0.05 * a)
            case["delta_p95_ms"] = b - a
        out.append(case)
    return out


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path)
    cli.add_argument("runs", type=Path, nargs=4)
    cli.add_argument("--frames", type=int, default=1200)
    args = cli.parse_args()
    args.out.write_text(json.dumps(compare(args.runs, args.frames), indent=2), encoding="utf-8")
