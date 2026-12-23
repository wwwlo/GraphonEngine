"""Independent acceptance of actual Ambient Cube GPU readbacks. Requires numpy.
Usage: python ambient_report.py {quality,routes,timings,life,compare} RUN [RUN ...]
Quality expects audit=ambient-cube; routes expects audit=ambient-hybrid-routes.
"""
import argparse
import ast
import csv
import json
import re
from collections import Counter, defaultdict
from pathlib import Path
import numpy as np

PROBE = np.dtype([("tag", "<i4", (4,)), ("flags", "<u4", (4,)),
                  ("ids", "<u4", (8,)), ("lobes", "<f4", (6, 4))])
LEVEL = np.arange(1536) // 512
STEP = (1 << LEVEL)[:, None]
OFFSETS = np.array(((0,0,0),(0,1,0),(0,-1,0),(1,0,0),(-1,0,0),(0,0,1),(0,0,-1)))
assert PROBE.itemsize == 160


def lines(path):
    with path.open(encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))


def percentiles(values):
    return dict(zip(("p50","p95","p99","max"), np.percentile(values, (50,95,99,100)).tolist()))


def read_texture(path):
    w, h, kind = path.with_suffix(".meta").read_text().split()
    if kind == "Rgba16Float":
        return np.fromfile(path, "<f2").reshape(int(h), int(w), 4).astype("float32")
    if kind == "Depth32Float":
        return np.fromfile(path, "<f4").reshape(int(h), int(w))
    raise ValueError(f"{path}: unsupported texture {kind}")


def samples(folder):
    return [(p.name.split("-")[0],p) for p in sorted(folder.glob("*-ac-probes.bin"))]


def matrix(manifest, name, index):
    m = re.search(rf"^{name}_{int(index)}=(.+)$", manifest, re.M)
    return np.array(ast.literal_eval(m[1])).reshape(4,4).T if m else None


def geometry(folder, prefix):
    manifest = (folder/"manifest.txt").read_text(encoding="utf-8")
    invvp = matrix(manifest,"inv_vp",prefix)
    invview = matrix(manifest,"inv_view",prefix)
    eye = np.array(ast.literal_eval(re.search(r"^eye=Vec3(\(.+?\))",manifest,re.M)[1]))
    if invview is not None:
        eye = invview[:3,3]
    return eye, invvp


def table(folder, prefix):
    raw = (folder/f"{prefix}-ac-probes.bin").read_bytes()
    if len(raw) != 16 + 1536 * PROBE.itemsize:
        raise ValueError(f"unpublished/unsupported Ambient Cube table: {len(raw)} bytes")
    header = np.frombuffer(raw, "<u4", count=4)
    rows = np.frombuffer(raw[16:], PROBE)
    eye, _ = geometry(folder,prefix)
    cells = rows["tag"][:,:3].astype("int64")
    lo = np.floor(eye / STEP).astype("int64") - 4
    slot = (cells & 7) @ np.array((1,8,64))
    current = ((header[0] != 0) & (rows["tag"][:,3] == header[0]) &
               (slot == np.arange(1536)%512) & np.all((cells >= lo) & (cells < lo+8),axis=1))
    flags = rows["flags"]
    valid = current & (flags[:,2]==0) & (flags[:,3]>0)
    placement = (flags[:,0]>>8) & 7
    if np.any(placement[valid] > 6) or np.any(flags[valid,3] > 4):
        raise AssertionError("invalid placement variant or integration count")
    if not np.all(np.isfinite(rows["lobes"][valid])) or np.any(rows["lobes"][valid,:,:3] < 0):
        raise AssertionError("negative or nonfinite irradiance")
    origin = (cells + 0.5 + 0.375 * OFFSETS[np.minimum(placement,6)]) * STEP
    return header, rows, current, valid, placement, origin


def receivers(folder, prefix, gi_shape):
    depth = read_texture(folder/f"{prefix}-depth.bin")
    h,w = gi_shape
    H,W = depth.shape
    x=(2*np.arange(w)+1)*W//(2*w)
    y=(2*np.arange(h)+1)*H//(2*h)
    z=depth[np.ix_(y,x)]
    yy,xx=np.meshgrid(y,x,indexing="ij")
    ndc=np.stack(((xx+.5)*2/W-1, 1-(yy+.5)*2/H,z,np.ones_like(z)), axis=-1)
    eye,invvp=geometry(folder,prefix)
    v=ndc@invvp.T
    return eye, v[:,:,:3]/v[:,:,3:], z<1


def quality(folder):
    prefix, path = samples(folder)[-1]
    hdr,rows,current,valid,variant,origins=table(folder,prefix)
    if (folder/"ambient-status.csv").exists():
        phase=[r for r in lines(folder/"ambient-status.csv") if r["period"]=="sample"][-1]
        assert phase["hybrid_ambient"]=="true", f"capture did not use new Hybrid Ambient program: {phase}"
    sample=sorted(folder.glob("sample-*-fresh.bin"))[-1]
    data=read_texture(sample)
    assert np.all(np.isfinite(data))
    rec,level,weight,uses=data.transpose(2,0,1)
    assert set(np.unique(rec)).issubset({0.,1.}) and np.all(weight>=0) and np.all(weight<=1)
    assert np.all((uses==np.floor(uses)) & (uses>=0) & (uses<=24))
    assert np.all((level==np.floor(level)) & (level>=0) & (level<=3))
    mask=rec>0
    eye,pos,has_depth=receivers(folder,prefix,weight.shape)
    dist=np.linalg.norm(pos-eye,axis=2)
    near=np.array([hdr[2]],dtype="<u4").view("<f4")[0]
    t=np.clip((dist-near)/2.,0,1)
    limit=t*t*(3-2*t)
    leak=(weight > limit+.001) & has_depth & mask
    assert not leak.any(), "near range exceeded smoothstep ceiling by >.001"
    out=dict(table_bytes=path.stat().st_size, epoch=int(hdr[0]), near_m=float(near),
             valid_current_per_level=[int(valid[LEVEL==i].sum()) for i in range(3)],
             terminal_blocked_by_reason=dict(Counter(map(int,rows["flags"][current & ~valid,2]))),
             pass_counts=dict(Counter(map(int,rows["flags"][valid,3]))), relocated=int((valid & (variant!=0)).sum()),
             source_receivers=int(mask.sum()), effective_receivers=int((weight>0).sum()),
             donor_uses=int(uses.sum()), close_weight_positive=int(((dist<near-.001)&(weight>0)).sum()),
             exact_full_or_rounds_to_full=int((weight==1).sum()), weighted_lobe_spread=float(np.mean(np.ptp(rows["lobes"][valid,:,:3],axis=1))) if valid.any() else 0,
             bands={})
    for a,b in [(0,near),(near,near+.5),(near+.5,near+1),(near+1,near+1.5),
                (near+1.5,near+2),(near+2,1e9)]:
        m=mask&has_depth&(dist>=a)&(dist<b)
        out["bands"][f"{a:g}..{b:g}"]=dict(count=int(m.sum()),nonzero=int((weight[m]>0).sum()),
            partial=int(np.count_nonzero((weight[m]>0)&(weight[m]<1))),mean=float(weight[m].mean()) if m.any() else 0)
    return out


def routes(folder):
    d=read_texture(sorted(folder.glob("sample-*-fresh.bin"))[-1])
    launched,screen,world,saved=d.transpose(2,0,1)
    assert np.all(np.isfinite(d)) and np.all(d==np.floor(d)) and np.all(d>=0)
    assert np.all(screen+world==launched), "expected screen-hit or finite fallback for every configured ray"
    return dict(launched=int(launched.sum()),screen_hits=int(screen.sum()),world_callbacks=int(world.sum()),
                skipped=int(saved.sum()),saved_receivers=int((saved>0).sum()),spp=int(np.max(launched+saved)),
                active_receivers=int(np.count_nonzero(launched+saved)))


def timings(folder):
    frames=lines(folder/"frames.csv")
    ids={int(r["source_frame"]) for r in frames}
    gpu=defaultdict(lambda:defaultdict(float))
    for r in lines(folder/"passes.csv"):
        n=int(r["source_frame"]); label=r["pass"]
        if n in ids and (label.startswith("gi ") or "ambient cube" in label.lower()):
            gpu[n][label]+=float(r["ms"])
    if not ids.issubset(gpu) or any("gi trace" not in p for p in gpu.values()):
        raise AssertionError("incomplete traced source frame set")
    status=[r for r in lines(folder/"hybrid-status.csv") if r["phase"]=="sample"]
    states=Counter(r["route"] for r in status)
    assert len(states)==1 and len(status)==len(frames)
    ac=folder/"ambient-status.csv"
    acstates=Counter()
    if ac.exists():
        acstates=Counter((r["hybrid_ambient"],r["update_planned"]) for r in lines(ac) if r["period"]=="sample")
    if folder.name.startswith("time-") and ac.exists():
        name=folder.name.split("-")[-2]
        expected_route="Disabled" if name=="legacy" else ("Clipmap" if name.startswith("clip") else "Exact")
        expected_ac=str(name.endswith("ac")).lower()
        assert dict(states)=={expected_route:len(frames)}, (name,states)
        assert acstates=={(expected_ac,"false"):len(frames)}, f"not the requested settled arm: {acstates}"
        if expected_route=="Clipmap":
            assert min(int(r["clip_pages"]) for r in status)==12288, "clipmap was not fully resident"
    labels=sorted(set().union(*(p.keys() for p in gpu.values())))
    return dict(n=len(frames), source_frame_range=[min(ids),max(ids)], route=dict(states),
                ambient_states={str(k):v for k,v in acstates.items()},clip_min_resident=min(int(r["clip_pages"]) for r in status),
                gpu_graph=percentiles([float(r["graph_gpu_ms"]) for r in frames]),
                gpu_gi=percentiles([sum(v.values()) for v in gpu.values()]),
                passes={k:percentiles([p.get(k,0) for p in gpu.values()]) for k in labels})


def life(folder):
    result=[]; prev=None
    probes={p for p,_ in samples(folder)}
    for prefix in sorted(probes | {p.name.split("-")[0] for p in folder.glob("*-ac-dispatch.txt")}):
        diag=folder/f"{prefix}-ac-dispatch.txt"
        status=diag.read_text().strip() if diag.exists() else ""
        if status.startswith("hybrid=false"):
            # A pre-existing legacy table may still be bound during application of
            # the feature flag or asynchronous source import. It is not evidence
            # about published Hybrid donors and must not be compared to them.
            result.append(dict(frame=int(prefix),active=False,dispatch=status))
            prev=None
            continue
        head,row,current,valid,_,_=table(folder,prefix)
        record=dict(frame=int(prefix),active=True,epoch=int(head[0]),current=int(current.sum()),usable=int(valid.sum()),
                    saturated=int(np.count_nonzero(valid & (row["flags"][:,3]==4))))
        if prev is not None:
            oo,oc,ov=prev
            overlap=(row["tag"]==oo["tag"]).all(axis=1) & current & oc
            same=(row.view("u1").reshape(-1,160)==oo.view("u1").reshape(-1,160)).all(axis=1)
            final=overlap & (ov & (oo["flags"][:,3]==4) | oc & (oo["flags"][:,2]!=0))
            record.update(overlap=int(overlap.sum()),overlap_terminal=int(final.sum()),
                          terminal_unchanged=int(np.count_nonzero(final & same)),
                          newly_written_records=int(np.count_nonzero(~same)))
        if status: record["dispatch"]=status
        result.append(record);prev=(row,current,valid)
    return result


def compare(folders):
    a,b=folders[:2]
    def load(f,pat):
        return sorted(f.glob(pat))[-1].read_bytes()
    out={}
    for pat in ("sample-*-fresh.bin","sample-*-resolved.bin","*-depth.bin","*-gi_applied.bin","*-gi_irradiance.bin","final.png"):
        aa,bb=load(a,pat),load(b,pat)
        rec=dict(byte_equal=aa==bb)
        if "fresh" in pat or "resolved" in pat:
            x=np.frombuffer(aa,"<f2").astype("f").reshape(-1,4);y=np.frombuffer(bb,"<f2").astype("f").reshape(-1,4)
            assert np.all(np.isfinite(x)) and np.all(np.isfinite(y))
            rec.update(texels=int(len(x)),different_rgb=int(np.any(x[:,:3]!=y[:,:3],axis=1).sum()),
                       rgb_MAE=float(np.mean(abs(x[:,:3]-y[:,:3]))))
        out[pat]=rec
    if len(folders)==3:
        # Compare actual physical runs, using a distinct, same-camera diagnostics run.
        # Do not infer preserved near detail from a zero weight alone.
        diagnostic=folders[2]
        prefix=samples(diagnostic)[-1][0]
        coverage=read_texture(sorted(diagnostic.glob("sample-*-fresh.bin"))[-1])
        eye,positions,has_depth=receivers(diagnostic,prefix,coverage.shape[:2])
        distance=np.linalg.norm(positions-eye,axis=2)
        depth_equal=load(a,"*-depth.bin")==load(b,"*-depth.bin")==load(diagnostic,"*-depth.bin")
        assert depth_equal, "receivers come from different frames/cameras"
        aa=read_texture(sorted(a.glob("sample-*-fresh.bin"))[-1])[:,:,:3]
        bb=read_texture(sorted(b.glob("sample-*-fresh.bin"))[-1])[:,:,:3]
        mask=(coverage[:,:,0]==1)&has_depth
        out["fresh_same_receivers"]={}
        for label,region in [("near_0_3",distance<3-.001),("transition_3_5",(distance>=3)&(distance<5)),("far_5_plus",distance>=5),("weight_0",coverage[:,:,2]==0),("weight_positive",coverage[:,:,2]>0)]:
            m=mask&region
            dif=np.abs(aa[m]-bb[m])
            out["fresh_same_receivers"][label]=dict(n=int(m.sum()),different=int(np.count_nonzero(np.any(dif!=0,axis=1))),MAE=float(np.mean(dif)) if dif.size else 0)
    return out


def parity(folders):
    a,b=folders
    fa,fb=samples(a)[-1][0],samples(b)[-1][0]
    ha,ra,ca,va,ma,oa=table(a,fa)
    hb,rb,cb,vb,mb,ob=table(b,fb)
    overlap=va&vb
    aa,bb=ra["lobes"][overlap,:,:3],rb["lobes"][overlap,:,:3]
    return dict(epoch_a=int(ha[0]),epoch_b=int(hb[0]),usable=int(overlap.sum()),
                tag_coords_equal=bool(np.all(ra["tag"][:,:3]==rb["tag"][:,:3])),
                valid_equal=bool(np.array_equal(va,vb)),placement_equal=bool(np.array_equal(ma[overlap],mb[overlap])),
                positions_equal=bool(np.array_equal(oa[overlap],ob[overlap])),
                irradiance_equal=bool(np.array_equal(aa,bb)),irradiance_max_error=float(np.max(abs(aa-bb))) if aa.size else 0,
                byte_identical_records=int(np.all(ra.view('u1').reshape(-1,160)==rb.view('u1').reshape(-1,160),axis=1).sum()),
                readbacks=compare([a,b]))


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("check",choices=("quality","routes","timings","life","compare","parity"))
    p.add_argument("runs",type=Path,nargs="+");args=p.parse_args()
    if args.check=="parity":
        assert len(args.runs)==2
        out=parity(args.runs)
    elif args.check=="compare":
        assert len(args.runs) in (2,3)
        out=compare(args.runs)
    else:
        f=globals()[args.check]
        out={d.name:f(d) for d in args.runs}
    print(json.dumps(out,indent=2,allow_nan=False))
