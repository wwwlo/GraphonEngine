"""Decision gates separated from exploratory reporting.
Usage: py -3 scripts/transport_verify.py RESULTS gi|visibility|volume
Run transport_report.py on the same measurement first."""
from pathlib import Path
import argparse, csv
import numpy as np


def rows(p):
    with open(p, encoding="utf-8-sig", newline="") as f: return list(csv.DictReader(f))

def verify(base, feature):
    q=rows(base/"quality.csv")
    assert q, "no diagnostic captures"
    if feature in ("visibility","volume"):
        targets={"raw","pt_display","fogged","fog_reactive_mask"}
        for r in q:
            if r["target"] in targets:
                assert float(r["peak"]) == 0., f"not exact: {r}"
        assert targets <= {r["target"] for r in q}, "missing required target"
        if feature=="volume":
            assert next(base.glob("trial-*-mode-1/*-volume_segment.bin"),None), "no live volume replay resource; not a positive test"
        print(f"{feature}: requested raw targets numerically identical (pass coverage evaluated separately)")
        return
    metas=list(base.glob("trial-*-mode-1/manifest.txt")); assert metas
    c=rows(base/"counters.csv"); assert c
    a=rows(base/"raw-by-status.csv")
    for p in metas:
        m=dict(x.split("=",1) for x in p.read_text().splitlines() if "=" in x)
        t=p.parent.name.split("-")[1];pivot=int(m["warmup"])+int(m["samples"])//2
        mc=[r for r in c if r["trial"]==t]
        assert len(mc)==3, "missing original, edit or recovered frame"
        if m["fixture"]=="terrain": continue # unsupported scenes deliberately report bypass
        assert any(int(r["hits"]) for r in mc), "no observed reuse on positive fixture"
        if m["change"] in ("light","sky","occluder","cut"):
            edit=next(r for r in mc if int(r["frame"])==pivot)
            assert int(edit["hits"])==0 and int(edit["reset"])>0, f"stale link after {m['change']}: {edit}"
        # Nonreused path must stay numerically identical to the exact reference.
        # Compare absolute tolerance, *not* relative to a dark pixel.
        for r in a:
            if r["trial"]==t and int(r["code"])!=2:
                assert float(r["peak"])<1e-5, f"fresh path mismatch: {r}"
    print("GI activity, reset and fresh-ray parity gates passed; approximate links require quality review")

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("directory",type=Path);p.add_argument("feature",choices=["gi","visibility","volume"])
    args=p.parse_args();verify(args.directory,args.feature)
