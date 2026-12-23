"""Physical A/B of the Hybrid GI optimizations. Run from repository root.

Examples:
  p1_acceptance.py run --exe target/debug/ssrtgi_ycocg_bench.exe --arm combined --case physical
  p1_acceptance.py compare OLD_PHYSICAL_RUN NEW_PHYSICAL_RUN
  p1_acceptance.py times RUN [RUN ...]
The compared arm names toggle only the named acceleration. Unknown cells are
never a lighting reference: the frozen P0.6 image/counters are the oracle.
"""
import argparse
import csv
import hashlib
import itertools
import json
import os
import re
import shutil
import subprocess
import sys
import struct
import time
from collections import defaultdict
from pathlib import Path

import numpy as np


SETTINGS = Path("target/ambient-hybrid-acceptance/final/settings.yaml")
PREFIX = Path("target/sdf-p1-acceptance")
SCENES = {"terrain": "test_terrain", "cornell": "directional_gi_cornell"}
MODES = {"rgb": "ssrtgi", "ycocg": "ssrtgi_ycocg"}
ARMS = {"baseline": (False, False), "inline": (False, False), "queue": (True, False),
        "sparse": (False, True), "combined": (True, True)}
QUEUE_PASSES = ("gi miss classify", "gi miss dispatch args", "gi miss indirect", "gi miss resolve")
BUFFERS = ("sample-*-fresh.bin", "sample-*-resolved.bin", "*-gi_applied.bin",
           "*-gi_irradiance.bin", "*-depth.bin", "final.png")


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def read_rows(folder, name):
    with (folder / name).open(encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))


def choice(value, options):
    return options if value == "all" else [value]


def quantiles(data):
    return dict(zip(("p50", "p95", "p99"), np.percentile(data, (50, 95, 99)).tolist()))


def stats(folder):
    frames = read_rows(folder, "frames.csv")
    by_frame = defaultdict(dict)
    for row in read_rows(folder, "passes.csv"):
        key = (row["pass"], int(row["occurrence"]))
        frame = by_frame[int(row["source_frame"])]
        if key in frame:
            raise ValueError(f"{folder}: duplicate pass {row}")
        frame[key] = float(row["ms"])
    if len(frames) != len(by_frame):
        raise ValueError(f"{folder}: incomplete GPU pass samples")
    per_pass = defaultdict(list)
    totals = []
    for row in frames:
        timings = by_frame[int(row["source_frame"])]
        buckets = defaultdict(float)
        for (label, _), value in timings.items():
            buckets[label] += value
        trace_labels = [label for label in buckets if label == "gi trace" or label.startswith("gi miss ")]
        if not trace_labels:
            raise ValueError(f"{folder}: no GI trace/update passes")
        for label in trace_labels:
            per_pass[label].append(buckets[label])
        totals.append(sum(buckets[label] for label in trace_labels))
    return dict(frames=len(frames), graph_ms=quantiles([float(r["graph_gpu_ms"]) for r in frames]),
                trace_pipeline_ms=quantiles(totals), encode_ms=quantiles([float(r["encode_cpu_ms"]) for r in frames]),
                passes={name: dict(n=len(data), **quantiles(data)) for name, data in per_pass.items()})


def validate_route(folder, scene, warm):
    samples = [r for r in read_rows(folder, "hybrid-status.csv") if r["phase"] == "sample"]
    expected = "Clipmap" if scene == "terrain" else "Exact"
    if not samples or any(r["route"] != expected for r in samples):
        raise ValueError(f"{folder}: nonstationary or wrong Hybrid route, expected {expected}")
    if warm and scene == "terrain" and any(int(r["clip_pending"]) or int(r["clip_pages"])!=12288 for r in samples):
        raise ValueError(f"{folder}: sampled before cache quiescence")
    ambient = [r for r in read_rows(folder, "ambient-status.csv") if r["period"] == "sample"]
    if warm and (len(ambient)!=len(samples) or any(r["hybrid_ambient"] != "true" or r["update_planned"] != "false" for r in ambient)):
        raise ValueError(f"{folder}: unsettled probes in steady sample")


def gpu_status():
    smi = shutil.which("nvidia-smi")
    if not smi:
        return None
    fields = "name,driver_version,pstate,clocks.gr,clocks.mem,temperature.gpu,power.draw,utilization.gpu"
    return subprocess.check_output([smi, "--query-gpu=" + fields, "--format=csv"], text=True).strip()


def run_case(args, scene, mode, spp):
    queue, sparse = ARMS[args.arm]
    cold = args.case == "cold"
    moving = args.case in ("motion", "edit", "dynamic","travel")
    physical = args.case != "timing"
    phase = "clip" if scene == "terrain" else "exact"
    warm = (32 if cold else 224) if scene == "terrain" else 384
    samples = args.samples or (128 if args.case == "timing" else
                               32 if args.case in ("motion","dynamic") else 272 if args.case == "travel" else 196 if args.case == "edit" else 4)
    case = f"{args.tag}-{args.case}-{args.arm}-{scene}-{mode}-{spp}"
    out = args.root / case
    if out.exists():
        raise FileExistsError(out)
    args.root.mkdir(parents=True, exist_ok=True)
    env = {k:v for k,v in os.environ.items() if not k.startswith("GRAPHON_")}
    env.update(GRAPHON_SETTINGS="off", GRAPHON_TERRAIN_SDF="0", GRAPHON_SSRTGI_HYBRID="1",
               GRAPHON_SDF_CLIPMAP=str(int(scene == "terrain")), GRAPHON_SDF_SPARSE_BRICKS=str(int(sparse)),
               GRAPHON_SSRTGI_MISS_QUEUE=str(int(queue)), GRAPHON_AMBIENT_BENCH_STATUS="1",
               GRAPHON_HYBRID_BENCH_STATUS="1", GRAPHON_HYBRID_BENCH_COMPACT=str(int(not physical)),
               GRAPHON_GI_BENCH_SCENE=f"assets/scenes/{SCENES[scene]}.ges",
               GRAPHON_HYBRID_BENCH_PREFILL=str(1600 if scene == "terrain" and not cold else 0),
               GRAPHON_HYBRID_BENCH_WARM_PHASE=phase, RUST_LOG="warn")
    if queue and args.case not in ("routes","budget"):
        env["GRAPHON_P1_BENCH_WAIT_QUEUE"] = "1"
    if physical:
        env.update(GRAPHON_HYBRID_BENCH_CAPTURE="1", GRAPHON_GI_BENCH_CUBE_READBACK="1")
        if args.arm != "baseline":
            env["GRAPHON_P1_BENCH_CAPTURE"] = "1"
            if queue and args.case in ("physical","sky","cold"):
                env["GRAPHON_P1_BENCH_QUEUE_IDS"] = "1"
    if args.case == "pages":
        if scene != "terrain" or not sparse:
            raise ValueError("pages fixture requires sparse terrain")
        env["GRAPHON_CLIPMAP_BENCH_CAPTURE"] = str(samples-1)
    if args.case == "routes":
        env["GRAPHON_SSRTGI_AUDIT"] = "ambient-hybrid-routes"
    if args.case == "sky":
        env["GRAPHON_P1_BENCH_SKY"] = "1"
    if args.case == "dynamic":
        if scene != "terrain" or args.arm == "baseline":
            raise ValueError("dynamic fixture requires post-P1 terrain")
        env["GRAPHON_P1_BENCH_DYNAMIC"] = "1"
        env["GRAPHON_GI_BENCH_CAPTURE"] = ",".join(str(warm+i) for i in [0,2,5,8,11,14,17,20])
    if args.case == "motion":
        env["GRAPHON_CLIPMAP_BENCH_PAN"] = "2:0.03,4:1.0,12:192.0,18:0"
        env["GRAPHON_GI_BENCH_CAPTURE"] = ",".join(str(warm+i) for i in [0,2,4,12,18])
    if args.case == "travel":
        if scene != "terrain":
            raise ValueError("combined pan/edit fixture requires terrain")
        env["GRAPHON_CLIPMAP_BENCH_PAN"] = "2:0.03,4:1.0,12:192.0,18:0"
        env["GRAPHON_CLIPMAP_BENCH_OWNER"] = "_Terrain.008"
        env["GRAPHON_CLIPMAP_BENCH_EDIT"] = "48:2,160:0"
        env["GRAPHON_GI_BENCH_CAPTURE"] = ",".join(str(warm+i) for i in [0,2,4,12,18,47,48,100,159,160,225,271])
    if args.case == "edit":
        if scene != "terrain":
            raise ValueError("terrain edit requires terrain")
        env["GRAPHON_CLIPMAP_BENCH_OWNER"] = "_Terrain.008"
        env["GRAPHON_CLIPMAP_BENCH_EDIT"] = "2:2,96:0"
        env["GRAPHON_GI_BENCH_CAPTURE"] = ",".join(str(warm+i) for i in [0,3,95,97,195])
    cmd = [str(args.exe.resolve()), MODES[mode], str(args.settings), str(out), str(args.divisor), spp,
           str(args.width), str(args.height), str(warm), str(samples)]
    record = dict(argv=cmd, env={k:v for k,v in env.items() if k.startswith("GRAPHON_")},
                  exe_sha256=args.exe_hash, profile_sha256=sha(args.settings), gpu_before=gpu_status())
    with (args.root / (case + ".stdout")).open("wb") as stdout, (args.root / (case + ".stderr")).open("wb") as stderr:
        print(f"START {time.strftime('%H:%M:%S')} {case}", flush=True)
        code = subprocess.run(cmd, stdout=stdout, stderr=stderr, env=env).returncode
    record.update(exit_code=code, gpu_after=gpu_status())
    write(args.root / (case + ".run.json"), record)
    if code:
        raise RuntimeError(f"{case}: exit {code}, see .stderr")
    if not moving:
        validate_route(out, scene, not cold)
    if physical and queue and args.case not in ("routes","edit","motion","dynamic","travel"):
        hdr = sorted(out.glob("*-queue-header.bin"))
        indir = sorted(out.glob("*-queue-indirect.bin"))
        status = (out / "p1-status.txt").read_text()
        if args.case == "budget":
            if hdr or indir or "worst-case ray queue exceeds" not in status or "allocated_bytes: 0" not in status:
                raise ValueError("budget fallback was not physically observed")
        else:
            if not hdr or not indir:
                raise ValueError(f"{case}: queue was not published. See {out}/p1-status.txt")
            n,w,h,rays = struct.unpack("<4I", hdr[-1].read_bytes())
            xyz = struct.unpack("<3I", indir[-1].read_bytes())
            if (w,h,rays)!=(args.width//args.divisor,args.height//args.divisor,int(spp)) or n>w*h*rays:
                raise ValueError(f"{case}: invalid physical header: {n,w,h,rays}")
            if xyz != ((n+63)//64,1,1) or (args.case == "sky" and n != 0):
                raise ValueError(f"{case}: wrong indirect command {xyz} for {n} actual misses")
            write(out/"p1-queue.json", dict(count=n,workgroups=xyz,width=w,height=h,spp=rays,
                                          capacity=w*h*rays, bytes_reserved=28+w*h*(20*rays+32)))

    if args.case == "pages":
        write(out/"p1-physical-pages.json", sparse_readback(out,samples-1))
    if args.case == "dynamic":
        write(out/"p1-geometry-edits.json",cache_edits(out))
    if args.case == "timing":
        report = stats(out)
        if args.arm in ("queue","combined") and not (set(report["passes"])==set(QUEUE_PASSES) and all(report["passes"][p]["n"]==report["frames"] for p in QUEUE_PASSES)):
            raise RuntimeError(f"{case}: requested queue not actually encoded: {list(report['passes'])}")
        write(out / "p1-timing.json", report)
    print(f"FINISH {time.strftime('%H:%M:%S')} {case}", flush=True)


def matching_manifest(left, right):
    def fields(folder):
        text = (folder/"manifest.txt").read_text(encoding="utf-8")
        keys = ("scene","mode","size","rays","divisor","settings","eye","taa","accum","fixed_time","adapter",
                "warm","samples","motion")
        return {key: re.search(rf"^{key}=(.+)$", text, re.M)[1] for key in keys}
    before, after = fields(left), fields(right)
    different = {key:(value, after[key]) for key, value in before.items() if after[key] != value}
    fa, fb = read_rows(left,"frames.csv"), read_rows(right,"frames.csv")
    if [r["source_frame"] for r in fa] != [r["source_frame"] for r in fb]:
        different["frame_indices"] = (fa[0]["source_frame"], fb[0]["source_frame"])
    if different:
        raise ValueError(f"unmatched fixture: {different}")


def compare(left, right):
    matching_manifest(left, right)
    report = {}
    for pattern in BUFFERS:
        a, b = sorted(left.glob(pattern))[-1], sorted(right.glob(pattern))[-1]
        sa, sb = sha(a), sha(b)
        row = dict(equal=sa == sb, bytes=a.stat().st_size, oracle_sha256=sa, candidate_sha256=sb)
        if not row["equal"] and (a.name.endswith("fresh.bin") or a.name.endswith("resolved.bin")):
            aa, bb = [np.fromfile(p, "<f2").reshape(-1,4).astype(float) for p in (a,b)]
            if not np.all(np.isfinite(aa)) or not np.all(np.isfinite(bb)):
                raise AssertionError(f"nonfinite output: {pattern}")
            diff = np.abs(aa-bb)
            row.update(changed_texels=int(np.any(diff!=0, axis=1).sum()), mean_abs=diff.mean(axis=0).tolist(),
                       max_abs=diff.max(axis=0).tolist())
        report[pattern] = row
    probes = [sorted(folder.glob("*-ac-probes.bin")) for folder in (left,right)]
    if bool(probes[0]) != bool(probes[1]):
        raise ValueError("only one run published its expected probe table")
    if probes[0]:
        a,b = probes[0][-1],probes[1][-1]
        report["probe_table"] = dict(equal=sha(a)==sha(b),bytes=a.stat().st_size)
    return report


def queue_oracle(audit, candidate):
    """Match physical queue contents to the per-receiver inline routing oracle."""
    matching_manifest(audit,candidate)
    path=sorted(audit.glob("sample-*-fresh.bin"))[-1]
    counted=np.fromfile(path,dtype="<f2").reshape(-1,4).astype(np.int64)
    assert np.all(counted[:,0] == counted[:,1]+counted[:,2]), "inline audit conservation"
    n,w,h,spp=struct.unpack("<4I",sorted(candidate.glob("*-queue-header.bin"))[-1].read_bytes())
    ids=np.fromfile(sorted(candidate.glob("*-queue-ids.bin"))[-1],"<u4")
    if len(ids)!=n or (len(ids) and int(ids.max())>=w*h*spp):
        raise ValueError("out-of-range or truncated queue")
    groups=struct.unpack("<3I",sorted(candidate.glob("*-queue-indirect.bin"))[-1].read_bytes())
    unique=np.unique(ids).size
    per_pixel=np.bincount(ids//spp,minlength=w*h)
    mismatches=int(np.count_nonzero(counted[:,2]!=per_pixel))
    result=dict(count=n,oracle_world_callbacks=int(counted[:,2].sum()),groups=groups,
                unique_ids=unique,receiver_mismatches=mismatches,expected_groups=(n+63)//64)
    assert unique==n and mismatches==0 and groups==((n+63)//64,1,1), result
    return result


def sparse_readback(folder, sample):
    name = f"clip-{sample:04}"
    expected = np.fromfile(folder / (name+"-expected.bin"), "<u4")
    tags = np.fromfile(folder / (name+"-tags.bin"), "<u4").reshape(-1,4)
    params = np.fromfile(folder / (name+"-params.bin"), "<i4").reshape(-1,4)
    assert len(expected) == 24576 and tags.shape == (12288,4) and params[3,3] == 1
    desc = expected[12288:]; epoch=expected[:12288]
    result = []
    for level in range(3):
        slots=np.arange(4096,dtype=np.int64)
        ijk = np.c_[slots%16,(slots//16)%16,slots//256]
        lo = params[level,:3]
        wanted = (ijk-lo)%16+lo
        tv=tags[level*4096:(level+1)*4096]; ev=epoch[level*4096:(level+1)*4096]
        valid=(tv[:,3]!=0)&(tv[:,3]==ev)&np.all(tv[:,:3].view("<i4")==wanted,axis=1)
        vals=desc[level*4096:(level+1)*4096][valid]
        bricks=vals[(vals!=0)&(vals<0x80000000)]
        assert len(bricks)==np.unique(bricks).size and np.all(bricks<=1024), "atlas alias or invalid physical brick"
        img=folder/f"{name}-L{level}.r16f"
        assert img.stat().st_size==64*64*128*2, "padded or mis-sized physical atlas capture"
        row=dict(valid=int(valid.sum()),stale=int((~valid).sum()),atlas=int(len(bricks)),unknown=int((vals==0).sum()),
                 empty_page=int((vals==0x80000000).sum()),empty_parent=int((vals==0x80000001).sum()),bytes=img.stat().st_size)
        assert row["valid"]==row["atlas"]+row["unknown"]+row["empty_page"]+row["empty_parent"]
        result.append(row)
    return result


def cache_edits(folder):
    lines=(folder/"p1-status.txt").read_text().splitlines()
    def parse(line):
        match=re.search(r"geom=HybridGeometryCacheStats \{([^}]+)\}",line)
        return {k:int(v) for k,v in re.findall(r"(\w+): (\d+)",match[1])}
    changes={}
    stages={0:"original",2:"move",5:"undo_move",8:"material",11:"undo_material",14:"remove",17:"restore",20:"settled"}
    captures={}
    warm=int(lines[0].split()[0])
    for f, stage in stages.items():
        prev, after = parse(lines[max(0,f-1)]), parse(lines[f])
        changes[stage]={k:after[k]-prev[k] for k in after}
        fn=folder/f"{warm+f:04}-dynamic-arena.bin"
        if fn.exists():
            captures[stage]=dict(bytes=fn.stat().st_size,sha256=sha(fn))
    original=captures["original"]["sha256"]
    return dict(counters=changes,arenas=captures,exact_restores={stage:cap["sha256"]==original for stage,cap in captures.items()})


def summarize_timing(folders):
    """Pool underlying source-frame samples by scene/mode/spp/arm; never average quantiles."""
    groups = {}
    anchor = {}
    for folder in folders:
        run = json.loads(folder.with_suffix(".run.json").read_text())
        env = run["env"]
        assert run["exit_code"]==0 and env["GRAPHON_HYBRID_BENCH_COMPACT"]=="1"
        assert not any(env.get(k,"0")!="0" for k in ("GRAPHON_P1_BENCH_CAPTURE","GRAPHON_GI_BENCH_CUBE_READBACK",
                       "GRAPHON_HYBRID_BENCH_CAPTURE","GRAPHON_SSRTGI_AUDIT","GRAPHON_CLIPMAP_BENCH_TIMESTAMPS"))
        scene, mode, spp=folder.name.split("-")[-3:]
        arm=folder.name.split("-timing-")[1].split("-")[0]
        validate_route(folder,scene,True)
        pair_key=(scene,mode,spp)
        if pair_key in anchor: matching_manifest(anchor[pair_key],folder)
        else: anchor[pair_key]=folder
        key="-".join((scene,mode,spp,arm))
        g=groups.setdefault(key,dict(runs=[],trace=[],graph=[],encode=[],parts=defaultdict(list)))
        fs=read_rows(folder,"frames.csv")
        assert fs and len(fs)==int(re.search(r"^samples=(\d+)$",(folder/"manifest.txt").read_text(),re.M)[1])
        wanted=set(QUEUE_PASSES if env["GRAPHON_SSRTGI_MISS_QUEUE"]=="1" else ["gi trace"])
        values=defaultdict(dict)
        for row in read_rows(folder,"passes.csv"):
            label=row["pass"]
            if label!="gi trace" and not label.startswith("gi miss "): continue
            src=int(row["source_frame"])
            assert label not in values[src]
            values[src][label]=float(row["ms"])
        assert len(values)==len(fs)
        for row in fs:
            src=int(row["source_frame"]); vs=values[src]
            assert set(vs)==wanted, (folder,src,set(vs),wanted)
            g["trace"].append(sum(vs.values()))
            g["graph"].append(float(row["graph_gpu_ms"]))
            g["encode"].append(float(row["encode_cpu_ms"]))
            for label,v in vs.items(): g["parts"][label].append(v)
        g["runs"].append(folder.name)
    result={}
    for key,g in groups.items():
        result[key]=dict(runs=g["runs"],frames=len(g["trace"]),trace_ms=quantiles(g["trace"]),
                         graph_ms=quantiles(g["graph"]),encode_ms=quantiles(g["encode"]),
                         parts_ms={k:quantiles(v) for k,v in g["parts"].items()})
    return result


def travel_comparison(left,right):
    matching_manifest(left,right)
    states=[]
    for d in (left,right):
        rows=[r for r in read_rows(d,"hybrid-status.csv") if r["phase"]=="sample"]
        states.append({int(row["index"]):row for row in rows})
    assert len(states[0])==len(states[1])==272
    keys=["route","source_generation","terrain","clip_phase","clip_generation","source_history_reset"]
    transitions={}
    for name,ss in zip(("inline","combined"),states):
        last=None; trace=[]
        for i,row in ss.items():
            value=[row[k] for k in ("route","source_generation","clip_phase")]
            if value!=last: trace.append([i,*value]);last=value
        transitions[name]=trace
    diffs=[i for i in states[0] if any(states[0][i][k]!=states[1][i][k] for k in keys)]
    frames={}
    for f in sorted(left.glob("sample-*-fresh.bin")):
        i=int(f.name.split("-")[1])
        warm=224
        buffers=[f.name,f"sample-{i:04}-resolved.bin"]+[f"{warm+i:04}-{suffix}.bin" for suffix in
                  ("gi_irradiance","gi_applied","depth","ac-probes","ac-geometry")]
        vals={}
        for name in buffers:
            a,b=left/name,right/name
            if not (a.exists() and b.exists()):
                vals[name]=dict(equal=a.exists()==b.exists(),published_a=a.exists(),published_b=b.exists());continue
            same=sha(a)==sha(b)
            vals[name]=dict(equal=same,bytes=a.stat().st_size)
            if (not same) and (name.endswith("fresh.bin") or name.endswith("resolved.bin")):
                aa,bb=[np.fromfile(path,"<f2").reshape(-1,4).astype(float) for path in (a,b)]
                assert np.all(np.isfinite(aa)) and np.all(np.isfinite(bb))
                delta=np.abs(aa-bb)
                vals[name].update(texels=int(np.any(delta!=0,axis=1).sum()),max_abs=delta.max(axis=0).tolist(),
                                  mean_abs=delta.mean(axis=0).tolist())
        frames[i]=dict(buffers=vals,states=[{k:ss[i][k] for k in (*keys,"clip_pending","clip_pages")} for ss in states])
    return dict(captured=list(frames),matching_state_frames=len(states[0])-len(diffs),
                differing_state_indices=diffs,publications=transitions,frames=frames,
                final_png_equal=sha(left/"final.png")==sha(right/"final.png"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subs = parser.add_subparsers(dest="command", required=True)
    r = subs.add_parser("run")
    r.add_argument("--root", type=Path, default=PREFIX/"cases")
    r.add_argument("--exe", type=Path, required=True)
    r.add_argument("--settings", type=Path, default=SETTINGS)
    r.add_argument("--tag", default="a")
    r.add_argument("--arm", choices=ARMS, required=True)
    r.add_argument("--case", choices=["timing","physical","cold","routes","sky","budget","dynamic","motion","edit","pages","travel"], required=True)
    r.add_argument("--scene", choices=["all",*SCENES], default="all")
    r.add_argument("--mode", choices=["all",*MODES], default="all")
    r.add_argument("--spp", choices=["all","1","8"], default="all")
    r.add_argument("--divisor", type=int, choices=[1,2,4,8], default=4)
    r.add_argument("--width", type=int, default=2560)
    r.add_argument("--height", type=int, default=1440)
    r.add_argument("--samples", type=int, default=0)
    comp = subs.add_parser("compare")
    comp.add_argument("reference", type=Path)
    comp.add_argument("candidate", type=Path)
    comp.add_argument("--out",type=Path)
    counts = subs.add_parser("counts")
    counts.add_argument("audit", type=Path)
    counts.add_argument("candidate", type=Path)
    counts.add_argument("--out",type=Path)
    travel= subs.add_parser("travel-compare")
    travel.add_argument("reference",type=Path)
    travel.add_argument("candidate",type=Path)
    travel.add_argument("--out",type=Path)
    summary = subs.add_parser("summarize")
    summary.add_argument("folders", type=Path, nargs="+")
    summary.add_argument("--out",type=Path)
    t = subs.add_parser("times")
    t.add_argument("folders", type=Path, nargs="+")
    args = parser.parse_args()
    if args.command == "run":
        args.exe_hash = sha(args.exe)
        for scene,mode,spp in itertools.product(choice(args.scene, SCENES),choice(args.mode,MODES),choice(args.spp,["1","8"])):
            run_case(args,scene,mode,spp)
    elif args.command == "travel-compare":
        result=travel_comparison(args.reference,args.candidate)
        if args.out: write(args.out,result)
        print(json.dumps(result,indent=2))
    elif args.command == "summarize":
        result=summarize_timing(args.folders)
        if args.out: write(args.out,result)
        print(json.dumps(result,indent=2))
    elif args.command == "counts":
        result=queue_oracle(args.audit,args.candidate)
        if args.out:
            write(args.out,result)
        print(json.dumps(result, indent=2))
    elif args.command == "compare":
        result = compare(args.reference,args.candidate)
        if args.out:
            write(args.out,result)
        print(json.dumps(result, indent=2))
        sys.exit(not all(row["equal"] for row in result.values()))
    else:
        print(json.dumps({str(f): stats(f) for f in args.folders},indent=2))


if __name__ == "__main__":
    main()
