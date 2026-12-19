"""Store small reproducible metrics, not all transitory staging buffers, in docs.
Usage: transport_archive.py artifacts/name docs/transport_acceptance/name
The compact manifest removes machine-specific absolute paths from stored signatures."""
import argparse, csv, hashlib, shutil
from pathlib import Path


def archive(src,dst):
    if dst.exists(): raise ValueError(f"{dst} exists; refusing to overwrite evidence")
    if not (src/"performance.csv").is_file(): raise ValueError("run transport_report.py first")
    with (src/"inputs.csv").open(encoding="utf-8-sig",newline="") as f: inputs=list(csv.DictReader(f))
    dst.mkdir(parents=True)
    for name in ("performance.csv","quality.csv","identical-nonfinite.csv","pooled-quality.csv","raw-by-status.csv","counters.csv","git-head.txt"):
        if (src/name).is_file(): shutil.copyfile(src/name,dst/name)
    with (dst/"inputs.sha256").open("w",encoding="utf-8") as f:
        for i,row in enumerate(inputs):
            p=row["path"].replace(chr(92),"/")
            if i==0: p="transport_scene_probe.exe"
            elif "/shaders/" in p: p="shaders/"+p.partition("/shaders/")[2]
            elif ":" in p: p=p.rsplit("/",1)[-1]
            f.write(row["sha256"].lower()+"  "+p+"\n")
    for run in src.glob("trial-*-mode-*"):
        if not run.is_dir(): continue
        r=dst/run.name;r.mkdir()
        for name in ("manifest.txt","frames.csv","passes.csv","wddm.csv"):
            if (run/name).is_file():shutil.copyfile(run/name,r/name)
        if list(run.glob("*.bin")):
            with (r/"captures.sha256").open("w",encoding="utf-8") as f:
                for p in sorted(run.glob("*.bin")):
                    f.write(hashlib.sha256(p.read_bytes()).hexdigest()+"  "+p.name+"\n")


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("src",type=Path);p.add_argument("dst",type=Path)
    a=p.parse_args();archive(a.src,a.dst)
