"""Run matched fused/staged WebRay benchmarks using the same Debug probe.
Run only one benchmark process at a time; don't edit scene/shaders in flight.
"""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
from statistics import median
import subprocess
import time
from webray_profile_report import analyze, parity


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def run(args):
    if any(k.startswith(("GRAPHON_","TRANSPORT_")) for k in os.environ):
        raise SystemExit("Clear inherited GRAPHON_* / TRANSPORT_* before paired profiling")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    exe = args.exe.resolve()
    inputs = [exe, Path("Cargo.lock"), Path("assets/scenes")/(
        "test_terrain.ges" if args.fixture=="terrain" else "directional_gi_cornell.ges")]
    inputs.extend(sorted(Path("shaders").rglob("*.wgsl")))
    def signature():
        return {str(p):sha(p) for p in inputs}
    initial = signature()
    (out/"inputs.json").write_text(json.dumps(initial, indent=2))
    git = subprocess.run(["git","rev-parse","HEAD"],check=True,capture_output=True,text=True).stdout.strip()
    env = dict(os.environ,TRANSPORT_WARM=str(args.warmup),TRANSPORT_FRAMES=str(args.frames),
               GRAPHON_TRANSPORT_DIAGNOSTICS=str(int(args.diagnostics)),
               GRAPHON_HARDWARE_RT=str(int(args.native)))
    if args.width is not None:
        env.update(TRANSPORT_W=str(args.width),TRANSPORT_H=str(args.height))
    order = ("staged","fused") if args.reverse else ("fused","staged")
    deadline=(time.monotonic()+args.time_budget) if args.time_budget else None
    for mode in order:
        if signature()!=initial:raise RuntimeError("Inputs changed during paired run")
        env["GRAPHON_WEBRAY_PROFILE"]=str(int(mode=="staged"))
        print(f"Starting {mode} {args.fixture} ({args.warmup}+{args.frames} frames)", flush=True)
        with (out/(mode+".stdout")).open("wb") as so, (out/(mode+".stderr")).open("wb") as se:
            subprocess.run([exe,args.fixture,"static",out/mode],env=env,stdout=so,stderr=se,check=True,
                           timeout=max(.01,deadline-time.monotonic()) if deadline else None)
    if signature()!=initial: raise RuntimeError("Inputs changed during paired run")
    if args.native:
        for mode in order:
            evidence=(out/mode/"manifest.txt").read_text(encoding="utf-8").splitlines()
            acceleration=[x for x in evidence if x.startswith("acceleration_")]
            if not acceleration or any(int(x.rsplit("native_instances:",1)[1]) <= 0 for x in acceleration):
                raise ValueError(f"{mode}: no native AS instances; refuse to classify as native")
    report=analyze(out/"staged")
    report.update({"fixture":args.fixture,"native_requested":args.native,"diagnostics":args.diagnostics,
                   "order":order,"warmup_frames":args.warmup,"git_head":git,"probe_sha256":initial[str(exe)]})
    if args.diagnostics:
        report["capture_parity"]=parity(out/"fused",out/"staged")
        report["capture_gate_exact"]=all(row[k]["binary_exact"]
            for row in report["capture_parity"] for k in ("raw","pt_display","screen"))
    with (out/"fused/passes.csv").open(newline="",encoding="utf-8-sig") as src:
        rows=list(csv.DictReader(src))
    for label in ("pathtrace trace","pathtrace resolve"):
        vals=[float(r["ms"]) for r in rows if r["pass"]==label]
        if len(vals)!=report["frames"]:raise ValueError("Missing or repeated fused timestamp: "+label)
        report.setdefault("fused",{})[label]={"min_ms":min(vals),"median_ms":median(vals),"max_ms":max(vals),"p95_nearest_rank_ms":sorted(vals)[math.ceil(.95*len(vals))-1]}
    with (out/"fused/frames.csv").open(newline="",encoding="utf-8-sig") as src:
        whole={int(r["frame"]):float(r["ms"]) for r in csv.DictReader(src)}
    fused={int(r["frame"]):float(r["ms"]) for r in rows if r["pass"]=="pathtrace trace"}
    for r in report["timeline"]:
        r["fused_trace_ms"]=fused[r["frame"]]
        r["fused_whole_ms"]=whole[r["frame"]]
    (out/"summary.json").write_text(json.dumps(report,indent=2))
    if report.get("capture_gate_exact") is False:
        raise ValueError(f"Exact parity failed; measured differences retained in {out / 'summary.json'}")
    print("Verified",out/"summary.json",flush=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture",choices=("cornell","cornell-tri","terrain"))
    parser.add_argument("out",type=Path)
    parser.add_argument("--exe",type=Path,default=Path("target/debug/transport_scene_probe.exe"))
    parser.add_argument("--warmup",type=int,default=8)
    parser.add_argument("--frames",type=int,default=16)
    parser.add_argument("--native",action="store_true")
    parser.add_argument("--time-budget",type=float,help="shared process wall-clock timeout, seconds")
    parser.add_argument("--width",type=int,help="diagnostic Cornell size (provide with --height)")
    parser.add_argument("--height",type=int)
    parser.add_argument("--diagnostics",action="store_true")
    parser.add_argument("--reverse",action="store_true")
    args=parser.parse_args()
    if (args.width is None)!=(args.height is None):parser.error("Provide both --width and --height")
    if args.width is not None and (args.fixture=="terrain" or min(args.width,args.height)<=0):
        parser.error("Use positive Cornell dimensions, keep terrain at its authored acceptance size")
    if args.native and args.fixture!="cornell-tri":parser.error("--native needs cornell-tri")
    if args.time_budget is not None and args.time_budget<=0:parser.error("--time-budget must be positive")
    if args.warmup<3 or args.frames<4:parser.error("Need >=3 warmup and >=4 measured frames")
    run(args)
