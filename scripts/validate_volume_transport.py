"""Validate authored-volume transport captures from scripts/transport_ab.ps1.
Standard library only. Run for each cornell-volume -Change scenario with -Feature volume -Diagnostics.
"""
import argparse
import json
import math
from pathlib import Path
import struct


def data(root, frame, label):
    path = root / f"{frame}-{label}.bin"
    return path.read_bytes()


def depth_matches(witness, bits):
    if bits > 0x3F800000:
        return False
    mode, threshold = witness >> 30, witness & 0x3FFFFFFF
    if mode == 0:
        return bits == threshold
    if mode == 1:
        return bits >= threshold
    if mode == 2:
        return bits <= threshold
    return witness == 0xC0000000


def compare(root, case):
    runs = [root / f"trial-1-mode-{m}" for m in (0, 1)]
    observed = [sorted(p.name.split("-")[0] for p in r.glob("*-fogged.bin")) for r in runs]
    if observed[0] != observed[1] or len(observed[0]) != 3:
        raise ValueError(f"expected matching pre-change, change and post-change frames, got {observed}")
    report = {}
    negative = case in ("dynamic", "shadow")
    rekey = case in ("medium", "light", "cut", "sky")
    for pos, frame in enumerate(observed[0]):
        entry = {}
        for label in ("fogged", "fog_reactive_mask"):
            a, b = [data(r, frame, label) for r in runs]
            if len(a) != len(b) or not a:
                raise ValueError(f"{frame} {label}: invalid bytes")
            if a != b:
                raise ValueError(f"{frame} {label}: changed {sum(x!=y for x,y in zip(a,b))} bytes")
            entry[label + "_identical"] = True
        current_mask = data(runs[0], frame, "fog_reactive_mask")
        entry["reactive_nonzero"] = sum(x != 0 for x in current_mask)
        if case in ("dynamic", "shadow", "overlap") and not entry["reactive_nonzero"]:
            raise ValueError(f"{frame}: negative/overlap control has no visible smoke")
        static_off = root.parent / "static" / "trial-1-mode-0"
        if pos == 2 and case in ("light","medium","cut","dynamic","shadow","sky","overlap") and (static_off/f"{frame}-fogged.bin").exists():
            mask0 = data(static_off,frame,"fog_reactive_mask")
            fg0,fg1 = data(static_off,frame,"fogged"),data(runs[0],frame,"fogged")
            stride = len(fg1) // len(current_mask)
            if not stride or len(fg1) != stride * len(current_mask):
                raise ValueError(f"{frame}: invalid HDR stride")
            delta = sum(fg0[i:i+stride] != fg1[i:i+stride] for i in range(0,len(fg1),stride))
            entry["changed_fogged_vs_static"] = delta
            entry["changed_mask_vs_static"] = sum(a != b for a,b in zip(current_mask,mask0))
            if case in ("light","medium","cut","dynamic","sky","overlap") and not delta:
                raise ValueError(f"{case}: stimulus had no effect on fogged")
            if case in ("medium","cut","dynamic","overlap") and not entry["changed_mask_vs_static"]:
                raise ValueError(f"{case}: stimulus did not change opacity")
        record = runs[1] / f"{frame}-volume_segment.bin"
        if not record.exists():
            if not (negative or rekey and pos == 1):
                raise ValueError(f"{frame}: eligible segment did not run")
            entry["mode"] = "reference"
        else:
            if negative or rekey and pos == 1:
                raise ValueError(f"{frame}: reused uncertified or invalidated segment")
            values = list(struct.iter_unpack("<4f", record.read_bytes()))
            witnesses = list(struct.iter_unpack("<II", data(runs[1], frame, "volume_witness")))
            depth = [row[0] for row in struct.iter_unpack("<I", data(runs[1], frame, "depth"))]
            if not (len(depth) == len(values) == len(witnesses)):
                raise ValueError("depth layout mismatch")
            epochs = {w[1] for w in witnesses}
            if len(epochs) != 1 or 0 in epochs:
                raise ValueError(f"missing generation certificate: {epochs}")
            if not all(math.isfinite(x) for pixel in values for x in pixel):
                raise ValueError("nonfinite transfer")
            if any(not (0 <= p[3] <= 1) for p in values):
                raise ValueError("nonphysical opacity")
            bright = sum(any(x > 0 for x in p[:3]) for p in values)
            max_alpha = max(p[3] for p in values)
            if not bright or (case == "zero" and max_alpha != 0) or (case == "thick" and max_alpha < 0.98):
                raise ValueError(f"{frame}: missing expected medium signal ({bright=}, {max_alpha=})")
            reused = [depth_matches(w[0], d) for w, d in zip(witnesses, depth)]
            misses = len(values) - sum(reused)
            accepted_bright = sum(ok and any(x > 0 for x in p[:3]) for ok,p in zip(reused,values))
            classes = [sum(w[0] >> 30 == n for w in witnesses) for n in range(4)]
            entry.update(mode="replay", epoch=next(iter(epochs)), emitting_pixels=bright,
                         max_opacity=max_alpha, depth_misses=misses, pixels=len(values),
                         accepted_emitting=accepted_bright, certificate_counts=classes,
                         sky_pixels=sum(d == 0x3f800000 for d in depth))
            if case == "occluder" and pos == 1 and not misses:
                raise ValueError("moving occluder caused no depth rejection")
            if case == "occluder" and pos == 2:
                # The static case at the *same* jitter phase distinguishes actual
                # moving-geometry rejection from routine TAA depth differences.
                static = root.parent / "static" / "trial-1-mode-0"
                if (static / f"{frame}-depth.bin").exists():
                    other = [r[0] for r in struct.iter_unpack("<I", data(static,frame,"depth"))]
                    changed = sum(a != b for a,b in zip(other,depth))
                    extra = sum(depth_matches(w[0], a) and not ok
                                for w,a,ok in zip(witnesses,other,reused))
                    m0,m1 = data(static,frame,"fog_reactive_mask"),data(runs[0],frame,"fog_reactive_mask")
                    mask_delta = sum(a != b for a,b in zip(m0,m1))
                    if not (changed and extra and mask_delta):
                        raise ValueError(f"unexercised moving depth: {changed=} {extra=} {mask_delta=}")
                    entry.update(geometry_depth_changes=changed,geometry_extra_rejects=extra,
                                 geometry_reactive_changes=mask_delta)
        report[frame] = entry
    if rekey:
        first,last=[report[f] for f in (observed[0][0],observed[0][-1])]
        if first.get("epoch")==last.get("epoch"):
            raise ValueError("generation did not change")
    return report


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("directory", type=Path)
    p.add_argument("case", choices="static medium zero thick light sky cut occluder dynamic shadow overlap".split())
    a = p.parse_args()
    print(json.dumps(compare(a.directory, a.case), indent=2))
