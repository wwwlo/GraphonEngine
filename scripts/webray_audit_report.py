"""Strict paired physical QA; import transport_report for real HDR decoding.
Counter draws and image readback are never timing benchmarks. Run from repository root.
"""
import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median
import numpy as np
from transport_report import load_meta,load_image,metric

def rows(path):
    with path.open(newline="",encoding="utf-8-sig") as file:
        return list(csv.DictReader(file))

def counts(root):
    result=[]
    for work in sorted(root.glob("*-work")):
        rays=root/(work.name[:-5]+"-rays")
        wm=load_meta(work/"manifest.txt"); rm=load_meta(rays/"manifest.txt")
        assert {k:v for k,v in wm.items() if k!="path_audit"}=={k:v for k,v in rm.items() if k!="path_audit"}
        cases=sorted(work.glob("*-audit.csv"))
        assert len(cases)==3
        for file in cases:
            rc={}
            for f in (file,rays/file.name):
                rc.update({r["metric"]:int(r["count"]) for r in rows(f)})
            d=[rc["closest_depth_"+str(i)] for i in range(5)]
            assert d==sorted(d,reverse=True) and sum(d)==rc["closest_hits"]+rc["closest_misses"] and d[0]>0
            camera=wm["camera_path"]=="true"
            assert d[0]==rc["covered"]*(1 if camera else 4)
            assert camera or d[4]==0
            assert not camera or rc["covered"]==rc["pixels"]
            native=wm["native_requested"]=="true"
            if native:
                assert rc["native_reported_candidates"]>0 and rc["blas_nodes"]==rc["primitive_tests"]==rc["tlas_or_proxy_nodes"]==0
            else:
                assert rc["native_reported_candidates"]==0 and rc["primitive_tests"]>0 and rc["tlas_or_proxy_nodes"]>0
                assert (rc["blas_nodes"]>0)==("effective_triangles:true" in wm["settings_0"])
            result.append(dict(fixture=work.name[:-5],frame=int(file.name.split("-")[0]),**rc,
                          actual_closest=sum(d),closest_per_display_pixel=sum(d)/rc["pixels"],
                          closest_per_launched_path=sum(d)/d[0]))
    assert len(result)==12
    return result

def quality(root,reference=None):
    results=[]
    for lo in sorted(root.glob("*-1-0")):
        hi=lo.with_name(lo.name[:-1]+"1")
        lm,hm=(load_meta(p/"manifest.txt") for p in (lo,hi))
        ignore={"adaptive","cache_tail_bytes"}
        assert {k:v for k,v in lm.items() if k not in ignore}=={k:v for k,v in hm.items() if k not in ignore}
        assert lm["adaptive"]=="false" and hm["adaptive"]=="true"
        change=lm["change"];pivot=int(lm["warmup"])+int(lm["samples"])//2
        for file in sorted(lo.glob("*-raw.bin")):
            head=file.stem.split("-")[0]
            raw,cur=(load_image(p/(head+"-raw.bin")) for p in (lo,hi))
            depth=load_image(hi/(head+"-depth.bin"))[:,0];mask=depth<1.0
            assert np.array_equal(depth,load_image(lo/(head+"-depth.bin"))[:,0])
            assert np.isfinite(raw).all() and np.isfinite(cur).all()
            codes=cur[:,3].astype(int)
            assert np.equal(cur[:,3],codes).all()
            assert np.all(codes[~mask]==0) and np.all(codes[mask]>=16)
            data=np.where(mask,codes-16,0)
            n=data&15;temporal=(data&16)!=0;spatial=(data&32)!=0
            assert np.isin(n,[0,1,4,7]).all() and (n[mask]>0).all() and not np.any(spatial&~temporal)
            w,h=map(int,hm["internal"].split("x"));img=n.reshape(h,w); pairs=w//2*2
            assert not np.any(img[:,:pairs:2]+img[:,1:pairs:2]>8)
            if w & 1: assert np.isin(img[:,-1],[0,1,4]).all()
            reset=change!="static" and int(head)==pivot
            if reset: assert not np.any(temporal|spatial) and np.all(n[mask]==4),"history or borrowed budget leaked across epoch!"
            out=dict(change=change,frame=int(head),covered=int(mask.sum()),temporal=int(temporal.sum()),spatial=int(spatial.sum()),
                     rays=int(n.sum()),baseline_rays=int(4*mask.sum()),
                     saved_percent=100.0*(1.0-n.sum()/(4.0*mask.sum())),one=int((n==1).sum()),four=int((n==4).sum()),seven=int((n==7).sum()))
            raw_stats=metric(raw[mask],cur[mask]);out.update({f"raw_{k}":raw_stats[k] for k in ("rgb_rmse","rel_l2","bias","peak")})
            if reset and out["raw_peak"]>1e-5:raise ValueError("reset frame does not reproduce exact raw")
            for target in ["pt_display","fogged","screen"]:
                x,y=(load_image(p/(head+"-"+target+".bin")) for p in (lo,hi))
                finite=np.isfinite(x[:,:3]).all(axis=1)&np.isfinite(y[:,:3]).all(axis=1)
                out[target+"_nonfinite_count"]=int((~finite).sum())
                out[target+"_nonfinite_mismatch"]=int(np.count_nonzero(np.isfinite(x)!=np.isfinite(y)))
                if target=="pt_display": assert finite.all()
                st=metric(x[finite],y[finite])
                out[target+"_rmse"]=st["rgb_rmse"];out[target+"_bias"]=st["bias"]
                if reference is not None and change=="static" and target=="pt_display":
                    ref=load_image(reference/"reference.bin"); assert ref.shape[0]==len(x)
                    for tag,pixels in (("fixed_display",x),("adaptive_display",y),("fixed_raw",raw),("adaptive_raw",cur)):
                        st=metric(ref[mask],pixels[mask]);out[tag+"_ref_rmse"]=st["rgb_rmse"];out[tag+"_ref_bias"]=st["bias"]
            results.append(out)
    assert results
    return results

def fresh(root, warmed):
    out=[]
    for p in sorted(f for f in root.iterdir() if f.is_dir()):
        m=load_meta(p/"manifest.txt")
        assert m["fresh_reference_at_pivot"]=="true"
        change=m["change"];pivot=int(m["warmup"])+int(m["samples"])//2
        q=warmed/(change+"-1-1"); other=load_meta(q/"manifest.txt")
        assert other["fresh_reference_at_pivot"]=="false" and other["adaptive"]=="true"
        for key in ["viewport","internal",f"frame_{pivot}",f"geometry_{pivot}","settings_0"]:
            assert m[key]==other[key]
        a,b=[load_image(x/f"{pivot:04}-depth.bin") for x in (p,q)]
        geom=(np.abs(a[:,0]-b[:,0])<1e-6)&(a[:,0]<1.)
        outrow=dict(change=change,frame=pivot,same_depth_coverage=int(geom.sum()),
                    differing_depth_pixels=int(np.count_nonzero(a!=b)))
        for target in ["raw","pt_display","fogged","screen"]:
            a,b=[load_image(x/f"{pivot:04}-{target}.bin") for x in (p,q)]
            valid=np.isfinite(a).all(axis=1)&np.isfinite(b).all(axis=1)&geom
            st=metric(a[valid],b[valid])
            outrow[target+"_rmse"]=st["rgb_rmse"]
            outrow[target+"_peak"]=st["peak"]
            outrow[target+"_different_pixels"]=int(np.count_nonzero((a[valid,:3]!=b[valid,:3]).any(axis=1)))
        out.append(outrow)
    assert len(out)==4
    return out

def performance(root, scale=False, one_pair=False):
    out=[]
    for p in sorted(x for x in root.glob("scale-*" if scale else "static-*") if x.is_dir()):
        m=load_meta(p/"manifest.txt")
        assert m["diagnostics"]=="0"
        n=int(m["samples"]);stage={"whole_frame":[float(r["ms"]) for r in rows(p/"frames.csv")]}
        for r in rows(p/"passes.csv"):
            if r["pass"] in ("pathtrace trace","pathtrace resolve","pathtrace filter","pathtrace post"):
                stage.setdefault(r["pass"],[]).append(float(r["ms"]))
        for key in ["whole_frame","pathtrace trace"]:
            a=sorted(stage[key]);assert len(a)==n and all(math.isfinite(x) and x>0 for x in a)
            out.append(dict(trial=p.name.split("-")[1],adaptive=m["adaptive"],internal=m["internal"],stage=key,n=n,p50=median(a),p95=a[math.ceil(0.95*n)-1]))
    assert len(out)==(4 if one_pair else 12)
    return out

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("section",choices=["counts","quality","performance","scale","fresh","tri-perf"])
    p.add_argument("root",type=Path);p.add_argument("--reference",type=Path)
    p.add_argument("--warmed",type=Path,help="adaptive quality run for fresh pivot comparisons")
    p.add_argument("--out",type=Path,required=True)
    a=p.parse_args()
    result=fresh(a.root,a.warmed) if a.section=="fresh" else quality(a.root,a.reference) if a.section=="quality" else (counts(a.root) if a.section=="counts" else performance(a.root, a.section=="scale", a.section=="tri-perf"))
    a.out.parent.mkdir(parents=True,exist_ok=True)
    a.out.write_text(json.dumps(result,indent=2,allow_nan=False),encoding="utf-8")
    print(f"{len(result)} strict rows: {a.out}")
