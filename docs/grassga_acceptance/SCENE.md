# GrassGA: same-camera render benchmark

This probe uses `assets/scenes/test_terrain.ges` without modifying the saved scene. The source of all four quality variants is `assets/Grass/Grass_export_Color.png`, a 2048×1024 straight-alpha RGBA atlas (SHA-256 `a0a9bdd911f65ddcf9cdba3e5e7097448ab8efd6140377d3e6844e57e43cc5c7`). The material's separate PNG alias has the identical file hash. The existing runtime import is **not** the BC7 control: BC7 is encoded explicitly from the shared uncompressed mip pyramid.

## Measured result (December 19, 2026)

RTX 4070 Ti, Vulkan 581.80, 24 native slots / 128 sampled textures per stage. 13 fresh processes and 208 measured frames: each codec and the uncompressed reference ran 3×16 frames; the magenta control ran 1×16. Eight preceding frames per process were excluded. All runs used the same executable (SHA-256 `9CFCCF58F79E84A5FE63C0678365D6738AAB0560738F36C4537269A913F9A14F`) and [input manifest](scene/inputs.csv). Controls and codecs produced bit-identical captures across their respective repeats. All GPU readbacks and driver-counter runs completed.

**On this particular grass view GA12 gave the closest final image; GA24 preserved the source green most accurately in the decoded atlas.** These are different tests: the full frame includes alpha hashing, mip bias, lighting, path tracing and tone mapping. An extra 5.33 MiB over BC7 for GA24 did not improve the final image more than GA12 here. Do not infer the result for other cameras, foliage or cutoffs.

| Codec | Grass payload, all 12 mips (bytes) | Scene material reservation (bytes) | Delta vs BC7 | Screen G MAE / RMSE¹ | Screen RGB RMSE¹ |
|---|---:|---:|---:|---|---:|
| BC7 | 2,796,240 | 29,360,340 | 0 | 0.006179 / 0.012369 | 0.013244 |
| GrassGA12 | 4,194,360 | 30,758,460 | +1,398,120 | 0.003815 / 0.007533 | 0.009111 |
| GrassGA24 | 8,388,646 | 34,952,746 | +5,592,406 | 0.005452 / 0.011951 | 0.013018 |

¹ Against the common uncompressed reference, in linearized final display RGB on the 424,572/921,600 pixels selected by the grass color-key difference (46.07%). Repeated reference captures differed by zero pixel values. [Paired image and identical 1:1 crops](scene/one-camera.png) · [grass-affected mask](scene/grass-affected-mask.png) · [raw screen scores and image hashes](scene/screen-quality.csv) · [independent per-mip source/alpha/edge results](atlas-quality.md).

**Memory.** Actual resident plane sizes: GA12 BC1 1,398,120 B + BC5 2,796,240 B; GA24 BC7 2,796,240 B + R16 5,592,406 B. The additional reservations above match exactly the encoded payload differences. The unrelated texture routes (13) did not change; duplicate/unaddressable native bytes stayed zero. The same per-process WDDM dedicated-memory reading, **989,995,008 B (944.13 MiB)**, was observed for each compressed trial before, during and after its measured frames, on the same adapter. This coarse process-level observation did **not** resolve the texture differences; it does not mean either companion was free. [Checked descriptor records](scene/native-descriptors.csv), [bytes per plane/mip](scene/planes-by-mip.csv), [renderer/WDDM readings](scene/residency.csv).

**GPU time, milliseconds.** For a repeated pass name we first sum its GPU timestamps within the same stage and frame, not across trials. Entries below are pooled across each codec's 48 submitted frames. Last column lists the medians of the three separate fresh processes. No scene pass was disabled.

| Codec | Forward lit p50 / p95 | G-buffer p50 / p95 | Frame p50 / p95 | Frame p50, trials 1 / 2 / 3 |
|---|---:|---:|---:|---|
| BC7 | 0.366 / 0.562 | 0.539 / 0.717 | 228.71 / 1350.15 | 1339.76 / 226.87 / 224.63 |
| GrassGA12 | 0.453 / 0.639 | 0.745 / 1.134 | 1179.74 / 1349.46 | 1099.73 / 1101.08 / 1266.89 |
| GrassGA24 | 0.453 / 0.467 | 0.743 / 0.872 | 1016.00 / 1341.32 | 1021.49 / 1024.23 / 226.78 |

For `forward lit`, the trial medians were **0.370/0.366/0.365** (BC7), **0.457/0.451/0.456** (GA12), and **0.454/0.454/0.451** (GA24). Both two-plane variants cost about **0.088 ms** more at the median of this entire pass (not the isolated cost of a shader instruction). G-buffer medians were 0.539/0.539/0.539, 0.743/0.744/0.748, and 0.742/0.743/0.742 ms respectively. Do **not** interpret frame p50 ratios as codec slowdowns: the same BC7 control spanned almost sixfold in trial medians, while its image stayed exactly the same. `pathtrace trace` tracks these swings (BC7 trial medians 1333.65/221.62/219.42 ms). Existing desktop work remained running; the maximum observed competing 3D-engine reading during compressed measured frames was 1.417%. It does not explain the swings on its own. No causal whole-frame speed ranking or pathtrace-off result is claimed.

[Per-trial frame statistics](scene/frames.csv), [per-pass statistics](scene/passes.csv), [208 raw frame timestamp pairs](scene/timestamp-frames.csv), [17,472 pass values](scene/timestamp-passes.csv), [209 WDDM telemetry rows](scene/wddm.csv). Logs from all 13 processes had no shader/validation failure, native fallback warning or panic; they did repeat the scene's existing missing-UV terrain warnings, a missing baked BVH on an unrelated mesh and the Vulkan layer-manifest warning.

## Protocol

* GraphonEngine Debug, Vulkan hardware adapter, full production render graph, no tier/dynamic-resolution or scene effect overrides. 1280×720, FOV 50°, near/far 0.1/80. Camera position `[98.57809, 1.8020581, -61.08343]`, yaw/pitch `[-1.4080228, 0.13101357]`. Fixed demo time 1.15 plus exactly one update of 1/60 s. No synthetic UI overlay. One renderer/device/process per run; each starts with the identical frame sequence, view, lights, scatter placement, mesh, alpha hashing and mip selection.
* Both existing color samplers of `assets/Grass/SpeedTree.gsg` and the authored material slot reference one logical color ID in the test. The cutout path still uses authored `alpha_mip_bias=0.75`; `Grass_export_Mat.gmat` retains forward, alpha hashing and cutoff 0.25. Only the logical color payload changes. The duplicate PNG alias is retired after the binding override. Shader/mipmap settings, normals and the stored scene are left alone.
* `ref`: uncompressed full rectangular RGBA8-sRGB reference (same mips); `bc7`: BC7-sRGB control; `ga12`: BC1-sRGB + BC5-UNORM; `ga24`: BC7-sRGB + R16-UNORM. Extra `key` retains the reference's alpha, mips and geometry but changes grass RGB to magenta solely to identify affected screen pixels. Changing albedo can also affect lighting/reflections, so this is not a primitive-ID mask. Clean repeats bound nondeterministic pixel noise. Screen errors are calculated in linearized final display RGB, **not** linear HDR scene color or a decoded-atlas alpha metric.
* Temporal samples use independent begin/end GPU timestamp queries bracketing the entire submitted frame, not CPU encode duration. Frame synchronization is explicit; per-pass readbacks are retired every frame and matched to the preceding submit by the renderer's keyed timing report. Repeated occurrences of the same pass name within a stage are summed per frame. This measures GPU execution for a fixed frame sequence; it is **not** editor-present FPS or presentation latency.
* `Renderer::material_texture_descriptor` verifies original generation, nonzero native binding, exact primary/companion format and all 12 mips. The test rejects duplicate or unaddressable pool allocations. Every unrelated texture's format, mip count and selected native/indexed route is logged, not just device capabilities.
* Distinguish (a) the encoded bytes of each actually resident atlas plane (including block-padded tiny mips), (b) total scene material pool reservation plus unused capacity, and (c) WDDM process dedicated memory. The last includes render targets/staging/driver overhead, includes all active process adapter instances, is sampled rather than continuously captured, and is not additive to pool reservations. System-wide `nvidia-smi` usage is **not** substituted for per-process residency.

## Reproduce from repository root

```powershell
cargo build --locked -p graphon_app --bin grassga_scene_probe
powershell -NoProfile -File scripts/grassga_scene_benchmark.ps1 -Out artifacts/grassga_acceptance/scene -Warmup 8 -Frames 16 -Trials 3
py -3.12 scripts/grassga_scene_report.py artifacts/grassga_acceptance/scene docs/grassga_acceptance/scene
```

The report script uses NumPy and Pillow. Use a fresh output directory for each benchmark; the runner refuses to silently overwrite earlier trials. `frames.csv` gives per-trial and pooled percentiles; `timestamp-frames.csv` includes the raw ticks; `timestamp-passes.csv` contains per-pass GPU milliseconds. `residency.csv` separates WDDM samples from estimated renderer allocations. Each raw trial also contains full-resolution `frame.png`, `stdout.log`, `stderr.log`, `other-descriptors.csv` and WDDM instance samples.
