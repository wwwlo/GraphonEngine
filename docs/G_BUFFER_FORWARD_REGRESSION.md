
# G-buffer + Forward Lit: FPS and pacing follow-up

## Production decision

The default is back to **LessEqual**. The guarded fill-matched Equal path is
available only with `GRAPHON_FORWARD_EXACT_DEPTH=1` (File → Settings →
Advanced, or the launch environment, then restart). Default OFF short-circuits
both the additional render pipeline creation and the per-frame eligibility
scan. It leaves the original lit/fill vertex and fragment shaders and order,
texture quality, presentation mode, queue depth, encoder setting, and
the profiler UI unchanged.

Equal still saves GPU time, but the improvement from a single GPU pass did
not produce a repeatable frame-pacing and displayed-FPS win in the relevant
editor conditions. This change removes the new default risk; it does not
claim to fix every CPU hitch on the original LessEqual path.

## Reproduction scope

The user CSV in `artifacts/profiler_history.csv` last changed on **19 December
2026, 19:50:59 local**, before this change. It is not a trace of the reported
regression. Its 300 samples measure Present p50/p95/p99 8.303/8.822/9.260 ms.
No new user-process trace was present. A copy of the latest saved settings
(20 December, 10:37 local) was used to reproduce the editor state without
changing the user files.

RTX 4070 Ti / Vulkan, `test_terrain.ges`, the saved free-camera pose
(97.895355, 3.0699809, −44.24445), not bookmark 1. Maximized windowed,
effective 2560×1397, scale 1, GI/TAA off, floating profiler shown, 8 parallel
encoding ranges, Immediate at 144 Hz, three swapchain images, latency 2.
Async Compute was requested in the profile, but all samples actually used
the graphics path (no native compute split, one submit). The startup/window
sequence and input state were the same within each pair; an active selection
from the user's unsaved session could not be established.

One Debug instrumentation binary selected either the original LessEqual
pipeline or the guarded Equal pipeline. The selected draw counts were
verified in the capture: 0 or **39 Equal draw ranges in every sampled frame**.
Two reversed 600-frame pairs had GPU timestamps off, to avoid profiling
overhead, and 600/600 unique app-to-PresentMon QPC matches per case. All were
focused and Composed: Flip. No system or NVIDIA/DWM settings were changed.
The frames were acquired after the same startup sequence and warmup.

## Reversed app and display comparisons, timings OFF

| Pair | Path | App FPS | Present app p50/p95/p99, ms | Adjacent abs Δ p50/p95/max, ms | App 1% low FPS | Displayed FPS | Shown / dropped | Display p99, ms |
|---|---|---:|---|---|---:|---:|---:|---:|
| AB | LessEqual | 120.21 | 8.226 / 11.022 / 11.953 | 2.688 / 5.204 / 6.85 | 79.18 | 117.13 | 585 / 15 | 13.903 |
| AB | Equal | 116.28 | 7.683 / 10.975 / 48.756 | 2.425 / 5.589 / 54.55 | 17.62 | 111.25 | 575 / 25 | 48.625 |
| BA | LessEqual | 113.20 | 8.186 / 11.880 / 15.650 | 3.044 / 6.381 / 53.07 | 18.40 | 112.91 | 593 / 7 | 20.832 |
| BA | Equal | 124.18 | 7.756 / 10.809 / 11.605 | 2.301 / 5.078 / 51.39 | 31.39 | 120.56 | 582 / 18 | 13.907 |

The AB pair reproduced the complaint. The reverse order did **not** repeat
the FPS/p99 regression. It did again show the shorter median app frame,
and more frames dropped by the compositor, without a new queue. The AB
median Present-to-display decreased from 20.38 to 19.49 ms; BA median from
20.80 to 19.68 ms. These are ETW timing measurements, not input-to-photon.

When measured separately with dense GPU timestamps (600/600 covered per
case), the G-buffer + Forward Lit median went **2.256 → 1.741 ms** and
**2.221 → 1.741 ms**. Measured frame GPU span went **8.309 → 7.659 ms**
and **8.182 → 7.651 ms**. The end-marker p99 stayed variable
(10.30→10.75 / 50.64→53.76 ms). A shorter GPU span did not remove the
CPU-side gaps between frames.

## Encoder hitch and UI controls

- In the OFF captures, CPU encode spikes ≥16 ms occurred 0/6 times with
  LessEqual and 10/3 times with Equal. Available per-range spike rows all
  had maximum wall duration in **encoder.finish of range 0, on the render
  thread**. This range contains culling, initial depth and shadow work,
  not G-buffer or Forward Lit. Startup and GPU counters were not required
  for the spikes. Several frames also had long range 5/6 finishes.
- The first AB spike for Equal (frame 476) was 60.78 ms Present interval,
  57.82 ms CPU encode and 55.24 ms max encoder finish. Total prepare
  was 2.38 ms, longest individually recorded stage ~0.05 ms, join 0.012 ms,
  Acquire 1.72 ms. Win32 Acquire p95 *fell* in both Exact runs, 2.69→1.95
  and 2.86→1.94 ms; it does not account for the stalls.
- Dense diagnostic cycles on the render thread were ~20–21 million in
  a normal encode, and **160–222 million** in the spikes across *both*
  paths. These counts include user and kernel execution, and are not
  converted to elapsed time. They rule out a purely descheduled/asleep
  interval as the whole explanation, but do not distinguish useful CPU
  work from active spinning. [Microsoft: QueryThreadCycleTime](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-querythreadcycletime)
- In separate 2×600 control runs per case on LessEqual, dedicated UI p50
  was 2.780–3.067 ms with the old visible profiler layout, 2.919–2.952 ms
  with the new Present/Δ labels, and 1.772–1.814 ms with the panel hidden.
  Hiding the entire panel lowered its UI cost, but left 7–13 CPU encode
  spikes and app p99 47.0–51.5 ms. The added labels are not demonstrated
  as a reproducible cause and were retained.

A separate **background Vulkan control** with the same camera and
2560×1397, eight ranges, and the original LessEqual (64 warmup + 450 sample
frames) split wgpu's deferred command playback from the initial device read
lock and Vulkan close. It reproduced 30 long per-range finishes without a
window or DWM. In all **11 range-0** events (35.87–55.29 ms), the largest
deferred command was a shadow cascade (up to 52.15 ms). Eleven range-5
and eight range-6 events were dominated by transfer/barrier playback.
Initial device read-lock acquisition was ≤0.0002 ms, last encoder close
≤0.0016 ms, and there were no measured vkEndCommandBuffer calls ≥8 ms.

This localizes those CPU stalls to *deferred command playback*, rather
than the initial lock or encoder close. Playback can include validation,
resource tracking/barriers and actual calls to the graphics driver. This
trace does not establish which smaller operation is responsible, and
the background run is not a displayed-FPS benchmark. A proof run of the
updated editor rendered all sample frames with LessEqual but was unfocused;
it was not used for a new FPS or jitter comparison.

## Verification

The default/launch-policy test first failed on the missing explicit opt-in.
All eight runtime configuration tests passed after implementation. The
settings inventory reports 92 typed keys, 32 documented raw keys, 0 errors.

On a fresh headless Vulkan build from the rollout source, default OFF built
**0/1** auxiliary Equal pipelines; explicit `GRAPHON_FORWARD_EXACT_DEPTH=1`
built **1/1**. Both configurations matched the original LessEqual image
witnesses exactly: **42/42 raw attachments per configuration** (including
G-buffer, depth, velocity, HDR, SSR, shadow and final color). The updated
editor with the saved open profiler also reported zero Equal draw ranges
at default.

The uninstrumented Debug editor built successfully in the isolated
`target/gbuffer-forward-overdraw/regression/stock-build/debug/` directory;
the previous executables were not replaced. Full stock renderer suite:
**1081 passed, 0 failed, 39 ignored**. Stock app library suite: **1880 passed,
1 failed, 24 ignored, 1 filtered** (the Release-spawning test was excluded).
The only failure repeats the pre-change Scatter panel visibility test
(`scatter_window_visible_headless_both_variants`). The changed settings
visibility/restart test passed in both floating and docked modes.

Raw same-binary A/B, QPC joins, exported UI measurements, cycle counts,
and rollout proofs: `target/gbuffer-forward-overdraw/regression/`. The
original user CSV, scene, settings and original executables were not used
as output destinations.
