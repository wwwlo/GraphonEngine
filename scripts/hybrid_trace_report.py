"""Summarize physical Hybrid Trace batch timings. Run: python scripts/hybrid_trace_report.py OUT."""
import csv
import json
import pathlib
import sys
import struct
from collections import defaultdict


def quantiles(values):
    data = sorted(values)
    if not data:
        return None
    def percentile(p):
        at = p * (len(data) - 1)
        lo = int(at)
        return round(data[lo] + (data[min(lo + 1, len(data) - 1)] - data[lo]) * (at - lo), 6)
    return dict(n=len(data), p50=percentile(.5), p95=percentile(.95), p99=percentile(.99))


def rows(path):
    with path.open(encoding="utf-8-sig", newline="") as src:
        return list(csv.DictReader(src))


def ray_coverage(out):
    """Count unions per actual ray; do not sum overlapping fallback reason counters."""
    result = {}
    for path in out.glob("*-diag.bin"):
        phase = path.name.removesuffix("-diag.bin")
        hits = (out / (phase + "-exact.bin")).read_bytes()
        counters = list(struct.iter_unpack("<8I", path.read_bytes()))
        assert len(hits) == 96 * len(counters)
        totals = dict(total=len(counters), any_fallback=0, only_certified=0,
                      terrain_hit=0, other_hit=0, miss=0, invalid=0)
        by_strata = [dict(total=0, any_fallback=0, only_certified=0) for _ in range(4)]
        for idx, row in enumerate(counters):
            any_fallback = int(any(row[4:]))
            only_certified = int(row[2] != 0 and row[3] == 0)
            totals["any_fallback"] += any_fallback
            totals["only_certified"] += only_certified
            stratum = by_strata[idx % 4]
            stratum["total"] += 1
            stratum["any_fallback"] += any_fallback
            stratum["only_certified"] += only_certified
            hit_t, = struct.unpack_from("<f", hits, 96 * idx + 12)
            triangle, = struct.unpack_from("<I", hits, 96 * idx + 44)
            classification = ("invalid" if hit_t < -1 else "miss" if hit_t < 0
                              else "terrain_hit" if triangle != 0xffffffff else "other_hit")
            totals[classification] += 1
        totals["strata_0_camera_1_contact_2_grazing_3_to_triangle"] = by_strata
        result[phase] = totals
    return result


def summarize(out):
    grouped = defaultdict(lambda: defaultdict(list))
    paired = defaultdict(lambda: defaultdict(dict))
    for row in rows(out / "gpu.csv"):
        key = "hybrid" if row["allow_clipmap"] == "true" else "exact"
        value = float(row["gpu_ms"])
        grouped[row["phase"]][key].append(value)
        i = int(row["index"])
        paired[row["phase"]][i // 4][i % 4] = value
    differences = {}
    for phase, groups in paired.items():
        pairs = [(r[1] + r[2], r[0] + r[3]) for r in groups.values() if len(r) == 4]
        differences[phase] = {
            "within_quartet_delta_ms": quantiles([(b - a) * .5 for b, a in pairs]),
            "within_quartet_delta_percent": quantiles([100 * (b / a - 1) for b, a in pairs if a > 0]),
        }
    timings = {phase: {kind: quantiles(samples) for kind, samples in arms.items()}
               for phase, arms in grouped.items()}
    audits = {r.pop("phase"): {k: int(v) for k,v in r.items()} for r in rows(out / "diagnostics.csv")}
    motion = defaultdict(list)
    for r in rows(out / "motion.csv"):
        motion[r["phase"]].append(int(r["pending"]))
    updates = {}
    for p in out.glob("*-updates.csv"):
        data = rows(p)
        updates[p.stem.removesuffix("-updates")] = {
            "all": quantiles([float(r["update_gpu_ms"]) for r in data]),
            "encoded": quantiles([float(r["update_gpu_ms"]) for r in data if r["encoded"] == "true"]),
        }
    return {"rays_per_batch": 4096, "gpu_ms": timings, "diagnostics": audits,
            "ray_coverage": ray_coverage(out), "abba": differences,
            "motion_pending": {k: {"max": max(v), "final": v[-1], **quantiles(v)}
                               for k,v in motion.items()}, "motion_gpu_update_ms":updates}


if __name__ == "__main__":
    print(json.dumps(summarize(pathlib.Path(sys.argv[1])), indent=2))
