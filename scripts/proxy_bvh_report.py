"""Summarize proxy_bvh_acceptance.ps1 output without timing audit/readback frames."""
import argparse
import csv
import hashlib
import json
import math
from pathlib import Path
from statistics import median


def rows(path):
    with path.open(newline="", encoding="utf-8-sig") as file:
        return list(csv.DictReader(file))


def stats(values):
    assert values and all(math.isfinite(v) and v > 0 for v in values), values
    return {
        "n": len(values),
        "p50": round(median(values), 6),
        "p95_nearest_rank": round(sorted(values)[math.ceil(len(values) * 0.95) - 1], 6),
        "min": round(min(values), 6),
        "max": round(max(values), 6),
    }


def manifest(case):
    return dict(line.split("=", 1) for line in
                (case / "manifest.txt").read_text(encoding="utf-8").splitlines())


def performance(case):
    times = {int(row["frame"]): float(row["ms"]) for row in rows(case / "frames.csv")}
    passes = {i: {} for i in times}
    for row in rows(case / "passes.csv"):
        frame = int(row["frame"])
        name = row["pass"]
        if name == "pathtrace trace" or name.startswith("WebRay "):
            assert name not in passes[frame], (case, frame, name)
            passes[frame][name] = float(row["ms"])
    names = {
        "trace": ("pathtrace trace",),
        "raygen": ("WebRay raygen ",),
        "traversal_material": ("WebRay traversal ",),
        "geometry": ("WebRay proxy_geometry ",),
        "hit_resolve": ("WebRay proxy_hit_resolve ",),
        "shade_nee": ("WebRay shading ",),
        "reduction": ("WebRay sample reduction",),
        "accumulation": ("WebRay accumulation",),
        "split_sum": ("WebRay ",),
    }
    frames = []
    for frame, wall in times.items():
        values = {"frame": frame, "whole_gpu": wall}
        for metric, prefixes in names.items():
            samples = [v for k, v in passes[frame].items() if k.startswith(prefixes)]
            if samples:
                values[metric] = round(sum(samples), 6)
        frames.append(values)
    return {
        "frames_ms": frames,
        "stats_ms": {
            name: stats([frame[name] for frame in frames])
            for name in frames[0] if name != "frame"
        },
        "cold_proxy": manifest(case)["proxy_0"],
    }


def counts(case):
    return {
        int(path.stem.split("-")[0]): {r["metric"]: int(r["count"]) for r in rows(path)}
        for path in sorted(case.glob("*-audit.csv"))
    }


def images(case):
    def relevant(path):
        return path.name.endswith("-raw.bin") or (
            path.suffix == ".bin" and "pt" in path.stem.lower() and "display" in path.stem.lower()
        )
    return {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(case.iterdir()) if relevant(p)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    root = args.input
    cases = sorted(p for p in root.iterdir() if p.is_dir())
    assert cases, root
    info = {p.name: manifest(p) for p in cases}
    observed = next(iter(info.values()))
    witness = ("scene", "viewport", "internal", "adapter", "device_features",
               "frame_0", "settings_0", "geometry_0", "cache_tail_bytes")
    for case, values in info.items():
        for key in witness:
            assert values[key] == observed[key], (case, key, values[key], observed[key])

    timing = {p.name: performance(p) for p in cases if p.name.startswith(("fused-", "staged"))}
    audited = {}
    for kind in ("median", "near", "sah"):
        work = root / f"work-{kind}"
        probe = root / f"proxy-{kind}"
        if not (work.is_dir() and probe.is_dir()):
            continue
        q, parts = counts(work), counts(probe)
        assert q and q.keys() == parts.keys(), kind
        result = {}
        for frame, piece in parts.items():
            combined = q[frame]
            assert piece["proxy_closest_aabb_tests"] + piece["proxy_shadow_aabb_tests"] == combined["tlas_or_proxy_nodes"]
            assert piece["proxy_closest_primitive_tests"] + piece["proxy_shadow_primitive_tests"] == combined["primitive_tests"]
            closest = sum(combined[f"closest_depth_{d}"] for d in range(5))
            result[frame] = {
                **piece, **combined, "closest_queries": closest,
                "aabb_per_closest": round(piece["proxy_closest_aabb_tests"] / closest, 6),
                "primitives_per_closest": round(piece["proxy_closest_primitive_tests"] / closest, 6),
            }
        audited[kind] = result

    parity = {p.name: images(p) for p in cases if p.name.startswith("image-")}
    if parity:
        assert all(parity.values()), "Missing image buffers"
    baseline = parity.get("image-median")
    parity_summary = {} if baseline is None else {
        mode: payload == baseline for mode, payload in parity.items()
    }
    data = {
        "source": "headless RTX/Vulkan probe; performance and diagnostic processes isolated",
        "probe_sha256": (root / "probe.sha256").read_text(encoding="ascii").strip(),
        "workload": {name: observed[name] for name in witness},
        "performance": timing,
        "audit_counts": audited,
        "image_hashes": parity,
        "image_parity_vs_median": parity_summary,
    }
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{len(timing)} timing runs, {len(audited)} counted variants, parity: {parity_summary}")


if __name__ == "__main__":
    main()
