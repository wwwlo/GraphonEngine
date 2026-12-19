# WebRay: detailed GPU profiler

WebRay is the G-buffer diffuse GI mode (`GiMode::Webray`), not the separate
camera `DebugView::PathTrace` wavefront renderer. In a normal frame the four
hemisphere paths, including their bounces, execute in one `pathtrace trace`
compute dispatch. Timestamp queries **cannot** split time within that dispatch.

Set `GRAPHON_WEBRAY_PROFILE=1` **before launching** and enable **GPU** in the
profiler. Use WebRay GI or the Indirect view, not the camera PathTrace view.
The diagnostic replaces the fused trace with real compute passes whose output
goes to the same denoiser and temporal accumulator. Per-pixel RNG state carries
through all bounces and paths; path 1 is generated after path 0 completes. It
does not estimate the cost of the fused shader by subtraction or by CPU time.

| GPU interval(s) per frame | Includes |
| --- | --- |
| 4 × `WebRay raygen path N` | Read G-buffer and generate path N; for N>0 also sum the preceding path. |
| 16 × `WebRay traversal path N bounce B` | Closest-hit query on the selected backend, including material/alpha work inside that query and writing the hit. |
| 16 × `WebRay shading path N bounce B` | Read hit, evaluate lighting, **including NEE shadow queries**, scatter or terminate the path; write continuation. |
| `WebRay sample reduction` | Sum the last path, divide by the number of paths, apply receiver albedo, sanitize and write normal raw HDR samples. |
| `WebRay accumulation` | Original `cs_resolve` temporal/history pass. |

Bounce 0 is the first **indirect** intersection; bounces 1–3 are secondary.
Their sum is a subtotal, **not an extra interval** to add to traversal and
shading. Empty/inactive pixels cost an early-out; elapsed times are not active
ray counts. Filter, post and depth history are separate. The 38 timestamps
are unique begin/end *pairs*. The default query budget is 256 pairs for the
entire frame; if all 38 cannot be reserved atomically, there is no breakdown.

Scratch is 80 + 96 bytes/pixel in two GPU storage buffers (154.69 MiB total at
1280×720, no extra readback). It is lazily allocated by the diagnostic path
and kept for subsequent frames until resize/replacement or renderer teardown. Both
individual bindings must fit the device limit and combined scratch must be
≤256 MiB. Disabled/unsupported queries, incompatible modes (adaptive GI,
transport reuse, isolated path audit), unsupported pipelines and out-of-budget
targets fall back to the original fused path, **without inventing substage
times**. The frame report explains the fallback. No such scratch/pipelines
are allocated with the flag off.

## Reproduce

From the GraphonEngine root in PowerShell, using a current Debug build and a
fresh directory for each run, with no inherited GRAPHON/TRANSPORT overrides:

```powershell
$env:TRANSPORT_WARM='8'; $env:TRANSPORT_FRAMES='16'
$env:GRAPHON_TRANSPORT_DIAGNOSTICS='1'
$env:GRAPHON_WEBRAY_PROFILE='0'
.\target\debug\transport_scene_probe.exe cornell static output\wr-base
$env:GRAPHON_WEBRAY_PROFILE='1'
.\target\debug\transport_scene_probe.exe cornell static output\wr-split
py scripts\webray_profile_report.py output\wr-split --reference output\wr-base
```

For an automated matched run (input hashes, one process at a time, writes
`summary.json` only if all timestamp and manifest checks pass):

```powershell
py scripts/webray_profile_run.py cornell output/wr-cornell --diagnostics
py scripts/webray_profile_run.py terrain output/wr-terrain-perf --reverse
```

Use `cornell-tri` to exercise software triangle queries or `terrain` for the
saved `test_terrain` camera. The probe enables GPU queries explicitly. The
report refuses to aggregate partial or duplicate frames and checks matching
input manifests and nonzero reference radiance for fidelity runs. For isolated
performance runs use `GRAPHON_TRANSPORT_DIAGNOSTICS=0`, omit `--reference`,
and retain the fused timings separately; extra scratch traffic and dispatches
mean these numbers are **not** an overhead-free decomposition or a speedup of
the original megakernel. Hardware parity evidence: [RTX 4070 Ti](webray_profile_acceptance/README.md).
