# GPU light transport reuse

This is an opt-in layer on the existing GraphonEngine renderer; it does not add a renderer or import Rayloom code. [Rayloom](https://github.com/tavurth/rayloom) is the architecture reference for transport links, conservative segment classification, and affine volume transport. Its measurements are not used as GraphonEngine baselines.

## Configuration and adoption

Set each environment variable before launching the renderer. These feature switches default to off. The adaptive WebRay estimator and hashed endpoint cache are mutually exclusive; adaptive takes precedence.

| Switch | Where it runs | Adoption |
|---|---|---|
| `GRAPHON_GI_ADAPTIVE=1` | Reprojected per-pixel diffuse GI, conservative local spatial lookup and bounded 1/4/7 ray scheduling | Opt-in; see [adaptive data flow, validation and limits](WEBRAY_ADAPTIVE_GI.md). Unsupported scenes or insufficient binding capacity retain the stock path. |
| `GRAPHON_TRANSPORT_REUSE=1` | Diffuse G-buffer GI; previous-frame GPU spatial/directional links indexed by receiver endpoint and checked against the current exact first hit | Experimental. Approximate downstream radiance; do not enable by default. Cornell trace+publish is slower. Camera path trace, wavefront and unsupported authoring paths use the existing trace. |
| `GRAPHON_RT_SEGMENT_MASKS=1` | Finite punctual-light segments in software triangle GI/PT | Opt-in. GPU TLAS top-cut proves only clear/misses. A remaining candidate uses material-aware exact traversal. Do not equate fewer node visits with lower GPU frame time. Native ray queries and wavefront retain their existing traversal. |
| `GRAPHON_VOLUME_TRANSPORT_REUSE=1` | Eligible static authored Shader Graph Volume, using GPU segment radiance, transmittance and depth certificates | Opt-in. Demonstrated a faster authored volume pass on the measured smoke fixture, but no whole-frame p95 improvement. Animated graphs, global froxels and unsupported external shadow inputs keep the existing march. |

## Physical acceptance (RTX 4070 Ti / NVIDIA Vulkan 581.80)

- **Diffuse GI, Cornell 320×180:** 1,062 accepted links over three diagnostic frames (0.676% of shaded samples); raw linear RGB RMSE 0.003995 overall, relative L2 15.70% on accepted pixels. Three no-readback timing pairs gave median trial p50 `trace + publish` **0.373 → 0.502 ms**, whole frame **1.228 → 1.355 ms**. Keep the feature off unless a subsequent scene has measured, acceptable reuse and cost. Camera, light and blocker updates reset the link cache without stale raw samples; the existing downstream temporal denoiser can still carry prior history.
- **Visibility:** 384/384 GPU comparisons matched exact reference traversal, including blocker motion and a GPU TLAS refit. The original 192 cases saved 380 TLAS-node visits; this is a work count, not a frame-time estimate. Proxy shadow and OBB-normal fixes are separate correctness changes, not speedup claims.
- **Volumes:** 33/33 matched baseline HDR and reactive mask bit-for-bit across 11 scenarios. Authored volume stage p50 (including capture) **0.0461 → 0.0261 ms**, p95 **0.0512 → 0.0502 ms** in the measured fixture. Cache allocation 1,382,400 B at 320×180. WDDM process dedicated memory did not resolve that allocation. No whole-frame p95 speedup.
- **Authored `test_terrain`:** current sky/material requirements prohibit GI reuse. Both runs had zero reused links and identical raw PT and final display bytes; the enabled switch still reserves 13,824,016 bytes at 1280×720. Existing non-finite downstream HDR samples are present in both arms. This run checks fallback; it does not establish a performance or finite-HDR quality gain.

## Reproduce

- [Fixed-camera and mutation runs, hashes, raw data](transport_acceptance/RESULTS.md)
- [Surface cache implementation and budget](light_transport_surface.md)
- [Software visibility proof and hardware fixture](light_transport_visibility.md)
- [Author volume transport, timings and memory](volume_segment_transport.md)
