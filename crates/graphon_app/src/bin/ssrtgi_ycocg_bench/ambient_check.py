"""Assert P0.6 integration invariants using saved hardware captures (not shader-text matching).
Run: python ambient_check.py target/ambient-hybrid-acceptance [--timings]
"""
import argparse
import json
from pathlib import Path
from ambient_report import compare,life,lines,parity,quality,routes,timings


def verify(root, measured):
    r=lambda name:root/name
    out={}
    out["quality"]={k:quality(r("quality-"+k)) for k in ("cornell-exact","terrain-exact","terrain-clip")}
    c=out["quality"]["cornell-exact"]
    assert sum(c["valid_current_per_level"])>0 and c["effective_receivers"]>0
    assert c["relocated"]>0 and c["close_weight_positive"]==0 and set(c["pass_counts"])=={4}
    p=out["exact_clip_parity"]=parity([r("quality-terrain-exact"),r("quality-terrain-clip")])
    assert p["valid_equal"] and p["placement_equal"] and p["positions_equal"]
    assert p["irradiance_max_error"]<1e-4 and p["readbacks"]["sample-*-fresh.bin"]["byte_equal"]
    out["routes"]={}
    for scene in ("cornell","terrain"):
        regular=routes(r("routes-"+scene+"-off"));cached=routes(r("routes-"+scene+"-on"))
        assert regular["skipped"]==0 and regular["active_receivers"]==cached["active_receivers"]
        assert regular["launched"]==cached["launched"]+cached["skipped"]
        assert (cached["skipped"]>0)==(scene=="cornell")
        out["routes"][scene]={"regular":regular,"ambient":cached}
    qa=r("transition-cornell-ambient-cube")
    b=out["transition_weight"]=quality(qa)
    bands=list(b["bands"].values())
    assert bands[0]["count"]>100 and bands[0]["nonzero"]==0
    mids=bands[1:5]
    assert all(v["partial"]>100 for v in mids) and all(a["mean"]<v["mean"] for a,v in zip(mids,mids[1:]))
    colour=out["transition_physical"]=compare([r("transition-cornell-off-control"),r("transition-cornell-off"),qa])
    regions=colour["fresh_same_receivers"]
    assert regions["near_0_3"]["n"]>100 and regions["near_0_3"]["different"]==0
    assert regions["weight_0"]["different"]==0 and regions["far_5_plus"]["different"]>0
    out["near64"]={}
    for mode in ("ssrtgi","ssrtgi_ycocg"):
        ab=compare([r("near-cornell-"+mode+"-off"),r("near-cornell-"+mode+"-near64")])
        assert all(m["byte_equal"] for m in ab.values()), (mode, ab)
        out["near64"][mode]=ab
    pan=out["pan"]=life(r("life-cornell-pan"))
    by={p["frame"]:p for p in pan}
    assert by[322]["newly_written_records"]==0 and by[322]["terminal_unchanged"]==1536
    assert by[324]["terminal_unchanged"]==by[324]["overlap_terminal"]>1000
    assert by[324]["newly_written_records"]==32
    assert by[332]["overlap"]==0 and by[332]["current"]<=32
    tp=out["terrain_pan"]=life(r("life-terrain-pan"))
    by={p["frame"]:p for p in tp}
    assert by[226]["newly_written_records"]==0 and by[226]["terminal_unchanged"]==1536
    assert by[228]["newly_written_records"]==32 and by[228]["terminal_unchanged"]==by[228]["overlap_terminal"]>1000
    assert by[260]["overlap"]==0 and by[260]["current"]==32
    assert all(v["terminal_unchanged"]==v["overlap_terminal"] for v in tp if "overlap_terminal" in v)
    for label in ("life-terrain-edit-extended","life-terrain-switches-extended"):
        d=r(label);ac=[v for v in lines(d/"ambient-status.csv") if v["period"]=="sample"]
        hy=[v for v in lines(d/"hybrid-status.csv") if v["phase"]=="sample"]
        probes=life(d); by={v["frame"]:v for v in probes}
        assert all(row["hybrid_ambient"]=="false" or row["route"] in ("Exact","Clipmap") for row in ac)
        if "edit" in label:
            assert len({v["source_generation"] for v in hy if v["route"] in ("Clipmap","Exact")})==3
            assert len({v["epoch"] for v in probes if v["active"]})==3
            assert all(row["hybrid_ambient"]=="false" for row in ac if row["route"]=="LegacyPending")
        else:
            assert ac[32]["hybrid_ambient"]=="false" and ac[60]["route"]=="Disabled"
            assert any(v["hybrid_ambient"]=="true" for v in ac[70:])
            assert by[226]["terminal_unchanged"]==by[236]["terminal_unchanged"]==1536
            assert by[266]["current"]==by[294]["current"]==32 and by[266]["epoch"]!=by[294]["epoch"]
        out[label]={"probes":probes,"ambient_phases":sorted({v["route"] for v in ac}),
                    "source_generations":sorted({int(v["source_generation"]) for v in hy})}
    g=out["full_1440_coverage"]=quality(r("full-terrain-ambient-cube"))
    h=out["full_1440_routes"]=routes(r("full-terrain-ambient-hybrid-routes"))
    assert g["source_receivers"]==h["active_receivers"] and g["effective_receivers"]==h["skipped"]==0
    assert h["launched"]==h["active_receivers"]*h["spp"] and h["world_callbacks"]>0 and h["screen_hits"]>0
    if measured:
        arms=sorted(d for d in root.glob("time-*-*") if d.is_dir())
        assert len(arms) in (10,14),len(arms)  # 6 final terrain + 4 Cornell, or original 10+4
        out["timings"]={x.name:timings(x) for x in arms}
    return out


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("root",type=Path);p.add_argument("--timings",action="store_true")
    args=p.parse_args()
    print(json.dumps(verify(args.root,args.timings),indent=2,allow_nan=False))
