"""Cross-check repeated WebRay A/B trials at matched deterministic frame indices."""
import argparse
import json
from pathlib import Path
from statistics import median


def summarize(paths):
    reports=[json.loads((p/"summary.json").read_text()) for p in paths]
    fields=("probe_sha256","fixture","diagnostics","native_requested","warmup_frames","frames")
    if len(reports)<2 or any(any(r[k]!=reports[0][k] for k in fields) for r in reports):
        raise ValueError("Compare at least two matching same-binary same-scene trials")
    if reports[0]["diagnostics"]:
        raise ValueError("Use no-readback performance trials for timing comparison")
    timelines=[{r["frame"]:r for r in report["timeline"]} for report in reports]
    if any(t.keys()!=timelines[0].keys() for t in timelines):
        raise ValueError("Measured frame sets differ")
    # Keep whole-frame medians and the exact samples; the 38-stage total
    # includes temporal resolve, whereas the old trace subpass does not.
    frames=[]
    for frame in sorted(timelines[0]):
        frame_rows=[t[frame] for t in timelines]
        frames.append({"frame":frame,**{key:[r[key] for r in frame_rows] for key in
            ("fused_trace_ms","staged_38_ms","fused_whole_ms","staged_whole_ms")}})
    per_trial=[]
    for p,r,t in zip(paths,reports,timelines):
        per_trial.append({"run":p.name,"order":r["order"],
            **{key:median(row[key] for row in t.values()) for key in
               ("fused_trace_ms","staged_38_ms","fused_whole_ms","staged_whole_ms",
                "raygen_ms","traversal_all_ms","shading_all_ms","secondary_subset_ms")}})
    return {"probe_sha256":reports[0]["probe_sha256"],"fixture":reports[0]["fixture"],
            "per_trial_medians":per_trial,"matched_frames":frames}


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("trials",nargs="+",type=Path)
    print(json.dumps(summarize(p.parse_args().trials),indent=2))
