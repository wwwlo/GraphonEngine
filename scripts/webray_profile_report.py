"""Summarize real WebRay pass timestamps from transport_scene_probe passes.csv.

No inference from fused trace time. Require all 38 independent samples for each
requested frame; missing, extra or duplicate stamps invalidate the breakdown.
"""
import argparse
import csv
import json
import math
from collections import defaultdict
from pathlib import Path
from statistics import median


def classify():
    expected = {"WebRay sample reduction": "sample reduction",
                "WebRay accumulation": "temporal accumulation"}
    for path in range(4):
        expected[f"WebRay raygen path {path}"] = "raygen"
        for bounce in range(4):
            for op in ("traversal", "shading"):
                expected[f"WebRay {op} path {path} bounce {bounce}"] = f"{op} bounce {bounce}"
    return expected


def analyze(folder):
    expected = classify()
    frames = defaultdict(dict)
    with (folder / "frames.csv").open(newline="", encoding="utf-8-sig") as src:
        whole = {int(r["frame"]): float(r["ms"]) for r in csv.DictReader(src)}
    with (folder / "passes.csv").open(newline="", encoding="utf-8-sig") as src:
        for r in csv.DictReader(src):
            name = r["pass"]
            if not name.startswith("WebRay "):
                continue
            frame = int(r["frame"])
            if name in frames[frame] or name not in expected:
                raise ValueError(f"{frame}: unexpected or duplicate timestamp {name}")
            ms = float(r["ms"])
            if not math.isfinite(ms) or ms < 0:
                raise ValueError(f"{frame}: invalid timestamp {ms}")
            frames[frame][name] = ms
    if not whole or set(frames) != set(whole):
        raise ValueError("Missing WebRay timing frames (fused fallback or incomplete data)")
    columns = defaultdict(list)
    timeline = []
    for frame, stamps in sorted(frames.items()):
        if stamps.keys() != expected.keys():
            raise ValueError(f"{frame}: missing {sorted(expected.keys() - stamps.keys())}")
        costs = defaultdict(float)
        for k, ms in stamps.items():
            costs[expected[k]] += ms
        total = sum(costs.values())
        # Summaries are computed per frame BEFORE taking a median. Secondary
        # is explicitly a subtotal of later bounce rows, never added to total.
        for k, v in costs.items():
            columns[k].append(v)
        columns["secondary bounces (subtotal, included above)"].append(
            sum(v for k, v in costs.items() if " bounce " in k and not k.endswith(" 0")))
        columns["38 timed passes total"].append(total)
        columns["whole GPU frame (separate)"].append(whole[frame])
        timeline.append({"frame": frame, "staged_38_ms": total, "staged_whole_ms": whole[frame],
                         "raygen_ms": costs["raygen"],
                         "traversal_all_ms": sum(v for k,v in costs.items() if k.startswith("traversal")),
                         "shading_all_ms": sum(v for k,v in costs.items() if k.startswith("shading")),
                         "secondary_subset_ms": columns["secondary bounces (subtotal, included above)"][-1]})
    metrics = {k: {"min_ms": min(v), "median_ms": median(v), "max_ms": max(v),
                   "p95_nearest_rank_ms": sorted(v)[math.ceil(.95*len(v))-1]}
               for k, v in columns.items()}
    return {"frames": len(whole), "timestamps_per_frame": len(expected), "metrics": metrics, "timeline": timeline}


def parity(reference, staged):
    """Compare existing matched captures; keeps diagnostics separate from perf."""
    import numpy as np
    # The probe writes deterministic input witnesses (camera, projection, scene
    # geometry, backend, device features, temporal settings and seed timeline).
    def manifest(p):
        return dict(x.split("=", 1) for x in (p/"manifest.txt").read_text(encoding="utf-8").splitlines() if "=" in x)
    a, b = manifest(reference), manifest(staged)
    if a.pop("webray_profile") != "false" or b.pop("webray_profile") != "true" or a != b:
        raise ValueError("Reference and staged manifests do not represent the same render")
    if a.get("diagnostics") != "1":
        raise ValueError("Parity requires hardware captures from diagnostic runs")
    result = []
    lefts = sorted(reference.glob("*-raw.bin"))
    if not lefts or [x.name for x in lefts] != [x.name for x in sorted(staged.glob("*-raw.bin"))]:
        raise ValueError("Missing or mismatched raw frame captures")
    for left in lefts:
        frame = left.name.split("-")[0]
        row = {"frame": int(frame)}
        for key in ("raw","pt_display","screen"):
            filename = frame+"-"+key
            meta = (reference/(filename+".meta")).read_text().split()
            if meta != (staged/(filename+".meta")).read_text().split():
                raise ValueError("Extent/format mismatch for "+filename)
            dtype = {"Rgba32Float":"<f4","Rgba16Float":"<f2","Rgba8UnormSrgb":"u1",
                     "Bgra8UnormSrgb":"u1","Rgba8Unorm":"u1"}[meta[2]]
            x = np.fromfile(reference/(filename+".bin"),dtype).reshape(-1,4)
            y = np.fromfile(staged/(filename+".bin"),dtype).reshape(-1,4)
            if x.shape != y.shape or len(x) != int(meta[0])*int(meta[1]):
                raise ValueError("Invalid capture length for "+filename)
            if not np.isfinite(x).all() or not np.isfinite(y).all():raise ValueError("Nonfinite "+filename)
            e = y[:,:3].astype("f8")-x[:,:3].astype("f8")
            different = np.any(x!=y,axis=1)
            row[key] = {"pixels":len(x),"changed_pixels":int(different.sum()),
                        "binary_exact":bool(np.array_equal(x.view("u1"),y.view("u1"))),
                        "alpha_exact":bool(np.array_equal(x[:,3],y[:,3])),
                        "reference_nonzero_rgb_pixels":int(np.any(x[:,:3]!=0,axis=1).sum()),
                        "rgb_rmse":float(np.sqrt(np.mean(e*e))),"rgb_max_abs":float(np.max(np.abs(e)))}
        result.append(row)
    if not any(r["raw"]["reference_nonzero_rgb_pixels"] for r in result):
        raise ValueError("All-sky/zero raw sample capture cannot validate the estimator")
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("run", type=Path)
    p.add_argument("--reference", type=Path, help="matched fused diagnostic run (NumPy)")
    args = p.parse_args()
    report = analyze(args.run)
    if args.reference:
        report["capture_parity"] = parity(args.reference, args.run)
    print(json.dumps(report, indent=2))
