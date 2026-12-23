# SSRTGI RGB / YCoCg: screen first, Hybrid on miss

Both modes use the same `fs_gi_trace` sample lattice. Screen radiance is evaluated before any world geometry: a successful depth march returns the original scene sample, UV, edge fade and distance. YCoCg packing, chroma reconstruction and temporal reprojection are subsequent passes, not second ray tracers. This path does not implement Ambient Cube or change the SH/native-RT backends.

## Source and query contracts

- The normal, SH and hardware-RT programs use the existing world miss policy. The opt-in Hybrid program instead compiles **only** the Hybrid world miss implementation. A published exact arena is required. Pending or unavailable source/pipeline is a renderer-level **legacy fallback**, not a verified Hybrid miss. The renderer exposes this distinction through `ssrtgi_hybrid_status()`.
- A world-bound ray starts at the same normal offset as legacy (0.01 m) and uses the open minimum, closed maximum interval `(0.01 m, fallback_distance]`. An empty range skips the query. A screen miss is not proof that its world interval is empty: hidden/off-screen geometry may be closer. For this reason the single world search starts at the receiver rather than blindly resuming at the last screen-march step. `hybrid_closest_candidate` performs one walk of the mixed proxy/terrain BVH and yields a compact winner (distance, packed primitive, exact terrain face). The winner's existing proxy material and oriented **geometric** normal are resolved once; no stable-ID sidecar, 96-byte batch output, miss queue, rerasterization or CPU readback is needed. Non-terrain proxies, including grass, remain geometry.
- The exact variant uses fragment group 2 binding 6 for the arena. When a matching SDF clipmap is available, the optional variant additionally binds parameters, tags, expected generations and the three distance fields (0..5), plus an immutable source-key/budget uniform at 7. A valid sample only certifies empty space. Missing/stale/uncertain/budget-limited data leads to exact triangle refinement **inside the original closest search**; no second whole-scene search. The 1-step SSRTGI budget is per candidate terrain interval, not per pixel. An independently invalid query returns `HIT_UNKNOWN`, excludes that sample from current color and confidence and cannot generate sky. A verified miss alone samples the sky.
- SSRTGI Hybrid does not mix in legacy world-cell candidates or Ambient Cube donors from another geometry representation. Cache page churn with the same exact geometry is not a change of scene. The renderer resets both color histories on authoritative source changes; it retains normal motion reprojection across stable geometry. See the acceptance report for the measured switches/captures.

## Direct lighting after a world hit

The lighting model remains emissive + direct light + ambient. An emitter shadow check is a **different ray**, from the hit toward the light, not another traversal of the primary GI ray. It uses the same published arena and exits on the first blocking surface. The two endpoints of the shadow segment are open. Starting inside a sphere/OBB counts its exit only if the exit is on the segment: this is a geometric boundary test, not a solid-occupancy test. Near-parallel rays use actual components, and a damaged terrain record is not certified visible. The legacy any-hit specialization is unchanged.

The retained GPU fixture `ssrtgi_transport_hybrid_nee_analytic_open_interval_gpu` compares the actual shadow shader and bounded primary crossing with explicit expected answers. On RTX 4070 Ti / Vulkan 581.80, 11/11 agree after the fix. With the old shadow path, the same inputs had four disagreements: a lost sphere exit, two premature OBB blockers (before/at the emitter), and a missed near-parallel entry. No claim follows that a coarse grass sphere matches visible blade triangles.

## Cornell edge case: old proxy versus new exact crossing

At frame 99 on Cornell (640 x 360, 160 x 90 GI, 1 spp), the eight differing fresh RGB texels all took the world-hit path with both backends. There are no terrain tiles or spheres. A CPU reconstruction using the actual eight packed boxes, camera/depth, STBN layer 35, decoded receiver normals and point light reproduced both measured colors (maximum absolute linear-channel error 0.000243) and all 16 NEE counts. At each texel, the old OBB path returned the clamped 0.010 m lower bound instead of a surface. The Hybrid exits were approximately 1.80/1.17/0.60 m for ceiling texels, 0.65/0.58 m for the back wall, 0.41 m for the red wall, 1.10 m for the floor and 0.08 m for the thin divider. Four samples changed their number of emitter queries; in the others a changed exit/occlusion changed lighting even with one NEE in both arms.

This is a numerical explanation, **not an independent readback of per-ray GPU IDs or distances**. The GI centers fall on full-resolution pixel boundaries; the reconstruction enumerated adjacent point-depth taps and selected the one consistent with recorded fresh HDR and NEE. Exact-vs-clip acceleration does not cause these differences. Reproducible script and results: `target/ssrtgi-hybrid-acceptance/acceptance/shader-regression/cornell-edges-frame99.{py,txt}`.

## Diagnostic readback

Set `GRAPHON_SSRTGI_AUDIT` **before** renderer creation. Read the fresh trace result (`set_ssrtgi_fresh_capture(true)`, readback source `SSRTGI fresh`), not temporal output or final color. Use the normal rendered GI view with a non-sky receiver; established single-ray debug views deliberately report only ray zero. No capture texture/copy or diagnostic storage is required in normal rendering.

| Audit value | Fresh RGBA16Float channels, summed over all sampled rays per receiver |
| --- | --- |
| `hybrid-routes` (10) | Total incident rays; screen hits; world range disabled/empty; Hybrid closest invocations |
| `hybrid-results` (11) | Confirmed Hybrid hits; verified Hybrid misses; invalid Hybrid queries; actual primary BVH walk entries (excludes NEE) |
| `hybrid-work` (12) | Distinct NEE any-hit queries; clip probes attempted; exact terrain refinements; candidate intervals wholly skipped by clip witnesses |

On a ready Hybrid scene, total = screen + disabled + Hybrid. Hits + misses + invalid = Hybrid. For valid inputs/canonical sources, BVH walk entries = Hybrid (an invalid request can be rejected *before* traversal). A screen-only receiver must have zero Hybrid calls and zero primary world walks. Legacy modes report zero Hybrid queries; legacy cache use can make their primary walk counts differ from the number of screen misses. Clip queries and exact terrain refinements count **candidate tiles**, not rays; unchanged static tile or BVH rejection can legitimately leave both zero. Use `paths`, `closest` and `shadow` for the established first-ray diagnostics. Disable SSRTGI Hybrid when inspecting the prior world-cell or Ambient Cube audit pages: their caches are bypassed by the ready Hybrid route.

## Focused regression

CPU/Naga tests verify actual shader imports, the legacy RGB/SH programs, both Hybrid fragment layouts, specialization pages, absence of batch bindings and the single primary call chain. Hardware fixtures compare the analytic cases above and P0.4 mixed proxies/terrain queries; compositor-level evidence is separate. Debug commands from the workspace:

```text
cargo test -p graphon_render --lib ssrtgi_transport_
cargo test -p graphon_render --lib ssrtgi_transport_hybrid_nee_analytic_open_interval_gpu -- --ignored --nocapture
cargo test -p graphon_render --lib mixed_hybrid_queries_seams_exit_limits_and_exact_fallback -- --ignored --nocapture
```

The final Debug test binary passed both transport program tests, the four standalone batch specializations, and three explicitly run hardware fixtures on the RTX 4070 Ti. The mixed fixture compared 342 rays in seven states (cold, warm, stale source key, zero step budget, seam, 192 m teleport, return). Its 18,816 distance-clearance oracle checks had zero unsafe excess. A simulated four-storage-buffer device retained the exact hit at 5 m with correct 64-bit object identity. Raw logs: `target/ssrtgi-hybrid-acceptance/acceptance/shader-regression/`. These are correctness checks, not frame timings.

For ray/scene oracle details see [Hybrid Trace Backend](HYBRID_TRACE_BACKEND.md); for renderer captures and performance see [SSRTGI Hybrid acceptance](SSRTGI_HYBRID_ACCEPTANCE.md).
