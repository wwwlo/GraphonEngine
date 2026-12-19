"""Summarize physical GI probe timestamps, diagnostic work and exact captures."""

import argparse
from collections import Counter, defaultdict
import csv
import hashlib
import json
from pathlib import Path
import struct


def csv_rows(path):
    with path.open(newline="", encoding="utf-8-sig") as file:
        return list(csv.DictReader(file))


def stats(values):
    seq = sorted(values)

    def percentile(p):
        rank = p * (len(seq) - 1)
        lo = int(rank)
        return round(seq[lo] + (seq[min(lo + 1, len(seq) - 1)] - seq[lo]) * (rank - lo), 4)

    return {
        "n": len(seq),
        "mean": round(sum(seq) / len(seq), 4),
        "p50": percentile(0.5),
        "p95": percentile(0.95),
    }


def manifest(case):
    return dict(line.split("=", 1) for line in (case / "manifest.txt").read_text(
        encoding="utf-8"
    ).splitlines() if "=" in line)


def times(case):
    frame = csv_rows(case / "frames.csv")
    host = csv_rows(case / "host.csv")
    by_stage = defaultdict(float)
    expected = {row["frame"] for row in frame}
    assert expected == {row["frame"] for row in host}
    passes = csv_rows(case / "passes.csv")
    labels = {"gi trace": "gi_trace", "gi apply": "gi_apply"}
    stage_names = {row["stage"]: labels[row["pass"]] for row in passes if row["pass"] in labels}
    for row in passes:
        stage = stage_names.get(row["stage"], row["stage"])
        by_stage[stage, row["frame"]] += float(row["ms"])
    for stage in labels.values():
        assert all((stage, f) in by_stage for f in expected), (case, stage, sorted({s for s, _ in by_stage}))
    stage_stats = {
        stage: stats([by_stage[stage, f] for f in expected if (stage, f) in by_stage])
        for stage in sorted({s for s, _ in by_stage})
    }
    return {
        "gpu_frame_span_ms": stats([float(row["ms"]) for row in frame]),
        "host_ms": {
            name: stats([float(row[name]) for row in host])
            for name in ("serial_ms", "extract_ms", "encode_ms", "submit_ms", "cull_data_ms", "graph_bucket_ms")
        },
        "steady_proxy_rebuilds": sum(int(row["proxy_rebuilt"]) for row in host),
        "gpu_stage_ms": stage_stats,
        "gpu_pass_sum_less_gi_ms": stats([
            sum(value for (stage, frame), value in by_stage.items() if frame == f and stage not in labels.values())
            for f in expected
        ]),
    }


def capture_equal(reference, candidate):
    files = sorted(reference.glob("*.bin"))
    assert files and {f.name for f in files} == {f.name for f in candidate.glob("*.bin")}
    result = {}
    for a in files:
        b = candidate / a.name
        meta = a.with_suffix(".meta").read_text()
        assert meta == b.with_suffix(".meta").read_text()
        x, y = a.read_bytes(), b.read_bytes()
        result[a.name] = {
            "exact": x == y,
            "sha256_reference": hashlib.sha256(x).hexdigest(),
            "sha256_candidate": hashlib.sha256(y).hexdigest(),
        }
    return result


def decode_f16(path):
    w, h, format_name = path.with_suffix(".meta").read_text().strip().split()
    payload = path.read_bytes()
    assert format_name == "Rgba16Float" and int(w) * int(h) * 8 == len(payload)
    return struct.iter_unpack("<4e", payload)


def unpack_work(pixel):
    u0, u1, v0, v1 = (int(value) for value in pixel)
    assert 0 <= u0 < 1024 and 0 <= v0 < 1024 and 0 <= u1 < 2048 and 0 <= v1 < 2048
    return u0 + (u1 << 10), v0 + (v1 << 10)


def diagnostics(case):
    prefix = case.name.removesuffix("-paths")
    closest = case.with_name(f"{prefix}-closest")
    shadow = case.with_name(f"{prefix}-shadow")
    a, b, c = (manifest(folder) for folder in (case, closest, shadow))
    for key in ["viewport", "internal", "gi_extent", "first_bookmark", "geometry_0"]:
        assert a[key] == b[key] == c[key], (key, a[key], b[key], c[key])
    rows = {}
    for file in sorted(case.glob("*-gi.bin")):
        classes = Counter()
        calls = 0
        coarse = []
        refine = []
        closest_nodes = []
        closest_tests = []
        shadow_nodes = []
        shadow_tests = []
        triplet = (decode_f16(p) for p in (file, closest / file.name, shadow / file.name))
        for path, hit, vis in zip(*triplet, strict=True):
            tag, nee, steps, bisection = (int(v) for v in path)
            assert 0 <= tag <= 3
            classes[tag] += 1
            g, gt = unpack_work(hit)
            s, st = unpack_work(vis)
            if tag:
                coarse.append(steps)
                refine.append(bisection)
            if tag in (1, 3):
                assert g > 0
                closest_nodes.append(g)
                closest_tests.append(gt)
            else:
                assert g == gt == 0
            if nee:
                assert tag == 3 and s > 0
                calls += nee
                shadow_nodes.append(s)
                shadow_tests.append(st)
            else:
                assert s == st == 0
        rows[file.name] = {
            "no_receiver": classes[0],
            "sky_fallback": classes[1],
            "screen_hit": classes[2],
            "proxy_hit": classes[3],
            "fallback_calls": classes[1] + classes[3],
            "nee_shadow_calls": calls,
            "coarse_depth_taps_per_receiver": stats(coarse),
            "bisection_depth_taps_per_receiver": stats(refine),
            "closest_nodes_per_fallback": stats(closest_nodes),
            "closest_primitives_per_fallback": stats(closest_tests),
            "shadow_nodes_per_receiver_with_nee": stats(shadow_nodes) if shadow_nodes else None,
            "shadow_primitives_per_receiver_with_nee": stats(shadow_tests) if shadow_tests else None,
            "shadow_nodes_per_call": round(sum(shadow_nodes) / calls, 4) if calls else None,
            "shadow_primitives_per_call": round(sum(shadow_tests) / calls, 4) if calls else None,
        }
    assert rows
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    out = {"cases": {}, "captures": {}, "diagnostics": {}}
    for case in sorted(args.root.glob("*-off")):
        if not case.is_dir():
            continue
        files = list(case.glob("*.bin"))
        out["cases"][case.name] = {"manifest": manifest(case), **({} if files else times(case))}
        reference = case.with_name(f"{case.name.split('-', 1)[0]}-median-off")
        if files and reference != case:
            out["captures"][case.name] = capture_equal(reference, case)
    for case in sorted(args.root.glob("*-paths")):
        if case.is_dir():
            out["diagnostics"][case.name] = diagnostics(case)
    assert out["cases"] or out["diagnostics"], args.root
    payload = json.dumps(out, indent=2, sort_keys=True) + "\n"
    if args.out:
        args.out.write_text(payload, encoding="utf-8")
    else:
        print(payload, end="")


if __name__ == "__main__":
    main()
