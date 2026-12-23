# GPU-compacted SSRTGI misses

**Opt-in:** enable Hybrid Trace and **SSRTGI: GPU-очередь промахов** in advanced settings, or set `GRAPHON_SSRTGI_HYBRID=1` and `GRAPHON_SSRTGI_MISS_QUEUE=1`. Both are hot settings. This is a different execution schedule, not a new lighting model. The inline Hybrid path remains available as a reference and fallback. These options do not select Software Triangles.

## Execution

1. **gi miss classify** rasterizes the same fresh GI lattice. Depth, filtering, STBN coverage, per-sample cosine direction and screen march use the same inputs as inline. A fully weighted Ambient Cube receiver short-circuits before any ray. Partial weights are retained in FP32.
2. Each receiver atomically reserves the number of its actual screen misses, then writes their unique `pixel*spp+sample` IDs. Screen hits, sky without a fallback, and skipped rays never enter the queue.
3. **gi miss dispatch args** writes `(ceil(misses/64),1,1)`. **gi miss indirect** uses `dispatch_workgroups_indirect`; zero misses produce zero groups. Each in-bounds lane calls `ssrtgi_world_miss` once against this frame's published geometry. Optional clipmap acceleration is the same one as in the inline program. Direct-light shadow rays are separate visibility tests, not repeated primary rays.
4. **gi miss resolve** reads sample results in original sample order (no floating-point atomics), excludes invalid queries from the denominator, mixes valid Ambient Cube irradiance, then writes to the original RGBA16Float fresh target. RGB reprojection and YCoCg packing/history receive this target as usual.

IDs may be appended in a different order between workgroups; every job writes its own deterministic sample address. Buffers are reused until size/route changes. A single device command stream orders count clear, classification, args, indirect and resolve. There is no mapped counter, host wait, CPU miss list or per-frame CPU upload of the dispatch arguments.

## Bounded memory and fallback

For N GI pixels and S samples per pixel:
- Ordered receiver state: 32N bytes.
- Sample direction/result bank: 16NS bytes.
- Queue and indirect command: 4NS + 28 bytes.

At 2560×1440, GI divider 4, 8 SPP: 1,843,200 possible misses, **44,236,828 B (42.19 MiB)** total. This is a worst-case reservation, not the number of rays launched. No fragment can append more than its S unique jobs. An entry cannot be silently dropped on a full queue.

Before classification the renderer checks dimensions, checked integer products, per-binding and dispatch limits, total 64 MiB ceiling, and the published source/pipeline. If the worst case does not fit, the *whole frame* stays on inline. At 1440p/2/8 the queue is ineligible; there is no mid-frame overflow/retrace. Allocation and pipeline errors also fall back. The default off path holds zero queue buffers. SH, APV, native triangles, non-final debug views and special instrumented inline shader pages keep their existing routes.

## Verification

`Renderer::ssrtgi_miss_queue_status()` exposes effective route, capacity, logical bytes and fallback reason. QA may copy `ssrtgi_miss_queue_debug_buffers()` after the pass: the first 16 bytes of IDs contain [actual misses, width, height, SPP]; the indirect buffer contains three u32 words. Padded lanes never trace.

Targeted renderer tests: `exact_reservation_or_inline_never_truncates_misses`, `miss_queue_all_specializations_one_march_then_one_world_query`, and the hardware-only `miss_queue_gpu_actual_indirect_zero_partial_full`. Interpret GPU timestamps as GPU pass times, not Present FPS. See the P1 integration acceptance report for matched scene measurements and observed numerical differences.

### Recorded hardware checks

- Initial integrated Debug build: `target/p1-miss-queue/rust-build.log`. Specialized compute/fragment Naga validation and the worst-case memory test: `cpu-initial.log`.
- Actual args produced by the production build-args shader and actual valid invocations after DispatchIndirect on Vulkan: 0→(0,1,1;0), 1→(1,1,1;1), 63→(1,1,1;63), 64→(1,1,1;64), 65→(2,1,1;65), 1,234→(20,1,1;1,234). See `args-gpu.log`.
- Camera 1 on test_terrain, 2560×1440, GI divider 4: compact counter 162,748 with RGB 1 SPP and 1,301,215 with RGB 8 SPP. The latter uses 20,332 indirect workgroups, not 28,800 worst-case groups. Both fresh and final output matched the inline P0.6 capture bit-for-bit.
- Cornell, 640×360 at divider 4 and 8 SPP: 20,414 actual world rays and 319 workgroups; diagnostic ID checks found no missing or duplicate miss per receiver. Four matched 1440p Cornell comparisons (RGB/YCoCg × 1/8 SPP) retained all seven captured outputs bit-for-bit.

The complete 1440p physical matrix (both scenes, both color encodings, 1/8 SPP) retained all seven captured outputs bit-for-bit. The runtime 8-SPP per-pixel oracle on terrain checked 230,400 receiver masks: 1,301,215 unique IDs, 0 count mismatches. A budget-ineligible run used 0 queue bytes and matched inline fresh and final. The separate Cornell cold-start diagnostic saw different temporal history when asynchronous source publication started on a different frame; the last fresh sample still matched. Compare the same publication and warmup schedule before attributing a history difference to a ray algorithm.

### Matched GPU timings

RTX 4070 Ti / Vulkan, test_terrain camera 1, 2560x1440, YCoCg, GI divider 4 and 8 SPP. The dense-field comparison changes **only** the miss-queue flag. Percentiles use actual GPU timestamps: the inline trace vs the per-frame sum of classify, args, indirect and resolve. Temporal, reconstruction, GI apply and the rest of the render graph are not part of this trace number.

| Resident field / route | Warm frames | Trace p50 / p95 / p99, ms |
| --- | ---: | --- |
| Dense / inline | 256 (A+D) | 44.137 / 45.139 / 45.721 |
| Dense / queued | 128 | 15.940 / 18.826 / 18.952 |
| Sparse / queued | 256 (B+C) | 14.973 / 18.076 / 18.432 |

Enabling the queue on the same dense field reduced trace p50 by 28.197 ms (63.9%) on this workload. Whole GPU graph p50 for the two dense arms was 51.831 vs 23.686 ms; neither is Present or a frame-rate measurement. Raw dedicated runs: `target/sdf-p1-acceptance/cases/` (terrain YCoCg timing arms).
