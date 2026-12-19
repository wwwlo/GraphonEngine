# Exact transport reuse for authored volumes

`GRAPHON_VOLUME_TRANSPORT_REUSE=1` opts into a bounded shortcut in the existing Shader Graph Volume pass. It does not enable surface PT reuse, alter the global froxel integrator, or replace a renderer. The default is off. This is most useful for a stable view of an expensive authored medium. No estimate is borrowed from a neighbouring ray and there is no reprojection filter.

Architectural reference: [Rayloom](https://github.com/tavurth/rayloom). The shared idea is to reuse light transport only while its geometric and material dependencies hold. Rayloom's offline angular bake and renderer are not integrated or copied; this path uses GraphonEngine's existing GPU ray march.

## What is reused

For one bounded medium and one pixel, the original finite ray march computes premultiplied in-scattered plus emitted radiance `L` and opacity `a = 1 - T`. The shortcut caches these values, **not** the composited scene: the existing blend still evaluates `L + (1 - a) * current_background` and updates the reactive mask with the original operation. Self-shadow samples along the sun or point/spot directions are part of `L`. Direction, phase, medium and light changes are therefore relevant. Other volumes retain their normal ordering and integrations.

* Cold or changing input: run the existing pass. The second identical prepared state qualifies for a capture. An encoded capture populates two full-resolution render targets. Later stable frames use a fullscreen replay pass, no queue readback and no CPU pixel iteration.
* The CPU compares exact floating-point bits for the camera, frame sizes, volume transform/tint/density, ray/shadow settings, graph parameters, sun, ambient and active local lights. The scene serial, graph identity/static variant and sampled texture layer/atlas/generation are part of the key. An explicit camera-history reset invalidates the slot.
* Every cached fragment must additionally match an **opaque-depth certificate** and nonzero generation on the GPU. For a partially clipped ray, only identical depth bits match. For finite perspective rays, when the segment is already complete or empty, capture can certify an interval of depth values for which the exact same clipped endpoint or zero contribution results. Twelve bisections tighten a known-safe interval, never expand it by assumption. Uncertified changes march normally immediately. The current camera ray is computed from projection scale, aspect, inverse view, camera position and pixel, not the jittered view-projection matrix; all these ray inputs and the pixel-hash jitter remain identical on replay. The actual jittered opaque depth is still tested every pixel. The old stored value is not overwritten by fallback, so a persistently different occluder may reduce the hit rate until the next generation; it cannot force reuse through the occluder.
* A compiled Naga IR check admits only a straight-line medium function using local arithmetic/explicit-level samples and known volume texture, sampler and parameter bindings. Frame/time reads, arbitrary helpers, implicit texture derivatives and uncertified graphs run the baseline. No object-shadow atlas revision contract is assumed: active external sun shadows or shadow-casting local lights exclude reuse. Medium self-shadowing is supported.

## Limits and debugging

Only the **first successfully drawn authored volume** is eligible for the sole cache. With overlapping volumes the pass does not reorder draws. Two single-mip textures are allocated only after eligibility and stability: **RGBA32Float (16 B/pixel)** for transport and **RG32Uint (8 B/pixel)** for depth certificate/generation. At 1280×720 this is 22,118,400 bytes (21.09 MiB) nominal texture payload; driver residency is a separate measurement. The nominal cap is 64 MiB/renderer. Unsupported sizes/devices/optional pipelines use the regular pass. An epoch wrap drops the backing images instead of accepting an old generation.

Subpass labels: `sg volume` = normal draw, `sg volume segment capture` = record, `sg volume segment apply` = replay (including per-pixel fallback). With `GRAPHON_TRANSPORT_DIAGNOSTICS=1` only, a recorded segment exposes `volume segment` and `volume witness` for explicit readback. The latter is not a hit counter; decode the top two bits of its first word as exact / at-least / at-most / always, then compare the remaining bits to the current positive normalized depth. The special 0xffffffff certificate never matches. Orthographic, nonfinite and unverified projection domains never receive widened intervals.

## Reproduce the GPU checks

From the repository root, using the Debug `transport_scene_probe` binary:

```powershell
.\scripts\transport_ab.ps1 -Scene cornell-volume -Feature volume -Change occluder -Diagnostics -Trials 1 -Warmup 4 -Frames 6 -Out artifacts/volume-occluder
python scripts/validate_volume_transport.py artifacts/volume-occluder occluder
```

Repeat with distinct output directories for `static`, `zero` (nonabsorbing emission), `thick`, `medium` (transform and density), `light`, `cut`, `dynamic` `shadow`, and `overlap` (two differently coloured, differently shaped media drawn in their original order). The script rejects any mismatch in the resolved linear fog buffer or reactive mask, invalid/empty payloads, unexpected cache use, and missing invalidation/depth rejects. It compares normal and opt-in modes of the same executable and does not infer a production speedup from an isolated pass. A scene that only exercises global froxel fog does **not** cover this feature.

## Recorded acceptance (19 December 2026, Debug)

NVIDIA RTX 4070 Ti / Vulkan 581.80, 320×180 Cornell smoke, same executable and camera in each pair. The 11 cases above produced 33 paired captures: **all 33 linear RGBA16Float fogged buffers and all 33 R8 reactive masks were byte-identical**. The preserved baseline also matched all 30 shared captures from before the endpoint-certificate refinement. The animated SG and external-shadow cases did not enter replay. In the zero-extinction case 30,672 pixels emit with zero opacity; the thick case reaches 0.997988 opacity. Layering a second volume changes 10,505 HDR pixels and 8,793 mask pixels against the single-volume scene, with no Off/On difference.

On two jitter phases the old raw-depth-only certificate accepted **0** of the 30,672 emitting pixels. The endpoint certificate accepted **28,124 and 28,195** respectively, without changing output. On the repeated phase it accepted all 30,672. Moving the occluder changes 750 depth samples versus the same static phase. Of these, 662 require an actual march, 88 have provably unchanged transfer and 655 change the reference mask value.

Independent no-readback timing on the medium-change workload: three paired trials (AB, BA, AB); six warmup frames then sixteen measured frames per trial and mode. GPU hardware timestamps in milliseconds:

| Scope | Original p50 / p95 | Reuse p50 / p95 |
| --- | ---: | ---: |
| Authored volume, all 48 samples, including invalidation, record and replay | 0.046080 / 0.051200 | 0.026112 / 0.050176 |
| Full GPU frame, same 48 samples | 1.114112 / 1.343488 | 1.102848 / 1.344512 |
| Volume on recapture frame only (3 samples per mode) | 0.040960 / 0.040960 | 0.048128 / 0.048128 |

The **record pass alone** measured 0.046080 ms median (3 captures); the separate **apply pass** measured 0.023552 / 0.033792 ms p50 / p95 (45 samples). The 43.3% median pass improvement includes the cost of reacquisition. End-to-end p95 did not improve. These small-fixture results do not establish a general speedup for global fog, rapidly changing scenes or other adapters. WDDM reported the same dedicated process memory in both modes (534,487,040 bytes, 6 observations each); that process-level measurement does not resolve the cache's known 1,382,400-byte nominal payload at this size.

[Machine-readable evidence](volume_segment_transport_results.json) contains capture hashes, per-frame depth certificates and rejections, per-trial timestamps and the tested executable SHA-256. Three renderer unit tests additionally cover the memory bound, conservative shader dependencies and validation of the generated graph with both cache entry points.
