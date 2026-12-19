"""Serialized physical WebRay QA, from repository root. No benchmark overlaps.
Example: py -3.12 scripts/webray_audit.py counts target/webray-audit/counts
Requires a Debug transport_scene_probe executable; never modifies authored scenes/settings.
Performance and diagnostic readback are intentionally different processes.
"""
import argparse
import csv
import hashlib
import fnmatch
import json
import os
from pathlib import Path
import subprocess
import sys

SWITCHES = ("GRAPHON_PATH_AUDIT","GRAPHON_TRANSPORT_DIAGNOSTICS",
            "GRAPHON_TRANSPORT_REUSE","GRAPHON_GI_ADAPTIVE","GRAPHON_WEBRAY_PROFILE",
            "GRAPHON_VOLUME_TRANSPORT_REUSE","GRAPHON_RT_SEGMENT_MASKS",
            "GRAPHON_RT_WAVEFRONT","GRAPHON_TRIANGLE_GI","GRAPHON_HARDWARE_RT",
            "TRANSPORT_CAMERA_PATH")

def cases(suite):
    if suite == "reference":
        yield "cornell","cornell","static",40,128,{"GRAPHON_TRANSPORT_DIAGNOSTICS":"1","TRANSPORT_PATH_REFERENCE":"1"}
    elif suite == "smoke":
        for tag,scene,flags in [
            ("work","cornell",{"GRAPHON_PATH_AUDIT":"work"}),
            ("adaptive","cornell",{"GRAPHON_GI_ADAPTIVE":"1"}),
            ("split","cornell",{"GRAPHON_WEBRAY_PROFILE":"1"}),
            ("native","cornell-tri",{"GRAPHON_PATH_AUDIT":"rays","GRAPHON_HARDWARE_RT":"1"}),
        ]:
            yield tag,scene,"static",3,4,dict(flags,GRAPHON_TRANSPORT_DIAGNOSTICS="1",TRANSPORT_W="80",TRANSPORT_H="48")
    elif suite == "repeat-counts":
        for tag,page in (("work-a","work"),("rays","rays"),("work-b","work")):
            yield tag, "terrain","static",8,4,{"GRAPHON_PATH_AUDIT":page,"GRAPHON_TRANSPORT_DIAGNOSTICS":"1"}
    elif suite == "fresh":
        for change in ("light","occluder","cut","sky"):
            yield change, "cornell",change,8,24,{"TRANSPORT_FRESH_PIVOT":"1","GRAPHON_TRANSPORT_DIAGNOSTICS":"1"}
    elif suite in ("tri-perf","tri-quality"):
        for mode in (0,1):
            yield f"static-1-{mode}", "cornell-tri","static",8,16,{"GRAPHON_GI_ADAPTIVE":str(mode),"GRAPHON_TRANSPORT_DIAGNOSTICS":str(int(suite=="tri-quality"))}
    elif suite == "scale":
        for trial, widths in enumerate(((640,1280),(1280,640),(640,1280)),1):
            for width in widths:
                height=width*9//16
                yield f"scale-{trial}-{width}","terrain","static",6,10,{"TRANSPORT_W":str(width),"TRANSPORT_H":str(height)}
    elif suite == "odd":
        yield "odd","cornell","static",8,16,{"GRAPHON_GI_ADAPTIVE":"1","GRAPHON_TRANSPORT_DIAGNOSTICS":"1","TRANSPORT_W":"81","TRANSPORT_H":"91"}
    elif suite == "counts":
        for target,scene,sw in [("terrain","terrain",{}),("software","cornell-tri",{}),
                    ("native","cornell-tri",{"GRAPHON_HARDWARE_RT":"1"}),
                    ("camera","cornell-tri",{"TRANSPORT_CAMERA_PATH":"1"})]:
            for page in ("work","rays"):
                yield target+"-"+page,scene,"static",4,4,dict(sw,GRAPHON_TRANSPORT_DIAGNOSTICS="1",GRAPHON_PATH_AUDIT=page)
    elif suite in ("adaptive","perf","terrain-perf","terrain-quality"):
        quality = suite in ("adaptive","terrain-quality")
        terrain = suite.startswith("terrain-")
        for change in (("static","light","occluder","cut","sky") if quality and not terrain else ("static",)):
            for trial in range(1,2 if quality else 4):
                for mode in ([0,1] if trial%2 else [1,0]):
                    yield f"{change}-{trial}-{mode}", "terrain" if terrain else "cornell",change,8,12 if terrain else 24, {
                        "GRAPHON_GI_ADAPTIVE":str(mode),"GRAPHON_TRANSPORT_DIAGNOSTICS":str(int(quality))}

def sha(path):
    with open(path,"rb") as f: return hashlib.file_digest(f,"sha256").hexdigest()

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite",choices=["smoke","counts","adaptive","perf","terrain-perf","terrain-quality","reference","odd","scale","fresh","repeat-counts","tri-perf","tri-quality"])
    parser.add_argument("out",type=Path)
    parser.add_argument("--exe",type=Path,default=Path("target/debug/transport_scene_probe.exe"))
    parser.add_argument("--only",action="append",default=[],help="selected case wildcard; repeat if needed")
    parser.add_argument("--resume",action="store_true",help="skip only complete cases with the original input hashes")
    a=parser.parse_args()
    inherited=[k for k in os.environ if k.startswith(("GRAPHON_","TRANSPORT_"))]
    if inherited: raise SystemExit(f"clear inherited options: {inherited}")
    a.out.mkdir(parents=True,exist_ok=a.resume)
    exe=a.exe.resolve()
    inputs=[exe,Path("Cargo.lock"),Path("assets/scenes/test_terrain.ges"),Path("assets/scenes/directional_gi_cornell.ges")]
    def key(p):
        try: return p.resolve().relative_to(Path.cwd()).as_posix()
        except ValueError: return p.name
    known={key(p):sha(p) for p in inputs}
    index=a.out/"inputs.json"
    if a.resume and index.exists():
        if json.loads(index.read_text(encoding="utf-8"))!=known: raise SystemExit("refusing to mix different input signatures")
    else:
        index.write_text(json.dumps(known,indent=2),encoding="utf-8")
    (a.out/"git-head.txt").write_text(subprocess.check_output(["git","rev-parse","HEAD"],text=True))
    (a.out/"git-status.txt").write_bytes(subprocess.check_output(["git","status","--short"]))
    for tag,fixture,change,warm,frames,options in cases(a.suite):
        if a.only and not any(fnmatch.fnmatchcase(tag,pattern) for pattern in a.only): continue
        if a.resume and (a.out/tag/"manifest.txt").is_file(): continue
        if any(sha(p)!=known[key(p)] for p in inputs): raise SystemExit("fixture or executable changed mid-run")
        env=dict(os.environ,TRANSPORT_WARM=str(warm),TRANSPORT_FRAMES=str(frames),**options)
        with (a.out/(tag+".log")).open("w",encoding="utf-8") as f:
            p=subprocess.run([str(exe),fixture,change,str(a.out/tag)],env=env,stdout=f,stderr=subprocess.STDOUT)
        if p.returncode: raise SystemExit(f"FAILED {tag} (exit {p.returncode}): see {a.out / (tag+'.log')}")
        if not (a.out/tag/"manifest.txt").is_file(): raise SystemExit(f"incomplete {tag}")
        print(f"PASS {tag}",flush=True)

if __name__=="__main__": main()
