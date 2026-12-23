"""Recompute the SSRTGI P0.5 GPU acceptance from raw target dumps, not screenshots."""
import argparse
import csv
import json
from pathlib import Path
import numpy as np

def load(r, i, name):
    key = r / f"sample-{i:04d}-{name}"
    w, h, fmt = key.with_suffix(".meta").read_text().split()
    assert fmt == "Rgba16Float"
    return np.fromfile(key.with_suffix(".bin"), dtype="<f2").reshape(int(h), int(w), 4)

def rows(p):
    with open(p, encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))

def q(v):
    assert len(v) and np.isfinite(v).all()
    return dict(zip(["p50", "p95", "p99", "max"], np.quantile(v, [.5, .95, .99, 1]).round(6).tolist()))

def same_frame(dirs, i=3):
    frames=[int(rows(p/"frames.csv")[i]["source_frame"]) for p in dirs]
    assert len(set(frames)) == 1, frames
    return frames[0]

def routes(root,result):
    for mode in ("ssrtgi","ssrtgi_ycocg"):
        for spp in (1,8):
            dirs=[root/f"routes-{mode}-{spp}-{p}" for p in ("hybrid-routes","hybrid-results","hybrid-work")]
            if not all((p/"manifest.txt").exists() for p in dirs):continue
            frame=same_frame(dirs)
            loaded=[load(p,3,"fresh").astype(np.float32) for p in dirs]
            for a in loaded:
                assert np.isfinite(a).all() and (a>=0).all() and (a==np.rint(a)).all()
            sample,screen,disabled,closest=loaded[0].transpose(2,0,1)
            hits,misses,invalid,walks=loaded[1].transpose(2,0,1)
            nee,probes,refines,prunes=loaded[2].transpose(2,0,1)
            sums=lambda *vs:[int(np.sum(v,dtype=np.float64)) for v in vs]
            phases=[rows(p/"hybrid-status.csv") for p in dirs]
            states=[next(r for r in page if r["phase"]=="sample" and r["index"]=="3") for page in phases]
            assert all(s["route"] in ("Exact","Clipmap") and s["terrain"]=="true" for s in states),states
            assert np.all((sample==0)|(sample==spp)) and np.any(screen>0) and np.any(closest>0)
            violations={
                "unrouted_or_duplicate":int(np.count_nonzero(sample!=screen+disabled+closest)),
                "unaccounted_result":int(np.count_nonzero(hits+misses+invalid!=closest)),
                "walks_gt_closest":int(np.count_nonzero(walks>closest)),
                "invalid":int(np.sum(invalid,dtype=np.float64))}
            assert not any(violations.values()), (dirs, violations)
            assert int(nee.sum())>0
            result[dirs[0].name]={"source_frame":frame,"samples_screen_disabled_closest":sums(sample,screen,disabled,closest),
                "hit_miss_invalid_primary_walks":sums(hits,misses,invalid,walks),"nee_probes_exact_refinements_prunes":sums(nee,probes,refines,prunes),
                "violations":violations,"resident":states[0]["clip_pages"]}
    dirs=[root/f"no-distance-{p}" for p in ("hybrid-routes","hybrid-results")]
    if all((p/"manifest.txt").exists() for p in dirs):
        same_frame(dirs)
        a,b=[load(p,3,"fresh").astype(np.float32) for p in dirs]
        assert np.all(a[:,:,3]==0) and np.all(a[:,:,0]==a[:,:,1]+a[:,:,2])
        assert np.all(b==0) and np.any(a[:,:,2]>0)
        result["screen-only"]={"all_screen_disabled_calls":[int(x) for x in a.sum(axis=(0,1),dtype=np.float64)]}

    dirs=[root/f"fullcache-clip-{p}" for p in ("hybrid-routes","hybrid-results","hybrid-work")] + [root/"fullcache-exact-hybrid-work"]
    if all((d/"manifest.txt").exists() for d in dirs):
        frame=same_frame(dirs)
        a,b,c,e=[load(d,3,"fresh").astype(np.float32) for d in dirs]
        for x in (a,b,c,e):
            assert x.shape==(360,640,4) and np.isfinite(x).all()
            assert np.all((x>=0)&(x<=2048)&(x==np.rint(x))),"RGBA16F integer exact range exceeded"
        s,h,disabled,closest=a.transpose(2,0,1)
        pos,neg,invalid,walks=b.transpose(2,0,1)
        assert np.all((s==8)|(s==0)) and np.all(s==h+disabled+closest)
        assert np.all(closest==pos+neg) and not np.any(invalid) and np.array_equal(closest,walks)
        assert not np.any(e[:,:,1]) and not np.any(e[:,:,3]) and np.all(c[:,:,0]==e[:,:,0])
        assert all(next(r for r in rows(d/"hybrid-status.csv") if r["phase"]=="sample" and r["index"]=="3")["clip_pages"]=="12288" for d in dirs[:3])
        ints=lambda x:[int(z) for z in x.sum(axis=(0,1),dtype=np.float64)]
        result["fullcache-1440"]={"source_frame":frame,"size_gi":[640,360],"samples_screen_disabled_closest":ints(a),
            "hit_miss_invalid_primary_walks":ints(b),"nee_probes_exact_refinements_prunes":ints(c),
            "exact_only_nee_probes_refinements_prunes":ints(e),
            "counter_max_per_pixel":{k:x.max(axis=(0,1)).astype(int).tolist() for k,x in zip(("routes","results","clip_work","exact_work"),(a,b,c,e))}}

def colour(root,result):
    for mode in ("ssrtgi","ssrtgi_ycocg"):
        dirs=[root/f"colour-{mode}-{phase}-{p}" for phase in ("legacy","exact","clip") for p in ("off","hybrid-routes")]
        if not all((p/"manifest.txt").exists() for p in dirs):continue
        frame=same_frame(dirs)
        images,masks={},{}
        for j,phase in enumerate(("legacy","exact","clip")):
            images[phase]=load(dirs[j*2],3,"fresh")
            masks[phase]=load(dirs[j*2+1],3,"fresh")[:,:,1]==1
        assert np.array_equal(masks["legacy"],masks["exact"]) and np.array_equal(masks["legacy"],masks["clip"])
        mask=masks["legacy"]
        assert mask.any()
        masked={p:int(np.count_nonzero(np.any(images[p][mask].view("u2")!=images["legacy"][mask].view("u2"),axis=1))) for p in ("exact","clip")}
        assert sum(masked.values())==0,("screen_hit_colour_mismatches",masked)
        d=np.max(np.abs(images["clip"].astype(np.float32)-images["exact"].astype(np.float32)),axis=2)
        assert np.all(np.isfinite(d))
        result[f"colour-{mode}"]={"source_frame":frame,"screen_receivers":int(mask.sum()),"screen_mismatches":masked,"clip_vs_exact_all_changed":int(np.count_nonzero(d)),"clip_vs_exact_max":float(d.max()),
            "hybrid_vs_legacy_offscreen_changed":int(np.count_nonzero(np.any(images["exact"][~mask]!=images["legacy"][~mask],axis=1)))}
    dirs=[root/f"colour-{mode}-exact-off" for mode in ("ssrtgi","ssrtgi_ycocg")]
    if all((p/"manifest.txt").exists() for p in dirs):
        same_frame(dirs)
        a,b=[load(p,3,"fresh") for p in dirs]
        diff=int(np.count_nonzero(np.any(a.view("u2")!=b.view("u2"),axis=2)))
        assert diff==0,("mode-dependent raw trace",diff)
        result["rgb_ycocg_fresh_parity"]={"receivers":int(a.shape[0]*a.shape[1]),"mismatches":diff}

def life(root,result):
    for mode in ("ssrtgi","ssrtgi_ycocg"):
        d=root/f"life-ready-{mode}"
        if not (d/"manifest.txt").exists():continue
        diag=[r for r in rows(d/"hybrid-status.csv") if r["phase"]=="sample"]
        checks=[]; trans=[]; prev=None
        for r in diag:
            i=int(r["index"]); a=load(d,i,"resolved")[:,:,3].astype(np.float32)
            pos=a[a>0]; assert len(pos)>0 and np.isfinite(a).all()
            one=int(np.count_nonzero(pos==1)); retained=int(np.count_nonzero(pos>1)); reset=r["source_history_reset"]=="true"
            if reset or i in (71,77):
                assert np.max(pos)<=1.00001,(i,r,"stale history",np.max(pos))
            state=r["route"]+":"+r["source_generation"]
            if state!=prev or reset:trans.append((i,state,reset,one,retained))
            prev=state
            checks.append({"i":i,"phase":state,"reset":reset,"pages":int(r["clip_pages"]),"fresh":one,"retained":retained,"max":float(np.max(pos))})
        assert any(z["phase"].startswith("LegacyPending") for z in checks),("pending not captured",trans)
        assert any(z["phase"].startswith(("Exact","Clipmap")) and z["reset"] for z in checks)
        assert any(z["retained"]>0 and not z["reset"] and 65<=z["i"]<=68 for z in checks),("motion",checks[65:69])
        assert all(not z["reset"] for z in checks if 65<=z["i"]<=68)
        keep=[(a,b) for a,b in zip(checks,checks[1:]) if b["pages"]>a["pages"] and a["phase"]==b["phase"] and b["phase"].startswith("Clipmap") and not b["reset"] and b["retained"]>0]
        assert keep,("all residency changes killed history",trans)
        result[d.name]={"transitions_index_phase_reset_fresh_retained":trans,"residency_growth_retained_frames":len(keep),"pan_frames":checks[65:69],"cut":checks[71],"cut_back":checks[77]}

    for mode in ("ssrtgi","ssrtgi_ycocg"):
        d=root/f"accel-ready-{mode}"
        if not (d/"manifest.txt").exists():continue
        diag=[r for r in rows(d/"hybrid-status.csv") if r["phase"]=="sample"]
        switches=[];old=None
        for r in diag:
            i=int(r["index"])
            conf=load(d,i,"resolved")[:,:,3].astype(np.float32)
            if r["route"]!=old:switches.append([i,r["route"],int(np.count_nonzero(conf>1))])
            assert r["source_history_reset"]=="false" and np.any(conf>1),(mode,i,r)
            assert r["route"] in ("Exact","Clipmap"),(mode,i,r)
            old=r["route"]
        assert [x[1] for x in switches]==["Exact","Clipmap","Exact","Clipmap"],(mode,switches)
        result[d.name]={"transitions_with_preserved_history":switches,"all_frames_retained":len(diag)}

    for mode in ("ssrtgi","ssrtgi_ycocg"):
        d=root/f"motion-ready-{mode}"
        if not (d/"manifest.txt").exists():continue
        diag=[r for r in rows(d/"hybrid-status.csv") if r["phase"]=="sample"]
        measures=[]
        for r in diag:
            i=int(r["index"])
            conf=load(d,i,"resolved")[:,:,3].astype(np.float32)
            assert r["route"]=="Clipmap" and r["source_history_reset"]=="false"
            reuse=int(np.count_nonzero(conf>1))
            if i in (3,4,5,6): assert reuse>0
            if i in (10,15): assert np.max(conf)<=1
            if i in (3,4,5,6,10,15):measures.append([i,int(np.count_nonzero(conf>0)),reuse,float(np.max(conf))])
        result[d.name]={"pan_and_cut_index_receivers_reused_max_confidence":measures}

def timing(root,result):
    for d in sorted(root.glob("steady-*"))+sorted(root.glob("filling-*")):
        if not (d/"manifest.txt").exists():continue
        frame=rows(d/"frames.csv"); data=rows(d/"passes.csv")
        ids=[int(f["source_frame"]) for f in frame]; R={}
        for p in data:
            t=R.setdefault(int(p["source_frame"]),{})
            name=p["pass"]
            t[name]=t.get(name,0)+float(p["ms"])
        assert all(i in R and "gi trace" in R[i] for i in ids),(d,len(R),len(ids))
        groups={name:q([R[i].get(name,0) for i in ids]) for name in ("gi trace","gi RGB temporal","gi YCoCg temporal","gi YCoCg reconstruct","gi apply","gi world cascade update","gi ambient cube update") if any(name in R[i] for i in ids)}
        stage=[sum(v for k,v in R[i].items() if k.startswith("gi ") and k!="gi apply") for i in ids]
        trace=[R[i]["gi trace"] for i in ids]
        states=[r for r in rows(d/"hybrid-status.csv") if r["phase"]=="sample"]
        if d.name.startswith('steady') and '-clip-' in d.name:
            assert all(r["route"]=="Clipmap" and int(r["clip_pending"])==0 and int(r["clip_pages"])==12288 for r in states),(d,states[0],states[-1])
        result[d.name]={"n":len(ids),"first":min(ids),"last":max(ids),"passes_gpu_ms":groups,"gi_stage_without_apply":q(stage),
            "graph_gpu_ms":q([float(r["graph_gpu_ms"]) for r in frame]),"route":sorted({r["route"] for r in states}),
            "resident_range":[min(int(r["clip_pages"]) for r in states),max(int(r["clip_pages"]) for r in states)]}
        if d.name.startswith("filling"):
            result[d.name]["states"]={}
            for route in sorted(set(r["route"] for r in states)):
                subset=[int(r["index"]) for r in states if r["route"]==route]
                ranks=[states[j] for j in subset]
                result[d.name]["states"][route]={"n":len(subset),"first_sample":min(subset),"last_sample":max(subset),
                    "gi_trace":q([trace[j] for j in subset]),
                    "world_gpu":q([float(frame[j]["graph_gpu_ms"]) for j in subset]),
                    "pages_first_last":[int(ranks[0]["clip_pages"]),int(ranks[-1]["clip_pages"])]}
        if (d/"clipmap-gpu.csv").exists():
            cost=[float(i["update_gpu_ms"]) for i in rows(d/"clipmap-gpu.csv") if i["encoded"]=="true"]
            if cost:result[d.name]["clipmap_update_gpu_ms"]=q(cost)

def control(root,result):
    paths=[root/f"cornell-oracle-paths-{i}" for i in (0,1)]
    route=[root/f"cornell-oracle-hybrid-routes-{i}" for i in (0,1)]
    for mode in ("ssrtgi","ssrtgi_ycocg","directional_sh"):
        dirs=[root/f"cornell-{mode}-{i}" for i in (0,1)]
        if not all((p/"manifest.txt").exists() for p in dirs):continue
        frame=same_frame(dirs)
        if mode!="directional_sh":
            if not all((p/"manifest.txt").exists() for p in paths+route):continue
            same_frame(dirs+paths+route)
            ids0,ids1=[load(p,3,"fresh") for p in paths]
            r0,r1=[load(p,3,"fresh") for p in route]
            screen=r0[:,:,1]>0;world=r1[:,:,3]>0
            assert np.array_equal(screen,r1[:,:,1]>0) and np.array_equal(ids0[:,:,0],ids1[:,:,0])
            assert np.array_equal(ids0[:,:,2:],ids1[:,:,2:])
            for k in ("fresh","resolved"):
                a,b=[load(p,3,k) for p in dirs]
                d=np.abs(a.astype(np.float32)-b.astype(np.float32))
                changed=np.any(a.view("u2")!=b.view("u2"),axis=2)
                assert np.isfinite(d).all() and np.all(a[:,:,3]==b[:,:,3])
                out={"source_frame":frame,"changed":int(changed.sum()),"texels":int(a.shape[0]*a.shape[1]),
                     "max_rgb":float(d[:,:,:3].max()),"changed_confidence":0}
                if k=="fresh":
                    # The exact representation deliberately changes inside/grazing
                    # proxy hits and bounded NEE, not the original screen trace.
                    assert not np.any(changed & ~world)
                    assert np.all(ids0[:,:,0][changed]==3) and np.all(ids1[:,:,0][changed]==3)
                    yy,xx=np.where(changed)
                    out.update(screen_total=int(screen.sum()),screen_changed=0,world_total=int(world.sum()),
                        affected_xy=[[int(x),int(y)] for y,x in zip(yy,xx)],
                        legacy_shadow_calls=ids0[:,:,1][changed].astype(int).tolist(),
                        hybrid_shadow_calls=ids1[:,:,1][changed].astype(int).tolist())
                result[f"cornell-{mode}-{k}"]=out
        else:
            for filename in (f"{frame:04d}-gi_irradiance.bin",f"{frame:04d}-gi_applied.bin",f"{frame:04d}-depth.bin","final.png"):
                assert (dirs[0]/filename).read_bytes()==(dirs[1]/filename).read_bytes(),filename
            result["cornell-directional_sh"]={"source_frame":frame,"bit_exact":["GI","applied","depth","final"]}
    dirs=[root/"cornell-ssrtgi-1",root/"cornell-exact-clip-off"]
    if all((d/"manifest.txt").exists() for d in dirs):
        frame=same_frame(dirs)
        for k in ("fresh","resolved"):
            a,b=[load(p,3,k) for p in dirs]
            assert np.array_equal(a.view("u2"),b.view("u2")),(k,"cache changed no-terrain image")
        result["cornell-no-terrain-acceleration"]={"source_frame":frame,"bit_exact":["fresh","resolved"]}

if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("root",type=Path);p.add_argument("--out",type=Path)
    p.add_argument("--only",choices=("routes","colour","life","control","timing"))
    args=p.parse_args(); result={}
    for t in (routes,colour,life,control,timing):
        if not args.only or args.only==t.__name__:t(args.root,result)
    data=json.dumps(result,indent=2,ensure_ascii=False)
    if args.out:args.out.write_text(data+"\n",encoding="utf-8")
    print(data)
