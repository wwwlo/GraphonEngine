"""Compare outputs from a single transport_ab.ps1 run. Requires NumPy.
Raw.pt is a stochastic one-sample estimate, not a noiseless reference.
Never use a diagnostics run to claim a performance improvement."""
import argparse
import csv
from pathlib import Path
import math
import numpy as np


def load_meta(path):
    return dict(line.split("=", 1) for line in path.read_text().splitlines() if "=" in line)


def decode_channel(u, m):
    # DXGI R11G11B10_FLOAT: 5-bit exponent, no sign; please retain nonfinites for validation.
    frac = u & ((1 << m) - 1)
    exp = u >> m
    return np.where(exp == 0, np.ldexp(frac.astype("f"), -14-m),
                    np.where(exp == 31, np.where(frac == 0, np.inf, np.nan),
                             np.ldexp(1.0 + frac.astype("f") / (1 << m), exp.astype("i")-15)))


def load_image(path):
    w, h, fmt = path.with_suffix(".meta").read_text().split()
    if fmt in ("Rgba32Float", "Rgba16Float"):
        data = np.fromfile(path, dtype="<f4" if fmt == "Rgba32Float" else "<f2").reshape(-1,4).astype("f")
    elif fmt in ("Rg11b10Ufloat", "Rg11b10Float"):
        u = np.fromfile(path, "<u4")
        data = np.stack([decode_channel(u & 2047,6),decode_channel((u>>11)&2047,6),decode_channel(u>>22,5)], axis=-1)
    elif fmt=="Depth32Float":
        data=np.fromfile(path,"<f4").reshape(-1,1)
    elif fmt=="R8Unorm":
        data=np.fromfile(path,"B").reshape(-1,1).astype("f")/255
    elif fmt in ("Rgba8Unorm","Rgba8UnormSrgb","Bgra8UnormSrgb"):
        data=np.fromfile(path,"B").reshape(-1,4).astype("f")/255
        if fmt.startswith("Bgra"): data=data[:,[2,1,0,3]]
    else:
        raise ValueError(f"{path}: unsupported format {fmt}")
    assert data.shape[0] == int(w)*int(h), f"bad capture extent {path}"
    return data


def metric(x,y):
    # Stable absolute/relative thresholds should be declared per scene; do not infer them from A/B.
    e=y[:,:3].astype("d")-x[:,:3]
    rms=float(np.sqrt((e**2).mean()))
    mean_ref=float(x[:,:3].mean())
    rr=float(np.sqrt((x[:,:3].astype("d")**2).mean()))
    return dict(rgb_rmse=rms, ref_rms=rr, rel_l2=rms/max(1e-12,rr),
                rgb_mae=float(np.abs(e).mean()), bias=float(e.mean()), peak=float(np.abs(e).max()),
                p95_pixel_max=float(np.quantile(np.abs(e).max(axis=1),0.95)), ref_mean=mean_ref, test_mean=float(y[:,:3].mean()))


def read_csv(path):
    with path.open(encoding="utf-8-sig",newline="") as f: return list(csv.DictReader(f))


def dump(path,rows):
    if rows:
        with path.open("w",encoding="utf-8",newline="") as f:
            w=csv.DictWriter(f, fieldnames=list(rows[0])); w.writeheader(); w.writerows(rows)


def run(base,allow_identical_nonfinite=False):
    perf=[]; quality=[]; counts=[]; conditional=[]; nonfinite=[]
    ignore={"mode","volume_mode","cache_tail_bytes","visibility_mode"}
    for left in sorted(base.glob("trial-*-mode-0")):
        trial=left.name.split("-")[1]
        right=left.with_name("trial-"+trial+"-mode-1")
        manifests=list(map(lambda p:load_meta(p/"manifest.txt"),[left,right]))
        l,r=manifests
        assert {k:v for k,v in l.items() if k not in ignore} == {k:v for k,v in r.items() if k not in ignore}, f"unmatched authored inputs/scene inputs {trial}"
        assert any(l.get(k)!=r.get(k) for k in ("mode","visibility_mode","volume_mode")), "switch did not change"
        for p,m in zip([left,right],manifests):
            stages={"whole_frame":[float(row["ms"]) for row in read_csv(p/"frames.csv")]}
            trace_work={}
            for row in read_csv(p/"passes.csv"):
                stage=row["pass"]
                if stage.startswith(("pathtrace","transport","fog")):stages.setdefault(stage,[]).append(float(row["ms"]))
                if stage in ("pathtrace trace","transport link publish"):
                    trace_work.setdefault(row["frame"],{})[stage]=float(row["ms"])
            assert stages.get("pathtrace trace"), "PT stage did not run; cannot benchmark transport"
            stages["trace_plus_publish"]=[sum(v.values()) for v in trace_work.values() if "pathtrace trace" in v]
            mem=None
            if (p/"wddm.csv").exists():
                bytime={}
                for row in read_csv(p/"wddm.csv"):
                    bytime.setdefault(row["utc"],{})[row["instance"]]=int(row["dedicated_bytes"])
                mem=int(np.median([sum(x.values()) for x in bytime.values()]))
            for stage,values in stages.items():
                assert len(values)>0 and all(math.isfinite(x) and x>0 for x in values)
                perf.append(dict(trial=trial,mode=p.name[-1],diagnostics=m["diagnostics"],stage=stage,n=len(values),
                                 p50_ms=float(np.median(values)),p95_ms=float(np.quantile(values,.95)),tail_bytes=int(m["cache_tail_bytes"]),wddm_process_bytes=mem))
        if l["diagnostics"]=="1":
            files=list(sorted(left.glob("*.bin"))); assert files and all((right/x.name).exists() for x in files)
            for x in files:
                y=right/x.name
                a,b=load_image(x),load_image(y)
                frame,target=x.stem.split("-",1)
                valid=np.isfinite(a).all(axis=1)&np.isfinite(b).all(axis=1)
                if not valid.all():
                    if not allow_identical_nonfinite or target=="raw" or x.read_bytes()!=y.read_bytes():
                        raise ValueError(f"{x} contains nonfinite pixels; strict HDR validity failed")
                    nonfinite.append(dict(trial=trial,frame=frame,target=target,nonfinite_pixels=int((~valid).sum()),format=x.with_suffix(".meta").read_text().split()[-1],entire_target_bit_identical=True))
                    a,b=a[valid],b[valid]
                if target=="raw":
                    assert a[:,:3].max()>0 and b[:,:3].max()>0, "inactive or black raw PT target"
                    if r["mode"]=="1":
                        codes=b[:,3]
                        assert np.isin(codes,[0,1,2,3]).all(), "invalid shader diagnostics"
                        for code in (0,1,2,3):
                            mask=codes==code
                            if mask.any():
                                conditional.append(dict(trial=trial,frame=frame,code=code,n=int(mask.sum()),**metric(a[mask],b[mask])))
                        counts.append(dict(trial=trial,frame=frame,sky=int((codes==0).sum()),fallback=int((codes==1).sum()),hits=int((codes==2).sum()),reset=int((codes==3).sum())))
                quality.append(dict(trial=trial,frame=frame,target=target,n=len(a),**metric(a,b)))
    assert perf, "no complete paired trials"
    dump(base/"performance.csv",perf);dump(base/"quality.csv",quality);dump(base/"counters.csv",counts)
    dump(base/"raw-by-status.csv",conditional)
    dump(base/"identical-nonfinite.csv",nonfinite)
    if nonfinite: print("CAUTION: identical nonfinite baseline/variant HDR pixels excluded from finite error statistics:",nonfinite)
    pooled=[]
    for group in sorted({r["target"] for r in quality}|{f"raw-status-{r['code']}" for r in conditional}):
        matched=[r for r in quality if r["target"]==group]+[r for r in conditional if f"raw-status-{r['code']}"==group]
        n=sum(r["n"] for r in matched)
        weighted=lambda fn: sum(r["n"]*fn(r) for r in matched)/n
        err=math.sqrt(weighted(lambda r:r["rgb_rmse"]**2))
        ref=math.sqrt(weighted(lambda r:r["ref_rms"]**2))
        pooled.append(dict(group=group,n=n,frames=len(matched),rgb_rmse=err,relative_l2=err/max(1e-12,ref),signed_bias=weighted(lambda r:r["bias"]),peak=max(r["peak"] for r in matched)))
    dump(base/"pooled-quality.csv",pooled)
    for row in perf:
        if row["stage"] in ("whole_frame","pathtrace trace"): print(row)
    for row in quality:
        if row["target"] in ("raw","pt_display"):print(row)
    for row in counts:print(row)


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("directory",type=Path);p.add_argument("--allow-identical-nonfinite",action="store_true",help="Report, do not accept as valid HDR: permits only byte-identical non-PT buffers with identical infinities/NaNs");a=p.parse_args();run(a.directory,a.allow_identical_nonfinite)
