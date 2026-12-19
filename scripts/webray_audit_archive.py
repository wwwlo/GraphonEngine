"""Archive replayable small evidence; raw HDR frame dumps stay under target/.
Retains manifest truth, GPU brackets / pass query samples and diagnostic totals.
"""
import argparse
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile,ZIP_DEFLATED

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path);parser.add_argument("out",type=Path)
    a=parser.parse_args()
    roots=sorted(s for s in a.root.iterdir() if s.is_dir())
    assert roots and all((s/"inputs.json").exists() for s in roots)
    a.out.parent.mkdir(parents=True,exist_ok=True)
    with ZipFile(a.out,"w",compression=ZIP_DEFLATED,compresslevel=6) as z:
        def add(f): z.write(f,f.relative_to(a.root).as_posix())
        for s in roots:
            add(s/"inputs.json")
            add(s/"git-head.txt")
            for case in sorted(p for p in s.iterdir() if p.is_dir()):
                for nm in ("manifest.txt","frames.csv","passes.csv"): add(case/nm)
                for f in case.glob("*-audit.csv"): add(f)
                # Independent reference is small enough to preserve itself.
                if (case/"reference.bin").exists():
                    add(case/"reference.bin"); add(case/"reference.meta")
    print(f"{a.out} {a.out.stat().st_size} bytes, sha256={hashlib.sha256(a.out.read_bytes()).hexdigest()}")

if __name__=="__main__": main()
