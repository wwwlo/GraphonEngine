# Grouped Proxy Segment Masks (16/32)

Goal: amortize the four-lane mask decode and candidate confirmation measured in `PROXY_SEGMENT_MASKS.md`. Compare OFF, legacy four-lane masks and groups of 16/32 in the same Debug build.

- Use median subtree groups, canonical lane order and complete coverage. Preserve original BVH traversal, precise `t`, tie order, object/material, fallback and terrain invalid semantics. Preserve legacy and SAH/threaded paths.
- Optional versioned group table in the existing BVH node arena tail; original child indices, `node_count`-based terrain/material offsets and shared arena publication remain consistent. No new binding. Fixed metadata footprint per group; generation updated with tree rebuild. Old, unsupported and malformed metadata must keep lanes.
- Use endpoint-bin masks (eight intervals per axis) and per-ray cached group lookup. For proven sphere descriptors permit a conservative common padding, avoiding unnecessary loads; ambiguous and OBB lanes retain prior exact confirmation. Terrain always uses the existing query.
- Runtime selection 4/16/32, disabled mask default. Record actual metadata in the GPU buffer. Keep settings, scenes and unrelated weather changes unchanged.
- Verify independent CPU and GPU oracle, exact 96-byte records, signed zeros/limits/tangent/ill-conditioned transforms, malformed cross-group pointers, static and dynamic publication, Naga and full renderer regressions. Time real RTX GPU batches and `test_terrain` camera1 2560×1440, same resolution/rays/routes; no FPS claim from dispatch alone.

## Implementation

`GRAPHON_PROXY_SEGMENT_MASKS=1` enables the experiment; `GRAPHON_PROXY_SEGMENT_GROUP=4|16|32` selects the size after restart. Grouped median traversal (including near-first) keeps original four-wide leaves and child links, but appends a 28-vec4 (448 B) numeric table per 5–32-primitive subtree. Eight quantized endpoint intervals per axis hold prefix/suffix masks as two exact u16-valued f32 halves. One leaf marker points to the table and identifies its lane range. The table footer proves exact tree-node membership, ordinal and lane shift. Old data and malformed structure fail open; no new bindings. The table is built and published with the BVH, including dynamic rebuilds. Arbitrary coherent bit-pattern corruption of a read-only table cannot be detected without redundant validation; this is not an untrusted external input format.

The closest/any-hit walkers maintain only the most recent group's per-ray mask and reuse it across its leaves. Sphere lanes from the coherent scene packer can be rejected without loading the descriptor, using a conservative group margin dominating the previous individual guard. Generic tables and OBB lanes still confirm against actual descriptors; terrain is never omitted. SAH and threaded group selection use exact BVH; leaf4 retains its prior behavior. Legacy renderers and Software Triangles do not use grouped masks.

## Correctness

- 1272 renderer tests (0 failures, 158 ignored), 10 runtime settings tests, 6 explicitly dispatched hardware tests on NVIDIA RTX 4070 Ti Vulkan 581.80. Two new CPU tests cover all sizes 1–97 and 257, 16/32, bit31, exact lane membership, partial groups, bin boundaries and fail-open behavior.
- 630 synthetic rays including 384 f64 analytic checks. All closest/visibility results bit-identical across OFF/4/16/32, old buffers, near-first, unsupported fallback, nine malformed cases, invalid terrain, moved geometry and tied hits. NaN tag fault discovered in first hardware cycle; corrected with bitwise checks before all metadata casts, final tests green. Incremental cache tests with 16 and 32 each match full canonical rebuild.

| Mode | Exact closest tests | Exact visibility tests | Group decodes | Reuses | Sphere skips before descriptor | Confirmed skips |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| OFF | 4872 | 3672 | 0 | 0 | 0 | 0 |
| Leaf4 | 1638 | 1398 | 0 | 0 | 0 | 0 |
| Group16 | 3040 | 2468 | 1350 | 936 | 2256 | 780 |
| Group32 | 3276 | 2636 | 1194 | 1092 | 1968 | 664 |

- Independent f32/f64 CPU model: 23,591,632 sphere lanes in 982,988 endpoint/ray envelopes, including 9,087,779 collapsed bounds with nonzero radius; 9,512,617 group rejections and zero violations of the previous individual guard. This is separate from hardware validation and is not a timing result.

## Standalone query timing

`hybrid_trace_bench ... segment`, actual `test_terrain` camera 1, same final Debug binary, fresh processes OFF/4/16/32/32/16/4/OFF. 13,639 uploaded lanes, 78,480 terrain triangles. GPU readback verifies all lanes: Group16 1024 tables (879 sphere-trusted), max active 14, 458,752 B; Group32 512 tables (443 sphere-trusted), max active 27, 229,376 B. Original four-wide mode no extra tables. The counts are payload bytes, not measured VRAM allocations.

All 12 raw binary hit/ray arrays (4096 rays, 4 residency phases; exact and Hybrid 96-byte records + ray inputs) have identical SHA across all eight processes. Independent f64 oracle 128 stratified queries per arm zero mismatches; max distance error 1.366e-5 m, minimum normal cosine .999999908. 512 clean GPU times per mode/arm:

| Mode | Exact p50/p95/p99 ms | Clipmap p50/p95/p99 ms |
| --- | ---: | ---: |
| OFF | 1.018 / 1.276 / 1.349 | 1.143 / 1.429 / 1.504 |
| 4 | 1.125 / 1.409 / 1.477 | 1.262 / 1.540 / 1.594 |
| 16 | 1.127 / 1.418 / 1.484 | 1.294 / 1.550 / 1.645 |
| 32 | 1.107 / 1.371 / 1.450 | 1.236 / 1.518 / 1.581 |

32 improves over 4 marginally (about 1.6% Exact and 2.1% Clipmap p50); OFF remains faster. No frame-rate claim from these samples.

## Real scene timing (test_terrain camera 1, 2560×1440)

Same Debug binary, fresh processes OFF/4/16/32/32/16/4/OFF; per run 60 warmup + 180 measured frames, 360 measured frames per mode. All measured routes `Exact`, SSRTGI YCoCg 8 rays, divider 4, Ambient Cube enabled, fixed time, TAA OFF. Sum GI passes by source frame before computing percentiles.

| Mode | GPU graph p50/p95/p99 ms | All GI p50/p95/p99 ms | GI Miss Indirect p50/p95/p99 ms |
| --- | ---: | ---: | ---: |
| OFF | 27.815 / 29.733 / 30.792 | 16.704 / 18.087 / 18.809 | 15.129 / 16.330 / 16.921 |
| 4 | 30.378 / 32.283 / 32.702 | 19.097 / 20.663 / 21.243 | 17.672 / 19.128 / 19.705 |
| 16 | 34.990 / 36.524 / 37.326 | 23.967 / 25.715 / 26.510 | 22.231 / 23.714 / 24.640 |
| 32 | 33.929 / 35.299 / 35.863 | 22.956 / 24.640 / 25.205 | 21.152 / 22.728 / 23.468 |

Conclusion: group32 lowers standalone decode cost relative to leaf4, but real-scene GPU graph p50 rises 22.0% versus OFF, and 11.7% versus leaf4. Group16 is worse. The likely contributors are group table reads, validation and coarse mask selectivity; their individual timing costs have not been isolated. The largest regression is in `gi miss indirect`; no measured production improvement. Keep OFF as default. The group selector preserves 4 as its compatibility default; select 16/32 only for experiments. These are GPU graph durations, not displayed FPS. Full raw timings, per-pass summary, layouts, hashes and oracle: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-29\segment-masks\grouped-backend-final` and `...\grouped-scene-final`; hardware conformance in `...\segment-groups`.

## Native editor acceptance

Official Debug `target/debug/graphon_app.exe` SHA256 `46F751E3722627D2F36DFF0F572A89EC402C18E15B12499A0A989D411C21BDEC` was built along with screenshot and both benchmark binaries. `cargo check -p graphon_app --all-targets` succeeded. Three actual native editor launches OFF/16/32 opened `test_terrain`, camera 1, each 1280×720 capture, exit code 0. Visual contact sheet shows no obvious new artifacts. Mean RGB8 DN difference vs OFF ≤0.0197 (16) and ≤0.0174 (32) across channels, independent temporal frames rather than bitwise images. Archive `...\segment-masks\grouped-native-final\contact.png`. All five protected scene/settings/profiler hashes unchanged in all three acceptance stages. Work stays in master; no commit/push and no unrelated Weather modifications.
