# Hardware acceptance: WebRay pass timestamps

## Current checkout (V2): do not extrapolate older V1 timings

RTX 4070 Ti / Vulkan 581.80, final Debug probe SHA-256
`f6cdb74286bc3d7dd861c831a7fafaedff2fe878338570fcc259c7f9716fc01a`.
The saved `test_terrain` camera used **1280×720**, analytical proxy GI and no
readbacks/counters; both balanced runs used the same frame seeds (8 warmup +
8 measured frames each). Each staged frame yielded **38/38** independent
begin/end pairs. No change was made to the shipping default.

| Current whole GPU frame | Fused p50 / p95, ms | Staged p50 / p95, ms |
| --- | ---: | ---: |
| [A: fused first](v2-terrain-perf-a/summary.json) | 191.01 / 202.43 | 184.47 / 185.24 |
| [B: staged first](v2-terrain-perf-b/summary.json) | 192.48 / 194.29 | 184.29 / 186.60 |

Nearest-rank p95 is the max with 8 frames. Staged was faster in 16/16 matched
observations, **3.4% and 4.3% lower whole-frame medians**, not the large
separation seen in the older binary. These are measurements of one device and
camera, not a universal shader speedup. [Individual frame results](v2-terrain-repeats.json).

| Current staged GPU work (sum within a frame, then median) | Trial A, ms | Trial B, ms |
| --- | ---: | ---: |
| Ray generation ×4 | 1.070 | 1.071 |
| All traversal (including hit material) | 129.895 | 129.871 |
| All shading (including NEE shadow queries) | 48.220 | 48.123 |
| Secondary bounces 1–3, **subtotal already included** | 141.119 | 140.887 |
| Sample reduction | 0.168 | 0.169 |
| Temporal accumulation | 0.108 | 0.108 |
| All 38 intervals | 179.401 | 179.318 |
| Original *fused trace only* (excludes temporal resolve) | 185.981 | 187.507 |

[Final Cornell proxy spot check](v2-proxy-diag/summary.json): 9/9 raw f32,
post-accumulation and screen captures over three frames were **byte-identical**
between fused and staged. [Exact hashes](v2-proxy-diag/identical-capture-sha256.json).
[Final full-resolution terrain parity](v2-terrain-diag/summary.json) also matched
all nine captured binaries: **0 / 921,600 pixels changed** in every raw, temporal
and screen pair. [Terrain binary hashes](v2-terrain-diag/identical-capture-sha256.json).
[Native Vulkan Cornell gate](v2-native-diag/summary.json): **80×48, eight native
AS instances, EXPERIMENTAL_RAY_QUERY**, 38/38 pairs on each measured frame,
**9/9 byte-exact** (3725–3728 nonzero raw pixels). This is staged estimator
parity, not a decomposition of hidden hardware traversal internals.
[Native binary hashes](v2-native-diag/identical-capture-sha256.json).
Final ordinary renderer suite: **1053 passed, 0 failed, 33 ignored, 0
filtered** (Debug test binary SHA-256
`fd15fee9b28fdc88edbbd7cbbaffd5d6c67f2075b06c3be350f83619b4b4c652`).

## Previous frozen binary (V1): parity gates

Windows Debug, NVIDIA GeForce RTX 4070 Ti / Vulkan 581.80. In all three
baseline/staged diagnostic pairs, 38 GPU pass intervals were present on every
measured frame (4 measurements after 3 warmups). Each pair captured frames
4, 5 and 6. **Zero changed pixels** on each of all nine comparisons of
each buffer: raw float32 samples, temporal display and final screen.
The `test_terrain` saved camera actually rendered 1280×720. The diffuse GI
used analytical proxies there; this scene is **not** evidence of TLAS/BLAS cost.

| Fixture | Internal size | Hardware capture evidence |
| --- | --- | --- |
| Cornell proxy | 320×180 | [Summary](proxy-diag/summary.json), [timings](proxy-diag/staged-passes.csv) |
| Cornell software triangles (8 instances, TLAS 15 / BLAS 9 nodes) | 320×180 | [Summary](triangle-diag/summary.json), [timings](triangle-diag/staged-passes.csv) |
| test_terrain, authored settings | 1280×720 | [Summary](terrain-diag/summary.json), [timings](terrain-diag/staged-passes.csv) |

The fused Cornell frame 6 also matched the pre-change baseline
`artifacts/transport_final_gi_static/trial-1-mode-0/0006-*` by SHA-256:
raw `ff03f49c1006b1f900c0311a0f9296c51fa1e7c184d6158ef7e343a9831be4b8`;
temporal display `fab5456696c21458b215b762dc1c48b8ba6a45a13c2b801cab8cc2b04ddda2a9`;
screen `2023ec7189827f9dc39954c44ab8d3408daab866c24df4a445bf76aad837d2c1`.

Directory manifests record feature tier, camera, size, renderer geometry and
the separately enabled diagnostic flag. `inputs-sha256.json` identifies the
Debug executable, scene, Cargo lockfile and authored shader inputs. Fused
and staged trace times are *different implementations of the same estimator*,
not timestamps within the fused dispatch. For method, exclusions and exact
commands see [WebRay GPU profiling](../WEBRAY_GPU_PROFILE.md).

## Previous frozen binary (V1): no-readback performance AB / BA / AB

Frozen probe SHA-256 `e4ffc82fc42f2843bce6915f2b7deca625e9f6b25a141347f4dd57be5f1ada99`,
Debug. Each process used the same saved camera and sequence of frame seeds,
8 warmups followed by frames 8–15. No diagnostic texture captures or path
counters during performance runs. The first BA attempt failed the source
manifest guard and is **excluded**. Between the valid A and B pairs an
adaptive-only edit changed the on-disk `shaders/pathtrace.wgsl`; it was
embedded at compile time, and all frames here ran the identical pre-edit
binary. No external shader/scene/lock change occurred *within* an accepted
pair. Order and [individual frame results](terrain-repeats.json) are retained.

| test_terrain, 1280×720 | Fused whole GPU p50 | Staged whole GPU p50 | Fused trace only p50 | Staged 38 passes p50 |
| --- | ---: | ---: | ---: | ---: |
| [A: fused first](terrain-perf-a/summary.json) | 973.57 ms | 264.56 ms | 967.78 ms | 259.43 ms |
| [B: staged first](terrain-perf-b2/summary.json) | 981.19 ms | 261.04 ms | 975.26 ms | 255.49 ms |
| [C: fused first](terrain-perf-c/summary.json) | 1038.22 ms | 261.83 ms | 1032.54 ms | 256.46 ms |

Within those three trials of the **staged estimator**, the per-trial median of
the sum of traversal passes was **184.27–191.33 ms**, shade including shadow
queries **63.75–66.28 ms**, ray generation **1.07 ms**, reduction **0.17 ms**,
and temporal accumulation **0.11 ms**. Secondary bounces (subset of traversal
and shade already counted) were **208.30–210.05 ms**. Don't add these
independently rounded medians to reconstruct a frame; every frame's
exclusive durations and maximums are available in the linked summaries/CSVs.

The staged whole frame was faster in **23 of 24** matched terrain
observations. It was **not** faster in the low-cost fused regime: frame 11
of trial A measured **194.15 ms fused vs 310.31 ms staged**, while the same
frozen frame in trials B and C measured 967.73 and 1100.15 ms fused. This is
evidence of run-to-run variance, not a diagnosis of driver scheduling,
occupancy or the fused kernel's stage percentages. On the [small Cornell
proxy scene](proxy-perf/summary.json), 16 measured frames, fused whole-frame
p50 **1.21 ms** beat staged **1.86 ms** on **every** matched frame. Keep the
profiling path opt-in, not a blanket production optimization.

```powershell
py scripts/webray_profile_compare_trials.py artifacts/webray-profile-20261219/terrain-perf-a artifacts/webray-profile-20261219/terrain-perf-b2 artifacts/webray-profile-20261219/terrain-perf-c
```
