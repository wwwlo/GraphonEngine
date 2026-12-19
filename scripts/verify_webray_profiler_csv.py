"""Verify the editor's semicolon export from TRANSPORT_PROFILER_CSV.

Usage: python scripts/verify_webray_profiler_csv.py DIRECTORY --mode split|fused [--timing-gap]
This is a serialized hardware acceptance capture, not a throughput benchmark.
"""
import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median


def require(ok, message):
    if not ok:
        raise ValueError(message)


def table(file, sep=","):
    with file.open(encoding="utf-8-sig", newline="") as src:
        reader = csv.DictReader(src, delimiter=sep)
        names = reader.fieldnames or []
        require(len(names) == len(set(names)), f"{file}: duplicate columns")
        rows = list(reader)
        require(rows and all(None not in row and None not in row.values() for row in rows),
                f"{file}: empty export or name/value misalignment")
        return rows


def audit_parity(folder, rows):
    # Compare source frames against the probe's separate full pixel readback, not
    # a reconversion of the exported GPU sum. The two audit pages are separate draws.
    captures = sorted(folder.glob("*-audit.csv"))
    if not captures:
        require(all(not r["webray_audit_source_frame"] for r in rows), "unexpected audit readback")
        return 0
    compared = 0
    for path in captures:
        pixels = table(path)
        frame = int(pixels[0]["frame"])
        r = rows[frame]
        if frame == len(rows) - 1 and not r["webray_audit_source_frame"]:
            continue  # Its readback has no later report to deliver it.
        need = lambda ok, msg: require(ok, f"{path.name}: {msg}")
        need(r["webray_audit_source_frame"] == str(frame), "audit lost its source frame")
        need(frame < int(r["webray_audit_received_frame"]) < len(rows), "wrong audit delivery frame")
        need(r["webray_audit_valid"] == "1", "invalid or overflowed counter payload")
        page = pixels[0]["page"]
        need(r["webray_audit_page"] == page, "wrong audit page for this source frame")
        other = "webray_audit_shadow_queries" if page == "work" else "webray_audit_covered_pixels"
        need(r[other] == "", "counter from a different page was presented as measured")
        values = {x["metric"]: int(x["count"]) for x in pixels}
        names = {"covered": "covered_pixels", "native_reported_candidates": "native_candidates"}
        for k, v in values.items():
            col = "webray_audit_" + names.get(k, k)
            # Opaque traversal or a backend-inapplicable metric must not be a fabricated zero.
            if v == 0 and not r[col] and k in ("native_reported_candidates", "blas_nodes",
                                                "primitive_tests", "tlas_or_proxy_nodes"):
                continue
            need(int(r[col]) == v, f"{col}={r[col]!r}, independent per-pixel sum={v}")
        compared += 1
    require(compared >= 2, "fewer than two paired hardware audit source frames")
    return compared


def verify(folder, split, gap):
    manifest = dict(line.split("=", 1) for line in (folder / "manifest.txt").read_text(
        encoding="utf-8").splitlines() if "=" in line)
    rows = table(folder / "profiler_history.csv", ";")
    warm = int(manifest["warmup"])
    frames = warm + int(manifest["samples"])
    expect = range(frames)
    require(manifest["webray_profile"] == str(split).lower(), "wrong probe settings")
    require([int(r["frame"]) for r in rows] == list(expect), "missing or duplicated source row")
    require(len({r["profiler_stream_id"] for r in rows}) == 1, "unexpected renderer replacement")
    whole = {int(r["frame"]): float(r["ms"]) for r in table(folder / "frames.csv")}
    require(sorted(whole) == list(range(warm, frames)), "missing independent frame bracket")

    def fields(*names):
        return [f"webray_{name}_gpu_ms" for name in names]

    raygen, traversal, shading, reduction, accumulation, total, secondary = fields(
        "raygen", "traversal_material", "shading_nee", "reduction", "split_accumulation",
        "split_sum", "secondary_subset")
    tr_depth = fields(*(f"traversal_d{i}" for i in range(4)))
    sh_depth = fields(*(f"shading_d{i}" for i in range(4)))
    breakdown = [raygen, traversal, shading, reduction, accumulation, total, secondary,
                 *tr_depth, *sh_depth]
    fused = "webray_fused_trace_gpu_ms"
    valid, measured, costs = [], [], []
    phase_costs = {key: [] for key in [raygen, traversal, shading, reduction, accumulation, secondary]}
    viewport = list(map(int, manifest["viewport"].split("x")))
    trace = list(map(int, manifest["internal"].split("x")))
    for i, row in enumerate(rows):
        need = lambda ok, msg: require(ok, f"source frame {i}: {msg}")
        need(row["profiler_schema_version"] == "2", "wrong schema")
        need(row["webray_mode"] == "indirect_gi", "probe is not rendering WebRay indirect GI")
        need(row["webray_backend"] not in ("", "off"), "missing effective tracing backend")
        timer_enabled = not (gap and warm <= i < warm + 2)
        need(row["gpu_timestamp_requested"] == str(int(timer_enabled)), "wrong timer state")
        path = "split" if split and timer_enabled else "fused"
        need(row["webray_path"] == path, f"executed {row['webray_path']!r}, expected {path}")
        need([int(row["webray_viewport_" + k]) for k in ("width", "height")] == viewport,
             "wrong source viewport")
        need([int(row["webray_trace_" + k]) for k in ("width", "height")] == trace,
             "wrong source tracing extent")
        if not timer_enabled:
            need(row["gpu_timestamp_status"] == "disabled", "timing gap was not marked disabled")
        if row["gpu_timestamp_valid"] == "0":
            need(all(row[k] == "" for k in ("gpu_ms", "gpu_source_frame", "gpu_received_frame",
                                            fused, *breakdown)), "unmeasured sample contains values")
            continue
        need(row["gpu_timestamp_valid"] == "1", "invalid availability flag")
        need(int(row["gpu_source_frame"]) == i, "timestamp joined to the wrong frame")
        received = int(row["gpu_received_frame"])
        need(i < received < frames, "hardware completion was not delivered by a later report")
        need(int(row["gpu_pass_pairs_valid"]) > 0, "valid sample has no timestamp pairs")
        valid.append(i)
        if i not in whole:
            continue
        measured.append(i)

        def ms(key):
            value = float(row[key])
            need(math.isfinite(value) and value >= 0, f"invalid {key}: {value}")
            return value

        def check_sum(key, parts):
            # CSV rounds individual values. Never add nested secondary/resolve aliases.
            need(abs(ms(key) - sum(map(ms, parts))) <= .005, f"{key} does not sum")

        if split:
            need(row["webray_split_expected_pairs"] == "38" and int(row["webray_split_pairs"]) == 38,
                 "incomplete 38-interval breakdown")
            need(row[fused] == "", "fused and split trace counted in same frame")
            check_sum(traversal, tr_depth)
            check_sum(shading, sh_depth)
            check_sum(secondary, tr_depth[1:] + sh_depth[1:])
            check_sum(total, [raygen, traversal, shading, reduction, accumulation])
            for key, times in phase_costs.items():
                times.append(ms(key))
            cost = ms(total)
        else:
            need(all(row[k] == "" for k in breakdown), "fused frame invents substage timings")
            cost = ms(fused)
        need(cost <= whole[i] + .005, "WebRay timed work exceeds independent frame bracket")
        costs.append(cost)
    missing = set(expect) - set(valid)
    expected_missing = {frames - 1} | ({warm, warm + 1} if gap else set())
    require(missing == expected_missing, f"missing GPU rows {sorted(missing)}, expected {sorted(expected_missing)}")
    require(bool(costs), "no measured WebRay workload")
    summary = dict(rows=frames, valid_rows=len(valid), retained_unavailable=sorted(missing),
                   measured=len(measured), independent_audit_frames=audit_parity(folder, rows), mode="split" if split else "fused",
                   measured_webray_median_ms=median(costs))
    if split:
        summary["phase_median_ms"] = {key: median(times) for key, times in phase_costs.items()}
    return summary


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folder", type=Path)
    cli.add_argument("--mode", choices=["fused", "split"], required=True)
    cli.add_argument("--timing-gap", action="store_true")
    args = cli.parse_args()
    print(json.dumps(verify(args.folder, args.mode == "split", args.timing_gap), indent=2))
