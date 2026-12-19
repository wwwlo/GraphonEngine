"""Report frozen-camera runs (Python 3, numpy, Pillow); never infer a VRAM delta from bpp."""
import argparse
import csv
import hashlib
import ast
import shutil
import pathlib
import re
from collections import defaultdict

import numpy as np
from PIL import Image


def table(path, rows):
    if not rows:
        return
    with path.open("w", newline="", encoding="utf-8") as file:
        writer=csv.DictWriter(file, fieldnames=rows[0])
        writer.writeheader()
        writer.writerows(rows)


def records(path):
    if not path.exists():
        return []
    with path.open(encoding="utf-8-sig", newline="") as file:
        return list(csv.DictReader(file))


def stats(values):
    data=np.asarray(values,dtype=float)
    return dict(n=len(data),p50=float(np.percentile(data,50)),p95=float(np.percentile(data,95)),mean=float(np.mean(data)))


parser=argparse.ArgumentParser()
parser.add_argument("input",type=pathlib.Path)
parser.add_argument("output",type=pathlib.Path)
args=parser.parse_args()
args.output.mkdir(exist_ok=True,parents=True)
frames, by_mode, passes, mems, captures=[],defaultdict(list),defaultdict(list),[],{}
raw_frames, raw_pass, raw_wddm, planes, descriptors=[],[],[],[],[]
for d in sorted(args.input.glob("trial-*")):
    _,trial,mode=d.name.split("-")
    if not (d/"frame.png").exists():
        continue
    captures[(trial,mode)]=d/"frame.png"
    f=records(d/"frames.csv")
    raw_frames.extend(dict(trial=trial,mode=mode,**row) for row in f)
    times=[float(row["ms"]) for row in f]
    frames.append(dict(trial=trial,mode=mode,**stats(times)));by_mode[mode].extend(times)
    per_frame=defaultdict(float)
    for row in records(d/"passes.csv"):
        key=(int(row["gpu_frame"]),row["stage"],row["pass"])
        per_frame[key]+=float(row["ms"]) # preserve total cost of repeated labels within a stage
    for (n,stage,p),ms in per_frame.items():
        raw_pass.append(dict(trial=trial,mode=mode,gpu_frame=n,stage=stage,kind=p,ms=ms))
        passes[mode,stage,p].append(ms)
    counts=defaultdict(float)
    phases=defaultdict(lambda:defaultdict(float))
    external_3d={}
    instances=set()
    for r in records(d/"wddm.csv"):
        # Retain exact adapter/physical node instance names in raw WDDM samples.
        if r.get("other_3d_peak_pct"):
            r["other_3d_peak_pct"]=float(r["other_3d_peak_pct"].replace(",",".")) # Windows culture
            if r.get("phase")=="render": external_3d[r["utc"]]=r["other_3d_peak_pct"]
        raw_wddm.append(dict(trial=trial,mode=mode,**r));counts[r["utc"]]+=float(r["dedicated_bytes"]);instances.add(r["instance"])
        phases[r.get("phase","unknown")][r["utc"]]+=float(r["dedicated_bytes"])
    log=(d/"stdout.log").read_text(encoding="utf-8-sig",errors="replace")
    for text in log.splitlines():
        if text.startswith("PLANE "):
            match=re.match(r"^PLANE id=(\d+) name=(\S+) (?:format=(\w+) srgb=(true|false)|scalar=(\w+)) mip_bytes=(\[[^]]+\]) bytes=(\d+)$",text)
            if not match: raise ValueError(f"unrecognized plane: {text}")
            ident,name,bc,srgb,scalar,sizes,total=match.groups()
            sizes=ast.literal_eval(sizes)
            assert len(sizes)==12 and sum(sizes)==int(total)
            for i,n in enumerate(sizes):
                planes.append(dict(trial=trial,mode=mode,id=ident,name=name,format=bc or scalar,srgb=srgb or "false",mip=i,width=max(1,2048>>i),height=max(1,1024>>i),bytes=n))
        elif text.startswith(("PRIMARY ","COMPANION ")):
            kind,ident,slot,layer,packed,mips=re.match(r"^(PRIMARY|COMPANION) id=(\d+) GpuTextureDescriptor \{ slot_plus_one: (\d+), layer: (\d+), format: (\d+), mips: (\d+) \}",text).groups()
            packed=int(packed)
            descriptors.append(dict(trial=trial,mode=mode,plane=kind,id=ident,slot_plus_one=slot,pool_layer=layer,format_code=packed&255,companion_id=(packed&0x7fffff00)>>8 if packed>>31 else "",mips=mips))
    line=next(x for x in log.splitlines() if x.startswith("MEMORY "))
    nums=dict((key,int(num)) for key,num in re.findall(r"(\w+)[:=]\s*(\d+)",line))
    mems.append(dict(trial=trial,mode=mode,**nums,wddm_samples=len(counts),wddm_p50_bytes=np.median(list(counts.values())) if counts else "",wddm_peak_bytes=max(counts.values()) if counts else "",other_3d_render_p50_pct=float(np.median(list(external_3d.values()))) if external_3d else "",other_3d_render_peak_pct=max(external_3d.values()) if external_3d else "",wddm_instances=";".join(sorted(instances)),**{f"wddm_{p}_p50_bytes":np.median(list(phases[p].values())) if phases[p] else "" for p in ("pre","render","post")}))
for mode,values in by_mode.items():
    frames.append(dict(trial="all",mode=mode,**stats(values)))
table(args.output/"frames.csv",frames);table(args.output/"timestamp-frames.csv",raw_frames)
table(args.output/"passes.csv",[dict(mode=m,stage=s,kind=p,**stats(v)) for (m,s,p),v in passes.items()])
table(args.output/"timestamp-passes.csv",raw_pass);table(args.output/"residency.csv",mems);table(args.output/"wddm.csv",raw_wddm)
# Comparing slot numbers would spuriously flag native-pool reordering. Compare
# actual typed route per *other* asset, not the global native slot count alone.
baseline=records(args.input/"trial-1-bc7"/"other-descriptors.csv")
table(args.output/"planes-by-mip.csv",planes);table(args.output/"native-descriptors.csv",descriptors)
if (args.input/"inputs.csv").exists(): shutil.copyfile(args.input/"inputs.csv",args.output/"inputs.csv")
if baseline:
    table(args.output/"other-descriptors-bc7.csv",baseline)
    def signature(rows):
        return {(r["role"],r["name"]):(r["route"],r["format"],r["mips"]) for r in rows}
    base=signature(baseline)
    route_diffs=[]
    for trial,mode in captures:
        candidate=signature(records(args.input/f"trial-{trial}-{mode}"/"other-descriptors.csv"))
        for k in sorted(base.keys()|candidate.keys()):
            if base.get(k)!=candidate.get(k):
                route_diffs.append(dict(trial=trial,mode=mode,role=k[0],name=k[1],bc7=base.get(k),candidate=candidate.get(k)))
    if route_diffs: table(args.output/"other-route-differences.csv",route_diffs)
    print(f"Other descriptors compared: {len(base)}; changed rows vs BC7: {len(route_diffs)}")
if ("1","ref") not in captures or ("1","key") not in captures: exit(0)
rgb=lambda p: np.asarray(Image.open(p).convert("RGB")).astype(np.int16)
ref=rgb(captures["1","ref"])
key=rgb(captures["1","key"])
# The key changes ONLY grass RGB to magenta, not alpha/mips/geometry. Reject
# differences no stronger than same-material, same-frame repeat variability.
refnoise=np.zeros(ref.shape[:2],dtype=int)
for (trial,mode),path in captures.items():
    if mode=="ref": refnoise=np.maximum(refnoise,np.max(np.abs(rgb(path)-ref),axis=2))
dk=key-ref
chroma=dk[:,:,0]+dk[:,:,2]-2*dk[:,:,1]
mask=(np.max(np.abs(dk),axis=2)>np.maximum(8,3*refnoise))&(chroma>16)
Image.fromarray(np.uint8(mask)*255).save(args.output/"grass-affected-mask.png")
def linear(img):
    y=img.astype(float)/255.
    return np.where(y<=.04045,y/12.92,((y+.055)/1.055)**2.4)
slin=linear(ref)
q=[]
for (trial,mode),path in captures.items():
    im=rgb(path)
    dl=linear(im)-slin
    for roi,m in (("all",np.ones(mask.shape,dtype=bool)),("grass_keyed",mask)):
        v=dl[m];count=int(m.sum())
        q.append(dict(trial=trial,mode=mode,region=roi,pixels=count,image_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
            changed_pixels=int(np.count_nonzero(np.any(im[m]!=ref[m],axis=1))),
            rgb_rmse=float(np.sqrt(np.mean(v**2))) if count else "",g_rmse=float(np.sqrt(np.mean(v[:,1]**2))) if count else "",g_mae=float(np.mean(np.abs(v[:,1]))) if count else ""))
table(args.output/"screen-quality.csv",q)
print(f"grass-keyed {mask.sum()} / {mask.size} pixels; repeat-reference peak difference {refnoise.max()} (display sRGB8)")
if not mask.any():raise SystemExit("No grass contribution proven for this camera")

# Contact sheet uses the identical rect in each capture. Labels outside image.
from PIL import ImageDraw
modes=[m for m in ("ref","bc7","ga12","ga24") if ("1",m) in captures]
if len(modes)==4:
    cell_w,cell_h=320,180
    preview=Image.new("RGB",(4*cell_w,2*(cell_h+22)),"black")
    draw=ImageDraw.Draw(preview)
    for col,mode in enumerate(modes):
        im=Image.open(captures["1",mode]).convert("RGB")
        preview.paste(im.resize((cell_w,cell_h),Image.Resampling.LANCZOS),(col*cell_w,22))
        crop=(480,380,800,560) # exact 320x180 source pixel region; never pick a different crop per codec
        preview.paste(im.crop(crop),(col*cell_w,cell_h+44))
        draw.text((col*cell_w+6,3),mode.upper(),fill="white")
        draw.text((col*cell_w+6,cell_h+26),"1:1 crop (480,380)-(800,560)",fill="white")
    preview.save(args.output/"one-camera.png")
