"""Reproduce the first-camera SSRTGI cache A/B. Requires PyYAML and a Debug probe.

Run from repository root with: python scripts/ssrtgi_world_cascade.py PREFS NEW_OUT
The preferences must select native scale, RGB SSRTGI and Proxy BVH. Never edits them.
"""
import argparse
import csv
import json
import os
import struct
import subprocess
from pathlib import Path

import yaml


def quantiles(seq):
    vals = sorted(seq)
    def quantile(fraction):
        pos = (len(vals) - 1) * fraction
        i = int(pos)
        return round(vals[i] + (pos-i)*(vals[min(i+1, len(vals)-1)]-vals[i]), 6)
    return {f"p{p}": quantile(p/100) for p in (50, 95, 99)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("settings", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--probe", type=Path, default=Path("target/debug/transport_scene_probe.exe"))
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    prefs = yaml.safe_load(args.settings.read_text(encoding="utf-8-sig"))
    paths = {}
    for mode in ("off", "on"):
        quality = prefs["render"].setdefault("ssrtgi", {})
        quality.update(world_cascade=mode=="on", proxy_fallback=True, proxy_trace_distance=None)
        paths[mode] = (args.out / (mode+".yaml")).resolve()
        paths[mode].write_text(yaml.safe_dump(prefs, allow_unicode=True), encoding="utf-8")

    far_paths={}
    for mode,path in paths.items():
        isolated=yaml.safe_load(path.read_text(encoding="utf-8"))
        pose=isolated["scene_bookmarks"]["assets/scenes/test_terrain.ges"][1]
        pose["pos"]=list(pose["pos"]);pose["pos"][0]-=80.0
        alt=args.out/(mode+"-far.yaml")
        alt.write_text(yaml.safe_dump(isolated,allow_unicode=True),encoding="utf-8")
        far_paths[mode]=alt.resolve()

    def run(label, mode, change="static", capture=False, audit=""):
        env = os.environ.copy()
        env.pop("GRAPHON_SSRTGI_AUDIT", None)
        env.pop("GRAPHON_TRANSPORT_DIAGNOSTICS", None)
        env.update(GRAPHON_SETTINGS=str(far_paths[mode] if change=="far-cut" else paths[mode]), WGPU_BACKEND="vulkan",
                   TRANSPORT_W="2560", TRANSPORT_H="1440", TRANSPORT_WARM="40", TRANSPORT_FRAMES="40")
        if capture:
            env["GRAPHON_TRANSPORT_DIAGNOSTICS"]="1"
        if audit:
            env["GRAPHON_SSRTGI_AUDIT"]=audit
        dst = args.out / label
        with dst.with_suffix(".log").open("wb") as stream:
            subprocess.run([args.probe.resolve(), "terrain-ssrtgi-first", "cut" if change=="far-cut" else change, dst], env=env,
                           stdout=stream, stderr=subprocess.STDOUT, check=True)
        return dst

    evidence = {"timing":{}, "quality":{}, "audit":{}, "oracle":{}}
    def checkpoint():
        (args.out/"summary.json").write_text(json.dumps(evidence,indent=2),encoding="utf-8")
    for i,mode in enumerate(("off","on","on","off")):
        d=run(f"timed-{i}-{mode}",mode)
        with (d/"passes.csv").open(newline="") as f:
            frames={}
            for r in csv.DictReader(f):
                if r["pass"] in ("gi trace","gi world cascade update"):
                    frames.setdefault(r["frame"],{})[r["pass"]]=float(r["ms"])
        with (d/"frames.csv").open(newline="") as f:
            span=[float(r["ms"]) for r in csv.DictReader(f)]
        assert frames and all(("gi world cascade update" in v)==(mode=="on") for v in frames.values())
        evidence["timing"][d.name]={"trace_ms":quantiles([v["gi trace"] for v in frames.values()]),"update_ms":quantiles([v.get("gi world cascade update",0) for v in frames.values()]),"trace_plus_update_ms":quantiles([sum(v.values()) for v in frames.values()]),"whole_gpu_ms":quantiles(span)}
        checkpoint()
    def count(f):
        sums=[0,0,0,0]
        for row in struct.iter_unpack("<4e",f.read_bytes()):
            for i,v in enumerate(row): sums[i]+=int(v)
        return sums

    d=run("audit-on","on",capture=True,audit="cascade")
    for f in sorted(d.glob("*-gi.bin")):
        sums=count(f)
        evidence["audit"][f.name]=dict(zip(("miss","complete_cell","segment_hit","radiance_reuse"),sums))
    checkpoint()
    for change in ("static","cut","ws-pan","ws-sun","ws-wall","far-cut"):
        a,b=[run(f"image-{change}-{m}",m,change,capture=True) for m in paths]
        files=sorted(a.glob("*.bin"))
        assert files and all((b/f.name).is_file() for f in files)
        evidence["quality"][change]={f.name:(f.read_bytes()==(b/f.name).read_bytes()) for f in files}
        checkpoint()
        d=run("verify-"+change,"on",change,capture=True,audit="cascade-verify")
        evidence["oracle"][change]={f.name:dict(zip(("tested","id_or_source_diff","t_bits_diff","rgb_diff"),count(f))) for f in sorted(d.glob("*-gi.bin"))}
        checkpoint()
    assert all(all(row["id_or_source_diff"]==row["t_bits_diff"]==row["rgb_diff"]==0 for row in cfg.values()) for cfg in evidence["oracle"].values()), "reference discrepancies"
    assert all(all(row.values()) for row in evidence["quality"].values()), "framebuffer discrepancies"
    assert any(v["segment_hit"]>0 for v in evidence["audit"].values()), "no certified intersections exercised"
    assert any(v["radiance_reuse"]>0 for v in evidence["audit"].values()), "no radiance reuse exercised"


if __name__=="__main__":
    main()
